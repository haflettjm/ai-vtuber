//! Tries one turn on the speaker model, with the skills of today or with an edit. Only text
//! comes back: no voice, no events, nothing remembered, no tools, and body cues are not acted out.

use super::golden::{self, CASUAL_WORDS};
use super::skillset::SkillSet;
use crate::embed::Embed;
use crate::harness::CancelToken;
use crate::llm::{ChatReply, Llm, Msg};
use crate::persona::MoodConfig;
use anyhow::{bail, Result};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What a run has used so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spent {
    /// Started calls, also those that failed.
    pub calls: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// Model time added up; less than this passes when calls overlap.
    pub model_s: f64,
}

impl Spent {
    /// Prompt and completion together.
    pub fn tokens(&self) -> u64 { self.prompt_tokens + self.completion_tokens }

    /// What was used after `start`, an earlier copy.
    pub fn since(&self, start: &Self) -> Self {
        Self {
            calls: self.calls - start.calls,
            prompt_tokens: self.prompt_tokens - start.prompt_tokens,
            completion_tokens: self.completion_tokens - start.completion_tokens,
            model_s: self.model_s - start.model_s,
        }
    }
}

/// Every model call of a run goes through here: it counts, stops at once when the run is
/// cancelled, and never makes more than `max_calls`.
pub struct Metered {
    llm: Arc<dyn Llm>,
    spent: Arc<Mutex<Spent>>,
    cancel: CancelToken,
    max_calls: u64,
    /// 0: no limit.
    max_tokens: u64,
}

impl Metered {
    /// `spent` is shared, so the caller can read it while the run goes on.
    pub fn new(llm: Arc<dyn Llm>, spent: Arc<Mutex<Spent>>, cancel: CancelToken, max_calls: u64) -> Self {
        Self { llm: crate::usage::tagged(llm, "Learning"), spent, cancel, max_calls, max_tokens: 0 }
    }

    /// The same with a limit on prompt and completion tokens together. The call that goes over it
    /// still finishes.
    pub fn with_tokens(self, max_tokens: u64) -> Self { Self { max_tokens, ..self } }
}

impl Llm for Metered {
    /// A failed call is tried once more after 2 seconds, and both count.
    fn chat(&self, messages: Vec<Msg>, json: bool) -> BoxFuture<'_, Result<ChatReply>> {
        Box::pin(async move {
            for last_try in [false, true] {
                if self.cancel.is_cancelled() { bail!("cancelled"); }
                {
                    let mut s = self.spent.lock().unwrap();
                    if s.calls >= self.max_calls { bail!("this run used its {} model calls", self.max_calls); }
                    if self.max_tokens > 0 && s.tokens() >= self.max_tokens { bail!("this run used the tokens it may use today"); }
                    s.calls += 1;
                }
                let r = tokio::select! {
                    r = self.llm.chat(messages.clone(), json) => r,
                    _ = self.cancel.cancelled() => bail!("cancelled"),
                };
                match r {
                    Ok(r) => {
                        let mut s = self.spent.lock().unwrap();
                        s.prompt_tokens += r.prompt_tokens;
                        s.completion_tokens += r.completion_tokens;
                        s.model_s += r.secs;
                        return Ok(r);
                    }
                    Err(e) if last_try => return Err(e),
                    Err(_) => tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                        _ = self.cancel.cancelled() => bail!("cancelled"),
                    },
                }
            }
            unreachable!()
        })
    }
}

/// What she would say.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reply {
    /// As the model wrote it.
    pub raw: String,
    /// The words without cues and tags. Empty when `raw` is not a valid script.
    pub spoken: String,
    pub words: usize,
    pub skills: Vec<String>,
    /// A short reply is wanted here.
    pub casual: bool,
    /// What is wrong with its form, checked in code: script, face, gesture and move tags.
    pub faults: Vec<String>,
}

