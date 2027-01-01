//! Semantic turn-taking and overlap operator (TypeSafe Jev `jev-1.14.0` with local fallback).
//! Supplements acoustic VAD/transcripts; never replaces them and never logs API keys.

use crate::usage;
use crate::events::{Bus, Event, OPERATOR_DECISION};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// The `[operator]` section of config.toml. Scores run from 0 to 1. A score at or over a `_yes`
/// value counts as yes, one at or under a `_no` value as no, and what lies between stays open.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OperatorConfig {
    /// Off: turns are taken by pauses and words alone.
    pub enabled: bool,
    /// "auto" = Jev when api_key_env is set, else local; "local" = local only; "jev" = Jev with local fallback.
    pub backend: String,
    /// Address of the Jev service, without the `/v1/systemone` path.
    pub base_url: String,
    pub model: String,
    /// Name of the environment variable that holds the key, never the key itself.
    pub api_key_env: String,
    /// Limit for the whole request. After it the local rules decide.
    pub timeout_ms: u64,
    /// From here she answers at once.
    pub turn_complete_yes: f64,
    /// Up to here she waits for more, for `hold_extra_ms`.
    pub turn_complete_no: f64,
    /// Not read anywhere: `addressed_no` alone decides.
    pub addressed_yes: f64,
    /// Under this the line was not for her.
    pub addressed_no: f64,
    /// From here she stops talking for the speaker.
    pub wants_floor_yes: f64,
    /// Up to here she talks on.
    pub wants_floor_no: f64,
    /// From here an interruption is banter: she reacts and then finishes her thought.
    pub interject_yes: f64,
    /// From here a line between others is worth a quip.
    pub comedic_yes: f64,
    /// Seconds between two quips that nobody asked for.
    pub chime_in_cooldown_s: f64,
    /// Extra milliseconds to wait when a sentence seems unfinished.
    pub hold_extra_ms: u64,
    /// Skip local voices that are not recognized. Mumble and Discord callers are never skipped.
    #[serde(default)]
    pub ignore_unknown_speakers: bool,
}

impl Default for OperatorConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            backend: "auto".into(),
            base_url: "https://api.typesafe.ai".into(),
            model: "jev-1.14.0".into(),
            api_key_env: "TYPESAFE_API_KEY".into(),
            timeout_ms: 350,
            turn_complete_yes: 0.70,
            turn_complete_no: 0.30,
            addressed_yes: 0.65,
            addressed_no: 0.30,
            wants_floor_yes: 0.70,
            wants_floor_no: 0.35,
            interject_yes: 0.60,
            comedic_yes: 0.72,
            chime_in_cooldown_s: 25.0,
            hold_extra_ms: 650,
            ignore_unknown_speakers: false,
        }
    }
}

/// What the operator knows about the moment. It is sent to Jev as JSON, so the field names are part
/// of the questions in [`Operator::build_request_body`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct OperatorState {
    pub nova_currently_speaking: bool,
    /// The line she is saying now; empty when she is silent.
    pub nova_current_line: String,
    /// The last exchanges, oldest first. Only the last three are sent.
    pub recent_exchange: Vec<String>,
    /// The whole turn so far.
    pub user_utterance: String,
    /// None: she has not spoken yet.
    #[serde(default)]
    pub seconds_since_nova_spoke: Option<f64>,
    /// Scene and mode from the situation probe, such as "direct_chat".
    #[serde(default)]
    pub situation: String,
    #[serde(default)]
    pub speaker_name: String,
    /// "owner", "friend", "guest" or "chat_viewer".
    #[serde(default)]
    pub speaker_role: String,
    /// "mic", "typed", "mumble", "discord" or "stream_chat".
    #[serde(default)]
    pub channel: String,
    /// The newest line alone; `user_utterance` can also hold earlier parts of the same turn.
    #[serde(default)]
    pub newest_line: String,
    /// The others in the call, when the call server tells.
    #[serde(default)]
    pub people: Vec<String>,
    /// Whom her last line was for; empty when it was for nobody in particular.
    #[serde(default)]
    pub nova_spoke_to: String,
    /// What she last said, whoever it was for.
    #[serde(default)]
    pub nova_last_line: String,
    /// Someone other than this speaker has talked since she last spoke.
    #[serde(default)]
    pub others_since: bool,
    /// This person just said something to her that she has not answered yet.
    #[serde(default)]
    pub speaking_to_nova: bool,
    /// An earlier line of this same turn was meant for her.
    #[serde(default)]
    pub turn_for_nova: bool,
}

