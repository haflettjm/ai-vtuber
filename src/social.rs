//! Shared social and experiential working context (`SharedContext`).
//!
//! Holds the fast, in-memory card read by the Speaker at zero extra latency while background
//! workers (batched Jev operator judgments, Vision self-critique, reactions, and idle curiosity)
//! keep it updated. Nothing here grants tool or system trust.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Mutex;

const TEMPERAMENT_HALF_LIFE_S: f64 = 720.0;
const ROOM_WINDOW_S: f64 = 180.0;
const ROOM_MAX_TURNS: usize = 24;
const VISUAL_FRESH_S: f64 = 600.0;
const CAPABILITY_FAIL_WINDOW_S: f64 = 300.0;
const SHOWN_ACTION_WINDOW_S: f64 = 45.0;
const CURIOSITY_MAX_QUEUE: usize = 8;
const CURIOSITY_MAX_RECENT: usize = 24;
const CURIOSITY_IDLE_MIN_S: f64 = 90.0;
const CURIOSITY_COOLDOWN_S: f64 = 600.0;
const CURIOSITY_DAILY_LIMIT: u32 = 12;
const RESPONSE_LESSONS_MAX: usize = 80;

/// One persisted judgment of how a previous Nova reply or action landed with a speaker.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ResponseLesson {
    pub turn_id: i64,
    pub wall: f64,
    pub speaker: String,
    pub visibility: String,
    pub worked: bool,
    pub outcome: String,
    /// One of "rant", "question", "move_bit", "quip", or "take".
    pub style: String,
    pub nova_excerpt: String,
    pub actions: Vec<String>,
    pub user_excerpt: String,
    pub score: f64,
    pub takeaway: String,
}

/// Vision grade recorded after a custom `.vrma` move plays on the 3D stage.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MoveGrade {
    pub score: u8,
    pub readable: bool,
    pub clipping: bool,
    pub is_auto: bool,
    pub note: String,
    pub wall: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SessionTemperament {
    social_momentum: f64,
    patience: f64,
    rant_momentum: f64,
    updated_wall: f64,
}

impl SessionTemperament {
    fn decayed_all(&self, now: f64) -> (f64, f64, f64) {
        if self.updated_wall <= 0.0 || now <= self.updated_wall {
            return (
                self.social_momentum.clamp(-1.0, 1.0),
                self.patience.clamp(-1.0, 1.0),
                self.rant_momentum.clamp(-1.0, 1.0),
            );
        }
        let elapsed = (now - self.updated_wall).max(0.0);
        let factor = 0.5_f64.powf(elapsed / TEMPERAMENT_HALF_LIFE_S);
        (
            (self.social_momentum * factor).clamp(-1.0, 1.0),
            (self.patience * factor).clamp(-1.0, 1.0),
            (self.rant_momentum * factor).clamp(-1.0, 1.0),
        )
    }

    fn decayed(&self, now: f64) -> (f64, f64) {
        let (m, p, _) = self.decayed_all(now);
        (m, p)
    }

    fn apply_outcome(&mut self, outcome: &str, conf: f64, now: f64) {
        if conf < 0.50 {
            return;
        }
        let (mut m, mut p, mut r) = self.decayed_all(now);
        let w = conf.clamp(0.50, 1.0);
        match outcome {
            "landed_warm" => {
                m += 0.22 * w;
                p += 0.10 * w;
            }
            "rant_hooked" => {
                m += 0.24 * w;
                p += 0.12 * w;
                r += 0.30 * w;
            }
            "tuned_out_too_long" => {
                m -= 0.10 * w;
                p -= 0.18 * w;
                r -= 0.38 * w;
            }
            "fell_flat" => {
                m -= 0.14 * w;
            }
            "pushback_friction" => {
                m -= 0.24 * w;
                p -= 0.22 * w;
            }
            _ => return,
        }
        self.social_momentum = m.clamp(-1.0, 1.0);
        self.patience = p.clamp(-1.0, 1.0);
        self.rant_momentum = r.clamp(-1.0, 1.0);
        self.updated_wall = now;
    }

    fn note_reaction(&mut self, kind: &str, now: f64) {
        if !matches!(kind, "laugh" | "cheer") {
            return;
        }
        let (m, p, r) = self.decayed_all(now);
        self.social_momentum = (m + 0.18).clamp(-1.0, 1.0);
        self.patience = (p + 0.08).clamp(-1.0, 1.0);
        self.rant_momentum = r;
        self.updated_wall = now;
    }

    fn note_interrupted(&mut self, now: f64) {
        let (m, p, r) = self.decayed_all(now);
        self.social_momentum = m;
        self.patience = (p - 0.16).clamp(-1.0, 1.0);
        self.rant_momentum = r;
        self.updated_wall = now;
    }

    fn note_rant_interrupted(&mut self, now: f64) {
        let (m, p, r) = self.decayed_all(now);
        self.social_momentum = m;
        self.patience = (p - 0.16).clamp(-1.0, 1.0);
        self.rant_momentum = (r - 0.28).clamp(-1.0, 1.0);
        self.updated_wall = now;
    }

