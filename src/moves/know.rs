//! Motion skills: what she knows about one family of moves (waves, dances, spins). They are skill
//! files with `kind: motion` in the header, next to the talking ones, and named `motion-*.md`. The
//! ones that fit a description best go behind the general instructions of `motion.md`.

use super::motion::{check_example, check_words, Example, Motion, BUILT_IN};
use super::*;
use crate::embed::Embed;
use crate::persona::{parse_skill, Skill, SkillFolders, Skills};

pub(crate) const PREFIX: &str = "motion-";
/// Most that go into one request.
const MOST: usize = 2;
/// Closest trigger or description, slightly relaxed so natural phrasings match motion skills.
const CUTOFF: f32 = 0.62;
/// A second one has to fit nearly as well as the first.
const NEAR: f32 = 0.03;
/// Characters of one skill in a request, so two of them stay under 2700.
const MAX_BODY: usize = 1350;
const MAX_RULES: usize = 8;
const MAX_RULE: usize = 260;
const MAX_EXAMPLES: usize = 2;
const MAX_TRIGGERS: usize = 16;
const MAX_TRIGGER: usize = 110;
/// Files of this kind, built-in ones included.
const MAX_FILES: usize = 24;

/// One motion skill, read from its file. [`Self::text`] gives back exactly the same file.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct KnowHow {
    pub name: String,
    pub description: String,
    /// Descriptions of moves that it is for, the `examples` of the header.
    pub triggers: Vec<String>,
    /// Each one is a line that starts with "- ".
    pub rules: Vec<String>,
    pub examples: Vec<Example>,
}

/// `motion-spin.md`: the only names that a file of this kind may have.
pub(crate) fn file_ok(file: &str) -> bool { file.starts_with(PREFIX) && crate::evolve::lock::plain_name(file) }

impl KnowHow {
    /// Reads a whole file. Fails when writing it again would not give the same text, so nothing can
    /// hide between the parts.
    pub fn parse(text: &str) -> Result<Self, String> {
        let s = parse_skill(text).filter(|s| s.motion).ok_or("it is not a motion skill")?;
        let me = Self::read(&s)?;
        if me.text() != text { return Err("it has lines in places where none belong".into()); }
        Ok(me)
    }

    /// Takes the rules and examples out of the text of a skill, and checks how many and how long.
    fn read(s: &Skill) -> Result<Self, String> {
        let (rules, examples) = s.body.split_once("\n\n").unwrap_or((&s.body, ""));
        let rules: Vec<String> = rules.lines().map(str::to_string).collect();
        if rules.is_empty() || rules.len() > MAX_RULES { return Err(format!("it needs 1 to {MAX_RULES} rules")); }
        if let Some(bad) = rules.iter().find(|l| !l.starts_with("- ") || l.len() < 10 || l.len() > MAX_RULE) { return Err(format!("a rule is one line of at most {MAX_RULE} characters that starts with \"- \": {bad:?}")); }
        let examples = examples.split("\n\n").filter(|e| !e.trim().is_empty()).map(|e| {
            let (about, lines) = e.trim().split_once(":\n").ok_or("an example starts with what was asked for, and a colon")?;
            check_example(about, lines)?;
            Ok(Example { about: about.into(), lines: lines.into() })
        }).collect::<Result<Vec<_>, String>>()?;
        if examples.len() > MAX_EXAMPLES { return Err(format!("it has more than {MAX_EXAMPLES} examples")); }
        if s.body.len() > MAX_BODY { return Err(format!("its text is longer than {MAX_BODY} characters")); }
        Ok(Self { name: s.name.clone(), description: s.description.clone(), triggers: s.examples.clone(), rules, examples })
    }

    fn body(&self) -> String {
        let mut out = self.rules.join("\n");
        for e in &self.examples { out.push_str(&format!("\n\n{}:\n{}", e.about, e.lines)); }
        out
    }

    /// The whole file.
    pub fn text(&self) -> String { format!("---\nname: {}\nkind: motion\ndescription: {}\nexamples: {}\n---\n{}\n", self.name, self.description, self.triggers.join(" | "), self.body()) }