/// How sure the judge is of each answer, 0 (no) to 1 (yes).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct OperatorScores {
    /// The speaker has finished the thought.
    pub turn_complete: f64,
    /// The line is meant for her.
    pub addressed_to_nova: f64,
    /// A quick joke would land, even if the line is not for her.
    pub comedic_opening: f64,
    /// The speaker wants her to stop talking.
    pub user_wants_floor: f64,
    /// The interruption is a short reaction to what she is saying.
    pub same_topic_interjection: f64,
}

/// What to do with a line that came while she was silent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TurnAction {
    /// Do not answer. The text is the reason, such as "not_addressed".
    Ignore(&'static str),
    /// Throw a short quip into talk that was not for her.
    ChimeIn,
    /// Answer without waiting for the usual gap.
    ReplyNow,
    /// Wait this many milliseconds longer: the sentence seems unfinished.
    WaitMore(u64),
    /// Undecided: use the usual gap.
    DefaultGap,
}

/// What to do with a line that came while she was speaking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum OverlapAction {
    /// Stop and listen.
    CancelAndYield,
    /// React briefly, then finish the thought.
    InterjectAndResume,
    /// Talk on at full volume.
    UnduckAndContinue,
    /// Undecided: let the brain's word list decide.
    FallbackLexical,
}

/// One judgement, with where it came from.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OperatorDecision {
    /// "jev" or "local".
    pub source: &'static str,
    /// The model that answered, or "local".
    pub model: String,
    /// Token counts as the service reported them.
    pub usage: Option<Value>,
    pub scores: OperatorScores,
    /// Applies when she was silent.
    pub turn_action: TurnAction,
    /// Applies when she was speaking.
    pub overlap_action: OverlapAction,
    /// How long the judgement took, rounded to 0.1 ms.
    pub latency_ms: f64,
    /// Why the local rules stepped in. None when they were the plan or Jev answered.
    pub fallback_reason: Option<String>,
}

/// Turns scores into an action for a line that came while she was silent.
pub fn decide_turn(cfg: &OperatorConfig, scores: OperatorScores) -> TurnAction {
    if scores.addressed_to_nova < cfg.addressed_no {
        if scores.turn_complete >= cfg.turn_complete_yes
            && scores.comedic_opening >= cfg.comedic_yes
        {
            return TurnAction::ChimeIn;
        }
        return TurnAction::Ignore("not_addressed");
    }
    if scores.turn_complete >= cfg.turn_complete_yes {
        return TurnAction::ReplyNow;
    }
    if scores.turn_complete <= cfg.turn_complete_no {
        return TurnAction::WaitMore(cfg.hold_extra_ms);
    }
    TurnAction::DefaultGap
}

/// Turns scores into an action for a line that came while she was speaking.
pub fn decide_overlap(cfg: &OperatorConfig, scores: OperatorScores) -> OverlapAction {
    if scores.user_wants_floor >= cfg.wants_floor_yes {
        if scores.same_topic_interjection >= cfg.interject_yes {
            return OverlapAction::InterjectAndResume;
        }
        return OverlapAction::CancelAndYield;
    }
    if scores.user_wants_floor <= cfg.wants_floor_no {
        return OverlapAction::UnduckAndContinue;
    }
    OverlapAction::FallbackLexical
}