    fn mood_nudge(&self, now: f64) -> (f32, f32) {
        let (m, p) = self.decayed(now);
        if m.abs() < 0.30 {
            return (0.0, 0.0);
        }
        let valence = (m * 0.05).clamp(-0.05, 0.05) as f32;
        let energy = (if m > 0.0 { m * 0.04 } else { p.min(0.0) * 0.04 }).clamp(-0.05, 0.05) as f32;
        (valence, energy)
    }

    fn directive(&self, now: f64) -> Option<String> {
        let (m, p, r) = self.decayed_all(now);
        if m.abs() < 0.25 && p.abs() < 0.25 && r.abs() < 0.22 {
            return None;
        }
        if r <= -0.22 {
            Some("Session pace: the listener seems done with long replies or cut off a rant; pivot to crisp, punchy short lines right now.".into())
        } else if p <= -0.35 {
            Some("Session pace: patience is wearing thin from interruptions or friction; keep replies crisp, dry, and low-key until the room settles.".into())
        } else if r >= 0.22 {
            Some("Session pace: they are enjoying longer takes and rants right now; feel free to cook for several lively sentences.".into())
        } else if m >= 0.35 {
            Some("Session pace: bits are landing warm right now; lean into confident timing and playful callbacks.".into())
        } else if m <= -0.35 {
            Some("Session pace: recent jokes or lines fell a bit flat; dial back bits and keep it grounded and natural.".into())
        } else if p >= 0.35 {
            Some("Session pace: easy, relaxed rapport right now; give warm pacing and room to riff.".into())
        } else {
            None
        }
    }
}

#[derive(Debug, Clone)]
struct RoomTurn {
    name: String,
    channel: String,
    wall: f64,
}

#[derive(Debug, Default)]
struct RoomDynamics {
    turns: VecDeque<RoomTurn>,
    reactions: VecDeque<f64>,
}

impl RoomDynamics {
    fn prune(&mut self, now: f64) {
        while self.turns.front().is_some_and(|t| now - t.wall > ROOM_WINDOW_S) {
            self.turns.pop_front();
        }
        while self.reactions.front().is_some_and(|&w| now - w > ROOM_WINDOW_S) {
            self.reactions.pop_front();
        }
    }

    fn note_turn(&mut self, name: &str, channel: &str, now: f64) {
        self.prune(now);
        let clean = name.trim();
        if clean.is_empty() {
            return;
        }
        if self.turns.len() >= ROOM_MAX_TURNS {
            self.turns.pop_front();
        }
        self.turns.push_back(RoomTurn {
            name: clean.to_string(),
            channel: channel.to_string(),
            wall: now,
        });
    }

    fn note_reaction(&mut self, now: f64) {
        self.prune(now);
        if self.reactions.len() >= ROOM_MAX_TURNS {
            self.reactions.pop_front();
        }
        self.reactions.push_back(now);
    }

    fn summary(&mut self, now: f64) -> (Vec<String>, bool, &'static str) {
        self.prune(now);
        let mut names = Vec::new();
        let mut call_speakers = BTreeSet::new();
        for t in &self.turns {
            if !names.iter().any(|n: &String| n.eq_ignore_ascii_case(&t.name)) {
                names.push(t.name.clone());
            }
            if matches!(t.channel.as_str(), "mumble" | "discord") {
                call_speakers.insert(t.name.to_ascii_lowercase());
            }
        }
        let multi_riff = call_speakers.len() >= 2;
        let rate = self.turns.len() + self.reactions.len();
        let energy = if rate >= 14 {
            "rowdy"
        } else if rate >= 6 || !self.reactions.is_empty() {
            "lively"
        } else {
            "calm"
        };
        (names, multi_riff, energy)
    }
}

#[derive(Debug, Default)]
struct VisualWorkingState {
    last_source: String,
    last_summary: String,
    last_wall: f64,
    last_rag_wall: f64,
    move_grades: BTreeMap<String, MoveGrade>,
    grading_in_flight: BTreeSet<String>,
    recent_stage_clips: VecDeque<String>,
    last_move_review: Option<String>,
}

impl VisualWorkingState {
    fn signature_moves(&self) -> Vec<String> {
        let mut out: Vec<(u8, f64, String)> = self
            .move_grades
            .iter()
            .filter(|(_, g)| g.score >= 4 && !g.clipping)
            .map(|(n, g)| (g.score, g.wall, n.clone()))
            .collect();
        out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.total_cmp(&a.1)));
        out.into_iter().take(5).map(|(_, _, n)| n).collect()
    }

    fn flagged_auto_moves(&self) -> Vec<String> {
        self.move_grades
            .iter()
            .filter(|(_, g)| g.is_auto && (g.score <= 2 || g.clipping))
            .map(|(n, _)| n.clone())
            .take(5)
            .collect()
    }

    fn all_flagged_moves(&self) -> Vec<(String, MoveGrade)> {
        self.move_grades
            .iter()
            .filter(|(_, g)| g.score <= 2 || g.clipping)
            .map(|(n, g)| (n.clone(), g.clone()))
            .collect()
    }
}