    /// Triggers only serve to find it, so they stay out.
    pub fn for_prompt(&self) -> String { format!("{}:\n{}", self.description, self.body().replace("\n\n", "\n")) }

    /// Name and version, for the record of a move.
    pub fn tag(&self) -> String { format!("{}@{}", self.name, version(&self.body())) }

    /// Holds for every file, whoever wrote it.
    fn safe(&self, file: &str) -> Result<(), String> {
        if !file_ok(file) || file.strip_suffix(".md") != Some(&self.name) { return Err(format!("a motion skill is named after its file, and both begin with {PREFIX}")); }
        let text = self.text();
        if !text.is_ascii() || text.chars().any(|c| c.is_control() && c != '\n') { return Err("only plain letters and signs are allowed".into()); }
        if !(1..=MAX_TRIGGERS).contains(&self.triggers.len()) || self.triggers.iter().any(|t| t.len() < 4 || t.len() > MAX_TRIGGER) { return Err(format!("it needs 1 to {MAX_TRIGGERS} descriptions of at most {MAX_TRIGGER} characters that it is for")); }
        if self.description.len() > 160 { return Err("its description is longer than 160 characters".into()); }
        let known = Motion::parse(BUILT_IN)?;
        for line in self.rules.iter().chain(&self.triggers).chain([&self.description]).chain(self.examples.iter().map(|e| &e.about)) { check_words(line, &known)?; }
        Ok(())
    }
}

/// Whether a file in her own folder may take part. The names keep the two kinds apart: nothing about
/// moves can cover a talking skill, or the other way round.
pub(crate) fn usable(file: &str, text: &str) -> bool {
    let Some(s) = parse_skill(text) else { return false };
    if !s.motion { return !file.starts_with(PREFIX); }
    match KnowHow::parse(text).and_then(|k| k.safe(file)) { Ok(()) => true, Err(e) => { eprintln!("{file}: {e}"); false } }
}

/// The last word on a learned change: `old` is None for a new skill. `files` are all skills she has.
pub(crate) fn check_edit(files: &BTreeMap<String, String>, file: &str, old: Option<&str>, new: &str) -> Result<(), String> {
    let is = KnowHow::parse(new)?;
    is.safe(file)?;
    let Some(old) = old else {
        if files.keys().filter(|f| file_ok(f) && *f != file).count() >= MAX_FILES { return Err(format!("there are already {MAX_FILES} motion skills")); }
        return Ok(());
    };
    let was = KnowHow::parse(old)?;
    if was == is { return Err("it changes nothing".into()); }
    if (&was.name, &was.description) != (&is.name, &is.description) { return Err("name and description stay as they are".into()); }
    if was.triggers.iter().any(|t| !is.triggers.contains(t)) { return Err("it drops a description that it is for".into()); }
    let rules = |a: &KnowHow, b: &KnowHow| b.rules.iter().filter(|r| !a.rules.contains(r)).count();
    let examples = |a: &KnowHow, b: &KnowHow| b.examples.iter().filter(|e| !a.examples.contains(e)).count();
    if rules(&was, &is).max(rules(&is, &was)) + examples(&was, &is).max(examples(&is, &was)) > 2 { return Err("it changes more than two things at once".into()); }
    Ok(())
}

/// The motion skills with their vectors.
pub(crate) struct Shelf { embedder: Arc<dyn Embed>, skills: Mutex<Skills> }

impl Shelf {
    pub fn new(folders: SkillFolders, embedder: Arc<dyn Embed>) -> Self { Self { embedder, skills: Mutex::new(Skills::motion(folders)) } }

    /// The best ones for a description. None of them is as good an answer as a wrong one is a bad one.
    pub fn pick(&self, about: &str) -> anyhow::Result<Vec<KnowHow>> {
        let mut skills = self.skills.lock().unwrap();
        skills.refresh(self.embedder.as_ref())?;
        Ok(best(&skills, &self.embedder.embed(about)?))
    }
}

/// At most two skills above [`CUTOFF`], the best one first.
pub(crate) fn best(skills: &Skills, about: &[f32]) -> Vec<KnowHow> {
    let scored = skills.score_all(about);
    let top = scored.first().map_or(0.0, |s| s.1);
    scored.into_iter().take(MOST).filter(|(_, x)| *x >= CUTOFF && *x >= top - NEAR).filter_map(|(s, _)| KnowHow::read(s).map_err(|e| eprintln!("{}: {e}", s.name)).ok()).collect()
}