// A line that ends with one of these goes on.
const TRAILING_INCOMPLETE: [&str; 13] = [
    "and", "but", "because", "so", "or", "if", "like", "um", "uh", "that", "to", "the", "a",
];
// One or two words that make a whole turn.
const KNOWN_COMPLETE_SHORT: [&str; 28] = [
    "yes", "yeah", "yep", "no", "nope", "ok", "okay", "sure", "thanks", "thank you", "hi", "hey", "hello",
    "bye", "good", "nice", "cool", "wait", "stop", "hold on", "please", "sorry", "what", "why", "who",
    "when", "where", "how",
];
// Words that ask for the floor.
const STOP_WORDS: [&str; 4] = ["wait", "stop", "no", "but"];
// Words that mean "drop it", so she does not come back to her thought.
const HARD_STOP_WORDS: [&str; 10] = [
    "wait", "stop", "no", "shut", "nevermind", "anyway", "forget", "wrong", "switch", "change",
];
// Words that only show that someone is listening.
const BACKCHANNELS: [&str; 17] = [
    "yeah", "mm", "uh-huh", "ok", "okay", "right", "nice", "haha", "wow", "mhm", "thanks", "lol", "lmao",
    "true", "real", "yep", "yup",
];

fn clean_words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'').to_lowercase())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Brief acknowledgments can accompany a call without asking Nova to replace a reply.
pub(crate) fn is_backchannel(text: &str) -> bool {
    let words = clean_words(text);
    words.join(" ") == "thank you"
        || (words.len() == 1 && (words[0] == "yes" || BACKCHANNELS.contains(&words[0].as_str())))
}

/// Only unambiguous short stop requests cancel a draft before it is spoken.
pub(crate) fn is_explicit_stop(text: &str) -> bool {
    let words = clean_words(text);
    matches!(words.join(" ").as_str(), "stop" | "please stop" | "stop nova" | "nova stop"
        | "nova please stop" | "stop talking" | "nova stop talking" | "never mind" | "nevermind")
}

/// Judges a line with word lists and punctuation. No network; always gives an answer. Used when Jev
/// is off, late or broken.
pub fn local_evaluate(state: &OperatorState) -> OperatorScores {
    let trimmed = state.user_utterance.trim();
    let words = clean_words(trimmed);
    let joined = words.join(" ");

    let turn_complete = if trimmed.ends_with(['?', '.', '!']) {
        0.85
    } else if words.last().is_some_and(|w| TRAILING_INCOMPLETE.contains(&w.as_str())) {
        0.20
    } else if words.len() >= 4 {
        0.85
    } else if (1..=2).contains(&words.len()) {
        if KNOWN_COMPLETE_SHORT.contains(&joined.as_str()) {
            0.85
        } else {
            0.35
        }
    } else {
        0.50
    };

    let has_stop = words.iter().any(|w| STOP_WORDS.contains(&w.as_str()))
        || joined.contains("hold on")
        || joined.contains("hang on");
    let non_backchannels = words.iter().filter(|w| !BACKCHANNELS.contains(&w.as_str())).count();
    let user_wants_floor = if has_stop {
        0.85
    } else if is_backchannel(trimmed) || crate::addressing::is_laughter(trimmed) {
        0.15
    } else if non_backchannels >= 2 {
        0.85
    } else {
        0.50
    };

    let has_hard_stop = words.iter().any(|w| HARD_STOP_WORDS.contains(&w.as_str()))
        || joined.contains("hold on")
        || joined.contains("hang on")
        || joined.contains("never mind")
        || joined.contains("new topic");
    let same_topic_interjection = if user_wants_floor >= 0.70 {
        if !has_hard_stop && words.len() <= 7 { 0.80 } else { 0.15 }
    } else {
        0.0
    };

    let addressed_to_nova = crate::addressing::score(state);

    let comedic_cue = words.iter().any(|w| {
        matches!(
            w.as_str(),
            "whiffed" | "choked" | "exploded" | "threw" | "oops" | "wtf" | "unlucky"
        )
    }) || joined.contains("no way")
        || joined.contains("skill issue")
        || joined.contains("i'm dead")
        || (trimmed.ends_with('!') && words.len() >= 4);
    // Lines aimed at someone else score lowest: no quips into those.
    let comedic_opening = if (0.16..0.30).contains(&addressed_to_nova) && turn_complete >= 0.70 && comedic_cue {
        0.78
    } else {
        0.15
    };

    OperatorScores {
        turn_complete,
        addressed_to_nova,
        comedic_opening,
        user_wants_floor,
        same_topic_interjection,
    }
}