impl Reply {
    /// Reads and checks what the model wrote.
    pub fn read(raw: &str, casual: bool, skills: Vec<String>) -> Self {
        let (script, faults) = golden::read(raw);
        let spoken = script.map(|s| crate::brain::plain_text(&s)).unwrap_or_default();
        Self { raw: raw.trim().into(), words: spoken.split_whitespace().count(), spoken, skills, casual, faults }
    }

    /// 1 for 1 to 25 words, less the further it is from that. Other turns have no wanted length.
    pub fn brevity(&self) -> f64 {
        let (n, low, high) = (self.words as f64, *CASUAL_WORDS.start() as f64, *CASUAL_WORDS.end() as f64);
        if !self.casual { 1.0 } else if n < low { n / low } else if n > high { high / n } else { 1.0 }
    }
}

/// Small talk, as opposed to a request for a story or an explanation.
pub fn is_casual(said: &str) -> bool {
    let low = format!(" {} ", said.to_lowercase());
    let asks = ["story", "explain", " joke", "tell me about", "how do ", "how does", "how to ", "why ", "what is ", "what's the ", "in detail", "describe", "difference between", "help me", "walk me through"];
    said.split_whitespace().count() <= 25 && !asks.iter().any(|a| low.contains(a))
}

/// A prompt that is ready to be sent, and the skills in it.
#[derive(Clone, PartialEq)]
pub struct Prompt {
    pub messages: Vec<Msg>,
    pub skills: Vec<String>,
}

/// All it takes to answer a line as she would.
pub struct Rehearsal {
    /// The model she talks with.
    pub speaker: Arc<dyn Llm>,
    pub embedder: Arc<dyn Embed>,
    /// Her persona and the name of the owner, as in her real prompt.
    pub persona: String,
    pub owner: String,
    pub mood: MoodConfig,
    /// The most skills in one prompt, and the similarity they need, as in the config.
    pub max_skills: usize,
    pub cutoff: f32,
}

impl Rehearsal {
    /// The prompt she would get for this line, without any talk before it.
    pub fn prompt(&self, skills: &SkillSet, said: &str) -> Result<Prompt> {
        let picked = skills.pick(&self.embedder.embed(said)?, self.max_skills, self.cutoff);
        let messages = crate::brain::rehearse::messages(&self.persona, &picked, said, &self.owner, &self.mood);
        Ok(Prompt { messages, skills: picked.into_iter().map(|(n, _)| n).collect() })
    }