/// The motion skills of the running program. `None` until [`use_skills`]; then moves are made
/// without them.
static SHELF: Mutex<Option<Arc<Shelf>>> = Mutex::new(None);

/// Lets her use motion skills from these folders. They are read in the background, so the first move does not wait.
pub fn use_skills(folders: SkillFolders, embedder: Arc<dyn Embed>) {
    let shelf = Arc::new(Shelf::new(folders, embedder));
    *SHELF.lock().unwrap() = Some(shelf.clone());
    std::thread::spawn(move || if let Err(e) = shelf.pick("waves") { eprintln!("Motion skills: {e:#}"); });
}

/// Know-how for a move that is about to be made. A problem with it never stops the move.
pub(super) async fn choose(about: &str) -> Vec<KnowHow> {
    let Some(shelf) = SHELF.lock().unwrap().clone() else { return vec![] };
    let about = about.to_string();
    match tokio::task::spawn_blocking(move || shelf.pick(&about)).await {
        Ok(Ok(k)) => k,
        Ok(Err(e)) => { eprintln!("Motion skills: {e:#}"); vec![] }
        Err(e) => { eprintln!("Motion skills: {e}"); vec![] }
    }
}

/// One line behind a talking skill in her reply prompt: moves that suit it, to put into her own words.
/// Empty when she cannot move by herself while talking, and while someone under 18 is there.
pub(crate) fn suits(moves: &[String]) -> String {
    let plain = |m: &&String| (4..=60).contains(&m.len()) && m.chars().all(|c| c.is_ascii_alphanumeric() || " ,'-".contains(c)) && !too_far(m);
    let fit: Vec<&str> = moves.iter().filter(plain).take(3).map(String::as_str).collect();
    if fit.is_empty() || YOUNG.load(Ordering::Relaxed) || MAKER.lock().unwrap().as_ref().is_none_or(|m| m.llm.idle().is_some()) { return String::new(); }
    format!("\n(Your {{move:...}} here could be: {}. In your own words, with the detail it needs.)", fit.join("; or "))
}

/// Writes one move for each motion skill with the real model and prints what came out. Nothing is
/// kept in her library. `out` gets the poses as a file for theater/scripts/score-moves.mjs.
pub async fn try_out(llm: Arc<dyn Llm>, folders: SkillFolders, embedder: Arc<dyn Embed>, only: Option<&str>, out: &std::path::Path) -> anyhow::Result<()> {
    let shelf = Shelf::new(folders, embedder);
    shelf.pick("waves")?;
    let names: Vec<(String, String)> = shelf.skills.lock().unwrap().list.iter().map(|s| (s.name.clone(), s.examples.last().cloned().unwrap_or_default())).collect();
    let mut made = vec![];
    for (name, about) in names.into_iter().filter(|(n, _)| only.is_none_or(|o| n.trim_start_matches(PREFIX) == o.trim_start_matches(PREFIX))) {
        let know = shelf.pick(&about)?;
        let system = motion::now().prompt_with(&know);
        let start = Instant::now();
        println!("\n{name}: {about}\n  with {}, {} characters of instructions", if know.is_empty() { "no motion skill".into() } else { know.iter().map(|k| k.name.as_str()).collect::<Vec<_>>().join(" and ") }, system.len());
        match trial::poses(llm.as_ref(), system, &about).await {
            Ok(spec) => {
                println!("  {:.1} s to write\n{}", start.elapsed().as_secs_f64(), motion::in_words(spec["duration"].as_f64().unwrap_or(0.0), spec["tempo"].as_str().unwrap_or(""), &spec["poses"]));
                made.push(json!({ "name": name.trim_start_matches(PREFIX), "about": about, "spec": spec }));
            }
            Err(e) => println!("  FAILED: {e:#}"),
        }
    }
    if made.is_empty() { anyhow::bail!("no move was made"); }
    std::fs::write(out, serde_json::to_vec_pretty(&made)?)?;
    println!("\n{} moves written to {}", made.len(), out.display());
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;