/// Judges whose turn it is. Built by the brain when `[operator]` is enabled.
pub struct Operator {
    cfg: OperatorConfig,
    api_key: Option<String>,
    http: reqwest::Client,
}

#[derive(Debug, Deserialize)]
struct SystemOneResp {
    model: Option<String>,
    #[serde(default)]
    answers: HashMap<String, NoulAnswer>,
    usage: Option<Value>,
}

#[derive(Debug, Deserialize)]
// "noul" is the service's word for a yes or no answer with a probability.
struct NoulAnswer {
    noul: Option<f64>,
}

impl Operator {
    /// Reads the key from the environment or `.env`, unless the backend is "local".
    pub fn from_config(cfg: OperatorConfig) -> Self {
        let api_key = if cfg.backend != "local" && !cfg.api_key_env.trim().is_empty() {
            crate::config::env_var(&cfg.api_key_env)
        } else {
            None
        };
        let http = reqwest::Client::builder()
            .timeout(Duration::from_millis(cfg.timeout_ms.max(1) + 50))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { cfg, api_key, http }
    }

    /// The config it was made with.
    pub fn config(&self) -> &OperatorConfig {
        &self.cfg
    }

    /// The request for Jev: the state and five yes or no questions.
    pub fn build_request_body(&self, state: &OperatorState) -> Value {
        let mut recent = state.recent_exchange.clone();
        if recent.len() > 3 {
            recent = recent[recent.len() - 3..].to_vec();
        }
        let minimal = OperatorState { recent_exchange: recent, ..state.clone() };
        json!({
            "model": self.cfg.model,
            "state": minimal,
            "questions": {
                "turn_complete": {
                    "type": "noul",
                    "instructions": "Has the speaker in `user_utterance` finished expressing a complete thought or question?",
                    "criteria": {
                        "true": "The speaker completed a statement, question or reaction.",
                        "false": "The speaker stopped mid-clause, trailed off after a conjunction or filler word, or is still mid-sentence."
                    }
                },
                "addressed_to_nova": {
                    "type": "noul",
                    "instructions": "Is `user_utterance` directed at Nova rather than at friends on voice/video call, teammates, or read aloud? Check `situation`, `speaker_role`, `channel`, and `people` (the others in the call).",
                    "criteria": {
                        "true": "The speaker names Nova, is in `direct_chat` with Nova as owner, or directly continues an active back-and-forth with Nova (check `seconds_since_nova_spoke`, `nova_spoke_to`, `others_since` and `recent_exchange`).",
                        "false": "The speaker is talking to friends in voice/video chat (Mumble/Discord), making game callouts, muttering to themselves, or a `stream_chat` viewer talking to chat generally."
                    }
                },
                "comedic_opening": {
                    "type": "noul",
                    "instructions": "Even if `user_utterance` is NOT directed at Nova, is this a clear, natural comedic opening where a brief, punchy one-line quip or roast from Nova would genuinely land?",
                    "criteria": {
                        "true": "A funny blunder, roastable brag, absurd statement, or awkward moment where one quick joke lands.",
                        "false": "Routine side-talk, callouts, logistics, mumbles, or serious chat where jumping in uninvited would be annoying."
                    }
                },
                "user_wants_floor": {
                    "type": "noul",
                    "instructions": "Does the speaker in `user_utterance` want Nova to stop talking and let them speak?",
                    "criteria": {
                        "true": "The speaker asks a new question, disagrees, corrects Nova, or asks Nova to wait or stop.",
                        "false": "The speaker gives a brief listener reaction such as yeah, uh-huh, nice, or laughs while Nova finishes `nova_current_line`."
                    }
                },
                "same_topic_interjection": {
                    "type": "noul",
                    "instructions": "If the speaker interrupted Nova, is `user_utterance` a brief reaction, laugh, or banter quip on `nova_current_line` rather than telling Nova to stop or changing topics?",
                    "criteria": {
                        "true": "Brief same-topic banter, laugh, or quip where Nova should react and then finish her cut-off thought.",
                        "false": "Explicit stop, correction, or topic change where Nova should drop her previous line."
                    }
                }
            }
        })
    }

