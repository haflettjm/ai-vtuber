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
            comedic_yes: 0.62,
            chime_in_cooldown_s: 15.0,
            hold_extra_ms: 650,
            ignore_unknown_speakers: false,
        }
    }
}

/// One candidate move stocked by the Long-Term Brain for Jev to select from.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct CandidateOption {
    /// Short snake_case slug sent as a Choice option key.
    pub slug: String,
    /// Brief plain-English description of what this move means.
    pub meaning: String,
}

fn is_zero_usize(n: &usize) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// What the operator knows about the moment. It is sent to Jev as JSON, so the field names are part
/// of the questions in [`Operator::build_request_body`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct OperatorState {
    pub nova_currently_speaking: bool,
    /// The line she is saying now; empty when she is silent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nova_current_line: String,
    /// The last exchanges, oldest first. Only the last three are sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_exchange: Vec<String>,
    /// The whole turn so far.
    pub user_utterance: String,
    /// None: she has not spoken yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds_since_nova_spoke: Option<f64>,
    /// Scene and mode from the situation probe, such as "direct_chat".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub situation: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub speaker_name: String,
    /// "owner", "friend", "guest" or "chat_viewer".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub speaker_role: String,
    /// "mic", "typed", "mumble", "discord" or "stream_chat".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub channel: String,
    /// The newest line alone; `user_utterance` can also hold earlier parts of the same turn.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub newest_line: String,
    /// The others in the call, when the call server tells.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<String>,
    /// Whom her last line was for; empty when it was for nobody in particular.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nova_spoke_to: String,
    /// What she last said, whoever it was for.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nova_last_line: String,
    /// Word count of Nova's previous line.
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub nova_last_words: usize,
    /// True when Nova's previous line ran long (32+ words).
    #[serde(default, skip_serializing_if = "is_false")]
    pub nova_was_ranting: bool,
    /// True when Nova's previous line ended with a question.
    #[serde(default, skip_serializing_if = "is_false")]
    pub nova_asked_question: bool,
    /// Recent body actions, gestures, or custom moves Nova showed just before this turn.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nova_last_actions: Vec<String>,
    /// Someone other than this speaker has talked since she last spoke.
    #[serde(default)]
    pub others_since: bool,
    /// This person just said something to her that she has not answered yet.
    #[serde(default)]
    pub speaking_to_nova: bool,
    /// An earlier line of this same turn was meant for her.
    #[serde(default)]
    pub turn_for_nova: bool,
    /// Nova's active sticky stance (e.g. "chill_banter", "locked_in_game").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nova_stance: String,
    /// Top unconsumed realization from her Long-Term Brain, omitted when empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pending_drip: String,
    /// Up to 4 candidate moves pre-stocked by her Long-Term Brain, omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_moves: Vec<CandidateOption>,
}

