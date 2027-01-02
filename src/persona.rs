//! Personality (persona/actor.md), skills (skills/*.md) and mood.
//!
//! Skills are short instructions that go into the prompt when they fit what was said. Each one is
//! found by comparing the embedding of the turn with those of its description and examples. The
//! mood is two numbers that drift back to a baseline, plus a label and a reason for it.

use crate::embed::{cosine, Embed};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

// ---------- personality ----------

/// Reads the personality and appends a sibling `bio.md` when present. It is read again every turn,
/// so edits to either file apply on the next reply. A missing main file gives [`DEFAULT_PERSONA`].
pub fn load_persona(path: &Path) -> String {
    let mut base = std::fs::read_to_string(path).unwrap_or_else(|_| DEFAULT_PERSONA.to_string());
    if let Some(bio_path) = path.parent().map(|d| d.join("bio.md"))
        && let Ok(bio) = std::fs::read_to_string(bio_path)
    {
        let bio = bio.trim();
        if !bio.is_empty() {
            base.push_str("\n\n");
            base.push_str(bio);
        }
    }
    base
}

/// The personality that is built into the program.
pub const DEFAULT_PERSONA: &str = include_str!("../persona/actor.md");

// ---------- skills ----------

/// One skill file.
#[derive(Debug, Clone, Serialize)]
pub struct Skill {
    pub name: String,
    /// What the skill is for, in one sentence. Turns are matched against it as well.
    pub description: String,
    /// In every prompt, whatever was said.
    pub always: bool,
    /// Example things a person might say when this skill applies (`examples: a | b | c`).
    pub examples: Vec<String>,
    /// `kind: motion`: how to do a family of body moves. It goes to the model that writes poses, never into a reply.
    pub motion: bool,
    /// Only for a talking skill: body moves that suit it (`moves: a | b`), see `moves::suits`.
    pub moves: Vec<String>,
    /// The instructions themselves, without the header.
    pub body: String,
    /// One vector per example (plus the description); a turn matches on the closest one.
    #[serde(skip)]
    pub embs: Vec<Vec<f32>>,
}

/// Parses `---\nname: x\ndescription: y\nalways: true\n---\nbody`. `None` without a header, a name
/// or a description. Unknown keys are ignored.
pub fn parse_skill(text: &str) -> Option<Skill> {
    let rest = text.trim_start().strip_prefix("---")?;
    let (front, body) = rest.split_once("\n---")?;
    let mut s = Skill {
        name: String::new(),
        description: String::new(),
        always: false,
        examples: vec![],
        motion: false,
        moves: vec![],
        body: body.trim().to_string(),
        embs: vec![],
    };
    let list = |v: &str| v.split('|').map(|e| e.trim().to_string()).filter(|e| !e.is_empty()).collect();
    for line in front.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim().trim_matches('"').to_string();
            match k.trim() {
                "name" => s.name = v,
                "description" => s.description = v,
                "always" => s.always = v == "true",
                "examples" => s.examples = list(&v),
                "kind" => s.motion = v == "motion",
                "moves" => s.moves = list(&v),
                _ => {}
            }
        }
    }
    (!s.name.is_empty() && !s.description.is_empty()).then_some(s)
}

/// Where skills come from: the folder that ships with Nova, and her own in her data, which
/// outlives a new version. In her own, a file with the same name takes the place of the built-in one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SkillFolders {
    /// The folder that ships with Nova. She never writes there.
    pub built_in: PathBuf,
    /// Empty: she has none.
    pub own: PathBuf,
}

impl<P: Into<PathBuf>> From<P> for SkillFolders {
    fn from(built_in: P) -> Self { Self { built_in: built_in.into(), own: PathBuf::new() } }
}

/// Name, time of the last change and size of every skill file.
type Stamp = Vec<(PathBuf, Option<SystemTime>, u64)>;