    // Fails when one of the three main answers is missing; the two about jokes count as 0 then.
    async fn call_jev(&self, state: &OperatorState, key: &str) -> Result<(OperatorScores, String, Option<Value>)> {
        let url = format!("{}/v1/systemone", self.cfg.base_url.trim_end_matches('/'));
        let body = self.build_request_body(state);
        let call = usage::Call::tokens(&self.cfg.base_url, &self.cfg.model).job(usage::TURNS);
        let resp = usage::send(call, self.http.post(url).bearer_auth(key).json(&body))
            .await
            .context("sending systemone request")?;
        let status = resp.status();
        let parsed: SystemOneResp = resp.json().await.context("parsing systemone response")?;
        if !status.is_success() {
            bail!("systemone returned {status}");
        }
        let get = |k: &str| {
            parsed
                .answers
                .get(k)
                .and_then(|a| a.noul)
                .ok_or_else(|| anyhow!("missing noul answer for {k}"))
        };
        let scores = OperatorScores {
            turn_complete: get("turn_complete")?,
            addressed_to_nova: get("addressed_to_nova")?,
            comedic_opening: parsed.answers.get("comedic_opening").and_then(|a| a.noul).unwrap_or(0.0),
            user_wants_floor: get("user_wants_floor")?,
            same_topic_interjection: parsed.answers.get("same_topic_interjection").and_then(|a| a.noul).unwrap_or(0.0),
        };
        let model = parsed.model.unwrap_or_else(|| self.cfg.model.clone());
        Ok((scores, model, parsed.usage))
    }