    /// Asks the model for one reply.
    pub async fn say(&self, p: &Prompt, casual: bool) -> Result<Reply> {
        let r = self.speaker.chat(p.messages.clone(), false).await?;
        Ok(Reply::read(&r.text, casual, p.skills.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::FakeEmbed;
    use crate::llm::FakeLlm;

    fn rehearsal(speaker: Arc<dyn Llm>) -> Rehearsal {
        Rehearsal { speaker, embedder: Arc::new(FakeEmbed), persona: "PERSONA".into(), owner: "Host".into(), mood: MoodConfig::default(), max_skills: 2, cutoff: 0.5 }
    }

    #[tokio::test]
    async fn the_same_turn_with_todays_and_with_the_proposed_skills() {
        let speaker = FakeLlm(|m: &[Msg], json: bool| {
            assert!(!json);
            let short = m.iter().any(|m| m.content.contains("Four words, tops."));
            format!("MOOD: teasing | 0 | 0 | smug\n{{gesture:shrug}} {}", if short { "Dodge left, you walnut." } else { "Well, you see, the thing about that boss is that he always goes left first and then he goes right, and after that he goes left again, and if you wait for the second swing you can hit him twice before he turns." })
        });
        let r = rehearsal(Arc::new(speaker));
        let dir = tempfile::tempdir().unwrap();
        let old = "---\nname: gaming\ndescription: x\nexamples: this boss is so hard\n---\nOpinions.";
        std::fs::write(dir.path().join("gaming.md"), old).unwrap();
        let now = SkillSet::load(dir.path(), &FakeEmbed).unwrap();
        let new = now.with("gaming.md", &old.replace("Opinions.", "Four words, tops."), &FakeEmbed).unwrap();
        let said = "this boss is so hard";
        let (a, b) = (r.prompt(&now, said).unwrap(), r.prompt(&new, said).unwrap());
        assert!(a != b && a.skills == ["gaming"]);
        assert!(r.prompt(&now, "nice weather").unwrap() == r.prompt(&new, "nice weather").unwrap(), "a turn the skill is not for stays the same");
        let (long, short) = (r.say(&a, true).await.unwrap(), r.say(&b, true).await.unwrap());
        assert_eq!((long.words, short.words, short.spoken.as_str()), (43, 4, "Dodge left, you walnut."));
        assert!(long.brevity() < 0.85 && short.brevity() == 1.0 && short.faults.is_empty());
        // Trying it out changes no file.
        assert_eq!(std::fs::read_to_string(dir.path().join("gaming.md")).unwrap(), old);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn it_is_her_real_prompt_and_the_safe_one_for_someone_under_18() {
        let r = rehearsal(Arc::new(FakeLlm(|_: &[Msg], _| String::new())));
        let now = SkillSet::load(std::path::Path::new("skills"), &FakeEmbed).unwrap();
        let p = r.prompt(&now, "hello").unwrap();
        assert!(p.messages[0].content.contains("PERSONA") && p.messages[0].content.contains("Output EXACTLY two lines"));
        assert!(p.messages[1].content.contains("## Skill: conversation") && !p.messages[2].content.contains("Safe mode"));
        let young = r.prompt(&now, "I'm 13, what are we playing").unwrap();
        assert!(!young.messages[0].content.contains("PERSONA") && young.messages[0].content.contains(crate::age::PERSONA));
        let mut safe = String::new();
        crate::age::make_safe(&mut safe);
        assert!(young.messages[1].content.ends_with(&safe) && young.messages[2].content.contains(crate::age::REMINDER), "the rule comes last");
    }

    #[test]
    fn form_and_length_are_judged_in_code() {
        let bad = Reply::read("MOOD: happy | 0 | 0 | x\n{gesture:moonwalk} [honks] hey", true, vec![]);
        assert_eq!(bad.faults.len(), 2, "{:?}", bad.faults);
        assert!(!Reply::read("", true, vec![]).faults.is_empty());
        assert_eq!(Reply::read("MOOD: happy | 0 | 0 | x\nOne.", false, vec![]).brevity(), 1.0);
        assert!(is_casual("lol that was dumb") && !is_casual("tell me a story about a duck"));
    }

    #[tokio::test]
    async fn a_run_can_be_stopped_in_the_middle_of_a_call_and_has_a_budget() {
        struct Never;
        impl Llm for Never {
            fn chat(&self, _: Vec<Msg>, _: bool) -> BoxFuture<'_, Result<ChatReply>> { Box::pin(std::future::pending()) }
        }
        let cancel = CancelToken::new();
        let m = Metered::new(Arc::new(Never), Default::default(), cancel.clone(), 9);
        let (r, _) = tokio::join!(m.chat(vec![], false), async { tokio::task::yield_now().await; cancel.cancel(); });
        assert!(r.unwrap_err().to_string().contains("cancelled"));
        let spent = Arc::new(Mutex::new(Spent::default()));
        let m = Metered::new(Arc::new(FakeLlm(|_: &[Msg], _| "x".into())), spent.clone(), CancelToken::new(), 1);
        assert!(m.chat(vec![], false).await.is_ok() && m.chat(vec![], false).await.is_err());
        assert_eq!(spent.lock().unwrap().calls, 1);
        spent.lock().unwrap().prompt_tokens = 100;
        let m = Metered::new(Arc::new(FakeLlm(|_: &[Msg], _| "x".into())), spent.clone(), CancelToken::new(), 9).with_tokens(100);
        assert!(m.chat(vec![], false).await.unwrap_err().to_string().contains("tokens"));
    }
}
