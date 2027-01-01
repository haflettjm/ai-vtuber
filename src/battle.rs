//! TikTok LIVE and Twitch influencer event ingestion plus deterministic PK Stream Battle state.
//! Keeps all battle math, timers, multipliers, and MVP leaderboards in Rust code so the LLM only
//! receives exact ground-truth snapshots and focuses on hype, banter, and rallying chat.

use crate::events::{Bus, Event};
use crate::harness::{Priority, Stimulus};
use crate::telemetry;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Bus event names for stream activity and PK battle state transitions.
pub const STREAM_EVENT: &str = "stream_event";
pub const BATTLE_UPDATE: &str = "battle_update";

/// Default TikTok PK battle length (5 minutes).
const DEFAULT_BATTLE_S: u64 = 300;
/// Seconds remaining when final snipe phase begins.
const SNIPE_THRESHOLD_S: u64 = 30;
/// Micro-gifts (diamonds below this) coalesce into periodic rollups.
const WHALE_GIFT_DIAMONDS: u64 = 500;
const MID_GIFT_DIAMONDS: u64 = 50;
/// Minimum seconds between micro-gift / like / follow rollup stimuli.
const ROLLUP_INTERVAL_S: u64 = 8;

/// Normalized livestream event accepted by `POST /stream/event`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StreamEvent {
    Chat {
        author: String,
        #[serde(default = "default_platform")]
        platform: String,
        text: String,
    },
    Gift {
        author: String,
        #[serde(default = "default_platform")]
        platform: String,
        gift_name: String,
        diamonds: u64,
        #[serde(default = "default_one")]
        repeat_count: u32,
        #[serde(default = "default_true")]
        combo_done: bool,
    },
    Raid {
        author: String,
        #[serde(default = "default_twitch")]
        platform: String,
        viewers: u32,
    },
    Sub {
        author: String,
        #[serde(default = "default_twitch")]
        platform: String,
        #[serde(default = "default_tier")]
        tier: u8,
        #[serde(default = "default_one")]
        months: u32,
        #[serde(default)]
        gifted: u32,
    },
    Follow {
        author: String,
        #[serde(default = "default_platform")]
        platform: String,
    },
    Likes {
        author: String,
        #[serde(default = "default_platform")]
        platform: String,
        count: u32,
        #[serde(default)]
        total_likes: u64,
    },
    BattleStart {
        opponent: String,
        #[serde(default)]
        duration_s: Option<u64>,
    },
    BattleScore {
        our_score: u64,
        opponent_score: u64,
    },
    BattlePowerup {
        #[serde(alias = "name")]
        powerup: String,
        #[serde(default = "default_true")]
        ours: bool,
        #[serde(default)]
        duration_s: Option<u64>,
        #[serde(default)]
        multiplier: Option<u8>,
    },
    BattleChallenge {
        goal: String,
        target: u64,
        progress: u64,
        remaining_s: u64,
    },
    BattleEnd {
        #[serde(default)]
        outcome: Option<String>,
        #[serde(default)]
        dare: Option<String>,
    },
}

fn default_platform() -> String { "tiktok".into() }
fn default_twitch() -> String { "twitch".into() }
fn default_one() -> u32 { 1 }
fn default_tier() -> u8 { 1 }
fn default_true() -> bool { true }

/// Lifecycle phase of a TikTok PK Stream Battle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BattlePhase {
    Idle,
    Active,
    FinalSnipe,
    Ended,
}

