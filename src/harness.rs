//! Cognitive harness orchestration: priority stimulus queue with TTL,
//! cancellation token, episode summarizer, and audited computer action runner.

use crate::computer::{ComputerAction, ComputerBackend, KillSwitch, Policy, PolicyDecision};
use crate::embed::Embed;
use crate::events::{Bus, Event, COMPUTER_ACTION, EPISODE_SUMMARY};
use crate::llm::{extract_json, Llm, Msg};
use crate::memory::{one_line, Memory, DIARY_CHARS};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

// ---------- StimulusQueue ----------

/// Who goes first in the [`StimulusQueue`]. The lowest number wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum Priority {
    /// Must be handled before anything else.
    Critical = 0,
    /// From the owner.
    Owner = 1,
    /// The answer to something she asked for.
    ToolResult = 2,
    /// From anyone else.
    External = 3,
    /// Her own ideas, when nothing else waits.
    Idle = 4,
}

/// Something she could react to.
#[derive(Debug, Clone)]
pub struct Stimulus {
    pub id: u64,
    pub priority: Priority,
    /// Free text for logs, such as "mic".
    pub source: String,
    pub text: String,
    /// Whether it may lead to privileged actions.
    pub trusted: bool,
    pub created_at: Instant,
    /// How long it is worth a reaction. None: for ever.
    pub ttl: Option<Duration>,
}

impl Stimulus {
    /// True once the time to live is over.
    pub fn is_expired(&self) -> bool {
        self.ttl.is_some_and(|t| self.created_at.elapsed() >= t)
    }
}

// `seq` keeps equal priorities in the order they came.
struct QueuedStimulus {
    seq: u64,
    item: Stimulus,
}

impl PartialEq for QueuedStimulus {
    fn eq(&self, other: &Self) -> bool {
        self.seq == other.seq && self.item.priority == other.item.priority
    }
}

impl Eq for QueuedStimulus {}

impl PartialOrd for QueuedStimulus {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for QueuedStimulus {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // BinaryHeap is a max-heap; reverse priority and sequence for lowest-first + FIFO.
        (other.item.priority as u8)
            .cmp(&(self.item.priority as u8))
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

/// A queue by priority, first in first out within each. Old entries drop out by themselves. So far
/// only the demo in `src/bin/harness.rs` uses it.
#[derive(Default)]
pub struct StimulusQueue {
    heap: BinaryHeap<QueuedStimulus>,
    next_seq: u64,
}

impl StimulusQueue {
    /// Starts empty.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds an item behind the others of its priority.
    pub fn push(&mut self, item: Stimulus) {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.heap.push(QueuedStimulus { seq, item });
    }

    /// The next one that is still fresh. Expired ones on the way are thrown away.
    pub fn pop(&mut self) -> Option<Stimulus> {
        while let Some(q) = self.heap.pop() {
            if !q.item.is_expired() {
                return Some(q.item);
            }
        }
        None
    }

    /// Also counts expired entries that were not taken out yet.
    pub fn len(&self) -> usize {
        self.heap.len()
    }

    /// False while only expired entries are left, so `pop` can still return None.
    pub fn is_empty(&self) -> bool {
        self.heap.is_empty()
    }
}

// ---------- CancelToken ----------

/// Tells running work to stop. Clones share the same state.
#[derive(Clone, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl CancelToken {
    /// Starts uncancelled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Stops the work and wakes everyone in [`cancelled`](Self::cancelled).
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// Makes the token usable for the next turn. Work that has not noticed the cancel yet goes on,
    /// so call it only when the old turn is over.
    pub fn reset(&self) {
        self.flag.store(false, Ordering::SeqCst);
    }

    /// Whether the work should stop. For loops that cannot wait on [`cancelled`](Self::cancelled).
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Whether both are clones of one token, not whether their state is equal.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.flag, &other.flag)
    }

    /// Waits until the token is cancelled; returns at once when it already is.
    pub async fn cancelled(&self) {
        while !self.is_cancelled() {
            // Register before the second check, or a cancel in between would be missed.
            let n = self.notify.notified();
            tokio::pin!(n);
            n.as_mut().enable();
            if self.is_cancelled() {
                return;
            }
            n.await;
        }
    }
}

// ---------- Summarizer ----------

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct EpisodeOutput {
    summary: String,
    open_threads: Vec<String>,
}

/// Writes her diary: turns talk into entries with the background model. The brain calls it between
/// turns. Shortening old entries is in `src/story.rs`.
pub struct Summarizer {
    pub mem: Arc<Memory>,
    pub llm: Arc<dyn Llm>,
    pub embedder: Arc<dyn Embed>,
    pub bus: Bus,
    /// The running session. Turns of older ones are written down first.
    pub session: String,
    /// How many turns make one entry. Under 1 counts as 1.
    pub every_turns: i64,
}

impl Summarizer {
    /// Nothing runs until [`maybe_summarize`](Self::maybe_summarize) is called.
    pub fn new(
        mem: Arc<Memory>,
        llm: Arc<dyn Llm>,
        embedder: Arc<dyn Embed>,
        bus: Bus,
        session: impl Into<String>,
        every_turns: i64,
    ) -> Self {
        Self { mem, llm, embedder, bus, session: session.into(), every_turns }
    }