impl SkillFolders {
    /// Both folders. An empty `own` means that she has none.
    pub fn new(built_in: impl Into<PathBuf>, own: impl Into<PathBuf>) -> Self { Self { built_in: built_in.into(), own: own.into() } }

    /// The skill files in one folder: both flat `<name>.md` files and portable `<name>/SKILL.md`
    /// directories. In her own folder symlinks are never followed.
    fn paths(&self, own: bool) -> Vec<PathBuf> {
        let dir = if own { &self.own } else { &self.built_in };
        if dir.as_os_str().is_empty() || (own && std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_symlink())) {
            return vec![];
        }
        let mut out = Vec::new();
        for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = f.path();
            let ft = f.file_type();
            let is_dir = ft.as_ref().is_ok_and(|t| t.is_dir());
            let is_file = ft.as_ref().is_ok_and(|t| t.is_file());
            if (!own || is_file) && p.extension().is_some_and(|x| x == "md") {
                out.push(p);
            } else if is_dir {
                let skill_md = p.join("SKILL.md");
                let safe = !own
                    || (std::fs::symlink_metadata(&p).is_ok_and(|m| !m.is_symlink())
                        && std::fs::symlink_metadata(&skill_md).is_ok_and(|m| m.is_file() && !m.is_symlink()));
                if safe && skill_md.is_file() {
                    out.push(skill_md);
                }
            }
        }
        out.sort();
        out
    }

    /// What the files look like now, to notice a change without reading them.
    fn stamp(&self) -> Stamp {
        [false, true].iter().flat_map(|own| self.paths(*own)).map(|p| {
            let m = std::fs::metadata(&p).ok();
            (p, m.as_ref().and_then(|m| m.modified().ok()), m.map_or(0, |m| m.len()))
        }).collect()
    }

    /// File name to text, as she uses them, talking and motion skills. A file of her own that is
    /// not a skill, or a motion skill that breaks a rule for moves, hides nothing.
    pub fn files(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for own in [false, true] {
            for p in self.paths(own) {
                let name = if p.file_name().is_some_and(|n| n == "SKILL.md") {
                    let parent = p.parent().and_then(|d| d.file_name()).unwrap_or_default().to_string_lossy();
                    format!("{parent}.md")
                } else {
                    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
                };
                match std::fs::read_to_string(&p) {
                    Ok(t) if !own || crate::moves::know::usable(&name, &t) => { out.insert(name, t); }
                    Ok(_) => eprintln!("{} is not a skill file, so it is left out", p.display()),
                    Err(e) => eprintln!("Could not read {}: {e}", p.display()),
                }
            }
        }
        out
    }
}

/// The skills of one kind, loaded from the files and ready to match.
pub struct Skills {
    from: SkillFolders,
    /// Which kind it holds: how she moves, or how she talks.
    motion: bool,
    stamp: Stamp,
    /// The skills as they were at the last [`Self::refresh`].
    pub list: Vec<Skill>,
}

impl Skills {
    /// The talking skills. The list stays empty until [`Self::refresh`].
    pub fn new(from: impl Into<SkillFolders>) -> Self {
        Self { from: from.into(), motion: false, stamp: vec![], list: vec![] }
    }

    /// The motion skills instead of the talking ones, from the same folders.
    pub fn motion(from: impl Into<SkillFolders>) -> Self { Self { motion: true, ..Self::new(from) } }