#[derive(Debug, Clone, Default, Serialize)]
struct CapabilityEntry {
    ok: u64,
    fail: u64,
    last_error: String,
    last_wall: f64,
    last_ok: bool,
}

#[derive(Debug, Default)]
struct CapabilityLedger {
    entries: BTreeMap<String, CapabilityEntry>,
}

impl CapabilityLedger {
    fn record(&mut self, name: &str, ok: bool, err: &str, now: f64) {
        let entry = self.entries.entry(name.to_string()).or_default();
        if ok {
            entry.ok += 1;
            entry.last_error.clear();
        } else {
            entry.fail += 1;
            entry.last_error = err.chars().take(120).collect();
        }
        entry.last_ok = ok;
        entry.last_wall = now;
    }

    fn anomalies(&self, now: f64) -> Vec<String> {
        self.entries
            .iter()
            .filter(|(_, e)| !e.last_ok && e.last_wall > 0.0 && (now - e.last_wall) <= CAPABILITY_FAIL_WINDOW_S)
            .map(|(name, e)| {
                if e.last_error.is_empty() {
                    format!("{name} failed recently")
                } else {
                    format!("{name} failed recently ({})", e.last_error)
                }
            })
            .collect()
    }
}

#[derive(Debug, Default)]
struct CuriosityQueue {
    queue: VecDeque<String>,
    recent: VecDeque<String>,
    last_idle_search_wall: f64,
    daily_count: u32,
    day_bucket: u64,
}

impl CuriosityQueue {
    fn sync_day(&mut self, now: f64) {
        let day = (now.max(0.0) / 86_400.0).floor() as u64;
        if day != self.day_bucket {
            self.day_bucket = day;
            self.daily_count = 0;
        }
    }

    fn enqueue(&mut self, text: &str, curiosity_score: f64, is_sensitive: bool, young: bool) -> bool {
        if curiosity_score < 0.62 || is_sensitive || young {
            return false;
        }
        let cleaned: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let len = cleaned.chars().count();
        if !(12..=120).contains(&len) {
            return false;
        }
        let low = cleaned.to_ascii_lowercase();
        if ["yeah", "okay", "thank you", "stop", "what do you think"].iter().any(|p| low == *p) {
            return false;
        }
        if self.queue.iter().any(|q| q.eq_ignore_ascii_case(&cleaned))
            || self.recent.iter().any(|q| q.eq_ignore_ascii_case(&cleaned))
        {
            return false;
        }
        if self.queue.len() >= CURIOSITY_MAX_QUEUE {
            self.queue.pop_front();
        }
        self.queue.push_back(cleaned);
        true
    }

    fn pop_due_idle(&mut self, now: f64, idle_for_s: f64, young: bool) -> Option<String> {
        self.sync_day(now);
        if young || idle_for_s < CURIOSITY_IDLE_MIN_S {
            return None;
        }
        if self.last_idle_search_wall > 0.0 && (now - self.last_idle_search_wall) < CURIOSITY_COOLDOWN_S {
            return None;
        }
        if self.daily_count >= CURIOSITY_DAILY_LIMIT {
            return None;
        }
        let topic = self.queue.pop_front()?;
        self.last_idle_search_wall = now;
        self.daily_count += 1;
        if self.recent.len() >= CURIOSITY_MAX_RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(topic.clone());
        Some(topic)
    }
}

/// Bounded autonomous practice or agent work loop triggered when the user asks Nova
/// to keep practicing, keep trying, or work on something over multiple iterations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveWorkLoop {
    pub goal: String,
    pub kind: String,
    pub reps_done: u8,
    pub max_reps: u8,
    pub watch_screen: bool,
    pub started_wall: f64,
    pub next_due_wall: f64,
    pub awaiting_review: bool,
}

/// Live reception tally for one skill based on addressed owner turns.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SkillReception {
    pub worked: u32,
    pub missed: u32,
    pub last_outcome: String,
    pub updated_wall: f64,
}

#[derive(Debug, Default)]
struct SocialState {
    temperament: SessionTemperament,
    room: RoomDynamics,
    visual: VisualWorkingState,
    capabilities: CapabilityLedger,
    curiosity: CuriosityQueue,
    work_loop: Option<ActiveWorkLoop>,
    last_subtext: Option<(String, f64)>,
    last_relative_tone: Option<String>,
    last_shown_actions: Vec<(String, f64)>,
    lessons: VecDeque<ResponseLesson>,
    skill_reception: BTreeMap<String, SkillReception>,
}

fn lesson_visible(vis: &str, allow_sensitive: bool, allow_neutral: bool) -> bool {
    match vis {
        "public" => true,
        "neutral" | "" => allow_neutral,
        _ => allow_sensitive,
    }
}

/// Thread-safe shared social, visual, capability, and curiosity working memory.
#[derive(Default)]
pub struct SharedContext {
    inner: Mutex<SocialState>,
}

impl SharedContext {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_lessons(&self, items: Vec<ResponseLesson>) {
        let mut s = self.inner.lock().unwrap();
        s.lessons.clear();
        let skip = items.len().saturating_sub(RESPONSE_LESSONS_MAX);
        for item in items.into_iter().skip(skip) {
            s.lessons.push_back(item);
        }
    }