    /// Writes the next diary entry when enough turns wait for one, or in any case with `force`.
    /// Turns left over from an earlier session go first and are always written down.
    /// Returns the entry's id, or None when there was nothing to do. On an error the turns stay
    /// waiting and are tried again next time.
    pub async fn maybe_summarize(&self, force: bool) -> Result<Option<i64>> {
        let every = self.every_turns.max(1);
        let (mark, turns) = self.mem.pending_turns(every.max(64)).await?;
        let Some(first) = turns.first() else { return Ok(None) };
        if first.session == self.session && !force && (turns.len() as i64) < every {
            return Ok(None);
        }
        let transcript = crate::story::transcript(&turns);
        let entry = if transcript.is_empty() { None } else { Some(self.entry(transcript).await?) };
        let (start_turn, end_turn, session) = (first.id, turns[turns.len() - 1].id, first.session.clone());
        let (mem, saved) = (self.mem.clone(), entry.clone());
        // In its own task, so that it is finished even when this one is stopped.
        let Some(ep_id) = tokio::spawn(async move { mem.close_turns(mark, &turns, saved).await }).await?? else { return Ok(None) };
        let (summary, open_threads, _) = entry.unwrap_or_default();
        self.bus.publish(Event::new(
            EPISODE_SUMMARY,
            json!({
                "id": ep_id,
                "session": session,
                "start_turn": start_turn,
                "end_turn": end_turn,
                "summary": summary,
                "open_threads": open_threads,
            }),
        ));
        Ok(Some(ep_id))
    }

    /// Summary, open threads and embedding for a transcript.
    async fn entry(&self, transcript: String) -> Result<(String, Vec<String>, Vec<f32>)> {
        let msgs = vec![Msg::system(crate::story::ENTRY_PROMPT), Msg::user(transcript)];
        let reply = self.llm.chat(msgs, true).await?;
        let raw = extract_json(&reply.text).unwrap_or(reply.text);
        let parsed: EpisodeOutput =
            crate::llm::parse_json_lenient(&raw).map_err(|e| anyhow!("summarizer returned unreadable JSON: {e}"))?;
        let summary = one_line(&parsed.summary, DIARY_CHARS);
        if summary.is_empty() {
            return Err(anyhow!("summarizer returned an empty summary"));
        }
        let open_threads: Vec<String> =
            parsed.open_threads.iter().map(|s| one_line(s, 160)).filter(|s| !s.is_empty()).take(4).collect();
        let (embedder, text) = (self.embedder.clone(), summary.clone());
        let emb = tokio::task::spawn_blocking(move || embedder.embed(&text)).await??;
        Ok((summary, open_threads, emb))
    }
}

// ---------- ActionRunner ----------

/// What became of one action. The same fields go out as COMPUTER_ACTION.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ActionOutcome {
    /// See [`ComputerAction::kind`].
    pub kind: String,
    /// 0 to 4.
    pub tier: u8,
    /// See [`ComputerAction::target`].
    pub target: String,
    /// False also when it was allowed but the backend failed.
    pub allowed: bool,
    /// "allowed", or why it did not run.
    pub reason: String,
    /// What the backend returned; empty when it did not run.
    pub result: String,
}

/// Runs the model's actions: asks the policy, writes every one to the action log, allowed or not,
/// and publishes it.
pub struct ActionRunner {
    pub mem: Arc<Memory>,
    pub policy: Policy,
    pub kill: KillSwitch,
    pub backend: Arc<dyn ComputerBackend>,
    pub bus: Bus,
    pub session: String,
}

impl ActionRunner {
    /// `session` is written into the action log with every action.
    pub fn new(
        mem: Arc<Memory>,
        policy: Policy,
        kill: KillSwitch,
        backend: Arc<dyn ComputerBackend>,
        bus: Bus,
        session: impl Into<String>,
    ) -> Self {
        Self { mem, policy, kill, backend, bus, session: session.into() }
    }