    /// Reloads only if a skill file changed in either folder, and says whether it did. Texts that
    /// stayed keep their vector. When an embedding fails, the old list stays in use.
    pub fn refresh(&mut self, embedder: &dyn Embed) -> Result<bool> {
        let stamp = self.from.stamp();
        if stamp == self.stamp && !self.list.is_empty() {
            return Ok(false);
        }
        let known: HashMap<&str, &Vec<f32>> = self.list.iter()
            .flat_map(|s| std::iter::once(s.description.as_str()).chain(s.examples.iter().map(String::as_str)).zip(&s.embs)).collect();
        let mut list = vec![];
        for mut s in self.from.files().values().filter_map(|t| parse_skill(t)).filter(|s| s.motion == self.motion) {
            for text in std::iter::once(&s.description).chain(&s.examples) {
                s.embs.push(match known.get(text.as_str()) { Some(v) => v.to_vec(), None => embedder.embed(text)? });
            }
            list.push(s);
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
        self.select_with_momentum(turn_emb, max, min_similarity, &[])
    }

    /// Always-on skills, plus the best `max` matches giving a small continuation bonus (+0.08)
    /// to skills active in the previous 2 turns so short follow-ups keep their topic skill.
    pub fn select_with_momentum(
        &self,
        turn_emb: &[f32],
        max: usize,
        min_similarity: f32,
        recent_active: &[String],
    ) -> Vec<(&Skill, f32)> {
        let mut out: Vec<_> = self.list.iter().filter(|s| s.always).map(|s| (s, 1.0)).collect();
        let floor = (min_similarity - 0.08).max(0.58);
        let mut scored: Vec<(&Skill, f32, f32)> = self
            .score_all(turn_emb)
            .into_iter()
            .map(|(s, sim)| {
                let active = recent_active.iter().any(|n| n == &s.name);
                let rank = if active { sim + 0.08 } else { sim };
                (s, sim, rank)
            })
            .filter(|(s, sim, _)| {
                let active = recent_active.iter().any(|n| n == &s.name);
                if active { *sim >= floor } else { *sim >= min_similarity }
            })
            .collect();
        scored.sort_by(|a, b| b.2.total_cmp(&a.2));
        out.extend(scored.into_iter().take(max).map(|(s, sim, _)| (s, sim)));
        out
    }
}

// ---------- mood ----------

/// How she feels. Made by [`Mood::apply`] and kept between replies.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Mood {
    /// -1 (unhappy) .. 1 (happy)
    pub valence: f32,
    /// 0 (calm, tired) .. 1 (excited)
    pub energy: f32,
    /// One word for it, such as `flirty`.
    pub label: String,
    /// What caused it. Empty when nothing in particular did.
    pub reason: String,
    /// Unix time of the last change.
    pub updated: f64,
    /// Session ID that owns `reason`; cleared when a new session starts.
    pub session: String,
}

/// A push to the mood, as a model writes it. The deltas are held to [`MoodConfig::max_step`] when
/// it is applied. An empty label or reason keeps the old one.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct MoodChange {
    pub valence_delta: f32,
    pub energy_delta: f32,
    pub label: String,
    pub reason: String,
}

/// The `[mood]` part of the config.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MoodConfig {
    /// The mood she drifts back to.
    pub baseline_valence: f32,
    /// From 0 to 1.
    pub baseline_energy: f32,
    pub baseline_label: String,
    /// Time for happiness to drift halfway back to baseline.
    pub half_life_s: f64,
    /// The same for energy, which is a passing reaction and settles much sooner.
    pub energy_half_life_s: f64,
    /// Largest change one reply can make.
    pub max_step: f32,
}

impl Default for MoodConfig {
    fn default() -> Self {
        Self { baseline_valence: 0.05, baseline_energy: 0.55, baseline_label: "flirty".into(), half_life_s: 900.0, energy_half_life_s: 35.0, max_step: 0.1 }
    }
}

impl MoodChange {
    /// The thinker looks back at an exchange the speaker already reacted to, so it may calm
    /// her down but not count the same excitement a second time.
    pub fn after_reply(&self) -> Self {
        let valence_delta = if self.valence_delta > 0.0 {
            (self.valence_delta * 0.2).min(0.02)
        } else {
            self.valence_delta
        };
        Self {
            valence_delta,
            energy_delta: self.energy_delta.min(0.0),
            ..self.clone()
        }
    }
}

impl Mood {
    /// How she feels when nothing happened.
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

