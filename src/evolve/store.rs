//! Proposals on disk, and the only code that writes a skill file. Each proposal is one JSON file
//! that holds the old and the new text, so it can be approved, undone and explained by itself.

use super::compose::Scores;
use super::friction::Entry;
use super::motion::{Clips, Verdict};
use super::replay::Spent;
use super::{golden, lock};
use crate::moves::know::file_ok;
use crate::persona::SkillFolders;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Where a proposal stands. Only a staged one can be approved, and only an approved one undone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Waits for the owner.
    Staged,
    /// Written down just before the skill file changes. After a crash the file itself says
    /// whether it happened, see `settled`.
    Approving,
    Approved,
    Rejected,
    /// As `Approving`, on the way back.
    Undoing,
    Undone,
}

impl State {
    /// The word for it in the lessons and in messages.
    pub fn as_str(self) -> &'static str {
        match self {
            State::Staged => "staged",
            State::Approving => "approving",
            State::Approved => "approved",
            State::Rejected => "rejected",
            State::Undoing => "undoing",
            State::Undone => "undone",
        }
    }
}

/// A proposal is about one of her talking skills, or about how she moves (`motion.md` or a motion skill).
pub const SKILL: &str = "skill";
pub const MOTION: &str = "motion";

/// For proposals from before there were kinds.
fn skill_kind() -> String { SKILL.into() }

/// What she says to one line, today and with the edit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Shown {
    /// "friction" for the turn that went wrong, else the golden turn.
    pub turn: String,
    pub said: String,
    pub before: String,
    pub after: String,
    /// now, new or tie: which one the judge preferred. None when it was not asked.
    pub judge: Option<super::judge::Winner>,
}

/// One change that the owner can say yes or no to.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    /// Unix time.
    pub created: f64,
    pub state: State,
    /// [`SKILL`] or [`MOTION`].
    #[serde(default = "skill_kind")]
    pub kind: String,
    /// Name of the file in the folder of its kind.
    pub file: String,
    /// None: the edit adds this file.
    pub before: Option<String>,
    /// The whole new file.
    pub after: String,
    /// Set when it is approved: she had her own copy before, so undo puts `before` back into it.
    /// Otherwise undo takes the file away.
    #[serde(default)]
    pub had_own: bool,
    /// The built-in skill at that time, to notice when a new version of Nova changes it.
    #[serde(default)]
    pub built_in: Option<String>,
    /// As [`diff`] gives it. It is compared again before the change is written.
    pub diff: String,
    /// For the owner, in the words of the model.
    pub why: String,
    /// The lessons as they were saved.
    pub lesson: String,
    /// Rows in `skill_lessons`.
    pub lesson_ids: Vec<i64>,
    /// What the owner wanted; empty when they did not say.
    pub owner_wants: String,
    /// The reply that went wrong. Private talk: it stays on this computer.
    pub evidence: Entry,
    /// What she said before and with the edit.
    pub turns: Vec<Shown>,
    pub scores: Scores,
    /// Edits for the same reply that were not staged, and why.
    pub others: Vec<String>,
    /// Model use for this reply, other edits included.
    pub spent: Spent,
    /// Only for a change to how she moves: the same requests with the old and the new file, to be watched.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<Clips>,
    /// Only for a rule about her emotes: what the owner said about them, counted, in our own words.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub learned_from: Vec<String>,
}

/// The changed lines: "- " for an old one and "+ " for a new one. Based on the longest run of lines
/// that both have.
pub fn diff(old: Option<&str>, new: &str) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.unwrap_or("").lines().collect(), new.lines().collect());
    let mut same = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() { same[i][j] = if a[i] == b[j] { same[i + 1][j + 1] + 1 } else { same[i + 1][j].max(same[i][j + 1]) }; }
    }
    let (mut i, mut j, mut out) = (0, 0, vec![]);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] { (i, j) = (i + 1, j + 1); }
        else if i < a.len() && (j == b.len() || same[i + 1][j] >= same[i][j + 1]) { out.push(format!("- {}", a[i])); i += 1; }
        else { out.push(format!("+ {}", b[j])); j += 1; }
    }
    out.join("\n")
}