#[derive(Debug, Clone)]
struct ActivePowerup {
    kind: String,
    ours: bool,
    multiplier: u8,
    until: Instant,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpeedChallenge {
    pub goal: String,
    pub target: u64,
    pub progress: u64,
    pub remaining_s: u64,
}

struct BattleInner {
    phase: BattlePhase,
    opponent: String,
    started_at: Option<Instant>,
    duration_s: u64,
    extra_s: u64,
    ended_at: Option<Instant>,
    our_score: u64,
    opponent_score: u64,
    outcome: Option<String>,
    win_streak: u32,
    dare: Option<String>,
    gifters: HashMap<String, u64>,
    powerups: Vec<ActivePowerup>,
    challenge: Option<SpeedChallenge>,
    snipe_announced: bool,
    buzzer_announced: bool,
    // Micro-event coalescing
    small_gifts_diamonds: u64,
    small_gifts_senders: Vec<String>,
    pending_likes: u64,
    pending_follows: Vec<String>,
    last_rollup: Option<Instant>,
    next_stim_id: u64,
}

impl Default for BattleInner {
    fn default() -> Self {
        Self {
            phase: BattlePhase::Idle,
            opponent: String::new(),
            started_at: None,
            duration_s: DEFAULT_BATTLE_S,
            extra_s: 0,
            ended_at: None,
            our_score: 0,
            opponent_score: 0,
            outcome: None,
            win_streak: 0,
            dare: None,
            gifters: HashMap::new(),
            powerups: Vec::new(),
            challenge: None,
            snipe_announced: false,
            buzzer_announced: false,
            small_gifts_diamonds: 0,
            small_gifts_senders: Vec::new(),
            pending_likes: 0,
            pending_follows: Vec::new(),
            last_rollup: None,
            next_stim_id: 1,
        }
    }
}

impl BattleInner {
    fn remaining_s(&self, now: Instant) -> u64 {
        let Some(start) = self.started_at else { return 0 };
        let total = self.duration_s.saturating_add(self.extra_s);
        let elapsed = now.saturating_duration_since(start).as_secs();
        total.saturating_sub(elapsed)
    }

    fn prune_powerups(&mut self, now: Instant) {
        self.powerups.retain(|p| p.until > now);
    }

    fn our_multiplier(&self) -> u8 {
        self.powerups
            .iter()
            .filter(|p| p.ours && p.kind == "boosting_glove")
            .map(|p| p.multiplier.max(1))
            .max()
            .unwrap_or(1)
    }

    fn top_mvps(&self) -> Vec<(String, u64)> {
        let mut v: Vec<_> = self.gifters.iter().map(|(k, &val)| (k.clone(), val)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v.truncate(3);
        v
    }

    fn make_stim(&mut self, priority: Priority, source: &str, text: String, ttl_s: u64) -> Stimulus {
        let id = self.next_stim_id;
        self.next_stim_id += 1;
        Stimulus {
            id,
            priority,
            source: source.to_string(),
            text,
            trusted: false,
            created_at: Instant::now(),
            ttl: Some(Duration::from_secs(ttl_s)),
        }
    }

    fn maybe_rollup(&mut self, now: Instant) -> Option<Stimulus> {
        let ready = self
            .last_rollup
            .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(ROLLUP_INTERVAL_S));
        if !ready {
            return None;
        }
        let mut notes = Vec::new();
        if self.small_gifts_diamonds > 0 {
            let names = unique_preview(&self.small_gifts_senders, 3);
            notes.push(format!(
                "{names} sent {} diamonds in small gifts",
                self.small_gifts_diamonds
            ));
            self.small_gifts_diamonds = 0;
            self.small_gifts_senders.clear();
        }
        if !self.pending_follows.is_empty() {
            let names = unique_preview(&self.pending_follows, 3);
            notes.push(format!("new followers: {names}"));
            self.pending_follows.clear();
        }
        if self.pending_likes >= 50 {
            notes.push(format!("chat dropped {} likes/screen taps", self.pending_likes));
            self.pending_likes = 0;
        }
        if notes.is_empty() {
            return None;
        }
        self.last_rollup = Some(now);
        Some(self.make_stim(
            Priority::Idle,
            "stream_rollup",
            format!("(Stream rollup: {}. Give a quick upbeat shoutout.)", notes.join("; ")),
            12,
        ))
    }