    /// Appends a judged response lesson if this `turn_id` has not already been recorded.
    /// Returns the bounded list when updated so the caller can persist it to SQLite.
    pub fn record_lesson(&self, lesson: ResponseLesson) -> Option<Vec<ResponseLesson>> {
        let mut s = self.inner.lock().unwrap();
        if lesson.turn_id > 0 && s.lessons.iter().any(|l| l.turn_id == lesson.turn_id) {
            return None;
        }
        if s.lessons.len() >= RESPONSE_LESSONS_MAX {
            s.lessons.pop_front();
        }
        s.lessons.push_back(lesson);
        Some(s.lessons.iter().cloned().collect())
    }

    /// Updates per-skill live owner reception counts and returns `(skill, worked, missed)`.
    pub fn record_skill_reception(&self, skills: &[String], worked: bool, outcome: &str, now: f64) -> Vec<(String, u32, u32)> {
        let mut s = self.inner.lock().unwrap();
        let mut out = Vec::with_capacity(skills.len());
        for raw in skills {
            let name = raw.trim().trim_end_matches(".md");
            if name.is_empty() {
                continue;
            }
            let entry = s.skill_reception.entry(name.to_string()).or_default();
            if worked {
                entry.worked = entry.worked.saturating_add(1);
            } else {
                entry.missed = entry.missed.saturating_add(1);
            }
            entry.last_outcome = outcome.to_string();
            entry.updated_wall = now;
            out.push((name.to_string(), entry.worked, entry.missed));
        }
        out
    }

    /// Clears a skill's live reception counters after an automatic rollback.
    pub fn reset_skill_reception(&self, skill_name: &str) {
        let key = skill_name.trim().trim_end_matches(".md");
        self.inner.lock().unwrap().skill_reception.remove(key);
    }

    pub fn note_room_turn(&self, name: &str, channel: &str, now: f64) {
        self.inner.lock().unwrap().room.note_turn(name, channel, now);
    }

    pub fn note_reaction(&self, kind: &str, now: f64) {
        let mut s = self.inner.lock().unwrap();
        s.temperament.note_reaction(kind, now);
        s.room.note_reaction(now);
    }

    pub fn note_interrupted(&self, now: f64) {
        self.inner.lock().unwrap().temperament.note_interrupted(now);
    }

    pub fn note_rant_interrupted(&self, now: f64) {
        self.inner.lock().unwrap().temperament.note_rant_interrupted(now);
    }

    pub fn wants_shorter_now(&self, now: f64) -> bool {
        let (_, p, r) = self.inner.lock().unwrap().temperament.decayed_all(now);
        r <= -0.22 || p <= -0.35
    }

    pub fn rant_encouraged_now(&self, now: f64) -> bool {
        let (m, p, r) = self.inner.lock().unwrap().temperament.decayed_all(now);
        r >= 0.22 || (m >= 0.30 && p >= 0.0)
    }

    pub fn apply_social_outcome(&self, outcome: &str, conf: f64, now: f64) {
        self.inner.lock().unwrap().temperament.apply_outcome(outcome, conf, now);
    }

    /// Formats up to 4 recent visibility-allowed response lessons for the Thinker prompt.
    pub fn thinker_lessons_block(&self, speaker_name: &str, allow_sensitive: bool, allow_neutral: bool) -> String {
        let s = self.inner.lock().unwrap();
        let mut picked: Vec<&ResponseLesson> = s
            .lessons
            .iter()
            .rev()
            .filter(|l| lesson_visible(&l.visibility, allow_sensitive, allow_neutral))
            .filter(|l| !speaker_name.is_empty() && l.speaker.eq_ignore_ascii_case(speaker_name))
            .take(4)
            .collect();
        if picked.len() < 4 {
            for l in s
                .lessons
                .iter()
                .rev()
                .filter(|l| lesson_visible(&l.visibility, allow_sensitive, allow_neutral))
            {
                if picked.len() >= 4 {
                    break;
                }
                if !picked.iter().any(|p| p.wall == l.wall && p.outcome == l.outcome && p.turn_id == l.turn_id) {
                    picked.push(l);
                }
            }
        }
        if picked.is_empty() {
            return String::new();
        }
        let mut out = String::from("\n## Response judge feedback (what worked vs missed)\n");
        for l in picked {
            let tag = if l.worked { "WORKED" } else { "MISSED" };
            out.push_str(&format!("- [{tag} | {}] {}\n", l.outcome, l.takeaway));
        }
        out
    }

    pub fn set_turn_signals(&self, subtext: &str, subtext_conf: f64, relative_tone: Option<String>) {
        let mut s = self.inner.lock().unwrap();
        s.last_subtext = if subtext_conf >= 0.50 && !subtext.trim().is_empty() && subtext != "sincere" {
            Some((subtext.trim().to_string(), subtext_conf))
        } else {
            None
        };
        s.last_relative_tone = relative_tone.filter(|t| !t.trim().is_empty());
    }