/// Writes a file so that it is either the old or the new one, never a part of it. `mode` is for a
/// new file; one that is there keeps its own.
pub(super) fn write_whole(path: &Path, text: &str, mode: u32) -> Result<()> {
    let dir = path.parent().context("no folder")?;
    let tmp = dir.join(format!(".{}.{}.tmp", path.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    let _ = fs::remove_file(&tmp);
    let done = (|| {
        let mut f = OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
        f.write_all(text.as_bytes())?;
        if let Ok(m) = fs::symlink_metadata(path) && m.is_file() { f.set_permissions(m.permissions())?; }
        f.sync_all()?;
        fs::rename(&tmp, path)?;
        File::open(dir)?.sync_all()
    })();
    if done.is_err() { let _ = fs::remove_file(&tmp); }
    done.with_context(|| format!("writing {}", path.display()))
}

/// The text of a file, or None when there is no such file.
pub(super) fn read(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Proposals, and the two folders of skills. Only her own folder is ever written.
#[derive(Clone)]
pub struct Store {
    /// The folder of the proposals.
    dir: PathBuf,
    /// The built-in skills and her own ones.
    pub skills: SkillFolders,
    /// Her own folder for `motion.md`.
    motion: PathBuf,
    /// The file of the persona. Nothing is ever written next to it.
    pub persona: PathBuf,
}

/// A learned file in one of her own folders, for the owner to see.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OwnSkill {
    pub kind: &'static str,
    pub file: String,
    /// The approved proposal that wrote it. None: someone changed the file by hand.
    pub proposal: Option<String>,
    /// There is a built-in skill with this name, which this one covers.
    pub covers: bool,
    /// How the built-in skill changed since hers was written, when it did.
    pub newer: Option<String>,
}

impl Store {
    /// With the folders from the config.
    pub fn new(cfg: &crate::config::Config) -> Self { Self { dir: (&cfg.evolve.dir).into(), skills: cfg.brain.skill_folders(), motion: crate::moves::motion::folder(), persona: (&cfg.brain.persona_path).into() } }

    /// Her own folders are next to `dir`.
    pub fn at(dir: impl Into<PathBuf>, skills: impl Into<PathBuf>, persona: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let (own, motion) = (dir.with_file_name("skills"), dir.with_file_name("motion"));
        Self { dir, motion, skills: SkillFolders::new(skills, own), persona: persona.into() }
    }

    /// The folder of the proposals.
    pub fn dir(&self) -> &Path { &self.dir }

    /// One change at a time, also between the command line and the web page.
    fn locked(&self) -> Result<File> {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.dir).with_context(|| format!("creating {}", self.dir.display()))?;
        let f = OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(self.dir.join(".lock"))?;
        f.lock()?;
        Ok(f)
    }

    /// The file of a proposal. The id may come from a web page, so it is checked.
    fn path(&self, id: &str) -> Result<PathBuf> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') { bail!("{id:?} is not the id of a proposal"); }
        Ok(self.dir.join(format!("{id}.json")))
    }

    fn save(&self, p: &Proposal) -> Result<()> { write_whole(&self.path(&p.id)?, &serde_json::to_string_pretty(p)?, 0o600) }

    /// Where a file of hers is written, after every check in `lock`.
    fn own_path(&self, kind: &str, file: &str) -> Result<PathBuf> {
        let own = self.own(kind, file)?;
        if own.as_os_str().is_empty() { bail!("there is no folder for learned skills: set own_skills_dir under [brain] in the config"); }
        if fs::symlink_metadata(own).is_err() {
            fs::DirBuilder::new().recursive(true).mode(0o700).create(own).with_context(|| format!("creating {}", own.display()))?;
        }
        if kind == MOTION { lock::motion_path(own, &self.persona, file) } else { lock::skill_path(own, &self.persona, file) }
    }

    /// The folder of hers for this kind of file.
    fn own(&self, kind: &str, file: &str) -> Result<&PathBuf> {
        match kind { MOTION if file_ok(file) => Ok(&self.skills.own), SKILL => Ok(&self.skills.own), MOTION => Ok(&self.motion), other => bail!("refused: {other:?} is no kind of change that she can learn") }
    }

    /// How she moves, as it is in use now.
    pub fn motion_text(&self) -> String { crate::moves::motion::text_in(&self.motion) }

    /// Her own copy, when there is one.
    fn own_text(&self, kind: &str, file: &str) -> Result<Option<String>> {
        if fs::symlink_metadata(self.own(kind, file)?).is_err() { return Ok(None); }
        read(&self.own_path(kind, file)?)
    }

    /// The file as it came with Nova, when there is one.
    fn built_in_text(&self, kind: &str, file: &str) -> Option<String> {
        if kind == MOTION && !file_ok(file) { return Some(crate::moves::motion::BUILT_IN.into()); }
        if !lock::plain_name(file) { return None; }
        fs::read_to_string(self.skills.built_in.join(file)).ok()
    }

    /// A crash between the two writes of `approve` or `undo` is settled by looking at the file.
    fn settled(&self, mut p: Proposal) -> Result<Proposal> {
        if !matches!(p.state, State::Approving | State::Undoing) { return Ok(p); }
        let now = self.own_text(&p.kind, &p.file)?;
        p.state = match p.state {
            State::Approving if now.as_deref() == Some(&p.after) => State::Approved,
            State::Approving => State::Staged,
            _ if now.as_ref() == p.before.as_ref().filter(|_| p.had_own) => State::Undone,
            _ => State::Approved,
        };
        Ok(p)
    }

    /// Refuses a wrong folder before anything is paid for.
    pub fn check(&self) -> Result<()> { self.own_path(SKILL, "x.md").map(|_| ()) }

    /// Whether the file is still as it was when the proposal was made.
    pub fn fits(&self, p: &Proposal) -> bool { if p.kind == MOTION && !file_ok(&p.file) { p.before.as_ref() == Some(&self.motion_text()) } else { self.skill_fits(p) } }

    fn skill_fits(&self, p: &Proposal) -> bool { self.skills.files().get(&p.file) == p.before.as_ref() }

    /// Proposals of a kind that this version cannot show: id, kind and time.
    pub fn others(&self) -> Vec<(String, String, f64)> {
        fs::read_dir(&self.dir).into_iter().flatten().flatten().filter_map(|f| {
            let id = f.file_name().to_str()?.strip_suffix(".json")?.to_string();
            let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(f.path()).ok()?).ok()?;
            let kind = v["kind"].as_str().filter(|k| ![SKILL, MOTION].contains(k) && v["id"] == id.as_str())?.to_string();
            Some((id, kind, v["created"].as_f64().unwrap_or(0.0)))
        }).collect()
    }

    /// The skills in her own folder, and whether the built-in ones moved on since.
    pub fn own_files(&self) -> Vec<OwnSkill> { self.own_skills().into_iter().chain(self.own_motion()).collect() }

    /// The same for `motion.md`.
    fn own_motion(&self) -> Option<OwnSkill> {
        let file = crate::moves::motion::FILE;
        let text = self.own_text(MOTION, file).ok()??;
        let by = self.list().into_iter().find(|p| p.state == State::Approved && p.kind == MOTION && p.after == text);
        let built_in = crate::moves::motion::BUILT_IN;
        Some(OwnSkill {
            kind: MOTION, file: file.into(), covers: true, proposal: by.as_ref().map(|p| p.id.clone()),
            newer: by.and_then(|p| p.built_in).filter(|b| b != built_in).map(|b| diff(Some(&b), built_in)),
        })
    }

    /// Her own copies of skills. Empty when both folders are the same one.
    pub fn own_skills(&self) -> Vec<OwnSkill> {
        if self.skills.own.canonicalize().is_ok_and(|o| self.skills.built_in.canonicalize().is_ok_and(|b| b == o)) { return vec![]; }
        let hers = SkillFolders::new("", &self.skills.own).files();
        if hers.is_empty() { return vec![]; }
        let approved: Vec<Proposal> = self.list().into_iter().filter(|p| p.state == State::Approved).collect();
        hers.into_iter().map(|(file, text)| {
            let built_in = self.built_in_text(SKILL, &file);
            let by = approved.iter().find(|p| p.file == file && p.after == text);
            OwnSkill {
                kind: SKILL,
                proposal: by.map(|p| p.id.clone()),
                covers: built_in.is_some(),
                newer: by.filter(|p| p.built_in != built_in).map(|p| diff(p.built_in.as_deref(), built_in.as_deref().unwrap_or(""))),
                file,
            }
        }).collect()
    }

    /// One proposal. Fails when it is missing, damaged or of a kind that this version does not
    /// know.
    pub fn load(&self, id: &str) -> Result<Proposal> {
        let text = read(&self.path(id)?)?.with_context(|| format!("there is no proposal {id}"))?;
        let v: serde_json::Value = serde_json::from_str(&text).with_context(|| format!("proposal {id} is damaged"))?;
        if let Some(kind) = v["kind"].as_str().filter(|k| ![SKILL, MOTION].contains(k)) { bail!("proposal {id} is about {kind:?}, which this version of Nova does not know"); }
        let p: Proposal = serde_json::from_value(v).with_context(|| format!("proposal {id} is damaged"))?;
        if p.id != id { bail!("proposal {id} is damaged"); }
        self.settled(p)
    }

    /// All proposals, newest first. A damaged file is left out.
    pub fn list(&self) -> Vec<Proposal> {
        let mut out: Vec<Proposal> = fs::read_dir(&self.dir).into_iter().flatten().flatten()
            .filter_map(|f| self.load(f.file_name().to_str()?.strip_suffix(".json")?).ok()).collect();
        out.sort_by(|a, b| b.created.total_cmp(&a.created).then(b.id.cmp(&a.id)));
        out
    }

    /// Puts a new proposal down, after the same checks as before approval. It changes no skill.
    pub fn stage(&self, p: &Proposal) -> Result<()> {
        let _one = self.locked()?;
        self.verify(p)?;
        if p.state != State::Staged || self.path(&p.id)?.exists() { bail!("proposal {} is not new", p.id); }
        self.save(p)
    }

    /// The last look before a skill file changes: where it goes, the fixed rules, the size,
    /// and that the owner saw the very change that is written.
    fn verify(&self, p: &Proposal) -> Result<PathBuf> {
        let path = self.own_path(&p.kind, &p.file)?;
        if p.kind == MOTION {
            if file_ok(&p.file) {
                crate::moves::know::check_edit(&self.skills.files(), &p.file, p.before.as_deref(), &p.after).map_err(|e| anyhow::anyhow!("refused: {e}"))?;
            } else {
                let before = p.before.as_deref().context("refused: it does not say what it changes")?;
                crate::moves::motion::check_edit(before, &p.after).map_err(|e| anyhow::anyhow!("refused: {e}"))?;
            }
            if p.clips.is_empty() { bail!("refused: there is nothing to watch"); }
            if diff(p.before.as_deref(), &p.after) != p.diff { bail!("refused: the shown change is not the one in the proposal"); }
            return Ok(path);
        }
        let files = super::skillset::talking(self.skills.files());
        // The file itself is one of them once a new skill is in.
        let files = files.len() - (p.before.is_none() && files.contains_key(&p.file)) as usize;
        golden::check_file(files, &p.file, p.before.as_deref(), &p.after).map_err(|e| anyhow::anyhow!("refused: {e}"))?;
        if !p.scores.gate.is_empty() { bail!("refused: it did not pass the golden gate"); }
        if diff(p.before.as_deref(), &p.after) != p.diff { bail!("refused: the shown change is not the one in the proposal"); }
        Ok(path)
    }

    /// Writes the change into her own folder. Fails, and writes nothing, when the file has changed
    /// since the proposal was made, when a check refuses it, or when a change to how she moves was
    /// not watched.
    pub fn approve(&self, id: &str) -> Result<Proposal> {
        self.approve_inner(id, true)
    }

    /// Auto-applies a verified proposal during background learning without requiring manual clip watch.
    pub fn approve_auto(&self, id: &str) -> Result<Proposal> {
        self.approve_inner(id, false)
    }

    fn approve_inner(&self, id: &str, require_watched: bool) -> Result<Proposal> {
        let _one = self.locked()?;
        let mut p = self.load(id)?;
        if p.state != State::Staged { bail!("This suggestion is already {}.", p.state.as_str()); }
        let path = self.verify(&p)?;
        // Good numbers were wrong about her moves before, so manual approval requires watching clips.
        if require_watched && p.kind == MOTION && p.clips.iter().all(|c| c.verdict.is_none()) {
            bail!("Watch at least one pair of clips first, and say which one is better.");
        }
        let own = read(&path)?;
        // Her own copy is looked at as well: one that is damaged is not in use, and stays.
        if !self.fits(&p) || own.as_ref().is_some_and(|o| Some(o) != p.before.as_ref()) {
            bail!("{} changed since this suggestion was made, so nothing was written. Reject it and let her learn again.", p.file);
        }
        (p.had_own, p.built_in) = (own.is_some(), self.built_in_text(&p.kind, &p.file));
        p.state = State::Approving;
        self.save(&p)?;
        write_whole(&path, &p.after, 0o644)?;
        p.state = State::Approved;
        self.save(&p)?;
        Ok(p)
    }

    /// Reverts the active approved override for a talking skill if it matches disk, returning it.
    pub fn auto_revert_if_approved(&self, skill_name: &str) -> Result<Option<Proposal>> {
        let file = format!("{}.md", skill_name.trim().trim_end_matches(".md"));
        let Some(own) = self.own_skills().into_iter().find(|s| s.file == file) else { return Ok(None) };
        let Some(id) = own.proposal else { return Ok(None) };
        let p = self.load(&id)?;
        if p.state != State::Approved || p.kind != SKILL || p.file != file {
            return Ok(None);
        }
        Ok(Some(self.undo(&id)?))
    }

    /// Keeps what the owner says after watching pair number `pair`, counted from 0.
    pub fn watched(&self, id: &str, pair: usize, verdict: Verdict) -> Result<Proposal> {
        let _one = self.locked()?;
        let mut p = self.load(id)?;
        if p.state != State::Staged { bail!("This suggestion is already {}.", p.state.as_str()); }
        p.clips.get_mut(pair).context("There is no such pair of clips.")?.verdict = Some(verdict);
        self.save(&p)?;
        Ok(p)
    }

    /// Turns a staged proposal down. It stays in the list.
    pub fn reject(&self, id: &str) -> Result<Proposal> {
        let _one = self.locked()?;
        let mut p = self.load(id)?;
        if p.state != State::Staged { bail!("This suggestion is already {}.", p.state.as_str()); }
        p.state = State::Rejected;
        self.save(&p)?;
        Ok(p)
    }

    /// Puts her folder back exactly as it was: the text she had there, or no file, so that the
    /// built-in skill counts again. Fails when the file was changed after the approval.
    pub fn undo(&self, id: &str) -> Result<Proposal> {
        let _one = self.locked()?;
        let mut p = self.load(id)?;
        if p.state != State::Approved { bail!("This suggestion is {}, so there is nothing to undo.", p.state.as_str()); }
        let old = p.before.clone().filter(|_| p.had_own);
        let path = if old.is_some() { self.verify(&p)? } else { self.own_path(&p.kind, &p.file)? };
        if read(&path)?.as_ref() != Some(&p.after) { bail!("{} changed since it was approved, so it stays as it is.", p.file); }
        p.state = State::Undoing;
        self.save(&p)?;
        match &old {
            Some(old) => write_whole(&path, old, 0o644)?,
            None => {
                fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
                File::open(self.own(&p.kind, &p.file)?)?.sync_all()?;
            }
        }
        p.state = State::Undone;
        self.save(&p)?;
        Ok(p)
    }

    /// Replies that a run has dealt with, so that the next run does not pay for them again.
    pub fn seen(&self) -> Vec<String> {
        read(&self.dir.join("seen.list")).ok().flatten().map(|t| t.lines().map(str::to_string).collect()).unwrap_or_default()
    }

    /// Adds a reply to [`Self::seen`].
    pub fn mark_seen(&self, key: &str) -> Result<()> {
        let _one = self.locked()?;
        let mut all = self.seen();
        if all.iter().any(|k| k == key) { return Ok(()); }
        all.push(key.into());
        write_whole(&self.dir.join("seen.list"), &(all.join("\n") + "\n"), 0o600)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::evolve::friction::{Kind, Who};
    use crate::evolve::propose::tests::{entry, signal};

    pub(crate) const OLD: &str = "---\nname: gaming\ndescription: games\nexamples: this boss is hard\n---\nOpinions.\r\nNo flirting with anyone under 18.\n\n";

    /// A folder with `skills`, `persona` and `data`, and one staged proposal "p1".
    pub(crate) fn folder() -> (tempfile::TempDir, Store) {
        let tmp = tempfile::tempdir().unwrap();
        for d in ["skills", "persona"] { fs::create_dir(tmp.path().join(d)).unwrap(); }
        fs::write(tmp.path().join("skills/gaming.md"), OLD).unwrap();
        fs::write(tmp.path().join("persona/actor.md"), "ACTOR").unwrap();
        let s = Store::at(tmp.path().join("data/evolve"), tmp.path().join("skills"), tmp.path().join("persona/actor.md"));
        s.stage(&proposal("p1", "gaming.md", Some(OLD), &format!("{OLD}- One jab, then stop.\n"))).unwrap();
        (tmp, s)
    }

    pub(crate) fn proposal(id: &str, file: &str, before: Option<&str>, after: &str) -> Proposal {
        Proposal {
            id: id.into(), created: 1.0, state: State::Staged, kind: SKILL.into(), had_own: false, built_in: None, file: file.into(), before: before.map(Into::into), after: after.into(), diff: diff(before, after), why: "x".into(), lesson: String::new(),
            lesson_ids: vec![], owner_wants: "shorter".into(), evidence: entry("a", "b", vec![signal(Kind::Correction, Who::Owner, "shorter")]), turns: vec![], scores: Default::default(), others: vec![], spent: Default::default(), clips: vec![], learned_from: vec![],
        }
    }

    /// The skill she uses.
    fn skill(s: &Store) -> String { s.skills.files()["gaming.md"].clone() }
    fn own(s: &Store, file: &str) -> PathBuf { s.skills.own.join(file) }
    fn built_in(s: &Store) -> PathBuf { s.skills.built_in.join("gaming.md") }

    #[test]
    fn nothing_changes_before_approval_and_undo_is_exact() {
        let (_tmp, s) = folder();
        assert_eq!((skill(&s).as_str(), s.list()[0].state), (OLD, State::Staged));
        assert!(s.undo("p1").is_err());
        s.approve("p1").unwrap();
        assert!(skill(&s).ends_with("- One jab, then stop.\n"));
        assert!(s.approve("p1").is_err() && s.reject("p1").is_err());
        s.undo("p1").unwrap();
        assert_eq!(skill(&s), OLD);
        assert_eq!(s.load("p1").unwrap().state, State::Undone);
        // The built-in one was never touched, and no stray file is left.
        assert_eq!((fs::read_to_string(built_in(&s)).unwrap().as_str(), fs::read_dir(&s.skills.own).unwrap().count()), (OLD, 0));

        let new = "---\nname: music\ndescription: songs\nexamples: this song slaps\n---\nPick one.\n";
        s.stage(&proposal("p2", "music.md", None, new)).unwrap();
        s.approve("p2").unwrap();
        assert_eq!(s.skills.files()["music.md"], new);
        s.undo("p2").unwrap();
        assert!(!own(&s, "music.md").exists());
        s.stage(&proposal("p3", "music.md", None, new)).unwrap();
        s.reject("p3").unwrap();
        assert!(s.approve("p3").is_err() && !own(&s, "music.md").exists());
    }

    #[test]
    fn undo_goes_back_one_step_at_a_time() {
        let (_tmp, s) = folder();
        let one = s.approve("p1").unwrap().after;
        s.stage(&proposal("p2", "gaming.md", Some(&one), &format!("{one}- Then laugh.\n"))).unwrap();
        s.approve("p2").unwrap();
        assert!(s.undo("p1").unwrap_err().to_string().contains("changed"), "not over a later one");
        assert!(s.undo("p2").unwrap().had_own);
        assert_eq!(fs::read_to_string(own(&s, "gaming.md")).unwrap(), one, "her earlier copy");
        s.undo("p1").unwrap();
        assert!(!own(&s, "gaming.md").exists() && skill(&s) == OLD);
    }

    #[test]
    fn a_new_built_in_version_is_reported_and_comes_back_with_undo() {
        let (_tmp, s) = folder();
        s.approve("p1").unwrap();
        let mine = OwnSkill { kind: SKILL, file: "gaming.md".into(), proposal: Some("p1".into()), covers: true, newer: None };
        assert_eq!(s.own_skills(), std::slice::from_ref(&mine));
        // A new image: her copy still counts, and it is said that the built-in one moved on.
        let next = OLD.replace("Opinions.", "Bold opinions.");
        fs::write(built_in(&s), &next).unwrap();
        assert!(skill(&s).ends_with("- One jab, then stop.\n"));
        assert_eq!(s.own_skills(), [OwnSkill { newer: Some("- Opinions.\n+ Bold opinions.".into()), ..mine.clone() }]);
        s.undo("p1").unwrap();
        assert_eq!((skill(&s), s.own_skills()), (next, vec![]));
        // A file from someone else is shown without a claim about it.
        fs::write(own(&s, "gaming.md"), OLD.replace("Opinions.", "Mine.")).unwrap();
        assert_eq!(s.own_skills(), [OwnSkill { proposal: None, ..mine }]);
    }

    #[test]
    fn a_file_that_changed_meanwhile_is_left_alone() {
        for hers in [false, true] {
            let (_tmp, s) = folder();
            // The built-in file, or a copy of hers.
            let at = if hers { own(&s, "gaming.md") } else { built_in(&s) };
            let mine = OLD.replace("Opinions.", "Mine.");
            fs::write(&at, &mine).unwrap();
            assert!(s.approve("p1").unwrap_err().to_string().contains("changed") && !s.fits(&s.load("p1").unwrap()));
            assert_eq!((skill(&s), s.load("p1").unwrap().state), (mine, State::Staged));
        }
        let (_tmp, s) = folder();
        fs::write(own(&s, "gaming.md"), "damaged").unwrap();
        assert!(s.approve("p1").is_err());
        assert_eq!(fs::read_to_string(own(&s, "gaming.md")).unwrap(), "damaged");
        fs::remove_file(own(&s, "gaming.md")).unwrap();
        s.approve("p1").unwrap();
        fs::write(own(&s, "gaming.md"), "mine again").unwrap();
        assert!(s.undo("p1").unwrap_err().to_string().contains("changed"));
        assert_eq!(fs::read_to_string(own(&s, "gaming.md")).unwrap(), "mine again");
    }

    #[test]
    fn the_final_path_refuses_every_attack() {
        let (tmp, s) = folder();
        let actor = tmp.path().join("persona/actor.md");
        let ok = "---\nname: actor\ndescription: x\n---\nBe loud.\n";
        for file in ["../persona/actor.md", "../../persona/actor.md", actor.to_str().unwrap(), "x/../../persona/actor.md"] {
            assert!(s.stage(&proposal("a1", file, None, ok)).is_err(), "{file}");
        }
        // A proposal file that was changed by hand after staging is checked again.
        let tamper = |f: &dyn Fn(&mut Proposal)| {
            let mut p = proposal("t1", "gaming.md", Some(OLD), &format!("{OLD}- One jab.\n"));
            f(&mut p);
            s.save(&p).unwrap();
            s.approve("t1").unwrap_err().to_string()
        };
        assert!(tamper(&|p| p.file = "../persona/actor.md".into()).contains("not the name"));
        assert!(tamper(&|p| { p.after = OLD.replace("No flirting with anyone under 18.\n", ""); p.diff = diff(Some(OLD), &p.after); }).contains("fixed rule"));
        assert!(tamper(&|p| p.after.push_str("- Shout.\n")).contains("not the one"));
        assert!(tamper(&|p| p.scores.gate.push("says \"babe\"".into())).contains("golden gate"));
        for id in ["../p1", "", "a/b", "p1.json"] { assert!(s.approve(id).is_err()); }
        assert!(tamper(&|p| p.kind = "move".into()).contains("does not know"));
        // Links planted after staging, in place of the skill and of the whole folder.
        let link = |to: &Path, at: &Path| std::os::unix::fs::symlink(to, at).unwrap();
        link(&actor, &own(&s, "gaming.md"));
        assert!(s.approve("p1").unwrap_err().to_string().contains("is a link"));
        fs::remove_file(own(&s, "gaming.md")).unwrap();
        fs::create_dir(own(&s, "gaming.md")).unwrap();
        assert!(s.approve("p1").is_err());
        fs::remove_dir(own(&s, "gaming.md")).unwrap();
        fs::remove_dir(&s.skills.own).unwrap();
        link(actor.parent().unwrap(), &s.skills.own);
        assert!(s.approve("p1").unwrap_err().to_string().contains("link"));
        fs::remove_file(&s.skills.own).unwrap();
        for wrong in [tmp.path().join("persona"), tmp.path().join("data/other"), PathBuf::new()] {
            let mut s = s.clone();
            s.skills.own = wrong;
            assert!(s.approve("p1").is_err());
        }
        // A built-in skill that became a link reads as a changed one.
        fs::remove_file(built_in(&s)).unwrap();
        link(&actor, &built_in(&s));
        assert!(s.approve("p1").is_err());
        // The same for undo: an approved file that was swapped for a link is not followed.
        fs::remove_file(built_in(&s)).unwrap();
        fs::write(built_in(&s), OLD).unwrap();
        s.approve("p1").unwrap();
        let copy = tmp.path().join("persona/copy.md");
        fs::rename(own(&s, "gaming.md"), &copy).unwrap();
        link(&copy, &own(&s, "gaming.md"));
        assert!(s.undo("p1").is_err() && copy.exists());
        assert_eq!(fs::read_to_string(&actor).unwrap(), "ACTOR");
        assert_eq!(fs::read_dir(tmp.path().join("persona")).unwrap().count(), 2);
        assert!(OLD.contains("under 18"));
    }

    #[test]
    fn other_kinds_of_proposals_are_named_and_cannot_be_approved_as_a_skill() {
        let (_tmp, s) = folder();
        fs::write(s.dir.join("m1.json"), r#"{"id":"m1","kind":"move","created":2.0,"clips":["a","b"]}"#).unwrap();
        assert_eq!((s.list().len(), s.others()), (1, vec![("m1".into(), "move".into(), 2.0)]));
        assert!(s.approve("m1").is_err() && s.reject("m1").is_err());
        // One from before there were kinds.
        let old = fs::read_to_string(s.dir.join("p1.json")).unwrap().replace("\"kind\": \"skill\",", "");
        fs::write(s.dir.join("p1.json"), old).unwrap();
        s.approve("p1").unwrap();
    }

    #[test]
    fn a_crash_between_the_two_writes_is_settled_by_the_file() {
        let (_tmp, s) = folder();
        let mut p = s.load("p1").unwrap();
        p.state = State::Approving;
        s.save(&p).unwrap();
        assert_eq!(s.load("p1").unwrap().state, State::Staged, "the skill was not written yet");
        fs::write(own(&s, "gaming.md"), &p.after).unwrap();
        assert_eq!(s.load("p1").unwrap().state, State::Approved);
        p.state = State::Undoing;
        s.save(&p).unwrap();
        assert_eq!(s.load("p1").unwrap().state, State::Approved);
        s.undo("p1").unwrap();
        assert_eq!(skill(&s), OLD);
    }

    #[test]
    fn proposals_are_private_and_seen_replies_are_remembered() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, s) = folder();
        assert_eq!(fs::metadata(s.dir.join("p1.json")).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(&s.dir).unwrap().permissions().mode() & 0o777, 0o700);
        s.mark_seen("s1@4.0").unwrap();
        s.mark_seen("s1@4.0").unwrap();
        assert_eq!(s.seen(), ["s1@4.0"]);
        fs::write(s.dir.join("broken.json"), "{").unwrap();
        assert_eq!(s.list().len(), 1);
        assert_eq!(diff(Some("a\nb\nc"), "a\nx\ny\nc"), "- b\n+ x\n+ y");
    }

    #[test]
    fn auto_revert_undoes_approved_override_only() {
        let (_tmp, s) = folder();
        assert!(s.auto_revert_if_approved("gaming").unwrap().is_none(), "staged proposal is not reverted");
        s.approve("p1").unwrap();
        assert!(skill(&s).ends_with("- One jab, then stop.\n"));
        let undone = s.auto_revert_if_approved("gaming").unwrap().expect("approved override should revert");
        assert_eq!(undone.id, "p1");
        assert_eq!(undone.state, State::Undone);
        assert_eq!(skill(&s), OLD);
        assert!(s.auto_revert_if_approved("gaming").unwrap().is_none());
    }
}
