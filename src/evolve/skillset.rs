//! The skill files for talking as text plus their vectors, so that an edit can be tried without a file.

use crate::embed::Embed;
use crate::persona::{parse_skill, SkillFolders, Skills};
use anyhow::Result;
use std::collections::BTreeMap;

/// Motion skills never reach a reply, so edits for replies neither see nor touch them. See `motion.rs`.
pub(super) fn talking(mut files: BTreeMap<String, String>) -> BTreeMap<String, String> {
    files.retain(|_, t| parse_skill(t).is_none_or(|s| !s.motion));
    files
}

/// The skills with their vectors, as they are or with an edit.
pub struct SkillSet {
    /// File name to text.
    pub files: BTreeMap<String, String>,
    /// In file order, as `Skills::refresh` loads them.
    skills: Skills,
}

impl SkillSet {
    /// Every skill she uses now, from both folders.
    pub fn load(from: impl Into<SkillFolders>, embedder: &dyn Embed) -> Result<Self> { Self::build(talking(from.into().files()), None, embedder) }

    /// The same skills with one file changed or added.
    pub fn with(&self, file: &str, text: &str, embedder: &dyn Embed) -> Result<Self> {
        let mut files = self.files.clone();
        files.insert(file.into(), text.into());
        Self::build(files, Some(self), embedder)
    }

    /// Takes the vectors of texts that did not change from `known`, as making them costs time.
    fn build(files: BTreeMap<String, String>, known: Option<&Self>, embedder: &dyn Embed) -> Result<Self> {
        let mut skills = Skills::new("");
        for mut s in files.values().filter_map(|t| parse_skill(t)) {
            for text in std::iter::once(&s.description).chain(&s.examples) {
                let before = known.and_then(|k| k.skills.list.iter().find_map(|o| {
                    if o.description == *text { return o.embs.first(); }
                    o.examples.iter().position(|e| e == text).and_then(|i| o.embs.get(i + 1))
                }));
                s.embs.push(match before { Some(v) => v.clone(), None => embedder.embed(text)? });
            }
            skills.list.push(s);
        }
        Ok(Self { files, skills })
    }

    /// Name and text of the skills that go into her prompt for this turn. `turn` is the vector of
    /// what was said, `max` and `cutoff` are as in the config.
    pub fn pick(&self, turn: &[f32], max: usize, cutoff: f32) -> Vec<(String, String)> {
        self.skills.select(turn, max, cutoff).into_iter().map(|(s, _)| (s.name.clone(), s.body.clone())).collect()
    }

    /// Whether there is a skill with this `name` in its header, which is not always the file name.
    pub fn has(&self, name: &str) -> bool { self.skills.list.iter().any(|s| s.name == name) }
}