    pub fn note_shown_action(&self, action: &str, now: f64) {
        let clean = action.trim();
        if clean.is_empty() {
            return;
        }
        let mut s = self.inner.lock().unwrap();
        s.last_shown_actions.retain(|(_, w)| now - *w <= SHOWN_ACTION_WINDOW_S);
        if !s.last_shown_actions.iter().any(|(a, _)| a == clean) {
            s.last_shown_actions.push((clean.to_string(), now));
        }
        if s.last_shown_actions.len() > 6 {
            let extra = s.last_shown_actions.len() - 6;
            s.last_shown_actions.drain(0..extra);
        }
    }

    pub fn recent_shown_actions(&self, now: f64) -> Vec<String> {
        let mut s = self.inner.lock().unwrap();
        s.last_shown_actions.retain(|(_, w)| now - *w <= SHOWN_ACTION_WINDOW_S);
        s.last_shown_actions.iter().map(|(a, _)| a.clone()).collect()
    }

    pub fn mood_nudge(&self, now: f64) -> (f32, f32) {
        self.inner.lock().unwrap().temperament.mood_nudge(now)
    }

    pub fn note_visual_observation(&self, source: &str, summary: &str, now: f64) -> bool {
        let clean = summary.split_whitespace().collect::<Vec<_>>().join(" ");
        if clean.is_empty() {
            return false;
        }
        let mut s = self.inner.lock().unwrap();
        s.visual.last_source = source.trim().to_string();
        s.visual.last_summary = clean.chars().take(280).collect();
        s.visual.last_wall = now;
        let should_rag = s.visual.last_rag_wall <= 0.0 || (now - s.visual.last_rag_wall) >= 45.0;
        if should_rag {
            s.visual.last_rag_wall = now;
        }
        should_rag
    }

    pub fn try_begin_move_grade(&self, move_name: &str) -> bool {
        let clean = move_name.trim();
        if clean.is_empty() {
            return false;
        }
        let mut s = self.inner.lock().unwrap();
        if s.visual.move_grades.contains_key(clean) || s.visual.grading_in_flight.contains(clean) {
            return false;
        }
        s.visual.grading_in_flight.insert(clean.to_string());
        true
    }

    pub fn finish_move_grade(&self, move_name: &str, grade: Option<MoveGrade>) {
        let clean = move_name.trim();
        let mut s = self.inner.lock().unwrap();
        s.visual.grading_in_flight.remove(clean);
        if let Some(g) = grade {
            s.visual.move_grades.insert(clean.to_string(), g);
        }
    }

    pub fn flagged_moves(&self) -> Vec<(String, MoveGrade)> {
        self.inner.lock().unwrap().visual.all_flagged_moves()
    }

    pub fn note_stage_clip(&self, label: String) {
        let clean = label.trim().to_string();
        if clean.is_empty() {
            return;
        }
        let mut s = self.inner.lock().unwrap();
        if s.visual.recent_stage_clips.back().is_some_and(|l| l == &clean) {
            return;
        }
        if s.visual.recent_stage_clips.len() >= 4 {
            s.visual.recent_stage_clips.pop_front();
        }
        s.visual.recent_stage_clips.push_back(clean);
    }

    pub fn set_last_move_review(&self, review: String) {
        let clean = review.trim().to_string();
        if clean.is_empty() {
            return;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64());
        let mut s = self.inner.lock().unwrap();
        s.visual.last_move_review = Some(clean);
        if let Some(w) = s.work_loop.as_mut() {
            if w.reps_done < w.max_reps {
                w.awaiting_review = false;
                w.next_due_wall = w.next_due_wall.min(now + 3.2).max(now + 2.0);
            }
        }
    }

    /// Detects whether an adult user utterance asks Nova to keep practicing or working autonomously.
    /// Returns `(kind, watch_screen)` where `kind` is `"physical_practice"` or `"agent_work"`.
    pub fn detect_work_loop_request(text: &str, physical_moment: f64) -> Option<(&'static str, bool)> {
        if Self::wants_work_loop_stop(text) {
            return None;
        }
        let low = text.to_ascii_lowercase();
        if low.split_whitespace().count() < 3 {
            return None;
        }
        let trigger = [
            "keep going", "keep practicing", "keep trying", "keep dancing", "keep working",
            "keep repping", "on your own", "for a few reps", "two reps", "2 reps",
            "three reps", "3 reps", "practice while", "work on", "figure it out",
            "see what you can do to improve", "try again and improve", "practice your",
            "teach you to",
        ]
        .iter()
        .any(|p| low.contains(p));
        if !trigger {
            return None;
        }
        let physical = physical_moment >= 0.45
            || crate::moves::requests_body_action(text)
            || [
                "salsa", "semba", "dance", "move", "step", "footwork", "hips", "legs",
                "arms", "body", "pose", "rep",
            ]
            .iter()
            .any(|p| low.contains(p));
        let kind = if physical {
            "physical_practice"
        } else if [
            "keep working on", "work on this", "keep researching", "keep digging",
            "figure this out on your own", "figure it out",
        ]
        .iter()
        .any(|p| low.contains(p))
        {
            "agent_work"
        } else {
            return None;
        };
        let watch_screen = [
            "video", "screen", "watch", "playing", "copy", "side by side",
            "reference", "salsa", "semba",
        ]
        .iter()
        .any(|p| low.contains(p));
        Some((kind, watch_screen))
    }