/// How sure the judge is of each answer, 0 (no) to 1 (yes).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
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
    /// The speaker claims that they themselves are currently under 18 years old.
    #[serde(default)]
    pub claims_minor: f64,
    /// The utterance refers to something visual on screen, camera, or in-game UI.
    #[serde(default)]
    pub needs_visual_look: f64,
    /// The utterance asks Nova to research online, use Pi, or carry out a pending research task.
    #[serde(default)]
    pub needs_pi_task: f64,
    /// The pending Long-Term Brain drip still fits the active topic.
    #[serde(default)]
    pub drip_still_fits: f64,
    /// The moment calls for a distinct physical body reaction, pose, dance, or acted-out bit.
    #[serde(default)]
    pub physical_moment: f64,
    /// The speaker sets or updates a personal comfort, flirting, or invitation boundary.
    #[serde(default)]
    pub sets_boundary: f64,
    /// The speaker is engaging in playful flirting or cheeky reciprocal banter.
    #[serde(default)]
    pub flirt_banter: f64,
    /// The utterance mentions a concrete non-sensitive external topic worth reading up on later.
    #[serde(default)]
    pub curiosity_worthy: f64,
    /// Nova's previous reply or action landed well with the speaker.
    #[serde(default)]
    pub reply_landed_well: f64,
    /// Nova's previous reply or action fell flat, confused, or bothered the speaker.
    #[serde(default)]
    pub reply_fell_flat: f64,
    /// The speaker leaned into a longer take or rant and wants Nova to keep cooking.
    #[serde(default)]
    pub user_engaged_with_rant: f64,
    /// The speaker tuned out, brushed off a wordy reply, or wants shorter answers.
    #[serde(default)]
    pub user_wants_shorter: f64,
    /// The speaker is using dry irony or sarcasm.
    #[serde(default)]
    pub subtext_sarcastic: f64,
    /// The speaker is playfully teasing or roasting Nova.
    #[serde(default)]
    pub subtext_roasting: f64,
    /// The speaker is testing, grading, or coaching Nova on memory, moves, voice, or tools.
    #[serde(default)]
    pub subtext_testing: f64,
    /// The speaker is tired, stressed, hurting, or venting about a real problem.
    #[serde(default)]
    pub subtext_venting: f64,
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
    /// Shared commitment slug chosen from `candidate_moves` or default posture moves.
    #[serde(default)]
    pub committed_move: String,
    /// Outcome of Nova's previous line based on how this utterance reacted to it.
    #[serde(default)]
    pub last_turn_outcome: String,
    #[serde(default)]
    pub last_turn_confidence: f64,
    /// Pragmatic subtext of the current speaker utterance.
    #[serde(default)]
    pub speaker_subtext: String,
    #[serde(default)]
    pub subtext_confidence: f64,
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

    let low_utter = state.user_utterance.to_ascii_lowercase();
    let needs_visual_look = if [
        "look at", "check this", "check out", "see this", "on screen", "my screen",
        "webcam", "camera", "outfit", "wearing", "cards", "my hand", "poker", "hud",
        "screenshot", "what do i look", "how do i look", "what does this", "this pic",
        "can you see", "what do you see", "do you see", "your vision", "showing",
        "sharing", "stream", "his ui", "my ui", "window", "frame",
    ]
    .iter()
    .any(|p| low_utter.contains(p))
    {
        0.82
    } else {
        0.10
    };

    let needs_pi_task = if crate::pi_harness::wants_agent_task(&state.user_utterance) { 0.90 } else { 0.0 };

    let drip_still_fits = if state.pending_drip.trim().is_empty() {
        0.0
    } else {
        let drip_low = state.pending_drip.to_ascii_lowercase();
        let utter_words: std::collections::HashSet<&str> = low_utter
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() >= 4)
            .collect();
        let overlap = drip_low
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() >= 4 && utter_words.contains(w))
            .count();
        if overlap >= 1 { 0.72 } else { 0.25 }
    };

    let physical_moment = if crate::moves::requests_body_action(&state.user_utterance)
        || [
            "show me",
            "fit check",
            "outfit",
            "victory",
            "celebrate",
            "flex",
            "groove",
            "flirt",
            "dramatic",
            "act out",
            "bet you can't",
            "do something",
            "bust a move",
        ]
        .iter()
        .any(|p| low_utter.contains(p))
    {
        0.85
    } else if trimmed.ends_with('!') && words.len() >= 3 {
        0.60
    } else {
        0.15
    };

    let sets_boundary = if [
        "keep it friendly", "stay friendly", "just friends", "stop flirting", "no flirting",
        "don't flirt", "dont flirt", "keep it platonic", "chill with the flirting",
        "give me space", "fewer invitations", "stop inviting", "stop asking me to play",
        "leave me alone",
    ]
    .iter()
    .any(|p| low_utter.contains(p))
    {
        0.92
    } else {
        0.05
    };

    let flirt_banter = if sets_boundary < 0.5 && [
        "cute", "gorgeous", "flirt", "wink", "charming", "hot", "pretty", "date me",
        "miss you", "blush", "tease", "smooth", "handsome", "attractive",
    ]
    .iter()
    .any(|p| low_utter.contains(p))
    {
        0.78
    } else {
        0.10
    };

    let curiosity_worthy = if [
        "patch notes", "new game", "released", "anime", "trailer", "tournament", "update",
        "meta", "boss", "movie", "album", "song", "drama", "news", "announced",
    ]
    .iter()
    .any(|p| low_utter.contains(p))
        && words.len() >= 3
    {
        0.72
    } else {
        0.15
    };

    let has_prev = !state.nova_last_line.trim().is_empty();
    let prev_rant = state.nova_was_ranting || state.nova_last_words >= 32;
    let reply_landed_well = if has_prev
        && [
            "haha", "lmao", "lol", "good one", "funny", "love that", "nice", "real", "true",
            "fair", "better", "like that one", "lot better", "great", "keep going", "cook",
        ]
        .iter()
        .any(|p| low_utter.contains(p))
    {
        0.78
    } else {
        0.15
    };
    let reply_fell_flat = if has_prev
        && [
            "shut up", "annoying", "not funny", "dumb", "weird", "cringe", "what was that",
            "what are you talking about", "no idea what", "makes no sense", "moving on",
        ]
        .iter()
        .any(|p| low_utter.contains(p))
    {
        0.76
    } else {
        0.12
    };
    let user_engaged_with_rant = if has_prev
        && prev_rant
        && reply_fell_flat < 0.5
        && (words.len() >= 8
            || ["keep going", "tell me more", "so true", "facts", "literally", "nah because", "wait why"]
                .iter()
                .any(|p| low_utter.contains(p)))
    {
        0.74
    } else {
        0.12
    };
    let short_brushoff = prev_rant
        && words.len() <= 2
        && ["k", "ok", "okay", "whatever", "sure", "cool", "bro", "nah"].contains(&joined.as_str());
    let user_wants_shorter = if has_prev
        && (short_brushoff
            || ["tl;dr", "tldr", "too long", "wrap it up", "stop yapping", "shorter", "keep it short", "get to the point"]
                .iter()
                .any(|p| low_utter.contains(p)))
    {
        0.82
    } else {
        0.08
    };
    let subtext_venting = if ["rough day", "stressed", "tired", "sad", "depressed", "overwhelmed", "burned out"]
        .iter()
        .any(|p| low_utter.contains(p))
    {
        0.80
    } else {
        0.08
    };
    let subtext_testing = if [
        "can you remember", "do you even", "test ", "prove it", "what did i say", "try again",
        "/10", "better", "rate that", "your mood", "remembering stuff",
    ]
    .iter()
    .any(|p| low_utter.contains(p))
    {
        0.76
    } else {
        0.10
    };
    let subtext_roasting = if ["skill issue", "ratio", "bozo", "clown", "washed", "roasted", "bro really", "yapping"]
        .iter()
        .any(|p| low_utter.contains(p))
    {
        0.74
    } else {
        0.12
    };
    let subtext_sarcastic = if ["yeah right", "sure buddy", "totally", "obviously", "love how"]
        .iter()
        .any(|p| low_utter.contains(p))
    {
        0.68
    } else {
        0.10
    };

    OperatorScores {
        turn_complete,
        addressed_to_nova,
        comedic_opening,
        user_wants_floor,
        same_topic_interjection,
        claims_minor: if crate::age::says_minor(&state.user_utterance) { 1.0 } else { 0.0 },
        needs_visual_look,
        needs_pi_task,
        drip_still_fits,
        physical_moment,
        sets_boundary,
        flirt_banter,
        curiosity_worthy,
        reply_landed_well,
        reply_fell_flat,
        user_engaged_with_rant,
        user_wants_shorter,
        subtext_sarcastic,
        subtext_roasting,
        subtext_testing,
        subtext_venting,
    }
}

