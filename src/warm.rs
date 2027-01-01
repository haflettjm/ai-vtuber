//! Keeps the local model ready, so the first reply does not wait for it to load. Only for
//! a model on this machine, and only while someone could talk to her.
use crate::brain::Brain;
use crate::events::{Event, TYPED_TEXT, VOICE_START};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::broadcast::{Receiver, error::RecvError};

/// After this long the model server has unloaded the model: give the reply more time.
/// Longer than `warm_idle_s`, or a quiet call would hear the holding line from a ready model.
pub const COLD_AFTER: Duration = Duration::from_secs(600);
/// How long a reply may take while the model loads.
pub const COLD_PATIENCE: Duration = Duration::from_secs(45);
/// Said while the model loads.
pub const HOLDING: [&str; 2] = ["Give me a few seconds, I'm still waking up.", "Hang on, I was half asleep. One moment."];

const CHECK: Duration = Duration::from_secs(5);
const RETRY: Duration = Duration::from_secs(60);
/// A quiet call or a forgotten page gives the graphics memory back after this long.
/// The next voice wakes the model again.
const QUIET: Duration = Duration::from_secs(3600);

/// Counts the open console pages.
#[derive(Default)]
pub struct Pages(AtomicUsize);

impl Pages {
    /// Counts a page until the returned guard is dropped.
    pub fn open(self: &Arc<Self>) -> OpenPage {
        self.0.fetch_add(1, Ordering::Relaxed);
        OpenPage(self.clone())
    }
    /// How many pages are open.
    pub fn count(&self) -> usize { self.0.load(Ordering::Relaxed) }
}

/// Stands for one open page.
pub struct OpenPage(Arc<Pages>);
impl Drop for OpenPage {
    fn drop(&mut self) { self.0.0.fetch_sub(1, Ordering::Relaxed); }
}

#[derive(Clone, Copy)]
struct Now {
    audience: bool,
    /// Since the last voice, typed text or newly opened page.
    quiet: Duration,
    model_idle: Duration,
    /// Since the last attempt to warm it, if any.
    tried: Option<Duration>,
}

fn should_warm(warm_idle: Duration, now: Now) -> bool {
    now.audience && now.quiet < QUIET && now.model_idle >= warm_idle && now.tried.is_none_or(|t| t >= RETRY)
}

/// Runs until the session ends. `connected` tells whether she is in a call.
pub async fn run(brain: Arc<Brain>, mut events: Receiver<Event>, warm_idle_s: impl Fn() -> u64, connected: impl Fn() -> bool) {
    let mut tick = tokio::time::interval(CHECK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let (mut active, mut tried) = (Instant::now(), None::<Instant>);
    let mut before = (0, false);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            e = events.recv() => match e {
                Ok(e) if e.kind == VOICE_START => active = Instant::now(),
                Ok(e) if e.kind == TYPED_TEXT => { active = Instant::now(); continue; }
                Ok(_) | Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return,
            }
        }
        let audience = (brain.pages.count(), connected());
        if audience.0 > before.0 || (audience.1 && !before.1) { active = Instant::now(); }
        before = audience;
        // Asked every time, as the owner can switch her model.
        let (warm_idle, Some(model_idle)) = (Duration::from_secs(warm_idle_s()), brain.model_idle()) else { continue };
        if warm_idle.is_zero() { continue; }
        let now = Now {
            audience: audience.0 > 0 || (audience.1 && !brain.deafened()),
            quiet: active.elapsed(),
            model_idle,
            tried: tried.map(|t| t.elapsed()),
        };
        if brain.is_turn_active() || !should_warm(warm_idle, now) { continue; }
        tried = Some(Instant::now());
        let started = Instant::now();
        match brain.warm().await {
            Ok(()) => eprintln!("Model ready in {:.1}s", started.elapsed().as_secs_f64()),
            Err(e) => eprintln!("Could not warm the model: {e:#}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warms_only_an_idle_model_with_an_audience_and_never_in_a_loop() {
        let idle = Duration::from_secs(480);
        let s = Duration::from_secs;
        let now = Now { audience: true, quiet: s(10), model_idle: Duration::MAX, tried: None };
        assert!(should_warm(idle, now));
        assert!(!should_warm(idle, Now { audience: false, ..now }));
        assert!(!should_warm(idle, Now { model_idle: s(479), ..now }));
        assert!(!should_warm(idle, Now { quiet: s(3601), ..now }));
        assert!(!should_warm(idle, Now { tried: Some(s(59)), ..now }), "a failing server is asked once a minute");
        assert!(should_warm(idle, Now { tried: Some(s(60)), ..now }));
    }

    #[test]
    fn a_model_that_is_kept_warm_never_counts_as_cold() {
        assert!(COLD_AFTER > Duration::from_secs(crate::llm::LlmConfig::default().warm_idle_s) + RETRY);
    }

    #[test]
    fn pages_are_counted_while_open() {
        let pages = Arc::new(Pages::default());
        let (a, b) = (pages.open(), pages.open());
        assert_eq!(pages.count(), 2);
        drop(a);
        assert_eq!(pages.count(), 1);
        drop(b);
        assert_eq!(pages.count(), 0);
    }
}