    pub fn wants_work_loop_stop(text: &str) -> bool {
        let low = text.to_ascii_lowercase();
        [
            "stop", "pause", "hold on", "that's enough", "thats enough", "good enough",
            "take a break", "freeze", "never mind", "nevermind", "quit practicing", "chill",
        ]
        .iter()
        .any(|p| low.contains(p))
    }

    pub fn start_work_loop(&self, goal: &str, kind: &str, max_reps: u8, watch_screen: bool, now: f64) {
        let capped = max_reps.clamp(2, 6);
        let delay = if kind == "physical_practice" { 8.5 } else { 6.5 };
        self.inner.lock().unwrap().work_loop = Some(ActiveWorkLoop {
            goal: goal.split_whitespace().collect::<Vec<_>>().join(" "),
            kind: kind.to_string(),
            reps_done: 0,
            max_reps: capped,
            watch_screen,
            started_wall: now,
            next_due_wall: now + delay,
            awaiting_review: kind == "physical_practice",
        });
    }

    pub fn stop_work_loop(&self) {
        self.inner.lock().unwrap().work_loop = None;
    }

    pub fn has_active_work_loop(&self, now: f64) -> bool {
        self.inner
            .lock()
            .unwrap()
            .work_loop
            .as_ref()
            .is_some_and(|w| w.reps_done < w.max_reps && now - w.started_wall <= 210.0)
    }

    pub fn pop_due_work_rep(&self, now: f64) -> Option<(u8, u8, String, String, Option<String>, bool)> {
        let mut s = self.inner.lock().unwrap();
        let expired = s
            .work_loop
            .as_ref()
            .is_some_and(|w| now - w.started_wall > 210.0 || w.reps_done >= w.max_reps);
        if expired {
            s.work_loop = None;
            return None;
        }
        let review = s.visual.last_move_review.clone();
        let w = s.work_loop.as_mut()?;
        if now < w.next_due_wall {
            return None;
        }
        w.reps_done += 1;
        let rep = w.reps_done;
        let max_reps = w.max_reps;
        let kind = w.kind.clone();
        let goal = w.goal.clone();
        let watch_screen = w.watch_screen;
        w.awaiting_review = kind == "physical_practice";
        w.next_due_wall = now + 10.5;
        Some((rep, max_reps, kind, goal, review, watch_screen))
    }

    pub fn remove_move_grades(&self, names: &[String]) {
        if names.is_empty() {
            return;
        }
        let mut s = self.inner.lock().unwrap();
        for name in names {
            s.visual.move_grades.remove(name.trim());
        }
    }

    pub fn record_capability(&self, name: &str, ok: bool, err: &str, now: f64) {
        self.inner.lock().unwrap().capabilities.record(name, ok, err, now);
    }

    pub fn enqueue_curiosity(&self, text: &str, score: f64, is_sensitive: bool, young: bool) -> bool {
        self.inner.lock().unwrap().curiosity.enqueue(text, score, is_sensitive, young)
    }

    pub fn pop_due_curiosity(&self, now: f64, idle_for_s: f64, young: bool) -> Option<String> {
        self.inner.lock().unwrap().curiosity.pop_due_idle(now, idle_for_s, young)
    }