    fn snapshot_at(&self, now: Instant) -> Value {
        let rem = self.remaining_s(now);
        let mvps: Vec<Value> = self
            .top_mvps()
            .into_iter()
            .map(|(name, points)| json!({ "name": name, "points": points }))
            .collect();
        let active_powerups: Vec<Value> = self
            .powerups
            .iter()
            .filter(|p| p.until > now)
            .map(|p| {
                json!({
                    "kind": p.kind,
                    "ours": p.ours,
                    "multiplier": p.multiplier,
                    "remaining_s": p.until.saturating_duration_since(now).as_secs(),
                })
            })
            .collect();
        json!({
            "phase": self.phase,
            "opponent": self.opponent,
            "our_score": self.our_score,
            "opponent_score": self.opponent_score,
            "remaining_s": rem,
            "outcome": self.outcome,
            "win_streak": self.win_streak,
            "dare": self.dare,
            "top_mvps": mvps,
            "powerups": active_powerups,
            "challenge": self.challenge,
        })
    }
}

/// Shared handle for TikTok/Twitch stream events and PK battle state.
#[derive(Clone, Default)]
pub struct BattleTracker {
    inner: Arc<Mutex<BattleInner>>,
}

impl BattleTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply a normalized stream event, publishing bus notifications and returning an optional
    /// prioritized stimulus for `Brain`'s `StimulusQueue`.
    pub fn apply_event(&self, ev: StreamEvent, bus: &Bus) -> Option<Stimulus> {
        let now = Instant::now();
        let mut s = self.inner.lock().unwrap();
        s.prune_powerups(now);

        let (bus_kind, bus_data, stim) = match ev {
            StreamEvent::Chat { author, platform, text } => {
                telemetry::inc("stream.chat_event", 1);
                let safe_author = sanitize(&author, 40, "viewer");
                let safe_plat = sanitize(&platform, 20, "tiktok");
                bus.publish(Event::new(
                    crate::events::CHAT_MESSAGE,
                    json!({ "author": safe_author, "platform": safe_plat, "text": text }),
                ));
                return None;
            }
            StreamEvent::Gift { author, platform, gift_name, diamonds, repeat_count, combo_done } => {
                telemetry::inc("stream.gifts", 1);
                let safe_author = sanitize(&author, 40, "viewer");
                let safe_gift = sanitize(&gift_name, 40, "gift");
                let raw_points = diamonds.saturating_mul(repeat_count.max(1) as u64);
                let mult = if matches!(s.phase, BattlePhase::Active | BattlePhase::FinalSnipe) {
                    s.our_multiplier() as u64
                } else {
                    1
                };
                let credited = raw_points.saturating_mul(mult);
                if matches!(s.phase, BattlePhase::Active | BattlePhase::FinalSnipe) {
                    s.our_score = s.our_score.saturating_add(credited);
                }
                *s.gifters.entry(safe_author.clone()).or_insert(0) += credited;
                let stim = if raw_points >= WHALE_GIFT_DIAMONDS {
                    Some(s.make_stim(
                        Priority::Critical,
                        "stream_gift",
                        format!(
                            "(HUGE GIFT on {platform}: {safe_author} just dropped {repeat_count}x {safe_gift} worth {credited} points{}! React with big genuine streamer hype, call them out by name, and throw a celebratory gesture/move.)",
                            if mult > 1 { format!(" (x{mult} glove boost!)") } else { String::new() }
                        ),
                        35,
                    ))
                } else if raw_points >= MID_GIFT_DIAMONDS && combo_done {
                    Some(s.make_stim(
                        Priority::External,
                        "stream_gift",
                        format!(
                            "(Gift on {platform}: {safe_author} sent {repeat_count}x {safe_gift} ({credited} pts). Give them a playful hype shoutout.)"
                        ),
                        20,
                    ))
                } else {
                    s.small_gifts_diamonds = s.small_gifts_diamonds.saturating_add(credited);
                    s.small_gifts_senders.push(safe_author.clone());
                    s.maybe_rollup(now)
                };
                (
                    STREAM_EVENT,
                    json!({ "kind": "gift", "author": safe_author, "platform": platform, "gift_name": safe_gift, "diamonds": raw_points, "credited": credited, "multiplier": mult }),
                    stim,
                )
            }
            StreamEvent::Raid { author, platform, viewers } => {
                telemetry::inc("stream.raids", 1);
                let safe_author = sanitize(&author, 40, "creator");
                let prio = if viewers >= 10 { Priority::Critical } else { Priority::External };
                let stim = Some(s.make_stim(
                    prio,
                    "stream_raid",
                    format!(
                        "(RAID on {platform}! {safe_author} just raided in with {viewers} viewers! Welcome them and their chat loudly with creator energy.)"
                    ),
                    30,
                ));
                (STREAM_EVENT, json!({ "kind": "raid", "author": safe_author, "platform": platform, "viewers": viewers }), stim)
            }
            StreamEvent::Sub { author, platform, tier, months, gifted } => {
                telemetry::inc("stream.subs", 1);
                let safe_author = sanitize(&author, 40, "viewer");
                let (prio, note) = if gifted >= 5 {
                    (Priority::Critical, format!("{safe_author} just gifted {gifted} subs on {platform}! Go wild and thank them!"))
                } else if gifted > 0 {
                    (Priority::External, format!("{safe_author} gifted {gifted} sub(s) on {platform}! Shout them out!"))
                } else {
                    (Priority::External, format!("{safe_author} subscribed (Tier {tier}, {months} mo) on {platform}! Welcome them!"))
                };
                let stim = Some(s.make_stim(prio, "stream_sub", format!("({note})"), 25));
                (STREAM_EVENT, json!({ "kind": "sub", "author": safe_author, "platform": platform, "tier": tier, "months": months, "gifted": gifted }), stim)
            }
            StreamEvent::Follow { author, platform } => {
                telemetry::inc("stream.follows", 1);
                let safe_author = sanitize(&author, 40, "viewer");
                s.pending_follows.push(safe_author.clone());
                let stim = s.maybe_rollup(now);
                (STREAM_EVENT, json!({ "kind": "follow", "author": safe_author, "platform": platform }), stim)
            }
            StreamEvent::Likes { author, platform, count, total_likes } => {
                s.pending_likes = s.pending_likes.saturating_add(count as u64);
                let stim = s.maybe_rollup(now);
                (STREAM_EVENT, json!({ "kind": "likes", "author": sanitize(&author, 40, "viewer"), "platform": platform, "count": count, "total_likes": total_likes }), stim)
            }
            StreamEvent::BattleStart { opponent, duration_s } => {
                telemetry::inc("stream.battle_updates", 1);
                let opp = sanitize(&opponent, 40, "rival");
                s.phase = BattlePhase::Active;
                s.opponent = opp.clone();
                s.started_at = Some(now);
                s.duration_s = duration_s.unwrap_or(DEFAULT_BATTLE_S).max(30);
                s.extra_s = 0;
                s.ended_at = None;
                s.our_score = 0;
                s.opponent_score = 0;
                s.outcome = None;
                s.dare = None;
                s.gifters.clear();
                s.powerups.clear();
                s.challenge = None;
                s.snipe_announced = false;
                s.buzzer_announced = false;
                let msg = format!(
                    "(PK BATTLE STARTED vs @{opp} for {} seconds! Trash-talk the opponent playfully, hype chat to tap the screen, and start the speed challenge!)",
                    s.duration_s
                );
                let stim = Some(s.make_stim(Priority::Critical, "stream_battle", msg, 30));
                (BATTLE_UPDATE, s.snapshot_at(now), stim)
            }
            StreamEvent::BattleScore { our_score, opponent_score } => {
                s.our_score = our_score;
                s.opponent_score = opponent_score;
                (BATTLE_UPDATE, s.snapshot_at(now), None)
            }
            StreamEvent::BattlePowerup { powerup, ours, duration_s, multiplier } => {
                telemetry::inc("stream.battle_updates", 1);
                let norm_kind = powerup.to_ascii_lowercase();
                let dur = duration_s.unwrap_or(30).max(5);
                if norm_kind == "time_maker" {
                    s.extra_s = s.extra_s.saturating_add(dur);
                } else {
                    s.powerups.push(ActivePowerup {
                        kind: norm_kind.clone(),
                        ours,
                        multiplier: multiplier.unwrap_or(if norm_kind == "boosting_glove" { 2 } else { 1 }),
                        until: now + Duration::from_secs(dur),
                    });
                }
                let side = if ours { "OUR" } else { "OPPONENT'S" };
                let text = match norm_kind.as_str() {
                    "boosting_glove" => format!(
                        "({side} Boosting Glove ACTIVE (x{} for {dur}s)! Rally chat to send during the boost window!)",
                        multiplier.unwrap_or(2)
                    ),
                    "mist" => format!("({side} Mist ACTIVE ({dur}s)! Scores are hidden from the rival: bluff wildly and bait them!)"),
                    "time_maker" => format!("({side} Time Maker added +{dur}s to the battle clock! React to the clutch extension!)"),
                    _ => format!("({side} {norm_kind} powerup triggered for {dur}s! React live!)"),
                };
                let stim = Some(s.make_stim(Priority::Critical, "stream_battle", text, 25));
                (BATTLE_UPDATE, s.snapshot_at(now), stim)
            }
            StreamEvent::BattleChallenge { goal, target, progress, remaining_s } => {
                let safe_goal = sanitize(&goal, 60, "speed challenge");
                s.challenge = Some(SpeedChallenge {
                    goal: safe_goal.clone(),
                    target,
                    progress,
                    remaining_s,
                });
                let stim = if progress == 0 {
                    Some(s.make_stim(
                        Priority::Critical,
                        "stream_battle",
                        format!("(SPEED CHALLENGE STARTED: {safe_goal} ({target} in {remaining_s}s)! Rally chat to finish it for the bonus!)"),
                        20,
                    ))
                } else if progress >= target {
                    s.challenge = None;
                    Some(s.make_stim(
                        Priority::Critical,
                        "stream_battle",
                        format!("(SPEED CHALLENGE COMPLETED: {safe_goal}! Hype up chat for locking in the boost!)"),
                        20,
                    ))
                } else {
                    None
                };
                (BATTLE_UPDATE, s.snapshot_at(now), stim)
            }
            StreamEvent::BattleEnd { outcome, dare } => {
                let stim = finish_battle(&mut s, now, outcome, dare);
                (BATTLE_UPDATE, s.snapshot_at(now), Some(stim))
            }
        };

        bus.publish(Event::new(bus_kind, bus_data));
        stim
    }

