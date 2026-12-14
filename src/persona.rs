//! Personality (persona/actor.md), skills (skills/*.md) and mood.

use crate::embed::{cosine, Embed};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

// ---------- personality ----------

/// Re-read every turn, so edits to the file apply on the next reply.
pub fn load_persona(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|_| DEFAULT_PERSONA.to_string())
}

pub const DEFAULT_PERSONA: &str = include_str!("../persona/actor.md");

// ---------- skills ----------

#[derive(Debug, Clone, Serialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub always: bool,
    /// Example things a person might say when this skill applies (`examples: a | b | c`).
    pub examples: Vec<String>,
    pub body: String,
    /// One vector per example (plus the description); a turn matches on the closest one.
    #[serde(skip)]
    pub embs: Vec<Vec<f32>>,
}

/// Parses `---\nname: x\ndescription: y\nalways: true\n---\nbody`.
pub fn parse_skill(text: &str) -> Option<Skill> {
    let rest = text.trim_start().strip_prefix("---")?;
    let (front, body) = rest.split_once("\n---")?;
    let mut s = Skill {
        name: String::new(),
        description: String::new(),
        always: false,
        examples: vec![],
        body: body.trim().to_string(),
        embs: vec![],
    };
    for line in front.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim().trim_matches('"').to_string();
            match k.trim() {
                "name" => s.name = v,
                "description" => s.description = v,
                "always" => s.always = v == "true",
                "examples" => s.examples = v.split('|').map(|e| e.trim().to_string()).filter(|e| !e.is_empty()).collect(),
                _ => {}
            }
        }
    }
    (!s.name.is_empty() && !s.description.is_empty()).then_some(s)
}

pub struct Skills {
    dir: PathBuf,
    stamp: Option<SystemTime>,
    pub list: Vec<Skill>,
}

impl Skills {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), stamp: None, list: vec![] }
    }

    fn newest_change(&self) -> Option<SystemTime> {
        let entries = std::fs::read_dir(&self.dir).ok()?;
        let dir_time = std::fs::metadata(&self.dir).and_then(|m| m.modified()).ok();
        entries
            .flatten()
            .filter_map(|e| e.metadata().and_then(|m| m.modified()).ok())
            .chain(dir_time)
            .max()
    }

    /// Reloads (and re-embeds descriptions) only if a skill file changed.
    pub fn refresh(&mut self, embedder: &dyn Embed) -> Result<bool> {
        let stamp = self.newest_change();
        if stamp == self.stamp && !self.list.is_empty() {
            return Ok(false);
        }
        let mut list = vec![];
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "md")).collect();
            paths.sort();
            for p in paths {
                if let Some(mut s) = std::fs::read_to_string(&p).ok().as_deref().and_then(parse_skill) {
                    s.embs.push(embedder.embed(&s.description)?);
                    for ex in &s.examples {
                        s.embs.push(embedder.embed(ex)?);
                    }
                    list.push(s);
                }
            }
        }
        self.list = list;
        self.stamp = stamp;
        Ok(true)
    }

    /// Scores every non-always skill by its closest example/description cosine similarity, sorted descending.
    pub fn score_all(&self, turn_emb: &[f32]) -> Vec<(&Skill, f32)> {
        let best = |s: &Skill| s.embs.iter().map(|e| cosine(e, turn_emb)).fold(f32::MIN, f32::max);
        let mut scored: Vec<_> = self.list.iter().filter(|s| !s.always).map(|s| (s, best(s))).collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        scored
    }

    /// Always-on skills, plus the best `max` matches with similarity >= `min_similarity`.
    pub fn select(&self, turn_emb: &[f32], max: usize, min_similarity: f32) -> Vec<(&Skill, f32)> {
        let mut out: Vec<_> = self.list.iter().filter(|s| s.always).map(|s| (s, 1.0)).collect();
        out.extend(self.score_all(turn_emb).into_iter().filter(|(_, sim)| *sim >= min_similarity).take(max));
        out
    }
}