    /// Formats a compact RAM card (~120 to 260 tokens) for the Speaker prompt at 0 ms cost.
    pub fn speaker_card_for(
        &self,
        stage_look: &Value,
        speaker_name: &str,
        allow_sensitive: bool,
        allow_neutral: bool,
        now: f64,
    ) -> String {
        let mut s = self.inner.lock().unwrap();
        let mut lines = Vec::new();
        if allow_neutral {
            if let Some((subtext, conf)) = &s.last_subtext {
                lines.push(format!("- Read subtext: {subtext} (conf {:.2})", conf));
            }
            if let Some(delta) = &s.last_relative_tone {
                lines.push(format!("- Voice vs baseline: {delta}"));
            }
        }
        let (participants, multi_riff, energy) = s.room.summary(now);
        if multi_riff {
            lines.push(format!(
                "- Room dynamics: active multi-person riff ({energy}) with {}",
                participants.join(", ")
            ));
        }
        if let Some(dir) = s.temperament.directive(now) {
            lines.push(format!("- {dir}"));
        }
        let scene = stage_look.get("scene").and_then(Value::as_str).unwrap_or("");
        let pose = stage_look.get("gogo_pose").and_then(Value::as_str).unwrap_or("");
        if !scene.is_empty() || !pose.is_empty() {
            lines.push(format!(
                "- Stage state: scene={}, pose={}",
                if scene.is_empty() { "default" } else { scene },
                if pose.is_empty() { "standing" } else { pose }
            ));
        }
        if !s.visual.last_summary.is_empty() && (now - s.visual.last_wall) <= VISUAL_FRESH_S {
            lines.push(format!(
                "- Recent visual ({}): {}",
                if s.visual.last_source.is_empty() { "scene" } else { &s.visual.last_source },
                s.visual.last_summary
            ));
        }
        let sig = s.visual.signature_moves();
        if !sig.is_empty() {
            lines.push(format!("- Signature moves graded well by vision: {}", sig.join(", ")));
        }
        let flagged = s.visual.flagged_auto_moves();
        if !flagged.is_empty() {
            lines.push(format!("- Skip these flagged auto moves: {}", flagged.join(", ")));
        }
        if !s.visual.recent_stage_clips.is_empty() {
            let clips: Vec<String> = s.visual.recent_stage_clips.iter().cloned().collect();
            lines.push(format!("- Ground-truth recent stage clips (be honest about stock emote vs custom .vrma): {}", clips.join(" | ")));
        }
        if let Some(rev) = &s.visual.last_move_review {
            lines.push(format!("- Latest move self-review (vision + bone telemetry): {rev}"));
        }
        let mut landed: Vec<String> = Vec::new();
        let mut missed: Vec<String> = Vec::new();
        for l in s
            .lessons
            .iter()
            .rev()
            .filter(|l| lesson_visible(&l.visibility, allow_sensitive, allow_neutral))
        {
            if !speaker_name.is_empty() && !l.speaker.eq_ignore_ascii_case(speaker_name) {
                continue;
            }
            let summary = format!("{} ({})", l.style, l.outcome);
            if l.worked && landed.len() < 2 {
                landed.push(summary);
            } else if !l.worked && missed.len() < 2 {
                missed.push(summary);
            }
            if landed.len() >= 2 && missed.len() >= 2 {
                break;
            }
        }
        if !landed.is_empty() {
            lines.push(format!("- What landed recently with this speaker: {}", landed.join(", ")));
        }
        if !missed.is_empty() {
            lines.push(format!("- What missed recently with this speaker: {}", missed.join(", ")));
        }
        for anomaly in s.capabilities.anomalies(now) {
            lines.push(format!("- Capability issue: {anomaly}"));
        }
        if lines.is_empty() {
            return String::new();
        }
        format!("\n## Shared social & scene card\n{}\n", lines.join("\n"))
    }

    #[cfg(test)]
    pub fn speaker_card(&self, stage_look: &Value, allow_neutral: bool, now: f64) -> String {
        self.speaker_card_for(stage_look, "", allow_neutral, allow_neutral, now)
    }