    /// Periodic 1 Hz clock tick to transition into `FinalSnipe`, buzzer warning, and `Ended`.
    pub fn tick(&self, bus: &Bus) -> Option<Stimulus> {
        let now = Instant::now();
        let mut s = self.inner.lock().unwrap();
        s.prune_powerups(now);
        if !matches!(s.phase, BattlePhase::Active | BattlePhase::FinalSnipe) {
            return None;
        }
        let rem = s.remaining_s(now);
        if rem == 0 {
            let stim = finish_battle(&mut s, now, None, None);
            bus.publish(Event::new(BATTLE_UPDATE, s.snapshot_at(now)));
            return Some(stim);
        }
        if rem <= SNIPE_THRESHOLD_S && !s.snipe_announced {
            s.phase = BattlePhase::FinalSnipe;
            s.snipe_announced = true;
            let gap = s.our_score as i128 - s.opponent_score as i128;
            let status = if gap >= 0 {
                format!("up by {gap}")
            } else {
                format!("down by {}", gap.abs())
            };
            bus.publish(Event::new(BATTLE_UPDATE, s.snapshot_at(now)));
            let msg = format!(
                "(FINAL {rem} SECONDS SNIPE WINDOW vs @{}! Us {} vs Them {} ({status}). Hype chat urgently to snipe or hold the lead!)",
                s.opponent, s.our_score, s.opponent_score
            );
            return Some(s.make_stim(Priority::Critical, "stream_battle", msg, 20));
        }
        if rem <= 10 && !s.buzzer_announced && (s.our_score as i128 - s.opponent_score as i128).abs() <= 2000 {
            s.buzzer_announced = true;
            let msg = format!(
                "(10 SECONDS LEFT! It is neck-and-neck ({} vs {})! One last clutch push!)",
                s.our_score, s.opponent_score
            );
            return Some(s.make_stim(Priority::Critical, "stream_battle", msg, 12));
        }
        None
    }