    /// Drifts back toward baseline: halfway every half life. The label and its reason last as
    /// long as the feeling does: they go once its energy has and her happiness is back as well.
    pub fn decayed(&self, cfg: &MoodConfig, now: f64) -> Self {
        let left = |half_life: f64| 0.5f64.powf((now - self.updated).max(0.0) / half_life.max(0.001)) as f32;
        let (k, ke) = (left(cfg.half_life_s), left(cfg.energy_half_life_s));
        let mut m = self.clone();
        m.valence = cfg.baseline_valence + (self.valence - cfg.baseline_valence) * k;
        m.energy = cfg.baseline_energy + (self.energy - cfg.baseline_energy) * ke;
        if ke < 0.25 && (m.valence - cfg.baseline_valence).abs() < 0.08 {
            m.label = cfg.baseline_label.clone();
            m.reason.clear();
        }
        m.updated = now;
        m
    }

    /// Adds one change to the mood as it is at `now`.
    pub fn apply(&self, c: &MoodChange, cfg: &MoodConfig, now: f64) -> Self {
        // The further she already is from baseline, the less the next push the same way adds, so
        // a run of small moments builds up but cannot pin her to an end. Nudges under 0.1 count
        // for less still, so small talk hardly shows. The way back to baseline is free.
        let push = |from: f32, d: f32, baseline: f32, low: f32, high: f32| {
            let d = d.clamp(-cfg.max_step, cfg.max_step);
            let edge = if d > 0.0 { high } else { low };
            let room = ((edge - from).abs() / (edge - baseline).abs().max(0.01)).min(1.0);
            let delta_from_base = from - baseline;
            let away = delta_from_base * d > 0.0 || (delta_from_base.abs() < 1e-6 && d > 0.0);
            let weight = if away {
                let small = if d < 0.0 { 1.0 } else { (d.abs() / 0.1).min(1.0) };
                room * room * small
            } else if delta_from_base * d < 0.0 {
                // Returning toward baseline from an elevated or low state lands crisply.
                1.25
            } else {
                1.0
            };
            (from + d * weight).clamp(low, high)
        };
        let from = self.decayed(cfg, now);
        let label = c.label.trim().to_lowercase();
        let reason = c.reason.trim();
        Self {
            valence: push(from.valence, c.valence_delta, cfg.baseline_valence, -1.0, 1.0),
            energy: push(from.energy, c.energy_delta, cfg.baseline_energy, 0.0, 1.0),
            // An old reason does not explain a new mood.
            reason: if !reason.is_empty() { reason.into() } else if label.is_empty() || label == from.label { from.reason } else { String::new() },
            label: if label.is_empty() { from.label } else { label },
            updated: now,
            session: from.session,
        }
    }

    /// The mood for the prompt and the console: label, numbers and reason.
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