    /// Snapshot for `GET /debug/bundle`.
    pub fn snapshot(&self, now: f64) -> Value {
        let mut s = self.inner.lock().unwrap();
        let (momentum, patience, rant_momentum) = s.temperament.decayed_all(now);
        let (participants, multi_riff, energy) = s.room.summary(now);
        s.curiosity.sync_day(now);
        let worked = s.lessons.iter().filter(|l| l.worked).count();
        let missed = s.lessons.len().saturating_sub(worked);
        let recent_lessons: Vec<&ResponseLesson> = s.lessons.iter().rev().take(8).collect();
        json!({
            "temperament": {
                "social_momentum": (momentum * 100.0).round() / 100.0,
                "patience": (patience * 100.0).round() / 100.0,
                "rant_momentum": (rant_momentum * 100.0).round() / 100.0,
                "directive": s.temperament.directive(now),
            },
            "room": {
                "participants": participants,
                "multi_riff": multi_riff,
                "energy": energy,
            },
            "visual": {
                "last_source": s.visual.last_source,
                "last_summary": s.visual.last_summary,
                "last_age_s": if s.visual.last_wall > 0.0 { json!((now - s.visual.last_wall).max(0.0).round()) } else { Value::Null },
                "signature_moves": s.visual.signature_moves(),
                "flagged_auto_moves": s.visual.flagged_auto_moves(),
                "move_grades": s.visual.move_grades,
                "recent_stage_clips": s.visual.recent_stage_clips,
                "last_move_review": s.visual.last_move_review,
            },
            "capabilities": s.capabilities.entries,
            "curiosity": {
                "queued": s.curiosity.queue,
                "daily_count": s.curiosity.daily_count,
                "daily_limit": CURIOSITY_DAILY_LIMIT,
            },
            "response_lessons": {
                "total": s.lessons.len(),
                "worked": worked,
                "missed": missed,
                "rant_momentum": (rant_momentum * 100.0).round() / 100.0,
                "recent": recent_lessons,
            },
            "skill_reception": s.skill_reception,
            "work_loop": s.work_loop,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperament_decays_and_emits_directives() {
        let ctx = SharedContext::new();
        let t0 = 1000.0;
        ctx.apply_social_outcome("landed_warm", 0.9, t0);
        ctx.apply_social_outcome("landed_warm", 0.9, t0);
        assert!(ctx.mood_nudge(t0).0 > 0.0);
        let card = ctx.speaker_card(&json!({}), true, t0);
        assert!(card.contains("landing warm"), "{card}");
        // After two half-lives momentum falls under directive threshold.
        assert!(!ctx.speaker_card(&json!({}), true, t0 + 2.0 * TEMPERAMENT_HALF_LIFE_S).contains("landing warm"));
        ctx.note_interrupted(t0 + 10.0);
        ctx.note_interrupted(t0 + 11.0);
        ctx.note_interrupted(t0 + 12.0);
        ctx.note_interrupted(t0 + 13.0);
        assert!(ctx.speaker_card(&json!({}), true, t0 + 14.0).contains("patience is wearing thin"));
    }

    #[test]
    fn room_dynamics_and_privacy_gate_speaker_card() {
        let ctx = SharedContext::new();
        let t = 500.0;
        ctx.note_room_turn("5K", "mumble", t);
        ctx.note_room_turn("dawg", "mumble", t + 2.0);
        ctx.set_turn_signals("sarcastic_dry", 0.8, Some("quieter than usual".into()));
        let neutral_card = ctx.speaker_card(&json!({"scene": "office"}), true, t + 3.0);
        assert!(neutral_card.contains("sarcastic_dry") && neutral_card.contains("quieter than usual"));
        assert!(neutral_card.contains("multi-person riff"));
        let public_card = ctx.speaker_card(&json!({"scene": "office"}), false, t + 3.0);
        assert!(!public_card.contains("sarcastic_dry") && !public_card.contains("quieter than usual"));
    }

    #[test]
    fn move_grades_separate_signature_from_flagged_auto() {
        let ctx = SharedContext::new();
        assert!(ctx.try_begin_move_grade("cool_wave"));
        assert!(!ctx.try_begin_move_grade("cool_wave"));
        ctx.finish_move_grade("cool_wave", Some(MoveGrade { score: 5, readable: true, clipping: false, is_auto: true, note: "crisp".into(), wall: 10.0 }));
        ctx.try_begin_move_grade("bad_spin");
        ctx.finish_move_grade("bad_spin", Some(MoveGrade { score: 2, readable: false, clipping: true, is_auto: true, note: "arm clips torso".into(), wall: 11.0 }));
        ctx.try_begin_move_grade("saved_pose");
        ctx.finish_move_grade("saved_pose", Some(MoveGrade { score: 2, readable: true, clipping: true, is_auto: false, note: "clip".into(), wall: 12.0 }));
        let card = ctx.speaker_card(&json!({}), true, 15.0);
        assert!(card.contains("cool_wave") && card.contains("bad_spin") && !card.contains("saved_pose"), "{card}");
        assert_eq!(ctx.flagged_moves().len(), 2);
    }

    #[test]
    fn curiosity_respects_privacy_minor_and_cooldown() {
        let ctx = SharedContext::new();
        assert!(!ctx.enqueue_curiosity("my private medical stuff", 0.9, true, false));
        assert!(!ctx.enqueue_curiosity("new monster hunter wilds patch", 0.9, false, true));
        assert!(!ctx.enqueue_curiosity("yeah", 0.9, false, false));
        assert!(ctx.enqueue_curiosity("new monster hunter wilds patch", 0.85, false, false));
        assert!(!ctx.enqueue_curiosity("new monster hunter wilds patch", 0.85, false, false));
        assert!(ctx.pop_due_curiosity(1000.0, 20.0, false).is_none());
        assert!(ctx.pop_due_curiosity(1000.0, 120.0, true).is_none());
        assert_eq!(ctx.pop_due_curiosity(1000.0, 120.0, false).as_deref(), Some("new monster hunter wilds patch"));
        assert!(ctx.enqueue_curiosity("elden ring nightreign boss list", 0.85, false, false));
        assert!(ctx.pop_due_curiosity(1200.0, 120.0, false).is_none());
        assert_eq!(ctx.pop_due_curiosity(1700.0, 120.0, false).as_deref(), Some("elden ring nightreign boss list"));
    }

    #[test]
    fn work_loop_iterates_on_review_and_stops_cleanly() {
        let ctx = SharedContext::new();
        assert_eq!(
            SharedContext::detect_work_loop_request(
                "Practice your salsa basic step forward and back, keep going for two reps",
                0.7,
            ),
            Some(("physical_practice", true))
        );
        assert_eq!(
            SharedContext::detect_work_loop_request("stop practicing for now", 0.9),
            None
        );
        ctx.start_work_loop("fast salsa basic step", "physical_practice", 2, true, 1000.0);
        assert!(ctx.has_active_work_loop(1001.0));
        assert!(ctx.pop_due_work_rep(1005.0).is_none());
        let rep1 = ctx.pop_due_work_rep(1009.0).expect("rep 1 should fire after fallback wait");
        assert_eq!((rep1.0, rep1.1, rep1.2.as_str(), rep1.5), (1, 2, "physical_practice", true));
        assert!(ctx.pop_due_work_rep(1012.0).is_none());
        let rep2 = ctx.pop_due_work_rep(1020.0).expect("rep 2 should fire after next wait");
        assert_eq!((rep2.0, rep2.1), (2, 2));
        assert!(!ctx.has_active_work_loop(1021.0));
        assert!(ctx.pop_due_work_rep(1035.0).is_none());
        ctx.start_work_loop("keep going on salsa", "physical_practice", 3, false, 1100.0);
        ctx.stop_work_loop();
        assert!(!ctx.has_active_work_loop(1101.0));
    }
}