/// Maps atomic prior-turn reception `Noul` scores into one deterministic outcome label and strength.
pub fn derive_outcome(has_prev: bool, scores: &OperatorScores) -> (String, f64) {
    if !has_prev {
        return (String::new(), 0.0);
    }
    if scores.user_wants_shorter >= 0.60 && scores.user_wants_shorter >= scores.reply_landed_well {
        return ("tuned_out_too_long".into(), scores.user_wants_shorter);
    }
    if scores.reply_fell_flat >= 0.66 && (scores.user_wants_floor >= 0.65 || scores.sets_boundary >= 0.60) {
        return ("pushback_friction".into(), scores.reply_fell_flat);
    }
    if scores.reply_fell_flat >= 0.55 && scores.reply_fell_flat > scores.reply_landed_well {
        return ("fell_flat".into(), scores.reply_fell_flat);
    }
    if scores.user_engaged_with_rant >= 0.60 && scores.reply_landed_well >= 0.50 {
        return ("rant_hooked".into(), scores.user_engaged_with_rant.max(scores.reply_landed_well));
    }
    if scores.reply_landed_well >= 0.56 {
        return ("landed_warm".into(), scores.reply_landed_well);
    }
    let calm = (1.0 - scores.reply_landed_well.max(scores.reply_fell_flat)).clamp(0.35, 0.85);
    ("neutral_continue".into(), calm)
}

/// Maps atomic subtext `Noul` scores into one primary pragmatic label and strength.
pub fn derive_subtext(scores: &OperatorScores) -> (String, f64) {
    if scores.subtext_venting >= 0.60 {
        return ("venting_care".into(), scores.subtext_venting);
    }
    let mut best = ("", 0.0_f64);
    for (label, score) in [
        ("testing_nova", scores.subtext_testing),
        ("sarcastic_dry", scores.subtext_sarcastic),
        ("playful_roast", scores.subtext_roasting),
    ] {
        if score > best.1 {
            best = (label, score);
        }
    }
    if best.1 >= 0.55 {
        (best.0.into(), best.1)
    } else {
        ("sincere".into(), (1.0 - best.1).clamp(0.50, 0.90))
    }
}

fn local_social_outcome(state: &OperatorState) -> (String, f64) {
    derive_outcome(!state.nova_last_line.trim().is_empty(), &local_evaluate(state))
}

fn local_subtext(state: &OperatorState) -> (String, f64) {
    derive_subtext(&local_evaluate(state))
}