    /// Runs the actions one after another. `trusted` says whether the person behind them is
    /// trusted. A refused or failed action does not stop the others. An error means that the log
    /// could not be written; the remaining actions are then skipped, so that nothing runs
    /// unrecorded.
    pub async fn run(&self, actions: Vec<ComputerAction>, trusted: bool) -> Result<Vec<ActionOutcome>> {
        let mut out = Vec::with_capacity(actions.len());
        for action in actions {
            let kind = action.kind().to_string();
            let tier = action.tier().as_u8();
            let target = action.target().to_string();
            let decision = self.policy.evaluate(&action, trusted, self.kill.is_tripped());
            let (allowed, reason, result) = match decision {
                PolicyDecision::Allow => match self.backend.execute(&action).await {
                    Ok(res) => (true, "allowed".to_string(), res),
                    Err(err) => (false, format!("backend error: {err}"), String::new()),
                },
                PolicyDecision::Deny(reason) | PolicyDecision::NeedsApproval(reason) => (false, reason, String::new()),
            };
            self.mem
                .log_action(&self.session, &kind, tier as i64, &target, allowed, &reason)
                .await?;
            self.bus.publish(Event::new(
                COMPUTER_ACTION,
                json!({
                    "kind": kind,
                    "tier": tier,
                    "target": target,
                    "allowed": allowed,
                    "reason": reason,
                    "result": result,
                }),
            ));
            out.push(ActionOutcome { kind, tier, target, allowed, reason, result });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::computer::{ComputerConfig, DryRunComputer};
    use crate::embed::FakeEmbed;
    use crate::llm::FakeLlm;
    use std::sync::atomic::AtomicUsize;

    fn stim(id: u64, priority: Priority, ttl: Option<Duration>) -> Stimulus {
        Stimulus {
            id,
            priority,
            source: "test".into(),
            text: format!("s{id}"),
            trusted: priority <= Priority::Owner,
            created_at: Instant::now(),
            ttl,
        }
    }

    #[test]
    fn stimulus_queue_orders_by_priority_then_fifo_and_drops_expired() {
        let mut q = StimulusQueue::new();
        q.push(stim(1, Priority::Idle, None));
        q.push(stim(2, Priority::External, None));
        q.push(stim(3, Priority::Owner, None));
        q.push(stim(4, Priority::Owner, None));
        q.push(stim(5, Priority::Critical, None));
        q.push(stim(6, Priority::Idle, Some(Duration::ZERO)));

        assert_eq!(q.len(), 6);
        let mut order = vec![];
        while let Some(s) = q.pop() {
            order.push(s.id);
        }
        assert_eq!(order, vec![5, 3, 4, 2, 1]);
        assert!(q.is_empty());
    }

    #[tokio::test]
    async fn cancel_token_wakes_waiter_and_handles_precancel() {
        let tok = CancelToken::new();
        let tok2 = tok.clone();
        let h = tokio::spawn(async move {
            tok2.cancelled().await;
            true
        });
        tokio::task::yield_now().await;
        tok.cancel();
        assert!(tokio::time::timeout(Duration::from_secs(1), h).await.unwrap().unwrap());
        assert!(tok.is_cancelled());
        // Already-cancelled token returns immediately.
        tokio::time::timeout(Duration::from_millis(50), tok.cancelled()).await.unwrap();
    }

    #[tokio::test]
    async fn summarizer_creates_one_episode_per_window() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let c2 = calls.clone();
        let llm = Arc::new(FakeLlm(move |_, _| {
            c2.fetch_add(1, Ordering::SeqCst);
            r#"{"summary":"Discussed Rust async","open_threads":["benchmarking"]}"#.into()
        }));
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let sum = Summarizer::new(mem.clone(), llm, Arc::new(FakeEmbed), bus, "s1", 4);

        for i in 0..3 {
            mem.add_turn("s1", "user", &format!("turn {i}"), None, None).await.unwrap();
        }
        assert!(sum.maybe_summarize(false).await.unwrap().is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        mem.add_turn("s1", "ai", "turn 3", None, None).await.unwrap();
        let ep1 = sum.maybe_summarize(false).await.unwrap().unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(rx.recv().await.unwrap().kind, EPISODE_SUMMARY);

        // Calling again immediately produces no duplicate episode.
        assert!(sum.maybe_summarize(false).await.unwrap().is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(mem.recent_episodes("s1", 5).await.unwrap().len(), 1);
        assert_eq!(mem.recent_episodes("s1", 5).await.unwrap()[0].id, ep1);
    }

    #[tokio::test]
    async fn action_runner_audits_allowed_denied_and_tier4() {
        let dir = tempfile::tempdir().unwrap();
        let mem = Arc::new(Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap());
        let dry = Arc::new(DryRunComputer::new());
        let bus = Bus::new();
        let mut rx = bus.subscribe();
        let runner = ActionRunner::new(
            mem.clone(),
            Policy::new(ComputerConfig::default()),
            KillSwitch::new(),
            dry.clone(),
            bus,
            "s1",
        );

        let untrusted = runner
            .run(
                vec![
                    ComputerAction::Emote { emotion: "happy".into() },
                    ComputerAction::KeyTap { window: "term".into(), key: "enter".into() },
                ],
                false,
            )
            .await
            .unwrap();
        assert!(untrusted[0].allowed);
        assert!(!untrusted[1].allowed);

        let tier4 = runner
            .run(vec![ComputerAction::ShellNote { cmd: "whoami".into() }], true)
            .await
            .unwrap();
        assert!(!tier4[0].allowed);
        assert!(tier4[0].reason.contains("approval"));

        // Only the tier 0 emote ran on the backend.
        assert_eq!(dry.recorded(), vec![ComputerAction::Emote { emotion: "happy".into() }]);
        let logs = mem.recent_actions("s1", 10).await.unwrap();
        assert_eq!(logs.len(), 3);
        for _ in 0..3 {
            assert_eq!(rx.recv().await.unwrap().kind, COMPUTER_ACTION);
        }
    }
}