    /// Judges one line and publishes OPERATOR_DECISION. Never fails: when Jev does not answer in
    /// time, the local rules do and `fallback_reason` says why. Both actions are filled in; the
    /// caller uses the one that fits.
    pub async fn evaluate(&self, state: &OperatorState, bus: &Bus) -> OperatorDecision {
        let start = Instant::now();
        let wants_jev = self.cfg.backend == "jev" || (self.cfg.backend == "auto" && self.api_key.is_some());
        let (source, model, usage, scores, fallback_reason) = if wants_jev {
            if let Some(key) = &self.api_key {
                let deadline = Duration::from_millis(self.cfg.timeout_ms.max(1));
                match tokio::time::timeout(deadline, self.call_jev(state, key)).await {
                    Ok(Ok((sc, model, usage))) => ("jev", model, usage, sc, None),
                    Ok(Err(e)) => ("local", "local".into(), None, local_evaluate(state), Some(format!("{e:#}"))),
                    Err(_) => ("local", "local".into(), None, local_evaluate(state), Some("timeout".into())),
                }
            } else {
                ("local", "local".into(), None, local_evaluate(state), Some("missing api key".into()))
            }
        } else {
            ("local", "local".into(), None, local_evaluate(state), None)
        };

        let mut turn_action = decide_turn(&self.cfg, scores);
        if self.cfg.ignore_unknown_speakers && state.speaker_role == "guest" && !matches!(state.channel.as_str(), "mumble" | "discord") && !state.nova_currently_speaking {
            turn_action = TurnAction::Ignore("other_speaker");
        }
        let overlap_action = decide_overlap(&self.cfg, scores);
        let action_label = if state.nova_currently_speaking {
            json!(overlap_action)
        } else {
            json!(turn_action)
        };
        let latency_ms = (start.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;

        bus.publish(Event::new(
            OPERATOR_DECISION,
            json!({
                "source": source,
                "model": model,
                "usage": usage,
                "scores": scores,
                "action": action_label,
                "latency_ms": latency_ms,
                "fallback_reason": fallback_reason,
            }),
        ));

        OperatorDecision {
            source,
            model,
            usage,
            scores,
            turn_action,
            overlap_action,
            latency_ms,
            fallback_reason,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn st(utterance: &str, speaking: bool) -> OperatorState {
        OperatorState {
            nova_currently_speaking: speaking,
            nova_current_line: "I was just explaining the pipeline.".into(),
            recent_exchange: vec!["Them: hi".into(), "Nova: hello!".into()],
            user_utterance: utterance.into(),
            seconds_since_nova_spoke: Some(3.0),
            situation: String::new(),
            speaker_name: "Host".into(),
            speaker_role: "owner".into(),
            channel: "mic".into(),
            ..Default::default()
        }
    }

    #[test]
    fn local_operator_adapts_between_direct_chat_voice_call_and_guest() {
        let cfg = OperatorConfig::default();

        let mut direct = st("checking the build logs right now", false);
        direct.seconds_since_nova_spoke = Some(60.0);
        direct.situation = "direct_chat".into();
        assert_eq!(decide_turn(&cfg, local_evaluate(&direct)), TurnAction::ReplyNow);

        let mut call = st("checking the build logs right now", false);
        call.seconds_since_nova_spoke = Some(60.0);
        call.situation = "voice_call (Mumble)".into();
        assert_eq!(decide_turn(&cfg, local_evaluate(&call)), TurnAction::Ignore("not_addressed"));

        let mut chat = st("lol that whiff was insane!", false);
        chat.channel = "stream_chat".into();
        chat.speaker_role = "chat_viewer".into();
        assert_eq!(decide_turn(&cfg, local_evaluate(&chat)), TurnAction::ChimeIn);
    }

    #[test]
    fn call_acknowledgments_do_not_claim_floor_or_hide_stop_requests() {
        let cfg = OperatorConfig::default();
        for text in ["thank you", "Yes.", "yeah"] {
            assert!(is_backchannel(text));
            assert_eq!(decide_overlap(&cfg, local_evaluate(&st(text, true))), OverlapAction::UnduckAndContinue);
        }
        assert!(!is_backchannel("Nova, please answer another question"));
        assert!(!is_backchannel("stop"));
        assert!(is_explicit_stop("Nova, please stop."));
        assert_eq!(decide_overlap(&cfg, local_evaluate(&st("stop", true))), OverlapAction::CancelAndYield);
    }

    #[tokio::test]
    async fn local_guest_filter_does_not_silence_mumble_guests() {
        let cfg = OperatorConfig { backend: "local".into(), ignore_unknown_speakers: true, ..Default::default() };
        let op = Operator::from_config(cfg);
        let mut speaker = st("Nova, what do you think?", false);
        speaker.situation = "voice_call".into();
        speaker.speaker_role = "guest".into();
        assert_eq!(op.evaluate(&speaker, &Bus::new()).await.turn_action, TurnAction::Ignore("other_speaker"));
        speaker.channel = "mumble".into();
        assert_ne!(op.evaluate(&speaker, &Bus::new()).await.turn_action, TurnAction::Ignore("other_speaker"));
    }

    #[test]
    fn truth_tables_cover_every_band() {
        let cfg = OperatorConfig::default();

        // Turn table
        assert_eq!(
            decide_turn(&cfg, OperatorScores { turn_complete: 0.9, addressed_to_nova: 0.2, comedic_opening: 0.2, user_wants_floor: 0.1, same_topic_interjection: 0.0 }),
            TurnAction::Ignore("not_addressed")
        );
        assert_eq!(
            decide_turn(&cfg, OperatorScores { turn_complete: 0.9, addressed_to_nova: 0.2, comedic_opening: 0.80, user_wants_floor: 0.1, same_topic_interjection: 0.0 }),
            TurnAction::ChimeIn
        );
        assert_eq!(
            decide_turn(&cfg, OperatorScores { turn_complete: 0.70, addressed_to_nova: 0.30, comedic_opening: 0.0, user_wants_floor: 0.1, same_topic_interjection: 0.0 }),
            TurnAction::ReplyNow
        );
        assert_eq!(
            decide_turn(&cfg, OperatorScores { turn_complete: 0.30, addressed_to_nova: 0.85, comedic_opening: 0.0, user_wants_floor: 0.1, same_topic_interjection: 0.0 }),
            TurnAction::WaitMore(cfg.hold_extra_ms)
        );
        assert_eq!(
            decide_turn(&cfg, OperatorScores { turn_complete: 0.50, addressed_to_nova: 0.85, comedic_opening: 0.0, user_wants_floor: 0.1, same_topic_interjection: 0.0 }),
            TurnAction::DefaultGap
        );

        // Overlap table (low addressed never cancels by itself)
        assert_eq!(
            decide_overlap(&cfg, OperatorScores { turn_complete: 0.5, addressed_to_nova: 0.05, comedic_opening: 0.0, user_wants_floor: 0.70, same_topic_interjection: 0.20 }),
            OverlapAction::CancelAndYield
        );
        assert_eq!(
            decide_overlap(&cfg, OperatorScores { turn_complete: 0.5, addressed_to_nova: 0.05, comedic_opening: 0.0, user_wants_floor: 0.70, same_topic_interjection: 0.60 }),
            OverlapAction::InterjectAndResume
        );
        assert_eq!(
            decide_overlap(&cfg, OperatorScores { turn_complete: 0.5, addressed_to_nova: 0.05, comedic_opening: 0.0, user_wants_floor: 0.35, same_topic_interjection: 0.0 }),
            OverlapAction::UnduckAndContinue
        );
        assert_eq!(
            decide_overlap(&cfg, OperatorScores { turn_complete: 0.5, addressed_to_nova: 0.05, comedic_opening: 0.0, user_wants_floor: 0.50, same_topic_interjection: 0.0 }),
            OverlapAction::FallbackLexical
        );
    }

    #[test]
    fn local_operator_separates_mumble_sidetalk_from_comedic_opening() {
        let cfg = OperatorConfig::default();
        let mut side = st("push mid bro he is low", false);
        side.seconds_since_nova_spoke = Some(60.0);
        assert_eq!(decide_turn(&cfg, local_evaluate(&side)), TurnAction::Ignore("not_addressed"));

        let mut blunder = st("no way i just whiffed that point blank", false);
        blunder.seconds_since_nova_spoke = Some(60.0);
        assert_eq!(decide_turn(&cfg, local_evaluate(&blunder)), TurnAction::ChimeIn);
    }

    #[test]
    fn interject_and_resume_separates_banter_from_hard_stop_and_backchannel() {
        let cfg = OperatorConfig::default();
        assert_eq!(decide_overlap(&cfg, local_evaluate(&st("not bad, right?", true))), OverlapAction::InterjectAndResume);
        assert_eq!(decide_overlap(&cfg, local_evaluate(&st("wait, stop", true))), OverlapAction::CancelAndYield);
        assert_eq!(decide_overlap(&cfg, local_evaluate(&st("haha", true))), OverlapAction::UnduckAndContinue);
    }

    #[test]
    fn local_operator_trailing_word_and_barge_in_rules() {
        let cfg = OperatorConfig::default();

        let trailing = local_evaluate(&st("so what do you think about because", false));
        assert_eq!(decide_turn(&cfg, trailing), TurnAction::WaitMore(cfg.hold_extra_ms));

        let complete = local_evaluate(&st("what do you think about rust?", false));
        assert_eq!(decide_turn(&cfg, complete), TurnAction::ReplyNow);

        let backchannel = local_evaluate(&st("yeah", true));
        assert_eq!(decide_overlap(&cfg, backchannel), OverlapAction::UnduckAndContinue);

        let interrupt = local_evaluate(&st("wait, stop", true));
        assert_eq!(decide_overlap(&cfg, interrupt), OverlapAction::CancelAndYield);
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
        let mut buf = vec![0u8; 8192];
        let mut total = 0usize;
        loop {
            let n = stream.read(&mut buf[total..]).await.unwrap();
            if n == 0 {
                break;
            }
            total += n;
            let text = String::from_utf8_lossy(&buf[..total]);
            if let Some(hdr_end) = text.find("\r\n\r\n") {
                let headers = &text[..hdr_end];
                let cl = headers
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok()).flatten()
                    })
                    .unwrap_or(0);
                if total >= hdr_end + 4 + cl {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&buf[..total]).to_string()
    }

    #[tokio::test]
    async fn mock_jev_single_batched_post_and_event_fields() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let req_cap = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let rc = req_cap.clone();

        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await;
            rc.lock().unwrap().push(req);
            let body = r#"{"model":"jev-1.14.0","answers":{"turn_complete":{"type":"noul","noul":0.91},"addressed_to_nova":{"type":"noul","noul":0.88},"user_wants_floor":{"type":"noul","noul":0.12}},"usage":{"input_tokens":42,"output_tokens":0}}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let cfg = OperatorConfig {
            backend: "jev".into(),
            base_url: format!("http://{addr}"),
            model: "jev-1.14.0".into(),
            ..Default::default()
        };
        let op = Operator { cfg, api_key: Some("secret-test-key".into()), http: reqwest::Client::new() };
        let bus = Bus::new();
        let mut rx = bus.subscribe();

        let dec = op.evaluate(&st("sounds cool, keep going", false), &bus).await;
        assert_eq!(dec.source, "jev");
        assert_eq!(dec.model, "jev-1.14.0");
        assert_eq!(dec.turn_action, TurnAction::ReplyNow);

        let raw_reqs = req_cap.lock().unwrap();
        assert_eq!(raw_reqs.len(), 1);
        let raw = &raw_reqs[0];
        assert!(raw.starts_with("POST /v1/systemone "));
        assert!(raw.to_ascii_lowercase().contains("authorization: bearer secret-test-key"));
        let (_, json_str) = raw.split_once("\r\n\r\n").unwrap();
        let body: Value = serde_json::from_str(json_str).unwrap();
        assert_eq!(body["model"], "jev-1.14.0");
        assert_eq!(body["questions"]["turn_complete"]["type"], "noul");
        assert_eq!(body["questions"]["addressed_to_nova"]["type"], "noul");
        assert_eq!(body["questions"]["comedic_opening"]["type"], "noul");
        assert_eq!(body["questions"]["user_wants_floor"]["type"], "noul");
        assert_eq!(body["questions"]["same_topic_interjection"]["type"], "noul");

        let ev = rx.recv().await.unwrap();
        assert_eq!(ev.kind, OPERATOR_DECISION);
        assert_eq!(ev.data["source"], "jev");
        assert_eq!(ev.data["model"], "jev-1.14.0");
        assert_eq!(ev.data["usage"]["input_tokens"], 42);
        assert!(!ev.data.to_string().contains("secret-test-key"));
    }

    #[tokio::test]
    async fn timeout_falls_back_to_local_without_delaying() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let _ = read_http_request(&mut sock).await;
                tokio::time::sleep(Duration::from_millis(800)).await;
            }
        });

        let cfg = OperatorConfig {
            backend: "jev".into(),
            base_url: format!("http://{addr}"),
            timeout_ms: 150,
            ..Default::default()
        };
        let op = Operator { cfg, api_key: Some("k".into()), http: reqwest::Client::new() };
        let bus = Bus::new();
        let t0 = Instant::now();
        let dec = op.evaluate(&st("so what do you think about because", false), &bus).await;
        let elapsed = t0.elapsed();
        assert_eq!(dec.source, "local");
        assert_eq!(dec.fallback_reason.as_deref(), Some("timeout"));
        assert_eq!(dec.turn_action, TurnAction::WaitMore(650));
        assert!(elapsed < Duration::from_millis(300), "took {elapsed:?}");
    }
}