    /// Ground-truth battle state injected into Nova's prompt during/right after a battle.
    pub fn prompt_block(&self) -> String {
        let now = Instant::now();
        let s = self.inner.lock().unwrap();
        match s.phase {
            BattlePhase::Idle => return String::new(),
            BattlePhase::Ended if s.ended_at.is_some_and(|t| now.saturating_duration_since(t) > Duration::from_secs(60)) => {
                return String::new();
            }
            _ => {}
        }
        let rem = s.remaining_s(now);
        let mm = rem / 60;
        let ss = rem % 60;
        let gap = s.our_score as i128 - s.opponent_score as i128;
        let lead = if gap > 0 {
            format!("leading by {gap}")
        } else if gap < 0 {
            format!("behind by {} (1 Galaxy = 1000 pts)", gap.abs())
        } else {
            "tied".to_string()
        };
        let mvps = s
            .top_mvps()
            .into_iter()
            .enumerate()
            .map(|(i, (n, p))| format!("{}. @{n} ({p})", i + 1))
            .collect::<Vec<_>>()
            .join(", ");
        let mut line = format!(
            "\n## Live TikTok PK Stream Battle\nOpponent: @{}\nStatus: {:?}, clock {mm:02}:{ss:02}\nScore: Us {} vs Them {} ({lead})\nWin streak: {}\n",
            s.opponent, s.phase, s.our_score, s.opponent_score, s.win_streak
        );
        if !mvps.is_empty() {
            line.push_str(&format!("Top MVPs: {mvps}\n"));
        }
        for p in s.powerups.iter().filter(|p| p.until > now) {
            line.push_str(&format!(
                "Active powerup: {} ({}, x{}, {}s left)\n",
                p.kind,
                if p.ours { "ours" } else { "opponent" },
                p.multiplier,
                p.until.saturating_duration_since(now).as_secs()
            ));
        }
        if let Some(ch) = &s.challenge {
            line.push_str(&format!(
                "Speed challenge: {} ({}/{}, {}s left)\n",
                ch.goal, ch.progress, ch.target, ch.remaining_s
            ));
        }
        if let Some(d) = &s.dare {
            line.push_str(&format!("Loss punishment/dare: {d}\n"));
        }
        line
    }