    /// How the mood sounds: which side of her is out. Around the baseline she is her usual self.
    pub fn delivery_hint(&self) -> &'static str {
        let (low, high) = (self.energy < 0.47, self.energy >= 0.68);
        if self.valence < -0.03 {
            if low { "quiet, plain and gentle, few jokes" }
            else if high && self.valence < -0.12 { "sharp, bossy, quick to snap back" }
            else { "subdued and guarded, less playful, softens when they are kind" }
        } else {
            match self.label.as_str() {
                "bratty" | "defensive" | "feisty" => "playfully defensive, bratty, pushing back",
                "salty" | "unimpressed" | "skeptical" | "annoyed" => "dry, unimpressed, a little salty",
                "curious" | "intrigued" | "focused" => "curious, engaged, direct",
                "teasing" | "smug" | "cheeky" | "mischievous" => "cheeky, teasing, confident",
                "shy" | "flustered" => "a little flustered, deflecting with attitude",
                _ if self.valence >= 0.26 => {
                    if low { "soft, slow and affectionate" }
                    else if high { "loud, unhinged and showing off" }
                    else { "warm, cocky, a little clingy" }
                }
                _ if low => "lazy and dry, bored, fishing for attention",
                _ if high => "quick, bratty and restless",
                _ => "relaxed, playful, a little flirty",
            }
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
    fn talking_and_motion_skills_never_mix() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.md"), "---\nname: games\ndescription: jumps in games\nmoves: small nod | a shrug\n---\nx").unwrap();
        std::fs::write(dir.path().join("motion-b.md"), "---\nname: motion-b\nkind: motion\ndescription: jumps\n---\n- y").unwrap();
        let names = |mut s: Skills| { s.refresh(&FakeEmbed).unwrap(); s.list.into_iter().map(|s| (s.name, s.moves.len())).collect::<Vec<_>>() };
        assert_eq!(names(Skills::new(dir.path())), [("games".to_string(), 2)]);
        assert_eq!(names(Skills::motion(dir.path())), [("motion-b".to_string(), 0)]);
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
    fn her_own_folder_replaces_and_adds_and_the_reload_sees_both() {
        let tmp = tempfile::tempdir().unwrap();
        let (image, own) = (tmp.path().join("skills"), tmp.path().join("data/skills"));
        std::fs::create_dir_all(&image).unwrap();
        let skill = |name: &str, body: &str| format!("---\nname: {name}\ndescription: about {name}\n---\n{body}");
        std::fs::write(image.join("games.md"), skill("games", "built in")).unwrap();
        std::fs::write(image.join("comfort.md"), skill("comfort", "care")).unwrap();
        let mut s = Skills::new(SkillFolders::new(&image, &own));
        let mut bodies = || { s.refresh(&FakeEmbed).unwrap(); s.list.iter().map(|s| s.body.clone()).collect::<Vec<_>>() };
        assert_eq!(bodies(), ["care", "built in"], "without a folder of her own");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("games.md"), skill("games", "learned")).unwrap();
        std::fs::write(own.join("music.md"), skill("music", "songs")).unwrap();
        assert_eq!(bodies(), ["care", "learned", "songs"]);
        // Damage and links hide nothing.
        std::fs::write(own.join("comfort.md"), "").unwrap();
        std::os::unix::fs::symlink(image.join("games.md"), own.join("zzz.md")).unwrap();
        assert_eq!(bodies(), ["care", "learned", "songs"]);
        std::fs::remove_file(own.join("games.md")).unwrap();
        assert_eq!(bodies(), ["care", "built in", "songs"]);
        std::fs::write(image.join("games.md"), skill("games", "new version")).unwrap();
        assert_eq!(bodies(), ["care", "new version", "songs"]);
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
    fn energy_jumps_for_a_big_moment_and_settles_within_two_minutes() {
        // The settings a live config from before `energy_half_life_s` has.
        let cfg: MoodConfig = toml::from_str("baseline_energy = 0.55\nhalf_life_s = 600\nmax_step = 0.24").unwrap();
        let win = MoodChange { energy_delta: 0.24, label: "thrilled".into(), reason: "a win".into(), ..Default::default() };
        let peak = Mood::baseline(&cfg, 0.0).apply(&win, &cfg, 0.0);
        assert!(peak.energy > 0.75, "peak {}", peak.energy);
        let after = peak.decayed(&cfg, 100.0);
        assert!(after.energy < 0.6, "after {}", after.energy);
        assert_eq!((after.label.as_str(), after.reason.as_str()), (cfg.baseline_label.as_str(), ""));
    }

    #[test]
    fn steady_banter_cannot_pin_energy_to_the_top() {
        let cfg = MoodConfig { baseline_energy: 0.55, max_step: 0.24, ..Default::default() };
        let nudge = MoodChange { energy_delta: 0.15, ..Default::default() };
        let mut m = Mood::baseline(&cfg, 0.0);
        for turn in 1..60 {
            m = m.apply(&nudge, &cfg, turn as f64 * 15.0);
            // The thinker saw the same exchange and calls it exciting as well.
            m = m.apply(&nudge.after_reply(), &cfg, turn as f64 * 15.0 + 4.0);
        }
        assert!(m.energy < 0.8, "energy {}", m.energy);
    }

    #[test]
    fn each_side_of_her_has_its_own_delivery() {
        let m = |valence, energy| Mood { valence, energy, label: "x".into(), reason: "y".into(), updated: 0.0, session: String::new() };
        assert_eq!(m(0.05, 0.55).delivery_hint(), "relaxed, playful, a little flirty");
        assert_eq!(m(0.3, 0.8).delivery_hint(), "loud, unhinged and showing off");
        assert_eq!(m(0.3, 0.55).delivery_hint(), "warm, cocky, a little clingy");
        assert_eq!(m(0.0, 0.4).delivery_hint(), "lazy and dry, bored, fishing for attention");
        assert_eq!(m(-0.3, 0.8).delivery_hint(), "sharp, bossy, quick to snap back");
        assert_eq!(m(-0.3, 0.55).delivery_hint(), "subdued and guarded, less playful, softens when they are kind");
        assert_eq!(m(-0.3, 0.2).delivery_hint(), "quiet, plain and gentle, few jokes");
    }

    #[test]
    fn thinker_after_reply_does_not_ratchet_positive_valence_and_pushback_lands() {
        let cfg = MoodConfig { baseline_valence: 0.05, baseline_energy: 0.55, half_life_s: 150.0, energy_half_life_s: 45.0, max_step: 0.15, ..Default::default() };
        let positive = MoodChange { valence_delta: 0.08, energy_delta: 0.05, label: "warm".into(), ..Default::default() };
        let after = positive.after_reply();
        assert!(after.valence_delta <= 0.02, "valence_delta={}", after.valence_delta);
        assert_eq!(after.energy_delta, 0.0);

        let negative = MoodChange { valence_delta: -0.10, energy_delta: 0.0, label: "salty".into(), ..Default::default() };
        assert_eq!(negative.after_reply().valence_delta, -0.10);

        let mut m = Mood::baseline(&cfg, 0.0);
        for turn in 1..20 {
            m = m.apply(&positive, &cfg, turn as f64 * 15.0);
            m = m.apply(&positive.after_reply(), &cfg, turn as f64 * 15.0 + 4.0);
        }
        let peak = m.valence;
        let dropped = m.apply(&negative, &cfg, 20.0 * 15.0);
        assert!(peak - dropped.valence >= 0.12, "peak={peak} dropped={}", dropped.valence);

        let base_to_neg = Mood::baseline(&cfg, 0.0).apply(&MoodChange { valence_delta: -0.05, ..Default::default() }, &cfg, 0.0);
        assert!((base_to_neg.valence - 0.0).abs() < 1e-6, "base_to_neg={}", base_to_neg.valence);

        let labeled = |label: &str| Mood { valence: 0.22, energy: 0.55, label: label.into(), reason: String::new(), updated: 0.0, session: String::new() };
        assert_eq!(labeled("bratty").delivery_hint(), "playfully defensive, bratty, pushing back");
        assert_eq!(labeled("salty").delivery_hint(), "dry, unimpressed, a little salty");
        assert_eq!(labeled("curious").delivery_hint(), "curious, engaged, direct");
        assert_eq!(labeled("x").delivery_hint(), "relaxed, playful, a little flirty");
    }

    #[test]
    fn load_persona_appends_sibling_bio_md() {
        let dir = tempfile::tempdir().unwrap();
        let actor = dir.path().join("actor.md");
        let bio = dir.path().join("bio.md");
        std::fs::write(&actor, "# Nova\nBase actor.").unwrap();
        assert_eq!(load_persona(&actor), "# Nova\nBase actor.");
        std::fs::write(&bio, "## Bio & Canon\nLoves Sanrio.").unwrap();
        let combined = load_persona(&actor);
        assert!(combined.contains("Base actor.") && combined.contains("Loves Sanrio."), "{combined}");
    }
}