// ---------- mood ----------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Mood {
    /// -1 (unhappy) .. 1 (happy)
    pub valence: f32,
    /// 0 (calm, tired) .. 1 (excited)
    pub energy: f32,
    pub label: String,
    pub reason: String,
    /// Unix time of the last change.
    pub updated: f64,
    /// Session ID that owns `reason`; cleared when a new session starts.
    pub session: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct MoodChange {
    pub valence_delta: f32,
    pub energy_delta: f32,
    pub label: String,
    pub reason: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MoodConfig {
    pub baseline_valence: f32,
    pub baseline_energy: f32,
    pub baseline_label: String,
    /// Time for mood to drift halfway back to baseline.
    pub half_life_s: f64,
    /// Largest change one reply can make.
    pub max_step: f32,
}

impl Default for MoodConfig {
    fn default() -> Self {
        Self { baseline_valence: 0.3, baseline_energy: 0.55, baseline_label: "cheerful".into(), half_life_s: 900.0, max_step: 0.1 }
    }
}

impl Mood {
    pub fn baseline(cfg: &MoodConfig, now: f64) -> Self {
        Self {
            valence: cfg.baseline_valence,
            energy: cfg.baseline_energy,
            label: cfg.baseline_label.clone(),
            reason: String::new(),
            updated: now,
            session: String::new(),
        }
    }

    /// Drifts back toward baseline: halfway every `half_life_s`.
    pub fn decayed(&self, cfg: &MoodConfig, now: f64) -> Self {
        let k = 0.5f64.powf(((now - self.updated).max(0.0)) / cfg.half_life_s) as f32;
        let mut m = self.clone();
        m.valence = cfg.baseline_valence + (self.valence - cfg.baseline_valence) * k;
        m.energy = cfg.baseline_energy + (self.energy - cfg.baseline_energy) * k;
        if k < 0.25 {
            m.label = cfg.baseline_label.clone();
        }
        m.updated = now;
        m
    }

    pub fn apply(&self, c: &MoodChange, cfg: &MoodConfig, now: f64) -> Self {
        let step = |d: f32| d.clamp(-cfg.max_step, cfg.max_step);
        Self {
            valence: (self.valence + step(c.valence_delta)).clamp(-1.0, 1.0),
            energy: (self.energy + step(c.energy_delta)).clamp(0.0, 1.0),
            label: if c.label.trim().is_empty() { self.label.clone() } else { c.label.trim().to_lowercase() },
            reason: if c.reason.trim().is_empty() { self.reason.clone() } else { c.reason.trim().to_string() },
            updated: now,
            session: self.session.clone(),
        }
    }

    pub fn describe(&self) -> String {
        let r = self.reason.trim();
        if r.is_empty() || r == "default" {
            format!(
                "{} (happiness {:+.2} on -1..1, energy {:.2} on 0..1)",
                self.label, self.valence, self.energy
            )
        } else {
            format!(
                "{} (happiness {:+.2} on -1..1, energy {:.2} on 0..1) because: {}",
                self.label, self.valence, self.energy, r
            )
        }
    }

    pub fn delivery_hint(&self) -> &'static str {
        match (self.valence >= 0.0, self.energy >= 0.5) {
            (true, true) => "upbeat and quick",
            (true, false) => "warm and relaxed",
            (false, true) => "sharp and brisk",
            (false, false) => "low-key and dry",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::FakeEmbed;

    #[test]
    fn skill_front_matter_parses() {
        let s = parse_skill("---\nname: story\ndescription: \"Tell a story\"\nalways: false\nexamples: tell me a story | once upon\n---\nBe vivid.").unwrap();
        assert_eq!(s.examples, vec!["tell me a story", "once upon"]);
        assert_eq!((s.name.as_str(), s.description.as_str(), s.always, s.body.as_str()), ("story", "Tell a story", false, "Be vivid."));
        assert!(parse_skill("no front matter").is_none());
    }

    #[test]
    fn skills_select_always_plus_best_match() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.md"), "---\nname: core\ndescription: house rules\nalways: true\n---\nx").unwrap();
        std::fs::write(dir.path().join("b.md"), "---\nname: games\ndescription: talking about video games and gaming\n---\ny").unwrap();
        std::fs::write(dir.path().join("c.md"), "---\nname: cooking\ndescription: recipes food and cooking\n---\nz").unwrap();
        let mut s = Skills::new(dir.path());
        assert!(s.refresh(&FakeEmbed).unwrap());
        assert!(!s.refresh(&FakeEmbed).unwrap()); // unchanged → no reload
        let q = FakeEmbed.embed("what video games are you gaming lately").unwrap();
        let names: Vec<_> = s.select(&q, 1, 0.1).into_iter().map(|(k, _)| k.name.clone()).collect();
        assert_eq!(names, vec!["core", "games"]);
    }

    #[test]
    fn skills_score_all_returns_sorted_scores_below_cutoff() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.md"), "---\nname: core\ndescription: house rules\nalways: true\n---\nx").unwrap();
        std::fs::write(dir.path().join("b.md"), "---\nname: games\ndescription: video games and gaming\n---\ny").unwrap();
        std::fs::write(dir.path().join("c.md"), "---\nname: cooking\ndescription: recipes food and cooking\n---\nz").unwrap();
        let mut s = Skills::new(dir.path());
        s.refresh(&FakeEmbed).unwrap();
        let q = FakeEmbed.embed("video games").unwrap();

        let all = s.score_all(&q);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].0.name, "games");
        assert_eq!(all[1].0.name, "cooking");
        assert!(all[0].1 >= all[1].1);

        // Even with a cutoff above all scores, score_all still returns every non-always skill,
        // while select filters them out and keeps only always-on skills.
        let selected: Vec<_> = s.select(&q, 2, 0.99).into_iter().map(|(k, _)| k.name.clone()).collect();
        assert_eq!(selected, vec!["core"]);
    }

    #[test]
    fn mood_clamps_and_decays_to_baseline() {
        let cfg = MoodConfig::default();
        let m = Mood::baseline(&cfg, 0.0);
        let big = MoodChange { valence_delta: -5.0, energy_delta: 5.0, label: "Annoyed".into(), reason: "teased".into() };
        let m2 = m.apply(&big, &cfg, 0.0);
        assert!((m2.valence - (cfg.baseline_valence - cfg.max_step)).abs() < 1e-6);
        assert_eq!(m2.label, "annoyed");
        let later = m2.decayed(&cfg, cfg.half_life_s);
        let expected = cfg.baseline_valence - cfg.max_step / 2.0;
        assert!((later.valence - expected).abs() < 1e-4);
        let much_later = m2.decayed(&cfg, cfg.half_life_s * 10.0);
        assert_eq!(much_later.label, cfg.baseline_label);
    }

    #[test]
    fn mood_delivery_hint_maps_quadrants() {
        let m = |valence, energy| Mood { valence, energy, label: "x".into(), reason: "y".into(), updated: 0.0, session: String::new() };
        assert_eq!(m(0.3, 0.7).delivery_hint(), "upbeat and quick");
        assert_eq!(m(0.3, 0.2).delivery_hint(), "warm and relaxed");
        assert_eq!(m(-0.3, 0.7).delivery_hint(), "sharp and brisk");
        assert_eq!(m(-0.3, 0.2).delivery_hint(), "low-key and dry");
    }
}