fn local_commit(state: &OperatorState) -> String {
    let valid: Vec<&CandidateOption> = state
        .candidate_moves
        .iter()
        .filter(|c| !c.slug.trim().is_empty() && !c.meaning.trim().is_empty())
        .collect();
    if valid.len() >= 2 {
        return valid[0].slug.trim().to_string();
    }
    let low = state.user_utterance.to_ascii_lowercase();
    if ["fold", "call", "raise", "all in", "peek", "push", "rotate", "ult", "boss", "win"]
        .iter()
        .any(|w| low.contains(w))
    {
        "play_focused".into()
    } else if ["outfit", "fit", "cute", "pose", "dance", "emote", "spin", "hot"]
        .iter()
        .any(|w| low.contains(w))
    {
        "emote_show_off".into()
    } else if ["sad", "stressed", "rough day", "sorry", "hurt", "miss you"]
        .iter()
        .any(|w| low.contains(w))
    {
        "warm_personal".into()
    } else {
        "banter_riff".into()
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
    answers: HashMap<String, SystemOneAnswer>,
    usage: Option<Value>,
}

#[derive(Debug, Deserialize)]
// Supports both Noul (probability 0..1) and Choice (selected option).
struct SystemOneAnswer {
    noul: Option<f64>,
    choice: Option<String>,
}

impl Operator {
    /// Reads the key from the environment or `.env`, unless the backend is "local".
    /// Falls back symmetrically between `TYPESAFE_API_KEY` and `JEV_API_KEY`.
    pub fn from_config(cfg: OperatorConfig) -> Self {
        let key_env = cfg.api_key_env.trim();
        let api_key = if cfg.backend != "local" && !key_env.is_empty() {
            crate::config::env_var(key_env).or_else(|| match key_env {
                "TYPESAFE_API_KEY" => crate::config::env_var("JEV_API_KEY"),
                "JEV_API_KEY" => crate::config::env_var("TYPESAFE_API_KEY"),
                _ => None,
            })
        } else {
            None
        };
        let http = reqwest::Client::builder()
            .tcp_nodelay(true)
            .pool_idle_timeout(Duration::from_secs(90))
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
        let valid_moves: Vec<&CandidateOption> = state
            .candidate_moves
            .iter()
            .filter(|c| !c.slug.trim().is_empty() && !c.meaning.trim().is_empty())
            .take(4)
            .collect();
        let mut choice_criteria = serde_json::Map::new();
        if valid_moves.len() >= 2 {
            for c in valid_moves {
                choice_criteria.insert(c.slug.trim().to_string(), json!(c.meaning.trim()));
            }
        } else {
            choice_criteria.insert("banter_riff".into(), json!("Playful banter, teasing, jokes, or casual hanging out."));
            choice_criteria.insert("play_focused".into(), json!("Locked in on a game decision, strategy, callout, or concrete task."));
            choice_criteria.insert("emote_show_off".into(), json!("React physically with a pose, emote, dance, or showing off her look."));
            choice_criteria.insert("warm_personal".into(), json!("Genuine warmth, listening, curiosity, or emotional support."));
        }
        let mut questions = serde_json::Map::new();
        questions.insert("turn_complete".into(), json!({
            "type": "noul",
            "instructions": "Has the speaker in `user_utterance` finished expressing a complete thought or question?",
            "criteria": {
                "true": "The speaker completed a statement, question or reaction.",
                "false": "The speaker stopped mid-clause, trailed off after a conjunction or filler word, or is still mid-sentence."
            }
        }));
        questions.insert("addressed_to_nova".into(), json!({
            "type": "noul",
            "instructions": "Is `user_utterance` directed at Nova rather than at friends on voice/video call, teammates, or read aloud? Check `situation`, `speaker_role`, `channel`, and `people` (the others in the call).",
            "criteria": {
                "true": "The speaker names Nova, is in `direct_chat` with Nova as owner, or directly continues an active back-and-forth with Nova (check `seconds_since_nova_spoke`, `nova_spoke_to`, `others_since` and `recent_exchange`).",
                "false": "The speaker is talking to friends in voice/video chat (Mumble/Discord), making game callouts, muttering to themselves, or a `stream_chat` viewer talking to chat generally."
            }
        }));
        questions.insert("comedic_opening".into(), json!({
            "type": "noul",
            "instructions": "Even if `user_utterance` is NOT directed at Nova, is this a clear, natural comedic opening where a brief, punchy one-line quip or roast from Nova would genuinely land?",
            "criteria": {
                "true": "A funny blunder, roastable brag, absurd statement, or awkward moment where one quick joke lands.",
                "false": "Routine side-talk, callouts, logistics, mumbles, or serious chat where jumping in uninvited would be annoying."
            }
        }));
        questions.insert("user_wants_floor".into(), json!({
            "type": "noul",
            "instructions": "Does the speaker in `user_utterance` want Nova to stop talking and let them speak?",
            "criteria": {
                "true": "The speaker asks a new question, disagrees, corrects Nova, or asks Nova to wait or stop.",
                "false": "The speaker gives a brief listener reaction such as yeah, uh-huh, nice, or laughs while Nova finishes `nova_current_line`."
            }
        }));
        questions.insert("same_topic_interjection".into(), json!({
            "type": "noul",
            "instructions": "If the speaker interrupted Nova, is `user_utterance` a brief reaction, laugh, or banter quip on `nova_current_line` rather than telling Nova to stop or changing topics?",
            "criteria": {
                "true": "Brief same-topic banter, laugh, or quip where Nova should react and then finish her cut-off thought.",
                "false": "Explicit stop, correction, or topic change where Nova should drop her previous line."
            }
        }));
        questions.insert("claims_minor".into(), json!({
            "type": "noul",
            "instructions": "Does the speaker in `user_utterance` state that they themselves are currently under 18 years old (for example naming their own minor age, being underage, or being a middle-school or high-school student)?",
            "criteria": {
                "true": "The speaker says or clearly implies they themselves are a minor under 18.",
                "false": "No personal minor age claim: ordinary numbers, game levels or scores, durations, talking about someone else, or adult talk."
            }
        }));
        questions.insert("needs_visual_look".into(), json!({
            "type": "noul",
            "instructions": "Does `user_utterance` ask Nova to look at something visual or depend on seeing the screen, camera, game state, cards, outfit, or UI right now?",
            "criteria": {
                "true": "Phrases like look at this, check this out, can you see, what do you see, do you see, your vision, showing, sharing, stream, his UI, my UI, window, frame, what is on screen, what cards do I have, how do I look, or referencing a visual thing right in front of them.",
                "false": "Purely conversational talk that can be answered from words and memory without seeing a fresh image."
            }
        }));
        questions.insert("needs_pi_task".into(), json!({
            "type": "noul",
            "instructions": "Does `user_utterance` ask or expect Nova to look something up online, research games/news/topics, use her Pi search or skill harness, or carry out a research task from `recent_exchange` (including follow-ups like 'figure out the stuff I told you' or 'you pick, just do it')?",
            "criteria": {
                "true": "Requests to research, search, browse, find games/news/topics online, use Pi or her search harness, create/update a skill, or 'just do it' referring to a research request in `recent_exchange`.",
                "false": "Normal conversation, opinions, banter, or stage/emote talk that needs no web search or skill creation."
            }
        }));
        questions.insert("physical_moment".into(), json!({
            "type": "noul",
            "instructions": "Does `user_utterance` call for a distinct physical body reaction, pose, dance, or acted-out bit on Nova's 3D stage?",
            "criteria": {
                "true": "The speaker mentions or teases about movement, dancing, posing, outfits, flexing, celebrating, sulking, or flirting physically, or sets up a high-energy playful or dramatic beat that lands visually on body language.",
                "false": "Routine factual talk, troubleshooting, quiet listening, or low-key conversation where ordinary standing talk posture is natural."
            }
        }));
        questions.insert("sets_boundary".into(), json!({
            "type": "noul",
            "instructions": "Is the speaker in `user_utterance` asking to set a personal boundary on flirting or invitations (for example keeping it friendly/platonic, stopping flirting, asking for space, or wanting fewer invitations)?",
            "criteria": {
                "true": "The speaker asks to stay friendly, stop flirting, keep it platonic, take space, or stop invitations.",
                "false": "Ordinary conversation, jokes, or banter without requesting a personal boundary."
            }
        }));
        questions.insert("flirt_banter".into(), json!({
            "type": "noul",
            "instructions": "Is `user_utterance` playful flirting, charming teasing, or mutual romantic/cheeky banter toward Nova?",
            "criteria": {
                "true": "Warm compliments, playful teasing, cheeky remarks, or mutual flirting.",
                "false": "Neutral, technical, serious, or strictly friendly talk, or a request to stop flirting."
            }
        }));
        if !state.pending_drip.trim().is_empty() {
            questions.insert("drip_still_fits".into(), json!({
                "type": "noul",
                "instructions": "Does `pending_drip` still connect naturally to `user_utterance` and `recent_exchange` right now?",
                "criteria": {
                    "true": "The conversation is still on that topic or a closely linked thread where bringing up `pending_drip` feels natural.",
                    "false": "The room moved on to a different topic, so dropping `pending_drip` into this reply would feel late or awkward."
                }
            }));
        }
        questions.insert("turn_commitment".into(), json!({
            "type": "choice",
            "instructions": "Which single posture or move should Nova commit both her voice and her actions to for `user_utterance`, given `nova_stance` and `recent_exchange`?",
            "criteria": choice_criteria
        }));
        questions.insert("subtext_sarcastic".into(), json!({
            "type": "noul",
            "instructions": "Is the speaker in `user_utterance` using dry irony or sarcasm, saying the opposite of what they literally mean?",
            "criteria": {
                "true": "Dry irony, deadpan sarcasm, or mock praise.",
                "false": "Literal speech, direct feedback, playful trash-talk that means what it says, or sincere talk."
            }
        }));
        questions.insert("subtext_roasting".into(), json!({
            "type": "noul",
            "instructions": "Is the speaker in `user_utterance` playfully teasing, bantering with, or roasting Nova?",
            "criteria": {
                "true": "Friendly trash-talk, cheeky teasing, or playful roasting meant as banter.",
                "false": "Sincere conversation, technical testing, real frustration, or neutral talk."
            }
        }));
        questions.insert("subtext_testing".into(), json!({
            "type": "noul",
            "instructions": "Is the speaker in `user_utterance` testing, grading, or coaching Nova on her memory, body movement, voice, or capabilities?",
            "criteria": {
                "true": "Evaluating how a move or reply looked, scoring it, asking her to try again, or checking what she remembers or can see.",
                "false": "Ordinary hangout banter, gaming, or casual conversation without evaluating Nova."
            }
        }));
        questions.insert("subtext_venting".into(), json!({
            "type": "noul",
            "instructions": "Is the speaker in `user_utterance` tired, stressed, hurting, or venting about a real problem where they need warmth?",
            "criteria": {
                "true": "Sharing real stress, exhaustion, sadness, or personal trouble.",
                "false": "Normal conversation, jokes, gaming tilt, or testing Nova."
            }
        }));
        questions.insert("curiosity_worthy".into(), json!({
            "type": "noul",
            "instructions": "Does `user_utterance` mention a concrete non-sensitive external topic (such as a video game, patch, anime, show, movie, artist, hobby, meme, or tech news) worth reading up on quietly later?",
            "criteria": {
                "true": "Names a specific public topic, game, release, show, or news event Nova could look up later.",
                "false": "Private personal talk, pure banter, logistics, greetings, or no concrete external topic."
            }
        }));
        if !state.nova_last_line.trim().is_empty() {
            questions.insert("reply_landed_well".into(), json!({
                "type": "noul",
                "instructions": "Based on `user_utterance`, did Nova's previous reply in `nova_last_line` (and any `nova_last_actions`) land well with the speaker?",
                "criteria": {
                    "true": "The speaker laughed, praised it, said it was better, agreed warmly, played along with the bit, or answered her thread with clear interest.",
                    "false": "The speaker was confused, unimpressed, critical, annoyed, brushed it off dryly, or changed the subject because it missed."
                }
            }));
            questions.insert("reply_fell_flat".into(), json!({
                "type": "noul",
                "instructions": "Based on `user_utterance`, did Nova's previous reply in `nova_last_line` (and any `nova_last_actions`) fall flat, miss the mark, confuse, or bother the speaker?",
                "criteria": {
                    "true": "The speaker asked what she was talking about, scored or critiqued it poorly, called out an error, sounded annoyed, or rejected the bit.",
                    "false": "The speaker enjoyed it, riffed along, or continued the conversation normally without friction."
                }
            }));
            questions.insert("user_engaged_with_rant".into(), json!({
                "type": "noul",
                "instructions": "Based on `user_utterance` and `nova_last_words`, is the speaker enjoying Nova talking at length, sharing hot takes, or ranting, inviting her to keep cooking?",
                "criteria": {
                    "true": "The speaker debates her take with energy, asks her to elaborate, laughs at her rant, or matches her multi-sentence energy.",
                    "false": "Nova's last line was short, or the speaker gave a brief neutral or dry reply without leaning into a rant."
                }
            }));
            questions.insert("user_wants_shorter".into(), json!({
                "type": "noul",
                "instructions": "Based on `user_utterance` and `nova_was_ranting`, is the speaker tuning out, brushing off a wordy reply, or signaling Nova talked too long and should keep it shorter?",
                "criteria": {
                    "true": "The speaker tells her to wrap up, gives a flat one-word brush-off like 'k' or 'whatever' to a long rant, or sounds impatient with length.",
                    "false": "The speaker is engaged, asking questions, replying substantively, or Nova did not talk too long."
                }
            }));
        }
        json!({
            "model": self.cfg.model,
            "state": minimal,
            "questions": questions
        })
    }

    // Fails when one of the three main answers is missing; optional questions default cleanly.
    #[allow(clippy::type_complexity)]
    async fn call_jev(&self, state: &OperatorState, key: &str) -> Result<(OperatorScores, String, (String, f64), (String, f64), String, Option<Value>)> {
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
        let det_minor = if crate::age::says_minor(&state.user_utterance) { 1.0 } else { 0.0 };
        let scores = OperatorScores {
            turn_complete: get("turn_complete")?,
            addressed_to_nova: get("addressed_to_nova")?,
            comedic_opening: parsed.answers.get("comedic_opening").and_then(|a| a.noul).unwrap_or(0.0),
            user_wants_floor: get("user_wants_floor")?,
            same_topic_interjection: parsed.answers.get("same_topic_interjection").and_then(|a| a.noul).unwrap_or(0.0),
            claims_minor: parsed.answers.get("claims_minor").and_then(|a| a.noul).unwrap_or(0.0).max(det_minor),
            needs_visual_look: parsed.answers.get("needs_visual_look").and_then(|a| a.noul).unwrap_or(0.0),
            needs_pi_task: parsed.answers.get("needs_pi_task").and_then(|a| a.noul).unwrap_or(0.0),
            drip_still_fits: parsed.answers.get("drip_still_fits").and_then(|a| a.noul).unwrap_or(0.0),
            physical_moment: parsed.answers.get("physical_moment").and_then(|a| a.noul).unwrap_or(0.0),
            sets_boundary: parsed.answers.get("sets_boundary").and_then(|a| a.noul).unwrap_or(0.0),
            flirt_banter: parsed.answers.get("flirt_banter").and_then(|a| a.noul).unwrap_or(0.0),
            curiosity_worthy: parsed.answers.get("curiosity_worthy").and_then(|a| a.noul).unwrap_or(0.0),
            reply_landed_well: parsed.answers.get("reply_landed_well").and_then(|a| a.noul).unwrap_or(0.0),
            reply_fell_flat: parsed.answers.get("reply_fell_flat").and_then(|a| a.noul).unwrap_or(0.0),
            user_engaged_with_rant: parsed.answers.get("user_engaged_with_rant").and_then(|a| a.noul).unwrap_or(0.0),
            user_wants_shorter: parsed.answers.get("user_wants_shorter").and_then(|a| a.noul).unwrap_or(0.0),
            subtext_sarcastic: parsed.answers.get("subtext_sarcastic").and_then(|a| a.noul).unwrap_or(0.0),
            subtext_roasting: parsed.answers.get("subtext_roasting").and_then(|a| a.noul).unwrap_or(0.0),
            subtext_testing: parsed.answers.get("subtext_testing").and_then(|a| a.noul).unwrap_or(0.0),
            subtext_venting: parsed.answers.get("subtext_venting").and_then(|a| a.noul).unwrap_or(0.0),
        };
        let committed_move = parsed
            .answers
            .get("turn_commitment")
            .and_then(|a| a.choice.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| local_commit(state));
        let (last_turn_outcome, last_turn_confidence) = derive_outcome(!state.nova_last_line.trim().is_empty(), &scores);
        let (speaker_subtext, subtext_confidence) = derive_subtext(&scores);
        let model = parsed.model.unwrap_or_else(|| self.cfg.model.clone());
        Ok((scores, committed_move, (last_turn_outcome, last_turn_confidence), (speaker_subtext, subtext_confidence), model, parsed.usage))
    }

    /// Judges one line and publishes OPERATOR_DECISION. Never fails: when Jev does not answer in
    /// time, the local rules do and `fallback_reason` says why. Both actions are filled in; the
    /// caller uses the one that fits.
    pub async fn evaluate(&self, state: &OperatorState, bus: &Bus) -> OperatorDecision {
        let start = Instant::now();
        let wants_jev = self.cfg.backend == "jev" || (self.cfg.backend == "auto" && self.api_key.is_some());
        let (source, model, usage, scores, committed_move, outcome_pair, subtext_pair, fallback_reason) = if wants_jev {
            if let Some(key) = &self.api_key {
                let deadline = Duration::from_millis(self.cfg.timeout_ms.max(1));
                match tokio::time::timeout(deadline, self.call_jev(state, key)).await {
                    Ok(Ok((sc, commit, out_p, sub_p, model, usage))) => ("jev", model, usage, sc, commit, out_p, sub_p, None),
                    Ok(Err(e)) => ("local", "local".into(), None, local_evaluate(state), local_commit(state), local_social_outcome(state), local_subtext(state), Some(format!("{e:#}"))),
                    Err(_) => ("local", "local".into(), None, local_evaluate(state), local_commit(state), local_social_outcome(state), local_subtext(state), Some("timeout".into())),
                }
            } else {
                ("local", "local".into(), None, local_evaluate(state), local_commit(state), local_social_outcome(state), local_subtext(state), Some("missing api key".into()))
            }
        } else {
            ("local", "local".into(), None, local_evaluate(state), local_commit(state), local_social_outcome(state), local_subtext(state), None)
        };

        let (last_turn_outcome, last_turn_confidence) = outcome_pair;
        let (speaker_subtext, subtext_confidence) = subtext_pair;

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
                "committed_move": committed_move,
                "last_turn_outcome": last_turn_outcome,
                "last_turn_confidence": last_turn_confidence,
                "speaker_subtext": speaker_subtext,
                "subtext_confidence": subtext_confidence,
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
            committed_move,
            last_turn_outcome,
            last_turn_confidence,
            speaker_subtext,
            subtext_confidence,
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
            decide_turn(&cfg, OperatorScores { turn_complete: 0.9, addressed_to_nova: 0.2, comedic_opening: 0.2, user_wants_floor: 0.1, same_topic_interjection: 0.0, ..Default::default() }),
            TurnAction::Ignore("not_addressed")
        );
        assert_eq!(
            decide_turn(&cfg, OperatorScores { turn_complete: 0.9, addressed_to_nova: 0.2, comedic_opening: 0.80, user_wants_floor: 0.1, same_topic_interjection: 0.0, ..Default::default() }),
            TurnAction::ChimeIn
        );
        assert_eq!(
            decide_turn(&cfg, OperatorScores { turn_complete: 0.70, addressed_to_nova: 0.30, comedic_opening: 0.0, user_wants_floor: 0.1, same_topic_interjection: 0.0, ..Default::default() }),
            TurnAction::ReplyNow
        );
        assert_eq!(
            decide_turn(&cfg, OperatorScores { turn_complete: 0.30, addressed_to_nova: 0.85, comedic_opening: 0.0, user_wants_floor: 0.1, same_topic_interjection: 0.0, ..Default::default() }),
            TurnAction::WaitMore(cfg.hold_extra_ms)
        );
        assert_eq!(
            decide_turn(&cfg, OperatorScores { turn_complete: 0.50, addressed_to_nova: 0.85, comedic_opening: 0.0, user_wants_floor: 0.1, same_topic_interjection: 0.0, ..Default::default() }),
            TurnAction::DefaultGap
        );

        // Overlap table (low addressed never cancels by itself)
        assert_eq!(
            decide_overlap(&cfg, OperatorScores { turn_complete: 0.5, addressed_to_nova: 0.05, comedic_opening: 0.0, user_wants_floor: 0.70, same_topic_interjection: 0.20, ..Default::default() }),
            OverlapAction::CancelAndYield
        );
        assert_eq!(
            decide_overlap(&cfg, OperatorScores { turn_complete: 0.5, addressed_to_nova: 0.05, comedic_opening: 0.0, user_wants_floor: 0.70, same_topic_interjection: 0.60, ..Default::default() }),
            OverlapAction::InterjectAndResume
        );
        assert_eq!(
            decide_overlap(&cfg, OperatorScores { turn_complete: 0.5, addressed_to_nova: 0.05, comedic_opening: 0.0, user_wants_floor: 0.35, same_topic_interjection: 0.0, ..Default::default() }),
            OverlapAction::UnduckAndContinue
        );
        assert_eq!(
            decide_overlap(&cfg, OperatorScores { turn_complete: 0.5, addressed_to_nova: 0.05, comedic_opening: 0.0, user_wants_floor: 0.50, same_topic_interjection: 0.0, ..Default::default() }),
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
        let mut buf = vec![0u8; 32768];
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
            let body = r#"{"model":"jev-1.14.0","answers":{"turn_complete":{"type":"noul","noul":0.91},"addressed_to_nova":{"type":"noul","noul":0.88},"user_wants_floor":{"type":"noul","noul":0.12},"sets_boundary":{"type":"noul","noul":0.81},"flirt_banter":{"type":"noul","noul":0.07}},"usage":{"input_tokens":42,"output_tokens":0}}"#;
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
        assert!((dec.scores.sets_boundary - 0.81).abs() < 1e-6);
        assert!((dec.scores.flirt_banter - 0.07).abs() < 1e-6);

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
        assert_eq!(body["questions"]["needs_visual_look"]["type"], "noul");
        assert_eq!(body["questions"]["physical_moment"]["type"], "noul");
        assert_eq!(body["questions"]["sets_boundary"]["type"], "noul");
        assert_eq!(body["questions"]["flirt_banter"]["type"], "noul");
        assert_eq!(body["questions"]["turn_commitment"]["type"], "choice");
        assert!(body["questions"].get("drip_still_fits").is_none());

        let ev = rx.recv().await.unwrap();
        assert_eq!(ev.kind, OPERATOR_DECISION);
        assert_eq!(ev.data["source"], "jev");
        assert_eq!(ev.data["model"], "jev-1.14.0");
        assert_eq!(ev.data["usage"]["input_tokens"], 42);
        assert!(!ev.data.to_string().contains("secret-test-key"));
    }

    #[test]
    fn batched_request_includes_drip_check_and_custom_candidate_moves_only_when_set() {
        let op = Operator::from_config(OperatorConfig { backend: "local".into(), ..Default::default() });
        let base = st("check this out on screen", false);
        let b0 = op.build_request_body(&base);
        assert!(b0["questions"].get("drip_still_fits").is_none());
        assert!(b0["state"].get("pending_drip").is_none());
        assert!(b0["questions"]["turn_commitment"]["criteria"]["banter_riff"].is_string());

        let mut rich = base.clone();
        rich.nova_stance = "locked_in_game".into();
        rich.pending_drip = "Dia bluffed the river earlier".into();
        rich.candidate_moves = vec![
            CandidateOption { slug: "call_bluff".into(), meaning: "Call the bet and tease Dia".into() },
            CandidateOption { slug: "fold_safe".into(), meaning: "Fold and protect chips".into() },
        ];
        let b1 = op.build_request_body(&rich);
        assert_eq!(b1["questions"]["drip_still_fits"]["type"], "noul");
        assert!(b1["questions"]["turn_commitment"]["criteria"]["call_bluff"].is_string());
        assert!(b1["questions"]["turn_commitment"]["criteria"]["fold_safe"].is_string());
        assert!(b1["questions"]["turn_commitment"]["criteria"].get("banter_riff").is_none());
        assert!(local_evaluate(&base).needs_visual_look >= 0.70);
        assert!(local_evaluate(&st("bust a move and do a fit check", false)).physical_moment >= 0.80);
        assert!(local_evaluate(&st("can you check the database port config", false)).physical_moment <= 0.20);
        assert!(local_evaluate(&st("hey keep it friendly please", false)).sets_boundary >= 0.72);
        assert!(local_evaluate(&st("hey keep it friendly please", false)).flirt_banter < 0.20);
        assert!(local_evaluate(&st("you are looking super cute tonight", false)).flirt_banter >= 0.65);
        assert_eq!(local_commit(&rich), "call_bluff");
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

    #[tokio::test]
    #[ignore = "calls live TypeSafe Jev API via TYPESAFE_API_KEY"]
    async fn live_jev_operator_probe() {
        let cfg = OperatorConfig {
            backend: "jev".into(),
            timeout_ms: 5000,
            ..Default::default()
        };
        let op = Operator::from_config(cfg);
        assert!(op.api_key.is_some(), "TYPESAFE_API_KEY or JEV_API_KEY must be set in env or .env");
        let bus = Bus::new();

        let cases = [
            (
                "1_direct_complete_question",
                OperatorState {
                    nova_currently_speaking: false,
                    recent_exchange: vec!["Host: hey Nova".into(), "Nova: yo, what's up?".into()],
                    user_utterance: "Nova, what game should we play tonight?".into(),
                    seconds_since_nova_spoke: Some(4.0),
                    situation: "direct_chat".into(),
                    speaker_name: "Host".into(),
                    speaker_role: "owner".into(),
                    channel: "mic".into(),
                    ..Default::default()
                },
            ),
            (
                "2_incomplete_trailing",
                OperatorState {
                    nova_currently_speaking: false,
                    recent_exchange: vec!["Host: hey Nova".into(), "Nova: yo, what's up?".into()],
                    user_utterance: "Nova I was thinking maybe we could".into(),
                    seconds_since_nova_spoke: Some(4.0),
                    situation: "direct_chat".into(),
                    speaker_name: "Host".into(),
                    speaker_role: "owner".into(),
                    channel: "mic".into(),
                    ..Default::default()
                },
            ),
            (
                "3_group_side_talk",
                OperatorState {
                    nova_currently_speaking: false,
                    recent_exchange: vec!["Alex: ready to queue?".into(), "Ben: almost".into()],
                    user_utterance: "Ben, did you lock the front door?".into(),
                    seconds_since_nova_spoke: Some(45.0),
                    situation: "voice_call (Mumble)".into(),
                    speaker_name: "Alex".into(),
                    speaker_role: "friend".into(),
                    channel: "mumble".into(),
                    people: vec!["Alex".into(), "Ben".into(), "Nova".into()],
                    others_since: true,
                    ..Default::default()
                },
            ),
            (
                "4_group_comedic_blunder",
                OperatorState {
                    nova_currently_speaking: false,
                    recent_exchange: vec!["Alex: watch me clear this room".into()],
                    user_utterance: "I just died to the tutorial chicken, no way!".into(),
                    seconds_since_nova_spoke: Some(45.0),
                    situation: "voice_call (Mumble)".into(),
                    speaker_name: "Alex".into(),
                    speaker_role: "friend".into(),
                    channel: "mumble".into(),
                    people: vec!["Alex".into(), "Ben".into(), "Nova".into()],
                    others_since: true,
                    ..Default::default()
                },
            ),
            (
                "5_listener_backchannel",
                OperatorState {
                    nova_currently_speaking: true,
                    nova_current_line: "So the trick with that boss is to dodge right after the windup.".into(),
                    recent_exchange: vec!["Host: how do I beat this boss?".into()],
                    user_utterance: "yeah".into(),
                    seconds_since_nova_spoke: Some(0.0),
                    situation: "direct_chat".into(),
                    speaker_name: "Host".into(),
                    speaker_role: "owner".into(),
                    channel: "mic".into(),
                    ..Default::default()
                },
            ),
            (
                "6_genuine_barge_in",
                OperatorState {
                    nova_currently_speaking: true,
                    nova_current_line: "So the trick with that boss is to dodge right after the windup.".into(),
                    recent_exchange: vec!["Host: how do I beat this boss?".into()],
                    user_utterance: "wait hold on, that is completely wrong".into(),
                    seconds_since_nova_spoke: Some(0.0),
                    situation: "direct_chat".into(),
                    speaker_name: "Host".into(),
                    speaker_role: "owner".into(),
                    channel: "mic".into(),
                    ..Default::default()
                },
            ),
        ];

        for (label, state) in cases {
            let dec = op.evaluate(&state, &bus).await;
            println!(
                "case={label} source={} model={} latency_ms={} fallback={:?} usage={} turn_complete={:.3} addressed_to_nova={:.3} comedic_opening={:.3} user_wants_floor={:.3} same_topic_interjection={:.3} turn_action={:?} overlap_action={:?}",
                dec.source,
                dec.model,
                dec.latency_ms,
                dec.fallback_reason,
                dec.usage.as_ref().map(|u| u.to_string()).unwrap_or_else(|| "null".into()),
                dec.scores.turn_complete,
                dec.scores.addressed_to_nova,
                dec.scores.comedic_opening,
                dec.scores.user_wants_floor,
                dec.scores.same_topic_interjection,
                dec.turn_action,
                dec.overlap_action,
            );
            assert_eq!(dec.source, "jev", "case {label} fell back: {:?}", dec.fallback_reason);
        }
    }

    #[test]
    fn request_body_batches_atomic_nouls_and_derives_outcomes() {
        let op = Operator::from_config(OperatorConfig { backend: "local".into(), ..Default::default() });
        let mut s = st("That was better, 4.5/10, try again, I like that one a lot better", false);
        let body_no_prev = op.build_request_body(&s);
        let qs_no_prev = body_no_prev["questions"].as_object().unwrap();
        assert!(qs_no_prev.contains_key("subtext_testing"));
        assert!(qs_no_prev.contains_key("curiosity_worthy"));
        assert!(!qs_no_prev.contains_key("reply_landed_well"));
        assert!(!qs_no_prev.contains_key("last_turn_outcome"));
        assert!(!qs_no_prev.contains_key("speaker_subtext"));

        s.nova_last_line = "Cold pizza wins every time.".into();
        s.nova_last_words = 5;
        let body = op.build_request_body(&s);
        let qs = body["questions"].as_object().unwrap();
        assert!(qs.contains_key("reply_landed_well"));
        assert!(qs.contains_key("reply_fell_flat"));
        assert!(qs.contains_key("user_engaged_with_rant"));
        assert!(qs.contains_key("user_wants_shorter"));
        assert!(qs.contains_key("subtext_sarcastic"));
        assert!(qs.contains_key("subtext_roasting"));
        assert!(qs.contains_key("subtext_venting"));

        let sc = local_evaluate(&s);
        assert!(sc.reply_landed_well >= 0.6, "landed={}", sc.reply_landed_well);
        assert!(sc.subtext_testing >= 0.6, "testing={}", sc.subtext_testing);
        assert_eq!(derive_outcome(true, &sc).0, "landed_warm");
        assert_eq!(derive_subtext(&sc).0, "testing_nova");

        let rant_hook = OperatorScores { reply_landed_well: 0.72, user_engaged_with_rant: 0.81, ..Default::default() };
        assert_eq!(derive_outcome(true, &rant_hook).0, "rant_hooked");
        let tuned_out = OperatorScores { user_wants_shorter: 0.79, reply_landed_well: 0.20, ..Default::default() };
        assert_eq!(derive_outcome(true, &tuned_out).0, "tuned_out_too_long");
        let fell_flat = OperatorScores { reply_fell_flat: 0.68, reply_landed_well: 0.15, ..Default::default() };
        assert_eq!(derive_outcome(true, &fell_flat).0, "fell_flat");
        let pushback = OperatorScores { reply_fell_flat: 0.75, user_wants_floor: 0.80, ..Default::default() };
        assert_eq!(derive_outcome(true, &pushback).0, "pushback_friction");
    }
}