    pub fn snapshot(&self) -> Value {
        let now = Instant::now();
        let s = self.inner.lock().unwrap();
        s.snapshot_at(now)
    }
}

fn finish_battle(s: &mut BattleInner, now: Instant, forced_outcome: Option<String>, dare: Option<String>) -> Stimulus {
    s.phase = BattlePhase::Ended;
    s.ended_at = Some(now);
    s.started_at = None;
    let outcome = forced_outcome.unwrap_or_else(|| {
        if s.our_score > s.opponent_score {
            "win".into()
        } else if s.our_score < s.opponent_score {
            "loss".into()
        } else {
            "tie".into()
        }
    });
    if outcome == "win" {
        s.win_streak += 1;
    } else if outcome == "loss" {
        s.win_streak = 0;
    }
    s.outcome = Some(outcome.clone());
    s.dare = dare.clone();
    let mvps = s
        .top_mvps()
        .into_iter()
        .map(|(n, p)| format!("@{n} ({p})"))
        .collect::<Vec<_>>()
        .join(", ");
    let msg = match outcome.as_str() {
        "win" => format!(
            "(PK BATTLE WON vs @{}! Final score {} to {}. Win streak: {}. Top MVPs: {}. Celebrate with {{gesture:victory}} or {{move:bouncy victory dance}} and hype up your MVPs by name!)",
            s.opponent, s.our_score, s.opponent_score, s.win_streak, if mvps.is_empty() { "chat" } else { &mvps }
        ),
        "loss" => format!(
            "(PK BATTLE LOST vs @{} ({} to {}). {} Act dramatically salty/playful with {{gesture:slump}} and own the L.)",
            s.opponent,
            s.our_score,
            s.opponent_score,
            dare.as_deref().map_or("Ask chat what safe funny punishment dare you owe.", |d| d)
        ),
        _ => format!("(PK BATTLE TIED vs @{} at {} points each! Demand an immediate rematch!)", s.opponent, s.our_score),
    };
    s.make_stim(Priority::Critical, "stream_battle", msg, 35)
}

fn sanitize(raw: &str, max: usize, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '#' | '<' | '>' | '[' | ']'))
        .collect();
    let one_line = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = one_line.chars().take(max).collect();
    let cut = cut.trim();
    if cut.is_empty() { fallback.into() } else { cut.into() }
}

fn unique_preview(names: &[String], limit: usize) -> String {
    let mut out = Vec::new();
    for n in names {
        if !out.contains(n) {
            out.push(n.clone());
        }
        if out.len() >= limit {
            break;
        }
    }
    if names.len() > out.len() {
        format!("{} + {} more", out.join(", "), names.len() - out.len())
    } else {
        out.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battle_tracks_scores_glove_multiplier_mvps_and_end() {
        let bt = BattleTracker::new();
        let bus = Bus::new();
        let start = bt.apply_event(
            StreamEvent::BattleStart { opponent: "RivalVT".into(), duration_s: Some(120) },
            &bus,
        );
        assert!(start.is_some());
        assert_eq!(start.unwrap().priority, Priority::Critical);

        bt.apply_event(
            StreamEvent::BattlePowerup {
                powerup: "boosting_glove".into(),
                ours: true,
                duration_s: Some(30),
                multiplier: Some(3),
            },
            &bus,
        );
        let whale = bt.apply_event(
            StreamEvent::Gift {
                author: "Kai".into(),
                platform: "tiktok".into(),
                gift_name: "Galaxy".into(),
                diamonds: 1000,
                repeat_count: 1,
                combo_done: true,
            },
            &bus,
        );
        assert!(whale.unwrap().text.contains("3000"));
        assert_eq!(bt.snapshot()["our_score"], 3000);
        assert_eq!(bt.snapshot()["top_mvps"][0]["name"], "Kai");
        assert!(bt.prompt_block().contains("RivalVT"));

        let end = bt.apply_event(StreamEvent::BattleEnd { outcome: None, dare: None }, &bus).unwrap();
        assert!(end.text.contains("WON"));
        assert_eq!(bt.snapshot()["win_streak"], 1);
    }

    #[test]
    fn micro_gifts_coalesce_instead_of_spamming() {
        let bt = BattleTracker::new();
        let bus = Bus::new();
        let first = bt.apply_event(
            StreamEvent::Gift {
                author: "A".into(),
                platform: "tiktok".into(),
                gift_name: "Rose".into(),
                diamonds: 1,
                repeat_count: 1,
                combo_done: true,
            },
            &bus,
        );
        assert!(first.is_some());
        let second = bt.apply_event(
            StreamEvent::Gift {
                author: "B".into(),
                platform: "tiktok".into(),
                gift_name: "Rose".into(),
                diamonds: 1,
                repeat_count: 1,
                combo_done: true,
            },
            &bus,
        );
        assert!(second.is_none(), "second rose inside 8s rollup window should coalesce");
    }
}
