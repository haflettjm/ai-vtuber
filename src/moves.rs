//! New body moves from a description.
//!
//! Her language model writes keyframes, this file checks them, an open stage page turns them into
//! a .vrma file and sends it back, and the file is kept in `data/moves`. The prompt, the angle
//! rules and the file builder come from text-to-vrma (MIT, see licenses/text-to-vrma-MIT.txt).
//!
//! The way of a move, with the step it is in:
//! * `make` starts a job, from the control page or from a `{move:...}` cue in a reply (`wish_from`,
//!   `improvise`). `Waiting`: a local model is needed for talking first.
//! * `think` asks the model. `Thinking`. A move that plays once is written as key poses
//!   (`read_poses`), a repeating one as keyframes for every bone (`check_spec`).
//! * `build` sends the result to the open stages. `Building`.
//! * The first stage that is ready calls `keep`, which checks and saves the file. `Done`.
//!
//! There is one job at a time. Submodules: `know` and `motion` hold what she learned about moving,
//! `reactions` what the owner thinks of a move, and `trial` makes moves only to measure them.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::sync::broadcast::{error::RecvError, Receiver};

use crate::events::{self, Bus, Event};
use crate::llm::{Llm, LlmConfig, Msg};

pub(crate) mod know;
pub(crate) mod motion;
mod reactions;
pub(crate) mod trial;
use reactions::Show;
pub use know::{try_out, use_skills};
pub(crate) use know::suits;
pub(crate) use reactions::{Judged, Reaction, Reason};

/// Moves the owner keeps. Those she made up while talking do not count here.
const MAX_MOVES: usize = 250;
/// The largest .vrma file that is taken from a stage, in bytes.
pub(crate) const MAX_FILE: usize = 4 * 1024 * 1024;
/// The longest description, in characters.
const MAX_ABOUT: usize = 340;
/// The shortest and longest move, in seconds.
const MIN_SECONDS: f64 = 1.5;
const MAX_SECONDS: f64 = 24.0;
/// The most keys for one bone, and the most poses in a move.
const MAX_KEYS: usize = 56;
/// Talk must have stopped for this long before a model on this machine works on a move.
const QUIET: Duration = Duration::from_secs(2);
/// A turn that never reports its end stops counting after this.
const LONGEST_TURN: Duration = Duration::from_secs(60);
/// A job that could not get a turn of the model in this time fails.
const LONGEST_JOB: Duration = Duration::from_secs(15 * 60);
/// How long an open stage may take to build the file.
const BUILD_TIME: Duration = Duration::from_secs(30);
/// The same wish is read twice, while her reply arrives and when the line is spoken.
const SAME_WISH: Duration = Duration::from_secs(8);
/// A move that comes later than this after she wished for it no longer fits what she says.
const TOO_LATE: Duration = Duration::from_secs(25);
/// Two reports of one move within this time are about the same show. No move is shorter.
const SAME_SHOW: Duration = Duration::from_millis(1400);
/// Moves she made up while talking. The oldest make room for new ones.
const MAX_AUTO: usize = 40;

/// A saved move: the `.json` file next to its `.vrma` file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Move {
    /// Lower case letters, digits and underscores, at most 40. Also the name of its files.
    pub name: String,
    /// The description it was made from.
    pub about: String,
    pub seconds: f64,
    #[serde(rename = "loop")]
    pub looped: bool,
    /// The expression that goes with it, if any.
    #[serde(default)]
    pub face: String,
    /// She made it up while talking and nobody has named it since.
    #[serde(default)]
    pub auto: bool,
    /// When it was made, in milliseconds. Part of its address, so pages never replay an old file.
    pub made: u64,
    /// When her face changes and where her eyes go, see theater/src/nova/moves/face.js.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub looks: Vec<Value>,
    /// How it came about and how it went, for learning from it later. Only in the file on disk, and moves from before have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<Record>,
    /// What her owner thought of it. Also only on disk.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reactions: Vec<Reaction>,
}

impl Move {
    /// What the pages and the stage need of it.
    fn listed(&self) -> Self { Self { record: None, reactions: vec![], ..self.clone() } }
}

/// How a move came about and how it went. Holds no words of the conversation: what was asked for is
/// `about` in the move itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Record {
    pub asked_by: AskedBy,
    /// The description went too far, so she wagged her finger instead.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub declined: bool,
    /// Which wording of the instructions the poses come from, see `version`.
    pub prompt: String,
    /// The motion skills in them, with their versions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    /// The poses that the stage animated. `None` for a repeating move, which is written as
    /// keyframes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poses: Option<Value>,
    /// One of `PACES`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tempo: String,
    /// Balance, speed and so on, measured by the stage. See theater/src/nova/moves/score.js.
    #[serde(default)]
    pub score: BTreeMap<String, f64>,
    /// How often it played, and how often to its end.
    #[serde(default)]
    pub played: u32,
    #[serde(default)]
    pub finished: u32,
    /// Someone under 18 was there, so nothing is learned from it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
}

/// Where the wish for a move came from.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AskedBy {
    /// Ordered on the control page.
    Page,
    /// Someone asked her for a move, and this came with her answer.
    Talk,
    /// Her own idea.
    Nova,
}

/// A short tag that changes with every change of the instructions.
fn version(prompt: &str) -> String {
    format!("{:08x}", prompt.bytes().fold(0x811c_9dc5_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193)))
}

/// The move that the last thing said to her asks for: a word of `MOVES`, never her owner's own words.
static ASKED: Mutex<Option<&'static str>> = Mutex::new(None);
/// Someone who is under 18 is there.
static YOUNG: AtomicBool = AtomicBool::new(false);

/// Something was said to her. Only what her confirmed owner says can be a comment on her last move.
pub(crate) fn heard(text: &str, owner: bool, young: bool) {
    *ASKED.lock().unwrap() = wanted_move(text);
    if young && !YOUNG.load(Ordering::Relaxed) { library().keep_private(); }
    YOUNG.store(young, Ordering::Relaxed);
    if owner && !young { library().comment(text, Instant::now()); }
}

/// Words that name a move when someone asks for one.
const MOVES: [&str; 40] = ["dance", "twirl", "spin", "pose", "wave", "jump", "hop", "bow", "curtsy", "kiss", "wink", "smirk", "pout", "stretch", "sway", "strut", "walk", "turn", "nod", "shrug", "salute", "clap",
    "flex", "kneel", "crouch", "lean", "shimmy", "wiggle", "stomp", "skip", "laugh", "smile", "frown", "tease", "beckon", "hug", "peace", "heart", "shocked", "bored"];

/// True when a user utterance asks Nova to perform a dance, pose, or body move (even inside a
/// longer multi-sentence turn where whole-turn embedding similarity may fall below cutoff).
pub(crate) fn requests_body_action(text: &str) -> bool {
    if wanted_move(text).is_some() {
        return true;
    }
    let low = text.to_ascii_lowercase();
    [
        "dance",
        "salsa",
        "rumba",
        "twerk",
        "twirl",
        "spin",
        "pose",
        "curtsy",
        "shimmy",
        "hip ",
        "hips",
        "turn around",
        "do a move",
    ]
    .iter()
    .any(|w| low.contains(w))
}

/// The move that a text asks for, or `None` when it only mentions one.
fn wanted_move(text: &str) -> Option<&'static str> {
    let text = text.to_lowercase();
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    let at = words.iter().position(|w| MOVES.contains(w))?;
    // "do a twirl", "can you wave", "show me your best pose", or an order that starts with the move itself.
    let lead = &words[at.saturating_sub(6)..at];
    let polite = ["please", "now", "and", "ok", "okay", "nova", "hey"];
    let asks = lead.iter().any(|w| ["do", "can", "could", "would", "will", "show", "give", "blow", "strike", "act", "make", "try", "let's", "wanna", "look", "be"].contains(w))
        && !lead.iter().any(|w| ["i", "i'm", "we", "he", "she", "they", "did", "don't"].contains(w))
        || lead.iter().all(|w| polite.contains(w));
    asks.then(|| MOVES.iter().copied().find(|m| *m == words[at])).flatten()
}

/// How far a job is. A failed one keeps its reason in `error`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Step { Waiting, Thinking, Building, Done, Failed }

/// The one move that is being made, or was made last.
struct Job {
    id: u64,
    /// The description.
    about: String,
    step: Step,
    error: String,
    /// The finished move's name.
    name: String,
    looped: bool,
    /// When she wished for it herself. None for a move ordered on the page.
    wished: Option<Instant>,
    asked: AskedBy,
    /// Someone under 18 was there when it was asked for.
    private: bool,
    /// Characters the model has written so far.
    written: Arc<AtomicUsize>,
    /// What the stage has to build. Null until then.
    spec: Value,
    /// Version of the instructions, and the motion skills in them.
    made_with: (String, Vec<String>),
    /// When the present step began.
    since: Instant,
    task: Option<tokio::task::AbortHandle>,
}

impl Job {
    /// The job as the pages see it. `percent` is a guess from the usual length of an answer.
    fn show(&self) -> Value {
        let mut v = json!({ "id": self.id, "about": self.about, "step": self.step, "error": self.error, "name": self.name });
        if matches!(self.step, Step::Thinking) {
            let usual = USUAL_LENGTH.load(Ordering::Relaxed).max(1);
            v["percent"] = json!((self.written.load(Ordering::Relaxed) * 100 / usual).min(95));
        }
        // A stage that opens now can still build it.
        if self.step == Step::Building { v["spec"] = self.spec.clone(); }
        v
    }
}

/// Length of a usual answer, for the progress number.
static USUAL_LENGTH: AtomicUsize = AtomicUsize::new(500);

/// Everything about moves that has to agree: the files, the job and what is on stage.
#[derive(Default)]
struct Library {
    dir: PathBuf,
    moves: Vec<Move>,
    /// Sorted by when they were made.
    job: Option<Job>,
    /// Number of the last job, counted from 1.
    jobs: u64,
    /// The last description she wished for, and when.
    wished: Option<(String, Instant)>,
    /// The move that a stage reported last.
    shown: Option<(String, Instant)>,
    /// What began on stage lately, the newest last.
    shows: Vec<Show>,
}

/// The model that writes moves, and the bus that tells when it is free.
struct Maker { llm: Arc<dyn Llm>, bus: Bus }

static LIBRARY: LazyLock<Mutex<Library>> = LazyLock::new(|| Mutex::new(Library::open(home())));
static MAKER: Mutex<Option<Arc<Maker>>> = Mutex::new(None);

fn library() -> MutexGuard<'static, Library> { LIBRARY.lock().unwrap() }

/// The folder of the moves. Tests get one of their own.
fn home() -> PathBuf {
    if cfg!(test) { std::env::temp_dir().join(format!("nova-test-moves-{}", std::process::id())) } else { "data/moves".into() }
}

/// Whether a name is safe as a file name and as a cue.
fn name_ok(name: &str) -> bool {
    (1..=40).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Letters, digits and underscores; whole words only when it has to be cut.
fn slug(text: &str) -> String {
    let mut out = String::new();
    for word in text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
        if !out.is_empty() && out.len() + 1 + word.len() > 32 { break; }
        if !out.is_empty() { out.push('_'); }
        out.extend(word.chars().take(32).map(|c| c.to_ascii_lowercase()));
    }
    out
}

/// Names that already mean something to her or to the stage.
fn reserved(name: &str) -> bool {
    crate::script::built_in_cue(name) || matches!(name, "listening" | "thinking" | "waving" | "pause" | "beat")
}

impl Library {
    /// Reads the saved moves. An entry without its animation, or with another name than its file,
    /// is left out.
    fn open(dir: PathBuf) -> Self {
        let mut moves: Vec<Move> = std::fs::read_dir(&dir).into_iter().flatten().flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| {
                let made: Move = serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok()?;
                let matches = e.path().file_stem()?.to_str()? == made.name && name_ok(&made.name);
                (matches && dir.join(format!("{}.vrma", made.name)).is_file()).then_some(made)
            })
            .collect();
        moves.sort_by_key(|m| m.made);
        Self { dir, moves, ..Default::default() }
    }

    fn path(&self, name: &str, kind: &str) -> PathBuf { self.dir.join(format!("{name}.{kind}")) }
    fn has(&self, name: &str) -> bool { self.moves.iter().any(|m| m.name == name) }

    /// The name, or the name with the next free number.
    fn free_name(&self, wanted: &str) -> String {
        let base = if wanted.is_empty() { "move" } else { wanted };
        std::iter::once(base.to_string()).chain((2..).map(|n| format!("{base}_{n}")))
            .find(|n| !self.has(n) && !reserved(n)).unwrap()
    }

    /// Saves a move. `file` is the animation, left out when only the entry changed.
    fn write(&self, made: &Move, file: Option<&[u8]>) -> Result<(), String> {
        let fail = |e: anyhow::Error| format!("Could not save the move: {e:#}");
        if let Some(file) = file { crate::mumble::write_private(&self.path(&made.name, "vrma"), file).map_err(fail)?; }
        let about = serde_json::to_vec_pretty(made).map_err(|e| fail(e.into()))?;
        crate::mumble::write_private(&self.path(&made.name, "json"), &about).map_err(fail)
    }

    /// Saves what a stage built for job `id`. The name comes from the description, or from the
    /// model when the description is long.
    fn keep(&mut self, id: u64, file: &[u8]) -> Result<Move, Refused> {
        // Several stages may be open. The first one that answers wins.
        let job = self.job.as_ref().filter(|j| j.id == id && j.step == Step::Building).ok_or(Refused::Late)?;
        let extras = check_file(file).map_err(Refused::Bad)?;
        let (spec, about, looped, auto) = (&job.spec, job.about.clone(), job.looped, job.wished.is_some());
        let own = slug(&about);
        let given = slug(spec["name"].as_str().unwrap_or_default());
        let wanted = if own.is_empty() || (about.len() > 28 && !given.is_empty()) { given } else { own };
        let made = Move {
            name: self.free_name(&wanted),
            seconds: spec["duration"].as_f64().unwrap_or_default(),
            face: main_face(spec),
            made: (SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64)
                .max(self.moves.last().map_or(0, |m| m.made + 1)),
            about, looped, auto,
            looks: check_looks(&extras["looks"]),
            record: Some(Record {
                asked_by: job.asked,
                declined: false,
                prompt: job.made_with.0.clone(),
                skills: job.made_with.1.clone(),
                poses: spec.get("poses").cloned(),
                tempo: spec["tempo"].as_str().unwrap_or_default().into(),
                score: check_score(&extras["score"]),
                played: 0, finished: 0,
                private: job.private,
            }),
            reactions: vec![],
        };
        self.write(&made, Some(file)).map_err(Refused::Disk)?;
        self.moves.push(made.clone());
        while self.moves.iter().filter(|m| m.auto).count() > MAX_AUTO {
            let oldest = self.moves.iter().find(|m| m.auto).unwrap().name.clone();
            if let Err(e) = self.delete(&oldest, false) { eprintln!("{e}"); break; }
        }
        let job = self.job.as_mut().unwrap();
        job.step = Step::Done;
        job.name = made.name.clone();
        Ok(made)
    }

    /// Renames a move and counts that as liking it. From then on it is no longer one that makes
    /// room for others. Returns the name as it was stored.
    fn rename(&mut self, old: &str, new: &str) -> Result<String, String> {
        let at = self.moves.iter().position(|m| m.name == old).ok_or("There is no such move.")?;
        let new = slug(new);
        if new.is_empty() { return Err("Use letters or numbers in the name.".into()); }
        if new == old { return Ok(new); }
        if self.has(&new) { return Err("Another move already has that name.".into()); }
        if reserved(&new) { return Err("That name belongs to one of her built-in moves.".into()); }
        let mut made = Move { name: new.clone(), auto: false, ..self.moves[at].clone() };
        Self::named(&mut made);
        // The file moves first. A list entry without its file is ignored at the next start.
        std::fs::rename(self.path(old, "vrma"), self.path(&new, "vrma")).map_err(|e| format!("Could not rename the move: {e}"))?;
        if let Err(e) = self.write(&made, None) {
            let _ = std::fs::rename(self.path(&new, "vrma"), self.path(old, "vrma"));
            return Err(e);
        }
        let _ = std::fs::remove_file(self.path(old, "json"));
        self.moves[at] = made;
        for show in self.shows.iter_mut() { show.renamed(old, &new); }
        Ok(new)
    }

    /// Notes that a move was shown. Every open stage plays it and says so; only the first one counts.
    fn played(&mut self, name: &str, finished: bool) -> Result<(), String> {
        let at = self.moves.iter().position(|m| m.name == name).ok_or("There is no such move.")?;
        if self.shown.as_ref().is_some_and(|(n, t)| n == name && t.elapsed() < SAME_SHOW) { return Ok(()); }
        self.shown = Some((name.into(), Instant::now()));
        let Some(record) = self.moves[at].record.as_mut() else { return Ok(()) };
        record.played = record.played.saturating_add(1);
        record.finished = record.finished.saturating_add(finished.into());
        self.write(&self.moves[at], None)
    }

    /// Deletes a move. `by_owner` is false when it only makes room, which says nothing about it.
    fn delete(&mut self, name: &str, by_owner: bool) -> Result<(), String> {
        let at = self.moves.iter().position(|m| m.name == name).ok_or("There is no such move.")?;
        std::fs::remove_file(self.path(name, "vrma")).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
            .map_err(|e| format!("Could not delete the move: {e}"))?;
        self.remember(at, by_owner);
        let _ = std::fs::remove_file(self.path(name, "json"));
        self.moves.remove(at);
        Ok(())
    }

    /// Sets the step of a job, unless another job has taken its place.
    fn set(&mut self, id: u64, step: Step, error: &str) {
        if let Some(job) = self.job.as_mut().filter(|j| j.id == id) {
            job.step = step;
            job.error = error.into();
            job.since = Instant::now();
        }
    }
}

/// Why a file from a stage was not taken: the job was over, the file is bad, or it could not be
/// saved.
#[derive(Debug, PartialEq)]
pub(crate) enum Refused { Late, Bad(String), Disk(String) }

/// Sends the list of moves to every open stage.
fn tell_stages() {
    let moves: Vec<Move> = library().moves.iter().map(Move::listed).collect();
    crate::stage::send(json!({ "t": "moves", "moves": moves }));
}

/// Plays a saved move on every open stage.
pub(crate) fn play(name: &str) {
    began(name);
    crate::stage::send(json!({ "t": "stage", "set": {}, "do": { "clip": name } }));
}

/// Tells the brain that this move goes with what she is saying, so that it can watch how people take it.
fn in_talk(made: &Move, thought_of: Duration) {
    let Some(emote) = crate::emotes::move_key(&made.name, &made.about, made.auto) else { return };
    let bus = MAKER.lock().unwrap().as_ref().map(|m| m.bus.clone());
    if let Some(bus) = bus { bus.publish(Event::new(events::BODY_MOVE, json!({ "emote": emote, "name": made.name, "about": made.about, "auto": made.auto, "thought_of_s": thought_of.as_secs_f64() }))); }
}

/// A move begins on every open stage: her own one, or a built-in one.
pub(crate) fn began(name: &str) {
    if !crate::stage::watched() { return; }
    library().began(name, *ASKED.lock().unwrap(), Instant::now());
    crate::awareness::moving(name);
}

/// Her owner's thumb for a move: up, down with a reason, or taken away.
pub(crate) fn thumb(name: &str, good: Option<bool>, reason: Option<Reason>) -> Result<(), String> { library().thumb(name, good, reason) }

/// Records an automated Vision QA verdict on a move so evicted failures still feed `judged-moves.json`.
pub(crate) fn note_vision_grade(name: &str, good: bool, reason: Option<Reason>) {
    let _ = library().vision_grade(name, good, reason);
}

/// Whether a sentence is a remark on a move that was just shown, and if it is praise.
pub(crate) fn remark(text: &str) -> Option<bool> { reactions::judge(text, false).map(|(good, _)| good) }

/// The moves that her owner liked or disliked, the newest comment last.
pub(crate) fn judged() -> Vec<Judged> { library().judged() }

/// Everything the pages need: the saved moves, what her owner thinks of them, and the one being made.
pub(crate) fn show() -> Value {
    let lib = library();
    let (thumbs, last) = lib.thumbs();
    json!({ "thumbs": thumbs, "last": last, "moves": lib.moves.iter().map(Move::listed).collect::<Vec<_>>(), "job": lib.job.as_ref().map(Job::show), "ready": MAKER.lock().unwrap().is_some() })
}

/// The names of all saved moves.
pub(crate) fn names() -> Vec<String> { library().moves.iter().map(|m| m.name.clone()).collect() }

/// The animation file of a saved move.
pub(crate) fn file(name: &str) -> Option<PathBuf> {
    let lib = library();
    lib.has(name).then(|| lib.path(name, "vrma"))
}

/// Takes the file that a stage built for job `id`, tells the other stages and plays it. A move she
/// wished for while talking is saved but not played when it comes too late.
pub(crate) fn keep(id: u64, file: &[u8]) -> Result<Move, Refused> {
    let mut lib = library();
    let made = lib.keep(id, file)?;
    let wished = lib.job.as_ref().and_then(|j| j.wished);
    let elapsed = wished.map(|t| t.elapsed());
    let late = elapsed.is_some_and(|d| d > TOO_LATE);
    if let Some(d) = elapsed {
        crate::telemetry::record("move_e2e_ms", d.as_secs_f64() * 1000.0);
    }
    let mut severe_bad_auto = false;
    if let Some(rec) = &made.record {
        if let Some(req_s) = rec.poses.as_ref().and_then(|p| p["duration"].as_f64()).filter(|&d| d > 0.1) {
            crate::telemetry::record("move_stretch_ratio", (made.seconds / req_s).clamp(0.1, 10.0));
        }
        let slide = rec.score.get("foot_slide_cm").copied().unwrap_or(0.0);
        let jolt = rec.score.get("jolt").copied().unwrap_or(0.0);
        severe_bad_auto = made.auto && (slide > 8.0 || jolt > 22.0);
        for (field, metric) in [
            ("hips_usual", "move_hips_usual"),
            ("hands_usual", "move_hands_usual"),
            ("jolt", "move_jolt"),
            ("foot_slide_cm", "move_foot_slide_cm"),
        ] {
            if let Some(&v) = rec.score.get(field) {
                crate::telemetry::record(metric, v);
            }
        }
    }
    drop(lib);
    tell_stages();
    if late {
        crate::telemetry::inc("moves.dropped_late", 1);
    } else {
        crate::telemetry::inc("moves.built", 1);
        play(&made.name);
        if let Some(d) = elapsed { in_talk(&made, d); }
    }
    if severe_bad_auto {
        let name = made.name.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(6)).await;
            evict_auto_move(&name);
        });
    }
    Ok(made.listed())
}

/// Returns `(seconds, foot_slide_cm, jolt, is_auto)` for a saved move.
pub(crate) fn move_metrics(name: &str) -> Option<(f64, f64, f64, bool)> {
    let lib = library();
    let m = lib.moves.iter().find(|m| m.name == name)?;
    let sc = m.record.as_ref().map(|r| &r.score);
    let slide = sc.and_then(|s| s.get("foot_slide_cm").copied()).unwrap_or(0.0);
    let jolt = sc.and_then(|s| s.get("jolt").copied()).unwrap_or(0.0);
    Some((m.seconds, slide, jolt, m.auto))
}

/// Deletes an auto-generated cached move if present. Manual named moves are untouched.
pub(crate) fn evict_auto_move(name: &str) -> bool {
    let mut lib = library();
    if !lib.moves.iter().any(|m| m.name == name && m.auto) {
        return false;
    }
    let ok = lib.delete(name, false).is_ok();
    drop(lib);
    if ok {
        tell_stages();
    }
    ok
}

/// Summary of saved custom moves for `/debug/bundle` and actionable diagnostics.
pub(crate) fn audit_summary() -> Value {
    let lib = library();
    let mut rows = Vec::with_capacity(lib.moves.len());
    let (mut auto_count, mut stretch_sum, mut stretch_n, mut max_slide, mut max_jolt) = (0usize, 0.0f64, 0usize, 0.0f64, 0.0f64);
    for m in &lib.moves {
        if m.auto { auto_count += 1; }
        let req_s = m.record.as_ref().and_then(|r| r.poses.as_ref()).and_then(|p| p["duration"].as_f64());
        let stretch = req_s.filter(|&d| d > 0.1).map(|d| (m.seconds / d * 100.0).round() / 100.0);
        if let Some(st) = stretch { stretch_sum += st; stretch_n += 1; }
        let sc = m.record.as_ref().map(|r| &r.score);
        let slide = sc.and_then(|s| s.get("foot_slide_cm").copied()).unwrap_or(0.0);
        let jolt = sc.and_then(|s| s.get("jolt").copied()).unwrap_or(0.0);
        max_slide = max_slide.max(slide);
        max_jolt = max_jolt.max(jolt);
        let pose_count = m.record.as_ref().and_then(|r| r.poses.as_ref()).and_then(|p| p["poses"].as_array()).map_or(0, Vec::len);
        let liking: f64 = m.reactions.iter().map(|r| if r.good { 1.0 } else { -1.0 }).sum();
        rows.push(json!({
            "name": m.name,
            "about": m.about,
            "auto": m.auto,
            "loop": m.looped,
            "requested_s": req_s,
            "actual_s": (m.seconds * 100.0).round() / 100.0,
            "stretch_ratio": stretch,
            "pose_count": pose_count,
            "hips_usual": sc.and_then(|s| s.get("hips_usual").copied()),
            "hands_usual": sc.and_then(|s| s.get("hands_usual").copied()),
            "jolt": sc.and_then(|s| s.get("jolt").copied()),
            "foot_slide_cm": sc.and_then(|s| s.get("foot_slide_cm").copied()),
            "off_balance_cm": sc.and_then(|s| s.get("off_balance_cm").copied()),
            "liking": liking,
            "reactions": m.reactions.len(),
        }));
    }
    json!({
        "total": lib.moves.len(),
        "auto_count": auto_count,
        "avg_stretch_ratio": if stretch_n > 0 { (stretch_sum / stretch_n as f64 * 100.0).round() / 100.0 } else { 0.0 },
        "max_foot_slide_cm": (max_slide * 10.0).round() / 10.0,
        "max_jolt": (max_jolt * 10.0).round() / 10.0,
        "moves": rows,
    })
}

/// Deletes cached `auto: true` moves (`only_bad`: delete only stretched, sliding, jerky, or negative-rated ones).
pub(crate) fn purge_auto(only_bad: bool) -> Vec<String> {
    let victims: Vec<String> = {
        let lib = library();
        lib.moves.iter().filter(|m| {
            if !m.auto { return false; }
            if !only_bad { return true; }
            let sc = m.record.as_ref().map(|r| &r.score);
            let req_s = m.record.as_ref().and_then(|r| r.poses.as_ref()).and_then(|p| p["duration"].as_f64());
            let stretch = req_s.filter(|&d| d > 0.1).map_or(1.0, |d| m.seconds / d);
            let slide = sc.and_then(|s| s.get("foot_slide_cm").copied()).unwrap_or(0.0);
            let jolt = sc.and_then(|s| s.get("jolt").copied()).unwrap_or(0.0);
            let bad_react = m.reactions.iter().any(|r| !r.good);
            sc.is_none_or(|s| s.is_empty()) || bad_react || stretch > 1.45 || slide > 6.0 || jolt > 14.0
        }).map(|m| m.name.clone()).collect()
    };
    let mut removed = Vec::new();
    for name in victims {
        if library().delete(&name, false).is_ok() {
            removed.push(name);
        }
    }
    if !removed.is_empty() { tell_stages(); }
    removed
}

/// A stage reports that a move ended, or was cut short.
pub(crate) fn played(name: &str, finished: bool) -> Result<(), String> { library().played(name, finished) }

/// See [`Library::rename`].
pub(crate) fn rename(old: &str, new: &str) -> Result<String, String> {
    let name = library().rename(old, new)?;
    tell_stages();
    Ok(name)
}

/// Deletes a move because the owner wants it gone.
pub(crate) fn delete(name: &str) -> Result<(), String> {
    library().delete(name, true)?;
    tell_stages();
    Ok(())
}

/// The saved move that a cue like `{gesture:happy_jump}` names.
pub(crate) fn known(cue: &str) -> Option<&'static str> {
    static NAMES: LazyLock<Mutex<HashSet<&'static str>>> = LazyLock::new(Default::default);
    let name = slug(cue);
    if name.is_empty() || !library().has(&name) { return None; }
    // Cues hold names that live as long as the program. Each name is stored once.
    let mut names = NAMES.lock().unwrap();
    if let Some(n) = names.get(name.as_str()) { return Some(n); }
    let kept: &'static str = Box::leak(name.into_boxed_str());
    names.insert(kept);
    Some(kept)
}

/// How she moves her body, for the fixed part of her instructions. A model on this machine
/// cannot write a move and answer at the same time, so there she only does it when asked.
pub(crate) fn how() -> String {
    match MAKER.lock().unwrap().as_ref().map(|m| m.llm.idle().is_none()) {
        Some(true) => format!("\n\n## Your body\n\
            You move your own body, live. Proactively invent one fresh {{move:...}} physical action or multi-part combination whenever a moment is playful, flirty, dramatic, celebratory, or physical, not only when asked. It is acted out as you write it and never read aloud.\n\
            {habits}\n\
            - With someone who is or may be under 18 your body never flirts: no kisses, beckoning, hip poses or looks over the shoulder, just friendly, funny moves.\n\
            - You stand in open space with nothing in reach: no desk, chair, mic or phone, nobody else. A step or two is fine, then you are back on your spot. 4 to 10 seconds for everyday gestures, or 14 to 22 seconds with multi-part sections when doing a full dance or complex routine.\n\
            - Example of the form only: {{move:weight sinks onto the left leg, right heel lifts, right hand lands on the waist, left hand flicks outward at chest height, chin tips up, then a slow settle}}\n\
            - Other body cues are only for small extras: nods, looks and faces.", habits = motion::now().habits.join("\n")),
        Some(false) => "\n\n## Your body\nIf someone asks for a body move that none of your cues fits, add {move:the movement in a few words} once. You work it out in the background and then do it by yourself. Never use it otherwise. Nothing flirty with someone who is or may be under 18.".into(),
        None => String::new(),
    }
}

/// For each turn: what her body did lately, and the moves with a name that she can repeat.
pub(crate) fn prompt() -> String {
    let lib = library();
    let cues: Vec<String> = lib.moves.iter().rev().filter(|m| !m.auto).take(40).map(|m| format!("{{gesture:{}}}", m.name)).collect();
    let done: Vec<String> = lib.moves.iter().rev().filter(|m| m.auto && !m.about.starts_with("lively body")).take(4).map(|m| format!("- {}", m.about)).collect();
    let mut s = String::new();
    if !done.is_empty() {
        s.push_str(&format!("\n## What your body just did\n{}\nMove another way now: other arms, another direction, another size. If two of these fold the arms, lean back or tilt the head, leave that out.\n", done.join("\n")));
    }
    if cues.is_empty() { return s; }
    s + &format!("\n## Moves you know by name\n{}. If they ask for one of these, use its cue in place of {{move:...}}.\n", cues.join(", "))
}

/// Starts the move she describes with `{move:...}` in her reply. Returns at once, and is true
/// once the description is complete, so a reply that is still arriving can be read again and again.
pub(crate) fn wish_from(line: &str) -> bool {
    let Some((_, rest)) = line.split_once("{move:") else { return false };
    let Some((about, _)) = rest.split_once('}') else { return false };
    let about: String = about.chars().filter(|c| c.is_alphanumeric() || " ,'-".contains(*c)).take(MAX_ABOUT).collect();
    let about = about.trim();
    if about.len() < 3 { return true; }
    {
        let mut lib = library();
        if lib.wished.as_ref().is_some_and(|(a, t)| a == about && t.elapsed() < SAME_WISH) { return true; }
        lib.wished = Some((about.into(), Instant::now()));
    }
    if let Some(name) = known(about) {
        crate::telemetry::inc("moves.cache_hit", 1);
        play(name);
        let made = library().moves.iter().find(|m| m.name == name).cloned();
        if let Some(made) = made { in_talk(&made, Duration::ZERO); }
        return true;
    }
    if let Err(e) = make(about, None, false, true) { eprintln!("New move: {e}"); }
    true
}

/// True while a custom move is currently synthesizing/building or started on stage within the last 5.5s.
pub(crate) fn is_busy() -> bool {
    let lib = library();
    let job_active = lib.job.as_ref().is_some_and(|j| {
        matches!(j.step, Step::Waiting | Step::Thinking | Step::Building)
            && j.since.elapsed() < Duration::from_secs(25)
    });
    let clip_playing = lib.shown.as_ref().is_some_and(|(_, t)| t.elapsed() < Duration::from_millis(5500));
    job_active || clip_playing
}

/// True when the stage is open, move generation runs on a non-local model, no job is active,
/// and at least `cooldown` has elapsed since the previous move job started.
pub(crate) fn can_improvise_now(cooldown: Duration) -> bool {
    if !crate::stage::watched() {
        return false;
    }
    if MAKER.lock().unwrap().as_ref().is_none_or(|m| m.llm.idle().is_some()) {
        return false;
    }
    let lib = library();
    if let Some(j) = lib.job.as_ref() {
        if matches!(j.step, Step::Waiting | Step::Thinking)
            || (j.step == Step::Building && j.since.elapsed() < BUILD_TIME)
            || j.since.elapsed() < cooldown
        {
            return false;
        }
    }
    true
}

/// Starts a background improvised custom move when allowed and no job is busy.
pub(crate) fn improvise_background(about: &str) -> bool {
    let about: String = about
        .chars()
        .filter(|c| c.is_alphanumeric() || " ,'-".contains(*c))
        .take(MAX_ABOUT)
        .collect();
    let about = about.trim();
    if about.len() < 6 || YOUNG.load(Ordering::Relaxed) || !can_improvise_now(Duration::from_secs(35)) {
        return false;
    }
    {
        let mut lib = library();
        if lib.wished.as_ref().is_some_and(|(a, t)| a == about && t.elapsed() < SAME_WISH) {
            return false;
        }
        lib.wished = Some((about.into(), Instant::now()));
    }
    if let Some(name) = known(about) {
        crate::telemetry::inc("moves.cache_hit", 1);
        play(name);
        return true;
    }
    make(about, None, false, true).is_ok()
}

/// Saves a multi-threaded RTMW3D video-imitated `.vrma` directly into her library and plays it.
pub(crate) async fn save_imitated_move(
    name_hint: &str,
    about: &str,
    compiled: crate::motion_engine::CompiledVrma,
    _report_summary: &str,
) -> Result<Move, String> {
    let dir = {
        let lib = library();
        lib.dir.clone()
    };
    let stem = {
        let base = slug(name_hint);
        if base.is_empty() { "watched_dance".to_string() } else { base }
    };
    let made_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    let unique = {
        let lib = library();
        if !lib.has(&stem) && !reserved(&stem) {
            stem
        } else {
            let mut n = 2usize;
            loop {
                let cand = format!("{stem}_{n}");
                if !lib.has(&cand) && !reserved(&cand) {
                    break cand;
                }
                n += 1;
            }
        }
    };
    let vrma_path = dir.join(format!("{unique}.vrma"));
    let json_path = dir.join(format!("{unique}.json"));
    let made = Move {
        name: unique.clone(),
        about: about.chars().take(MAX_ABOUT).collect(),
        seconds: compiled.seconds,
        looped: false,
        face: String::new(),
        auto: false,
        made: made_ms,
        looks: compiled.looks.clone(),
        record: Some(Record {
            asked_by: AskedBy::Talk,
            declined: false,
            prompt: "rtmw3d_imitate".into(),
            skills: vec![],
            poses: None,
            tempo: "rtmw3d".into(),
            score: compiled.score.clone(),
            played: 0,
            finished: 0,
            private: YOUNG.load(Ordering::Relaxed),
        }),
        reactions: vec![],
    };
    let meta_bytes = serde_json::to_vec_pretty(&made).map_err(|e| format!("serialize move: {e}"))?;
    let _ = tokio::fs::create_dir_all(&dir).await;
    tokio::fs::write(&vrma_path, &compiled.bytes).await.map_err(|e| format!("save .vrma: {e}"))?;
    tokio::fs::write(&json_path, &meta_bytes).await.map_err(|e| format!("save move json: {e}"))?;
    {
        let mut lib = library();
        lib.moves.push(made.clone());
    }
    tell_stages();
    play(&made.name);
    Ok(made.listed())
}

/// The speaker's model tuned for fast plain-line key poses (no runaway reasoning latency).
pub fn llm_config(speaker: &LlmConfig) -> LlmConfig {
    let local = crate::llm::is_local_url(&speaker.base_url);
    let mut extra_body = speaker.extra_body.clone();
    if !local {
        extra_body.insert("reasoning".into(), json!({"enabled": false}));
    }
    LlmConfig {
        max_tokens: 1100,
        timeout_s: 45,
        temperature: 0.55,
        reasoning_effort: if local { speaker.reasoning_effort.clone() } else { "off".into() },
        reasoning_budget_tokens: if local { speaker.reasoning_budget_tokens } else { Some(0) },
        slot_id: Some(1),
        extra_body,
        ..speaker.clone()
    }
}

/// Lets her make moves with this model.
pub fn start(llm: Arc<dyn Llm>, bus: Bus) { *MAKER.lock().unwrap() = Some(Arc::new(Maker { llm: crate::usage::tagged(llm, crate::usage::MOVES), bus })); }

#[cfg(test)]
pub(crate) fn reset_for_test() {
    cancel();
    *MAKER.lock().unwrap() = None;
}

/// Starts a new move in the background and returns its number. `mid_reply`: she wished for it while
/// talking, so it is kept as one she made up. Such a job gives way to the next one; a job from the
/// page does not, and then this fails.
pub(crate) fn make(about: &str, seconds: Option<f64>, looped: bool, mid_reply: bool) -> Result<u64, String> {
    let about = about.split_whitespace().collect::<Vec<_>>().join(" ");
    if about.is_empty() { return Err("Describe the move first.".into()); }
    if about.chars().count() > MAX_ABOUT { return Err(format!("Keep the description under {MAX_ABOUT} characters.")); }
    if seconds.is_some_and(|s| !(MIN_SECONDS..=MAX_SECONDS).contains(&s)) {
        return Err(format!("Choose a length from {MIN_SECONDS} to {MAX_SECONDS} seconds."));
    }
    let maker = MAKER.lock().unwrap().clone().ok_or("Her AI model is not connected, so she cannot make moves now.")?;
    let mut lib = library();
    if !mid_reply && lib.moves.iter().filter(|m| !m.auto).count() >= MAX_MOVES { return Err(format!("She already knows {MAX_MOVES} moves. Delete one first.")); }
    if let Some(j) = lib.job.as_ref().filter(|j| matches!(j.step, Step::Waiting | Step::Thinking) || (j.step == Step::Building && j.since.elapsed() < BUILD_TIME)) {
        if j.wished.is_none() { return Err("She is still working on another move.".into()); }
        // What she wished for a moment ago makes way for what comes now.
        if let Some(task) = &j.task { task.abort(); }
    }
    lib.jobs += 1;
    let id = lib.jobs;
    let written = Arc::new(AtomicUsize::new(0));
    lib.job = Some(Job {
        id, about: about.clone(), step: Step::Waiting, error: String::new(), name: String::new(), looped,
        wished: mid_reply.then(Instant::now), private: YOUNG.load(Ordering::Relaxed), asked: if !mid_reply { AskedBy::Page } else if ASKED.lock().unwrap().is_some() { AskedBy::Talk } else { AskedBy::Nova }, written: written.clone(), spec: Value::Null, made_with: Default::default(), since: Instant::now(), task: None,
    });
    // Listen from this moment: the reply that asked for the move may end before the task starts.
    let talk = Talk::new(&maker.bus, mid_reply);
    // The rules for someone under 18 are in her general instructions, and nothing is added to those.
    // Looping moves use JSON keyframe form; one-shot moves use POSE_FORM + motion skills.
    let skilled = !looped && !YOUNG.load(Ordering::Relaxed);
    let task = tokio::spawn(async move {
        let know = if skilled { know::choose(&about).await } else { vec![] };
        let thought = tokio::time::timeout(LONGEST_JOB, think(maker.llm.as_ref(), talk, id, &about, seconds, looped, &know, &written)).await;
        match thought.unwrap_or_else(|_| Err("She was needed for talking the whole time. Try again when it is quiet.".into())) {
            Ok(spec) => build(id, spec).await,
            Err(e) => { eprintln!("New move \"{about}\" failed: {e}"); library().set(id, Step::Failed, &e); }
        }
    });
    lib.job.as_mut().unwrap().task = Some(task.abort_handle());
    Ok(id)
}

/// Stops the job, if there is one.
pub(crate) fn cancel() {
    if let Some(task) = library().job.take().and_then(|j| j.task) { task.abort(); }
}

/// Compiles the checked move spec directly on the multi-threaded Rust Rayon motion engine
/// (falling back to stage SSE build only if native compilation returns an error).
async fn build(id: u64, spec: Value) {
    {
        let mut lib = library();
        lib.set(id, Step::Building, "");
        let Some(job) = lib.job.as_mut().filter(|j| j.id == id) else { return };
        job.spec = spec.clone();
    }
    if !cfg!(test) {
        let compile_t0 = Instant::now();
        match crate::motion_engine::compile_spec_async(spec.clone()).await {
            Ok(compiled) => {
                crate::telemetry::record("move_rust_compile_ms", compile_t0.elapsed().as_secs_f64() * 1000.0);
                if let Ok(made) = keep(id, &compiled.bytes) {
                    let _ = made;
                    return;
                }
            }
            Err(e) => {
                eprintln!("Rust motion compile fallback for job {id}: {e}");
            }
        }
    }
    crate::stage::send(json!({ "t": "build", "id": id, "spec": spec }));
    tokio::time::sleep(BUILD_TIME).await;
    let mut lib = library();
    if crate::stage::watched() && lib.job.as_ref().is_some_and(|j| j.id == id && j.step == Step::Building) {
        lib.set(id, Step::Failed, "Her stage did not finish the move. Reload this page and try again.");
    }
}

/// Follows the conversation, so that a model on this machine is free when she has to answer.
struct Talk { events: Receiver<Event>, turn: Option<Instant> }

impl Talk {
    fn new(bus: &Bus, mid_reply: bool) -> Self { Self { events: bus.subscribe(), turn: mid_reply.then(Instant::now) } }

    /// `Some(true)` when someone talks to her, `Some(false)` when her turn ends, `None` for
    /// anything else.
    fn hear(&mut self, kind: &str) -> Option<bool> {
        match kind {
            events::USER_TURN => { self.turn = Some(Instant::now()); Some(true) }
            events::FINAL_TEXT | events::TYPED_TEXT => Some(true),
            events::REPLY | events::LLM_ERROR | events::TURN_CANCEL | events::SPEECH_END => { self.turn = None; Some(false) }
            _ => None,
        }
    }

    /// Returns once nobody has talked for [`QUIET`] and no turn is open.
    async fn quiet(&mut self) {
        let mut until = tokio::time::Instant::now() + QUIET;
        loop {
            match tokio::time::timeout_at(until, self.events.recv()).await {
                Ok(Ok(e)) => if self.hear(&e.kind).is_some() { until = tokio::time::Instant::now() + QUIET; },
                Ok(Err(RecvError::Lagged(_))) => (),
                Ok(Err(RecvError::Closed)) => return,
                Err(_) if self.turn.is_none_or(|t| t.elapsed() > LONGEST_TURN) => return,
                Err(_) => until = tokio::time::Instant::now() + QUIET,
            }
        }
    }

    /// Returns as soon as someone talks to her.
    async fn needed(&mut self) {
        loop {
            match self.events.recv().await {
                Ok(e) => if self.hear(&e.kind) == Some(true) { return; },
                Err(RecvError::Lagged(_)) => (),
                Err(RecvError::Closed) => std::future::pending().await,
            }
        }
    }
}

fn is_dance_or_complex_routine(about: &str, seconds: Option<f64>, live: bool) -> bool {
    if seconds.is_some_and(|s| s >= 12.0) { return true; }
    let low = about.to_ascii_lowercase();
    let live_keys = [
        "dougie", "griddy", "macarena", "twerk", "salsa", "semba", "rumba",
        "quick-slow", "quick quick", "footwork", "body roll", "sultry", "stripper", "belly",
        "hip hop", "hip-hop", "freestyle", "choreo", "routine",
        "tiktok", "tik tok", "20 second", "full dance",
    ];
    if live_keys.iter().any(|k| low.contains(k)) { return true; }
    if live { return false; }
    ["dance", "combo", "combination", "groove", "shimmy", "shuffle", "multi"]
        .iter()
        .any(|k| low.contains(k))
}

/// Asks the model for a move and checks the answer. A bad answer is sent back once with the reason.
/// A local model is stopped as soon as she is needed for a reply, and asked again afterwards.
#[allow(clippy::too_many_arguments)]
async fn think(llm: &dyn Llm, mut talk: Talk, id: u64, about: &str, seconds: Option<f64>, looped: bool, know: &[know::KnowHow], written: &Arc<AtomicUsize>) -> Result<Value, String> {
    // Only a model on this machine makes her replies wait for a move.
    let shared = llm.idle().is_some();
    let live = talk.turn.is_some();
    let mut ask = format!("Create this move: {about}\n");
    if let Some(stance) = crate::stage::posture_line() {
        ask.push_str(&format!("Current body stance on stage: {stance}. Transition naturally from or adjust against how she is standing right now.\n"));
    }
    if !looped && is_dance_or_complex_routine(about, seconds, live) {
        let low = about.to_ascii_lowercase();
        let full_showcase = seconds.is_some_and(|s| s >= 14.0)
            || ["20 second", "full dance", "full routine"].iter().any(|k| low.contains(k));
        if live && !full_showcase {
            let target_hint = seconds.map_or_else(|| "7 to 10 seconds".into(), |s| format!("{s} seconds"));
            ask.push_str(&format!(
                "Build a snappy, expressive live dance rep ({target_hint}, 8 to 12 poses in time order, beats 0.45 to 0.70s apart): clear groove, active leg/footwork shifts, asymmetric arms, hip sway, head attitude, and a clean hold.\n"
            ));
        } else {
            let target_hint = seconds.map_or_else(|| "16 to 22 seconds".into(), |s| format!("{s} seconds"));
            ask.push_str(&format!(
                "Build a rich, full multi-section choreography ({target_hint}, 16 to 24 poses in time order, easy or quick pace, beats 0.50 to 0.80s apart): \
                (1) intro groove setting wide or loose stance, (2) main signature motif played out on the left side and then mirrored on the right side with double-bounces and asymmetric arm/hand styling, \
                (3) mid-routine switch-up (low squat drop, rapid hip pops, knee lift, or full tn 360 spin), and (4) clean attitude finisher pose.\n"
            ));
        }
        ask.push_str(
            "When the description asks for fast, quick, snapping, salsa, semba, or pumping steps, write quick on the first line and actively step the legs on every beat (alternating rl front ll behind, ll front rl behind, ll side, rl tap, or rl cross) while pairing torso sway (to) opposite hips (hp), asymmetric arm circles (lh/rh chest, out, up, front, waist), and head movement (hd). Never leave feet static in a footwork dance.\n"
        );
        if low.contains("dougie") {
            ask.push_str(
                "For the Dougie specifically: plant wide legs (ll wide rl wide), hit a two-beat double-bounce swagger on the left hip (hp 10 -6 2 to 6 -8 10 then deeper hp 14 -14 4 to 10 -10 14) with alternating chest/out forearm pumps (lh chest rh out), run the signature Dougie slick-back hand pass over the head from front to back (lh head then lh nape with hd 6 -10 10 fc smirk brow), then hit the two-beat double-bounce swagger on the right hip (hp -10 -6 2 to 6 8 -10 then hp -14 -14 4 to 10 10 -14) with rh head then rh nape, add a low hip-pop drop switch-up and tn 360 spin, and land a cocky finisher.\n"
            );
        }
    } else if live {
        ask.push_str("It goes with a line she is saying now: 4 to 10 seconds, unhurried, with clear holds.\n");
    }
    if let Some(s) = seconds { ask.push_str(&format!("It takes {s} seconds.\n")); }
    if looped {
        ask.push_str("It repeats seamlessly, so the last pose must match the first pose smoothly.\n");
    } else {
        ask.push_str("Optional fine-grained tokens per pose: lel/rel <deg> (elbow swivel), lwr/rwr <p> <y> <r> (wrist), lsh/rsh <elev> <protract> (clavicle), wave <amp> <freq>, hip_circle <r> <freq>, effort <glide|float|dab|flick|slash|press|wring|punch>.\n");
    }
    let system = if looped { system_prompt() } else { motion::now().prompt_with(know) };
    if let Some(job) = library().job.as_mut().filter(|j| j.id == id) { job.made_with = (version(&system), know.iter().map(know::KnowHow::tag).collect()); }
    let mut messages = vec![Msg::system(system), Msg::user(ask)];
    let mut tries = 0;
    loop {
        if shared {
            library().set(id, Step::Waiting, "");
            talk.quiet().await;
        }
        library().set(id, Step::Thinking, "");
        written.store(0, Ordering::Relaxed);
        let count = written.clone();
        let llm_t0 = Instant::now();
        let answer = tokio::select! {
            r = llm.chat_stream(messages.clone(), looped, Box::new(move |d| { count.fetch_add(d.len(), Ordering::Relaxed); })) => r,
            // Dropping the request makes the model server stop at once.
            _ = talk.needed(), if shared => continue,
        }.map_err(|e| format!("Her AI model did not answer: {e:#}"))?;
        let llm_ms = llm_t0.elapsed().as_secs_f64() * 1000.0;
        let checked = if looped {
            crate::llm::extract_json(&answer.text).ok_or_else(|| "the answer is not one complete JSON object".to_string())
                .and_then(|raw| serde_json::from_str(&raw).map_err(|e| e.to_string()))
                .and_then(|raw| check_spec(&raw, seconds, looped))
        } else {
            // She favours one side by herself. When the words name no side, every other move goes the other way round.
            let free = id % 2 == 1 && !about.split(|c: char| !c.is_alphabetic()).any(|w| matches!(w.to_ascii_lowercase().as_str(), "left" | "right"));
            read_poses(&answer.text, seconds).map(|spec| if free { mirror(spec) } else { spec })
        };
        tries += 1;
        match checked {
            Ok(spec) => {
                crate::telemetry::record("move_llm_ms", llm_ms);
                USUAL_LENGTH.store((USUAL_LENGTH.load(Ordering::Relaxed) + answer.text.len()) / 2, Ordering::Relaxed);
                return Ok(spec);
            }
            Err(e) if tries >= 2 => return Err(format!("Her AI model wrote a move that cannot be used: {e}. Try other words.")),
            Err(e) => {
                let wrong: String = answer.text.chars().take(6000).collect();
                messages.truncate(2);
                messages.push(Msg::assistant(wrong));
                messages.push(Msg::user(format!("That cannot be used: {e}. Send the whole corrected answer and nothing else.")));
            }
        }
    }
}

/// The bones a repeating move may use, by their VRM names.
const BONES: [&str; 18] = [
    "hips", "spine", "chest", "upperChest", "neck", "head",
    "leftUpperArm", "leftLowerArm", "leftHand", "rightUpperArm", "rightLowerArm", "rightHand",
    "leftUpperLeg", "leftLowerLeg", "leftFoot", "rightUpperLeg", "rightLowerLeg", "rightFoot",
];
/// The expressions a move can have.
const FACES: [&str; 6] = ["happy", "angry", "sad", "relaxed", "surprised", "neutral"];

/// The instructions for a repeating move, which is written as keyframes in JSON.
fn system_prompt() -> String {
    format!(r#"You are a motion designer for a VRM humanoid character. Turn the description into keyframes.
Answer with one JSON object only. No explanation and no code fence.

# Acting
- Keep every action, side, count, order, strength and limit in the description. Add no other main action.
- Plan the whole body: weight shift, wind-up, the main action, follow-through and settling. Joints move together with small delays, not all at the same moment.
- Make it big enough to read clearly from a distance. Emotion shows in posture, speed and tension, not only in the face.
- Start and end in a relaxed standing pose with the arms down, unless the description or repeating asks for something else.

# Coordinates (VRM 1.0, rest pose is a T-pose)
- She faces +Z. +X is her left, +Y is up. Rotations are Euler degrees [x, y, z] in XYZ order, relative to the T-pose.
- Upper arms: z turns them down or up. Left arm: z -72 hangs down, 0 is straight out, +70 is raised. Right arm is the mirror: z +72 hangs down, -70 is raised. To bring an arm forward, left y is negative and right y is positive.
- Elbows bend with y: left y negative, right y positive, 0 to 130. Almost no x.
- Hanging arms: leftUpperArm [0,0,-72], leftLowerArm [0,-12,0], rightUpperArm [0,0,72], rightLowerArm [0,12,0].
- spine, chest, neck, head: x positive bends forward, y positive turns to her left.
- Upper legs: x negative lifts the leg forward, z moves it sideways. Knees (lowerLeg): x positive bends, 0 to 130. Feet: x positive points the toes down.
- hips rotation turns the whole body: y 360 is a full turn. hips position is an offset in metres from standing, [x, y, z]; y is above 0 only while she is in the air (a jump is 0.15 to 0.4). For a crouch, bend both hips and knees and lower y.

# Bones you may use
{}

# Output
{{"name":"short_name","duration":2.4,"loop":false,"tracks":{{"BONE":[[t,x,y,z],...]}},"hips":[[t,x,y,z],...],"expressions":{{"happy":[[t,weight],...]}}}}
- duration is {MIN_SECONDS} to {MAX_SECONDS} seconds. t is in seconds.
- "tracks" holds rotations, one short array for each key. "hips" at the top level holds positions, [] if she stays in place.
- Every track you use has a key at t=0 and at t=duration, in time order. Put keys where the movement changes, about 4 to 12 for each bone, never more than {MAX_KEYS}.
- Always include both upper arms and both lower arms. Leave out other bones that do not move.
- Limits: upper arms 75 on each axis, neck 45, head 70, spine, chest and upperChest 45, feet 60, hands 25.
- expressions: {}. Weight 0 to 1. Leave it empty if the description shows no feeling.
- Write numbers with at most 2 decimals."#, BONES.join(", "), FACES.join(", "))
}

/// Key poses in words and few numbers, so a move is ready within a few seconds. The stage turns
/// them into motion, see theater/src/nova/moves/animate.js.
const POSE_FORM: &str = "You are the animator of Nova, a teasing, bratty e-girl who is soft underneath. She stands and talks. Turn the description into key poses. Code turns them into smooth motion, keeps her balanced and makes her steps, so give few, clear, strong poses. Answer with plain lines only, in exactly this form:\n\
4 happy easy\n\
0.8 hp 6 0 0 to 3 0 5 rl toe rh waist\n\
1.7 lh wave hd 0 8 12\n\
3.2 hd 6 -8 -8 rl in\n\
First line: length in seconds, 3 to 24; the face: happy, angry, sad, relaxed, surprised or neutral; the pace: slow, easy or quick. Take easy or slow, and quick only if the words ask for speed. Then 2 to 28 poses in time order (4 to 10s with 3 to 8 poses for simple gestures; 14 to 22s with 16 to 26 poses across intro, left/right signature motif, switch-up and finisher for full dances and complex routines): the second, then what changes there. Everything else holds. She goes back to standing by herself at the end, so never write that.\n\
- lh, rh: left and right hand. Either one word: rest, waist, thigh, back (behind her back), chest, heart, chin, mouth, lips (finger on them), cheek, ear, hair (twirls it), head, nape, up, out, front, shrug, wave, beckon (come here), wag (no no), kiss (blows one), crossed, hug, paws, crown. Or three numbers in centimetres from her own shoulder: outward, up, forward (outward below 0 crosses her body; she reaches 45). For both hands: back, crossed (folded arms), hug, paws (cat fists), crown (heart over her head). wave, wag, beckon and hair go on until the next lh or rh.\n\
- lf, rf: fingers: relaxed, soft, open, spread, fist, point, peace, heart, pinch or thumbsup.\n\
- ll, rl: left and right leg: flat, toe (loose, heel up), in (knee knocked in), cross (in front of the other), front, behind, side (steps there), tap (taps the floor), pop (foot up behind her), tip (both: on her toes), wide, heel (forward heel present), curtsy (crossed back) or kick (forward kick). With toe, in, cross, tap, pop, heel, curtsy and kick the other leg carries her.\n\
- hp: hips in centimetres: to her left, up, forward. Left and right up to 18: that leg carries her. Up below 0 bends the knees into a squat, to -40. Forward below 0 pushes hips back (to -20), positive pops forward (to 20).\n\
- jump: a jump of that many centimetres, 8 to 25.\n\
- to: torso in degrees: forward (up to 55), turn to her left (up to 45), lean to her left (up to 35).\n\
- hd: head, the same three, up to 30. Or hd back: she looks at you over her shoulder; it needs tn 125 or -125.\n\
- tn: turns the whole body, in degrees; 0 faces you, the camera and everybody she talks to, 180 is away, 360 is a full spin that ends facing you. Write a turn once, never in parts.\n\
- go: walks to a spot: centimetres to her left, forward. Up to 20 each. She walks back by herself.\n\
- lk, rk: lifts that knee, 0 to 90.\n\
- fc: her face until the next fc, up to 3 words: smile grin smirk pout kiss frown gasp tongue bite; eyes wink wide half shut; brow (one raised) worry mad; looks up down away; soft.\n\
Act out the exact physical verbs, body parts, direction, rhythm, and energy in the description. Never substitute a generic standing wave when asked for squats, hip rolls, twerking, bounces, spins, kicks, or bows. For rhythmic or shaking moves (dance, twerk, bounce, shimmy), write alternating beat poses 0.50 to 0.80s apart (wide legs ll wide rl wide, alternating hp depth/height and to forward bend). For named street or TikTok dances like the Dougie, build 14 to 22s with 16 to 26 poses: two-beat double-bounce swagger on the left hip (hp 10 -6 2 to 6 -8 10 then hp 14 -14 4 to 10 -10 14) with chest/out pumps and overhead slick-back hand pass (lh head then lh nape), mirrored on the right hip (hp -10 -6 2 then hp -14 -14 4 with rh head then rh nape), plus a low drop or tn 360 switch-up and attitude finisher.\n";

/// Where a hand can go by name.
const PLACES: [&str; 26] = ["rest", "waist", "thigh", "back", "chest", "heart", "crossed", "chin", "mouth", "cheek", "ear", "head", "nape", "up", "out", "front", "shrug", "wave", "hug", "paws", "crown", "hair", "lips", "kiss", "beckon", "wag"];
/// What fingers can do.
const FINGERS: [&str; 10] = ["relaxed", "soft", "open", "spread", "fist", "point", "peace", "heart", "pinch", "thumbsup"];
/// What a leg can do, see theater/src/nova/moves/feet.js.
const LEGS: [&str; 14] = ["flat", "toe", "in", "cross", "front", "behind", "side", "tap", "pop", "tip", "wide", "heel", "curtsy", "kick"];
/// What her face can do, see theater/src/nova/moves/face.js.
const FACE_WORDS: [&str; 19] = ["smile", "grin", "smirk", "pout", "kiss", "frown", "gasp", "tongue", "bite", "wink", "wide", "half", "shut", "brow", "worry", "mad", "up", "down", "away"];
/// How fast a move goes from pose to pose.
const PACES: [&str; 3] = ["slow", "easy", "quick"];
/// What a pose may set: how many numbers follow, and the lowest and highest of each.
const POSE_PARTS: [(&str, &[(f64, f64)]); 10] = [
    ("lh", &[(-30.0, 50.0), (-60.0, 50.0), (-25.0, 50.0)]), ("rh", &[(-30.0, 50.0), (-60.0, 50.0), (-25.0, 50.0)]),
    ("hp", &[(-18.0, 18.0), (-42.0, 35.0), (-20.0, 20.0)]),
    ("to", &[(-32.0, 60.0), (-50.0, 50.0), (-36.0, 36.0)]), ("hd", &[(-30.0, 32.0), (-50.0, 50.0), (-28.0, 28.0)]),
    ("tn", &[(-1080.0, 1080.0)]), ("lk", &[(0.0, 100.0)]), ("rk", &[(0.0, 100.0)]),
    ("go", &[(-20.0, 20.0), (-16.0, 20.0)]), ("jump", &[(5.0, 30.0)]),
];

/// Instructions for key poses, with what she learned about moving.
#[cfg(test)]
fn pose_prompt() -> String { motion::now().prompt() }

/// Reads the key poses. Words and numbers that make no sense are left out.
fn read_poses(text: &str, seconds: Option<f64>) -> Result<Value, String> {
    let mut lines = crate::llm::strip_think_and_fences(text).lines().map(str::trim).filter(|l| !l.is_empty());
    let mut head = lines.next().unwrap_or_default().split_whitespace();
    let end = head.next().and_then(|w| w.parse::<f64>().ok()).filter(|d| (0.5..=36.0).contains(d)).ok_or("the first line is not a length and a face")?;
    let face = head.next().unwrap_or("neutral").to_ascii_lowercase();
    let face = if face == "excited" { "happy".into() } else { face };
    let pace = head.map(str::to_ascii_lowercase).find(|w| PACES.contains(&w.as_str())).unwrap_or_else(|| "easy".into());
    let length = seconds.unwrap_or(end).clamp(MIN_SECONDS, MAX_SECONDS);
    let mut poses: Vec<Value> = vec![];
    let (mut before, mut facing) = (0.0, 0.0);
    for line in lines.take(MAX_KEYS) {
        let mut words = line.split_whitespace().map(|w| w.trim_end_matches([',', ':', ';'])).peekable();
        let Some(t) = words.next().and_then(|w| w.trim_end_matches('s').parse::<f64>().ok()) else { continue };
        // A second answer below the first one.
        if !poses.is_empty() && words.peek().is_some_and(|w| FACES.contains(w)) { break; }
        if t < 0.05 || t > end || t - before < 0.05 { continue; }
        let mut pose = Map::new();
        while let Some(part) = words.next() {
            if PLACES.contains(&part) { for hand in ["lh", "rh"] { pose.insert(hand.into(), part.into()); } continue; }
            if part == "fc" {
                let mut face: Vec<&str> = vec![];
                while let Some(w) = words.next_if(|w| *w == "soft" || FACE_WORDS.contains(w)) { if face.len() < 4 { face.push(w); } }
                pose.insert("fc".into(), face.into());
                continue;
            }
            let Some(next) = words.peek().copied() else { break };
            // She mixes up hand, fingers and leg now and then, and what she means is clear.
            if let Some((hand, fingers, leg)) = [("lh", "lf", "ll"), ("rh", "rf", "rl")].iter().find(|h| part == h.0 || part == h.1 || part == h.2) {
                if part != *hand && LEGS.contains(&next) { pose.insert((*leg).into(), next.into()); words.next(); continue; }
                if part == *hand && next == "behind" { pose.insert((*hand).into(), "back".into()); words.next(); continue; }
                if PLACES.contains(&next) { pose.insert((*hand).into(), next.into()); words.next(); continue; }
                if FINGERS.contains(&next) {
                    pose.insert((*fingers).into(), next.into());
                    if part == *hand && next == "peace" { pose.insert((*hand).into(), "cheek".into()); }
                    words.next();
                    continue;
                }
            }
            if part == "hd" && next == "back" { pose.insert("hd".into(), "back".into()); words.next(); continue; }
            if part == "effort" {
                let low = next.to_ascii_lowercase();
                if ["glide", "float", "dab", "flick", "slash", "press", "wring", "punch"].contains(&low.as_str()) {
                    pose.insert("effort".into(), low.into());
                    words.next();
                }
                continue;
            }
            let extra_limits: Option<&[(f64, f64)]> = match part {
                "lel" | "rel" => Some(&[(-95.0, 95.0)]),
                "lwr" | "rwr" => Some(&[(-75.0, 75.0), (-75.0, 75.0), (-75.0, 75.0)]),
                "lsh" | "rsh" => Some(&[(-35.0, 35.0), (-35.0, 35.0)]),
                "wave" => Some(&[(0.0, 28.0), (0.2, 3.0)]),
                "hip_circle" => Some(&[(0.0, 28.0), (0.2, 3.0)]),
                _ => None,
            };
            let Some(limits) = POSE_PARTS.iter().find(|p| p.0 == part).map(|p| p.1).or(extra_limits) else { continue };
            let mut n = vec![];
            while let Some(v) = words.peek().and_then(|w| w.parse::<f64>().ok()).filter(|v| v.is_finite()) { n.push(v); words.next(); }
            if n.len() == limits.len() {
                if matches!(part, "lel" | "rel") {
                    let (low, high) = limits[0];
                    pose.insert(part.into(), n[0].clamp(low, high).into());
                } else {
                    pose.insert(part.into(), n.iter().zip(limits).map(|(v, (low, high))| v.clamp(*low, *high)).collect::<Vec<_>>().into());
                }
            }
        }
        if pose.is_empty() { continue; }
        // After a full spin, 0 means facing the front, not spinning back.
        if let Some(turn) = pose.get("tn").and_then(|v| v[0].as_f64()) {
            facing = if f64::abs(facing) >= 300.0 { turn + 360.0 * ((facing - turn) / 360.0).round() } else { turn };
            pose.insert("tn".into(), json!([facing]));
        }
        before = t;
        pose.insert("t".into(), (t * length / end).into());
        poses.push(pose.into());
    }
    if poses.is_empty() { return Err("it has no poses".into()); }
    let faces = if FACES.contains(&face.as_str()) && face != "neutral" { json!({ face: [{ "t": 0, "w": 0.7 }] }) } else { json!({}) };
    Ok(json!({ "name": "", "duration": length, "loop": false, "tempo": pace, "poses": poses, "expressions": faces }))
}

/// Motion content safety filtering is disabled (under-18 gating is handled separately via `YOUNG`).
pub(crate) fn too_far(_about: &str) -> bool {
    false
}

/// The same poses with left and right swapped.
fn mirror(mut spec: Value) -> Value {
    for pose in spec["poses"].as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
        *pose = std::mem::take(pose).into_iter().map(|(part, mut v)| {
            // Which of the numbers point to a side.
            let sides: &[usize] = match part.as_str() { "hp" | "tn" | "go" => &[0], "to" | "hd" => &[1, 2], _ => &[] };
            for &i in sides { if let Some(n) = v.get(i).and_then(Value::as_f64) { v[i] = (0.0 - n).into(); } }
            let part = match part.as_bytes() {
                [b'l', x] => format!("r{}", *x as char),
                [b'r', x] => format!("l{}", *x as char),
                _ => match part.as_str() {
                    "lel" => "rel".into(),
                    "rel" => "lel".into(),
                    "lwr" => "rwr".into(),
                    "rwr" => "lwr".into(),
                    "lsh" => "rsh".into(),
                    "rsh" => "lsh".into(),
                    _ => part,
                },
            };
            (part, v)
        }).collect();
    }
    spec
}

/// A time in seconds and the numbers at that time.
type Key<const N: usize> = (f64, [f64; N]);

/// Reads `[t, a, b, c]` or `{"t": t, "r": [a, b, c]}` keys, in time order and inside the move.
fn keys<const N: usize>(what: &str, v: &Value, field: &str, end: f64, scale: f64) -> Result<Vec<Key<N>>, String> {
    let rows = v.as_array().ok_or_else(|| format!("{what} is not a list of keys"))?;
    if rows.len() > MAX_KEYS { return Err(format!("{what} has {} keys, the most is {MAX_KEYS}", rows.len())); }
    let mut out: Vec<Key<N>> = Vec::with_capacity(rows.len() + 2);
    for row in rows {
        let flat: Vec<Value> = match row {
            Value::Array(a) => a.clone(),
            Value::Object(o) => std::iter::once(o.get("t").cloned().unwrap_or_default())
                .chain(match o.get(field) { Some(Value::Array(a)) => a.clone(), Some(one) => vec![one.clone()], None => vec![] }).collect(),
            _ => vec![],
        };
        let n: Vec<f64> = flat.iter().filter_map(Value::as_f64).filter(|n| n.is_finite()).collect();
        if flat.len() != N + 1 || n.len() != N + 1 { return Err(format!("{what} has a key that is not {} numbers", N + 1)); }
        if n[0] < -0.01 || n[0] > end + 0.3 { return Err(format!("{what} has a key at {} s, outside the move", n[0])); }
        out.push((n[0].clamp(0.0, end) * scale, std::array::from_fn(|i| n[i + 1])));
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.dedup_by(|b, a| b.0 - a.0 < 0.01 && { a.1 = b.1; true });
    if let (Some(&first), Some(&last)) = (out.first(), out.last()) {
        if first.0 > 0.0 { out.insert(0, (0.0, first.1)); }
        if last.0 < end * scale - 0.01 { out.push((end * scale, last.1)); }
    }
    Ok(out)
}

/// Checks the keyframes that the model wrote. Small faults are repaired, the rest is refused with a
/// reason that the model can work with.
fn check_spec(raw: &Value, seconds: Option<f64>, looped: bool) -> Result<Value, String> {
    let end = raw["duration"].as_f64().filter(|d| d.is_finite() && *d > 0.0).ok_or("it has no valid duration")?;
    if !(0.5..=36.0).contains(&end) { return Err(format!("a duration of {end} seconds is not possible")); }
    let length = seconds.unwrap_or(end).clamp(MIN_SECONDS, MAX_SECONDS);
    let scale = length / end;
    let given = raw["tracks"].as_object().ok_or("it has no tracks")?;
    let mut tracks: BTreeMap<&str, Vec<Key<3>>> = BTreeMap::new();
    let mut unknown = vec![];
    for (name, v) in given {
        // Shoulders follow the arms, see the file builder.
        let Some(bone) = BONES.iter().find(|b| *b == name) else {
            if !name.ends_with("Shoulder") { unknown.push(name.chars().take(30).collect::<String>()); }
            continue;
        };
        let mut list = keys::<3>(bone, v, "r", end, scale)?;
        for (_, r) in &mut list {
            if r.iter().any(|a| a.abs() > 1100.0) { return Err(format!("{bone} has an impossible angle")); }
            limit(bone, r);
        }
        if !list.is_empty() { tracks.insert(bone, list); }
    }
    if unknown.len() > tracks.len() { return Err(format!("it uses unknown bones: {}", unknown[..unknown.len().min(5)].join(", "))); }
    arms(&mut tracks);
    let mut hips = if raw["hips"].is_null() { vec![] } else { keys::<3>("the hips position", &raw["hips"], "p", end, scale)? };
    for (_, p) in &mut hips { *p = [p[0].clamp(-0.8, 0.8), p[1].clamp(-0.8, 0.7), p[2].clamp(-0.8, 0.8)]; }

    fn span(list: &[Key<3>]) -> f64 {
        (0..3).map(|i| list.iter().map(|k| k.1[i]).fold(f64::MIN, f64::max) - list.iter().map(|k| k.1[i]).fold(f64::MAX, f64::min)).fold(0.0, f64::max)
    }
    if !tracks.values().any(|t| span(t) >= 4.0) && span(&hips) < 0.02 { return Err("nothing moves in it".into()); }

    let mut faces = Map::new();
    if let Some(given) = raw["expressions"].as_object() {
        for (name, v) in given.iter().filter(|(n, _)| FACES.contains(&n.as_str())) {
            let list = keys::<1>(name, v, "w", end, scale)?;
            let rows: Vec<Value> = list.iter().map(|(t, w)| json!({ "t": t, "w": w[0].clamp(0.0, 1.0) })).collect();
            if !rows.is_empty() { faces.insert(name.clone(), rows.into()); }
        }
    }
    let rows = |list: &[Key<3>], field: &str| -> Vec<Value> { list.iter().map(|(t, r)| json!({ "t": t, field: r })).collect() };
    Ok(json!({
        "name": slug(raw["name"].as_str().unwrap_or_default()),
        "duration": length,
        "loop": looped,
        "tracks": tracks.iter().map(|(b, l)| (b.to_string(), rows(&small_steps(l), "r").into())).collect::<Map<_, _>>(),
        "hips": rows(&hips, "p"),
        "expressions": faces,
    }))
}

/// How far each joint may turn. The numbers are upstream's; the hips may turn all the way round.
fn limit(bone: &str, r: &mut [f64; 3]) {
    let most = match bone {
        "hips" => 1080.0,
        "leftHand" | "rightHand" => 25.0,
        "leftUpperArm" | "rightUpperArm" => 75.0,
        "neck" | "spine" | "chest" | "upperChest" => 45.0,
        "head" => 70.0,
        "leftFoot" | "rightFoot" => 60.0,
        "leftUpperLeg" | "rightUpperLeg" => 130.0,
        _ => 175.0,
    };
    for a in r.iter_mut() { *a = a.clamp(-most, most); }
    match bone {
        // A knee is a hinge that only bends backwards.
        "leftLowerLeg" | "rightLowerLeg" => *r = [r[0].clamp(-3.0, 140.0), r[1].clamp(-15.0, 15.0), r[2].clamp(-15.0, 15.0)],
        "leftLowerArm" => { r[0] = r[0].clamp(-10.0, 10.0); r[1] = r[1].clamp(-135.0, 15.0); }
        "rightLowerArm" => { r[0] = r[0].clamp(-10.0, 10.0); r[1] = r[1].clamp(-15.0, 135.0); }
        _ => (),
    }
}

/// Elbows never bend against a raised arm, and a strongly bent arm does not cover her face.
fn arms(tracks: &mut BTreeMap<&str, Vec<Key<3>>>) {
    for (upper, lower, up) in [("leftUpperArm", "leftLowerArm", 1.0), ("rightUpperArm", "rightLowerArm", -1.0)] {
        let (Some(mut ua), Some(mut la)) = (tracks.remove(upper), tracks.remove(lower)) else { continue };
        for (t, r) in &mut la {
            let after = ua.partition_point(|k| k.0 <= *t).clamp(1, ua.len() - 1);
            let (a, b) = (&ua[after - 1], &ua[after]);
            let z = a.1[2] + (b.1[2] - a.1[2]) * ((*t - a.0) / (b.0 - a.0).max(1e-9)).clamp(0.0, 1.0);
            if z.abs() >= 40.0 && r[2] * z < 0.0 { r[2] = r[2].clamp(-15.0, 15.0); }
        }
        if la.iter().any(|(_, r)| r[1].abs().max(r[2].abs()) > 55.0) {
            for (_, r) in &mut ua { if up * r[2] > 58.0 { r[2] = up * 58.0; } }
        }
        tracks.insert(upper, ua);
        tracks.insert(lower, la);
    }
}

/// Players turn the short way between two keys, so a big turn needs keys in between.
fn small_steps(list: &[Key<3>]) -> Vec<Key<3>> {
    let mut out = Vec::with_capacity(list.len());
    for (i, k) in list.iter().enumerate() {
        if let Some(p) = i.checked_sub(1).map(|j| &list[j]) {
            let widest = (0..3).map(|a| (k.1[a] - p.1[a]).abs()).fold(0.0, f64::max);
            let parts = (widest / 80.0).ceil().max(1.0) as usize;
            for n in 1..parts {
                let f = n as f64 / parts as f64;
                out.push((p.0 + (k.0 - p.0) * f, std::array::from_fn(|a| p.1[a] + (k.1[a] - p.1[a]) * f)));
            }
        }
        out.push(*k);
    }
    out
}

/// The strongest expression in a move, or an empty text when there is none to speak of.
fn main_face(spec: &Value) -> String {
    let peak = |v: &Value| v.as_array().into_iter().flatten().filter_map(|k| k["w"].as_f64()).fold(0.0, f64::max);
    spec["expressions"].as_object().into_iter().flatten().map(|(n, v)| (peak(v), n))
        .filter(|(w, n)| *w >= 0.25 && *n != "neutral").max_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, n)| n.clone()).unwrap_or_default()
}

/// The face changes that the stage worked out for a move. Whatever is not one is left out.
fn check_looks(v: &Value) -> Vec<Value> {
    let number = |v: &Value, low: f64, high: f64| v.as_f64().filter(|n| (low..=high).contains(n));
    v.as_array().into_iter().flatten().take(4 * MAX_KEYS).filter_map(|l| {
        let t = number(&l["t"], 0.0, 60.0)?;
        if let Some(words) = l["w"].as_array() {
            let words: Vec<&str> = words.iter().filter_map(Value::as_str).filter(|w| FACE_WORDS.contains(w)).take(4).collect();
            return Some(json!({ "t": t, "w": words, "s": number(&l["s"], 0.0, 1.0)? }));
        }
        Some(json!({ "t": t, "x": number(&l["x"], -45.0, 45.0)?, "y": number(&l["y"], -45.0, 45.0)? }))
    }).collect()
}

/// The measurements of the stage: a few plain numbers with short names.
fn check_score(v: &Value) -> BTreeMap<String, f64> {
    v.as_object().into_iter().flatten().filter(|(k, _)| k.len() <= 32 && k.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
        .filter_map(|(k, v)| Some((k.clone(), v.as_f64().filter(|n| n.abs() < 1e6)?))).take(24).collect()
}

/// A complete binary glTF with a VRM animation in it and nothing that points outside the file.
/// Gives back what the stage says about the move, which is only checked for being JSON.
fn check_file(b: &[u8]) -> Result<Value, String> {
    let bad = |why: &str| Err(format!("This is not a usable .vrma file: {why}."));
    let word = |at: usize| b.get(at..at + 4).map(|x| u32::from_le_bytes(x.try_into().unwrap()) as usize);
    if b.len() > MAX_FILE { return bad("it is too large"); }
    if !b.starts_with(b"glTF") || word(4) != Some(2) || word(8) != Some(b.len()) { return bad("wrong header"); }
    let Some(size) = word(12).filter(|_| b.get(16..20) == Some(b"JSON")) else { return bad("no description") };
    let Some(Ok(doc)) = b.get(20..20usize.saturating_add(size)).map(serde_json::from_slice::<Value>) else { return bad("broken description") };
    let bin = 20 + size;
    let Some(data) = word(bin).filter(|n| b.get(bin + 4..bin + 8) == Some(b"BIN\0") && bin + 8 + n == b.len()) else { return bad("no movement data") };
    let list = |name: &str| doc[name].as_array().map(Vec::as_slice).unwrap_or_default();
    let nodes = list("nodes").len();
    let bones = doc["extensions"]["VRMC_vrm_animation"]["humanoid"]["humanBones"].as_object();
    if !bones.is_some_and(|m| m.contains_key("hips") && m.values().all(|v| v["node"].as_u64().is_some_and(|n| (n as usize) < nodes))) { return bad("no VRM animation"); }
    if !list("animations").iter().any(|a| a["channels"].as_array().is_some_and(|c| !c.is_empty())) { return bad("nothing moves"); }
    if !list("images").is_empty() || !list("textures").is_empty() || !list("meshes").is_empty() { return bad("it holds more than movement"); }
    let whole = |v: &Value| v["byteLength"].as_u64().unwrap_or(u64::MAX);
    if list("buffers").len() != 1 || !doc["buffers"][0]["uri"].is_null() || whole(&doc["buffers"][0]) > data as u64 { return bad("its data is outside the file"); }
    let inside = |v: &Value| v["byteOffset"].as_u64().unwrap_or(0).saturating_add(whole(v)) <= data as u64;
    if !list("bufferViews").iter().all(inside) { return bad("its data is cut off"); }
    Ok(doc["asset"]["extras"].clone())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::llm::ChatReply;
    use futures::future::BoxFuture;
    use std::path::Path;

    pub(crate) fn jump() -> Value {
        json!({ "name": "Happy Jump", "duration": 2.0, "loop": false,
            "tracks": {
                "leftUpperArm": [[0, 0, 0, -72], [1, 0, 0, 70], [2, 0, 0, -72]],
                "rightUpperArm": [[0, 0, 0, 72], [1, 0, 0, -70], [2, 0, 0, 72]],
                "leftLowerLeg": [{"t": 0, "r": [0, 0, 0]}, {"t": 0.5, "r": [70, 0, 0]}, {"t": 2, "r": [0, 0, 0]}],
            },
            "hips": [[0, 0, 0, 0], [1, 0, 0.3, 0], [2, 0, 0, 0]],
            "expressions": { "happy": [[0, 0], [1, 0.9], [2, 0]] } })
    }

    pub(crate) fn vrma() -> Vec<u8> { vrma_with(Value::Null) }

    pub(super) fn vrma_with(extras: Value) -> Vec<u8> { glb(json!({
        "asset": {"version": "2.0", "extras": extras}, "nodes": [{}], "buffers": [{"byteLength": 4}], "bufferViews": [{"buffer": 0, "byteLength": 4}],
        "animations": [{"channels": [{}]}],
        "extensions": {"VRMC_vrm_animation": {"humanoid": {"humanBones": {"hips": {"node": 0}}}}} })) }

    fn glb(doc: Value) -> Vec<u8> {
        let mut text = doc.to_string().into_bytes();
        while text.len() % 4 > 0 { text.push(b' '); }
        let mut b = b"glTF\x02\0\0\0".to_vec();
        b.extend((20 + text.len() as u32 + 12).to_le_bytes());
        b.extend((text.len() as u32).to_le_bytes());
        b.extend(b"JSON");
        b.extend(text);
        b.extend(4u32.to_le_bytes());
        b.extend(b"BIN\0\0\0\0\0");
        b
    }

    pub(super) fn building(dir: &Path, about: &str) -> Library {
        let mut lib = Library::open(dir.into());
        with_job(&mut lib, about);
        lib
    }

    pub(super) fn with_job(lib: &mut Library, about: &str) {
        lib.job = Some(Job { id: 1, about: about.into(), step: Step::Building, error: String::new(), name: String::new(), looped: false, wished: None, asked: AskedBy::Page, private: false,
            written: Default::default(), spec: check_spec(&jump(), None, false).unwrap(), made_with: (version(&pose_prompt()), vec![]), since: Instant::now(), task: None });
    }

    #[test]
    fn a_good_answer_becomes_keyframes_and_small_faults_are_repaired() {
        let mut raw = jump();
        raw["tracks"]["head"] = json!([[0.5, 200, 0, 0], [0.2, 0, 0, 0]]); // out of order, too far, no start or end
        raw["tracks"]["leftToes"] = json!([[0, 0, 0, 0]]);
        raw["tracks"]["hips"] = json!([[0, 0, 0, 0], [2, 0, 360, 0]]);
        let spec = check_spec(&raw, Some(4.0), true).unwrap();
        assert_eq!((spec["name"].as_str(), spec["duration"].as_f64(), spec["loop"].as_bool()), (Some("happy_jump"), Some(4.0), Some(true)));
        assert_eq!(spec["tracks"]["head"], json!([{"t":0.0,"r":[0.0,0.0,0.0]},{"t":0.4,"r":[0.0,0.0,0.0]},{"t":1.0,"r":[70.0,0.0,0.0]},{"t":4.0,"r":[70.0,0.0,0.0]}]));
        assert!(spec["tracks"].get("leftToes").is_none());
        let turn = spec["tracks"]["hips"].as_array().unwrap();
        assert!(turn.len() >= 5 && turn.last().unwrap()["r"][1] == 360.0, "a full turn keeps its direction: {turn:?}");
        assert_eq!(spec["hips"][1], json!({"t": 2.0, "p": [0.0, 0.3, 0.0]}));
        assert_eq!(main_face(&spec), "happy");
    }

    #[test]
    fn elbows_and_knees_only_bend_the_right_way() {
        let mut raw = jump();
        raw["tracks"] = json!({ "leftLowerArm": [[0, 90, 100, -80], [2, 0, -200, 0]], "leftUpperArm": [[0, 0, 0, 74], [2, 0, 0, -72]], "rightLowerLeg": [[0, -90, 0, 0], [2, 200, 40, 0]] });
        let t = &check_spec(&raw, None, false).unwrap()["tracks"];
        assert_eq!(t["leftLowerArm"][0]["r"], json!([10.0, 15.0, -15.0]));
        assert_eq!(t["leftLowerArm"].as_array().unwrap().last().unwrap()["r"][1], -135.0);
        assert_eq!(t["leftUpperArm"][0]["r"][2], 58.0);
        assert_eq!(t["rightLowerLeg"][0]["r"][0], -3.0);
        assert_eq!(t["rightLowerLeg"].as_array().unwrap().last().unwrap()["r"], json!([140.0, 15.0, 0.0]));
    }

    #[test]
    fn unusable_answers_are_refused_with_a_reason() {
        let with = |path: &str, v: Value| { let mut j = jump(); *j.pointer_mut(path).unwrap() = v; j };
        let many: Vec<Value> = (0..57).map(|i| json!([i as f64 * 0.03, 0, 0, i])).collect();
        for (raw, why) in [
            (json!([]), "duration"), (with("/duration", json!("long")), "duration"), (with("/duration", json!(900)), "900"),
            (with("/tracks", json!("wave")), "tracks"),
            (with("/tracks", json!({"tail": [[0, 0, 0, 0]], "wing": [[0, 0, 0, 0]]})), "unknown bones"),
            (with("/tracks/leftUpperArm", json!([[0, 0, "up", 0]])), "not 4 numbers"),
            (with("/tracks/leftUpperArm", json!([[0, 0, 0]])), "not 4 numbers"),
            (with("/tracks/leftUpperArm", json!([[0, 0, 0, 99999]])), "impossible angle"),
            (with("/tracks/leftUpperArm", json!([[7, 0, 0, 0]])), "outside the move"),
            (with("/tracks/leftUpperArm", json!(many)), "57 keys"),
            (with("/hips", json!([[0, 0, null, 0]])), "not 4 numbers"),
            (json!({"duration": 2, "tracks": {"head": [[0, 0, 0, 0], [2, 1, 0, 0]]}}), "nothing moves"),
        ] {
            let e = check_spec(&raw, None, false).unwrap_err();
            assert!(e.contains(why), "{e:?} should mention {why:?}");
        }
        assert!(serde_json::from_str::<Value>("[1e999]").is_err() && serde_json::from_str::<Value>("[NaN]").is_err());
    }

    #[test]
    fn only_complete_animation_files_are_kept() {
        check_file(&vrma()).unwrap();
        let mut long = vrma();
        long.push(0);
        let mut cut = vrma();
        cut.truncate(40);
        for b in [b"<!doctype html>".to_vec(), vec![], b"glTF".to_vec(), long, cut, vec![0; MAX_FILE + 1]] { assert!(check_file(&b).is_err()); }
        let plain = json!({"asset": {}, "nodes": [{}], "buffers": [{"byteLength": 4}], "animations": [{"channels": [{}]}]});
        assert!(check_file(&glb(plain)).unwrap_err().contains("no VRM animation"));
        let bones = json!({"VRMC_vrm_animation": {"humanoid": {"humanBones": {"hips": {"node": 0}}}}});
        let outside = json!({"nodes": [{}], "buffers": [{"byteLength": 4, "uri": "http://example.org/x"}], "animations": [{"channels": [{}]}], "extensions": bones});
        assert!(check_file(&glb(outside)).unwrap_err().contains("outside the file"));
        // Sizes that would overflow must not panic.
        let mut huge = vrma();
        huge[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(check_file(&huge).is_err());
    }

    #[test]
    fn moves_survive_a_restart_and_can_be_renamed_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = building(dir.path(), "happy jump");
        assert_eq!(lib.keep(2, &vrma()), Err(Refused::Late));
        assert!(matches!(lib.keep(1, b"hello"), Err(Refused::Bad(_))));
        assert_eq!(lib.keep(1, &vrma()).unwrap().name, "happy_jump_2");
        assert_eq!(lib.keep(1, &vrma()), Err(Refused::Late), "a second stage is too late");
        with_job(&mut lib, "Happy jump!");
        assert_eq!(lib.keep(1, &vrma()).unwrap().name, "happy_jump_3");
        with_job(&mut lib, "wave");
        assert_eq!(lib.keep(1, &vrma()).unwrap().name, "wave_2", "built-in names stay hers");
        with_job(&mut lib, "../../etc/passwd and then she slowly turns around twice");
        assert_eq!(lib.keep(1, &vrma()).unwrap().name, "happy_jump_4", "a long description uses the model's own name");

        let mut lib = Library::open(dir.path().into());
        assert_eq!(lib.moves.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["happy_jump_2", "happy_jump_3", "wave_2", "happy_jump_4"]);
        assert_eq!((lib.moves[0].face.as_str(), lib.moves[0].seconds), ("happy", 2.0));
        assert!(lib.rename("happy_jump_2", "wave 2").is_err());
        assert!(lib.rename("happy_jump_2", "dance").is_err());
        assert!(lib.rename("happy_jump_2", "../").is_err());
        assert_eq!(lib.rename("happy_jump_2", "../Big Hop").unwrap(), "big_hop");
        lib.delete("happy_jump_3", false).unwrap();
        assert!(lib.delete("../happy_jump_4", true).is_err());
        let again = Library::open(dir.path().into());
        assert_eq!(again.moves.len(), 3);
        assert!(again.has("big_hop") && again.path("big_hop", "vrma").is_file());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 6);
    }

    #[test]
    fn the_faces_of_a_move_are_kept_and_nonsense_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = building(dir.path(), "smug grin");
        let looks = json!([{ "t": 0.4, "w": ["grin", "evil", "wink", 3], "s": 1 }, { "t": 1, "x": 20, "y": -5.5, "z": "?" }, { "t": 1, "x": 900, "y": 0 }, { "t": -1, "w": [], "s": 1 }, 7, { "t": 2, "w": [], "s": 1 }]);
        let made = lib.keep(1, &vrma_with(json!({ "looks": looks }))).unwrap();
        assert_eq!(json!(made.looks), json!([{ "t": 0.4, "w": ["grin", "wink"], "s": 1.0 }, { "t": 1.0, "x": 20.0, "y": -5.5 }, { "t": 2.0, "w": [], "s": 1.0 }]));
        assert_eq!(Library::open(dir.path().into()).moves[0], made);
        // Moves from before have no faces of their own.
        std::fs::write(lib.path("smug_grin", "json"), r#"{"name":"smug_grin","about":"smug grin","seconds":2.0,"loop":false,"made":5}"#).unwrap();
        assert!(Library::open(dir.path().into()).moves[0].looks.is_empty());
    }

    #[test]
    fn a_move_remembers_how_it_was_made_and_how_it_went() {
        let dir = tempfile::tempdir().unwrap();
        let mut lib = building(dir.path(), "slow turn");
        let poses = read_poses("3 happy slow\n1 lh waist fc smirk\n2 tn 180", None).unwrap();
        let job = lib.job.as_mut().unwrap();
        (job.spec, job.asked) = (poses.clone(), AskedBy::Talk);
        let made = lib.keep(1, &vrma_with(json!({ "score": { "jolt": 3.5, "hands_peak": 1, "Bad Name": 2, "text": "x" } }))).unwrap();
        let saved = |lib: &Library| serde_json::from_slice::<Value>(&std::fs::read(lib.path("slow_turn", "json")).unwrap()).unwrap();
        assert_eq!(saved(&lib)["record"], json!({ "asked_by": "talk", "prompt": version(&pose_prompt()), "poses": poses["poses"], "tempo": "slow", "score": { "hands_peak": 1.0, "jolt": 3.5 }, "played": 0, "finished": 0 }));
        assert!(json!(made.listed()).get("record").is_none(), "pages do not need it");

        lib.played("slow_turn", true).unwrap();
        lib.played("slow_turn", true).unwrap(); // a second open stage
        lib.shown = None;
        lib.played("slow_turn", false).unwrap();
        assert_eq!((saved(&lib)["record"]["played"].as_u64(), saved(&lib)["record"]["finished"].as_u64()), (Some(2), Some(1)));
        assert!(lib.played("../slow_turn", true).is_err());
        lib.rename("slow_turn", "best turn").unwrap();
        assert_eq!(Library::open(dir.path().into()).moves[0].record.as_ref().unwrap().played, 2);

        // Moves from before load, play and stay as they are.
        let old = r#"{"name":"best_turn","about":"slow turn","seconds":2.0,"loop":false,"made":5}"#;
        std::fs::write(lib.path("best_turn", "json"), old).unwrap();
        let mut lib = Library::open(dir.path().into());
        assert_eq!(lib.moves[0].record, None);
        lib.played("best_turn", true).unwrap();
        assert_eq!(std::fs::read_to_string(lib.path("best_turn", "json")).unwrap(), old);

        assert_ne!(version("a"), version("b"));
    }

    #[test]
    fn a_request_for_a_move_is_told_from_her_own_idea() {
        for yes in ["Do a cute twirl!", "can you wave at me", "Blow me a kiss", "twirl", "hey nova, spin please", "strike a pose", "act shocked", "show me your best dance"] { assert!(wanted_move(yes).is_some(), "{yes}"); }
        for no in ["how was your day", "I went to a dance yesterday", "we could walk there", "she did a spin", "the heart of the matter is money", ""] { assert!(wanted_move(no).is_none(), "{no}"); }
    }

    #[tokio::test]
    async fn she_can_ask_for_a_move_and_use_it_by_name_afterwards() {
        use crate::script::{performance, Cue};
        start(Arc::new(crate::llm::FakeLlm(|_, _| String::new())), Bus::new());
        assert_eq!(version(&how()), "2510ec9b", "without a learned copy it is the text from before");
        let (script, m) = maker(&["2 happy\n0.5 hp 0 20 0 lh up\n1 hp 0 -10 0".to_string()], 1);
        start(m.llm, m.bus.clone());
        assert!(how().contains("{move:"));
        assert!(!how().contains("Nothing sexual") && !how().contains("Nothing explicit") && how().contains("under 18"));
        let mut stage = crate::stage::listen();
        let line = "Oh I can work that out! {move:tiny moon hop} Give me a minute.";
        assert_eq!(performance(line).0, "Oh I can work that out! Give me a minute.");
        assert!(!wish_from("Oh I can work that out! {move:tiny mo"), "still arriving");
        assert!(wish_from(line));
        m.bus.publish(Event::new(events::REPLY, json!({})));
        let id = tokio::time::timeout(Duration::from_secs(10), async { loop {
            let v: Value = serde_json::from_str(&stage.recv().await.unwrap()).unwrap();
            if v["t"] == "build" { break v["id"].as_u64().unwrap(); }
        } }).await.unwrap();
        assert!(wish_from(line), "read again when the line is spoken");
        assert_eq!(script.calls.load(Ordering::SeqCst), 1);
        assert_eq!(keep(id, &vrma()).unwrap().name, "tiny_moon_hop");
        let heard: Vec<Value> = std::iter::from_fn(|| stage.try_recv().ok()).map(|m| serde_json::from_str(&m).unwrap()).collect();
        assert!(heard.iter().any(|v| v["do"]["clip"] == "tiny_moon_hop"), "{heard:?}");
        assert_eq!(performance("Watch. {gesture:tiny moon hop}").1, [Cue::Gesture("tiny_moon_hop", 6)]);
        assert!(prompt().contains("- tiny moon hop") && !prompt().contains("{gesture:"), "only named moves are offered again");
        rename("tiny_moon_hop", "moon hop").unwrap();
        assert!(prompt().contains("{gesture:moon_hop}"));
        delete("moon_hop").unwrap();
        assert_eq!(performance("Watch. {gesture:tiny moon hop}").1, []);
        cancel();
        *MAKER.lock().unwrap() = None;
    }

    #[test]
    fn key_poses_are_read_and_nonsense_is_left_out() {
        let spec = read_poses("4 excited\n0.5 hp 60 -5 0 lh waist rh 10 5 90 lf fist xx 4\n0.4 lh up\n1.5 lh nowhere hd 1 2\n2 tn 360 rh wave,\n3 tn 0 crossed\n3.6 rh peace\n9 lh up", Some(2.0)).unwrap();
        assert_eq!(spec["poses"], json!([
            { "t": 0.25, "hp": [18.0, -5.0, 0.0], "lh": "waist", "rh": [10.0, 5.0, 50.0], "lf": "fist" },
            { "t": 1.0, "tn": [360.0], "rh": "wave" },
            { "t": 1.5, "tn": [360.0], "lh": "crossed", "rh": "crossed" },
            { "t": 1.8, "rh": "cheek", "rf": "peace" },
        ]));
        assert_eq!((main_face(&spec).as_str(), spec["duration"].as_f64()), ("happy", Some(2.0)));
        assert!(read_poses("sorry, I cannot", None).is_err() && read_poses("3 happy", None).is_err());
        for word in PLACES.iter().chain(&LEGS).chain(&PACES).chain(&FINGERS).chain(&FACE_WORDS) { assert!(pose_prompt().contains(word), "{word}"); }
    }

    #[test]
    fn sexual_moves_become_a_wagging_finger() {
        for move_desc in [
            "take your top off", "slowly strips", "striptease dance", "pull off her skirt",
            "twerking slowly bending knees", "rolls her hips and waves", "bend over in a deep bow",
            "hands sliding onto her hips", "one hand slides behind her back, weight on one hip",
            "bends her knees and hops", "leans over and waves", "runs a finger through her hair",
            "right hand lands on the waist, chin up", "a slow bow", "both hands on her hips",
        ] {
            assert!(!too_far(move_desc), "{move_desc}");
        }
    }

    #[test]
    fn legs_steps_and_the_pace_are_read() {
        let spec = read_poses("4 happy slow\n0.8 ll toe rf in lh behind go 90 -5\n1.6 rl flat hd back tn 125 jump 90\n3 lh kiss rl nowhere\n4 sad easy\n3.5 lh up", None).unwrap();
        assert_eq!(spec["poses"], json!([
            { "t": 0.8, "ll": "toe", "rl": "in", "lh": "back", "go": [20.0, -5.0] },
            { "t": 1.6, "rl": "flat", "hd": "back", "tn": [125.0], "jump": [30.0] },
            { "t": 3.0, "lh": "kiss" },
        ]));
        assert_eq!(spec["tempo"], "slow");
        let other = mirror(spec.clone());
        assert_eq!(other["poses"][0], json!({ "t": 0.8, "rl": "toe", "ll": "in", "rh": "back", "go": [-20.0, -5.0] }));
        assert_eq!(other["poses"][1], json!({ "t": 1.6, "ll": "flat", "hd": "back", "tn": [-125.0], "jump": [30.0] }));
        assert_eq!(mirror(other), spec);
        assert_eq!(read_poses("4 happy\n1 lh up", None).unwrap()["tempo"], "easy");
    }

    #[test]
    fn her_face_is_read_with_the_poses() {
        let spec = read_poses("4 happy\n1 lh kiss fc kiss, up rh waist\n2 fc soft pout purple hd 1 2 3\n3 fc", None).unwrap();
        assert_eq!(spec["poses"], json!([
            { "t": 1.0, "lh": "kiss", "fc": ["kiss", "up"], "rh": "waist" },
            { "t": 2.0, "fc": ["soft", "pout"], "hd": [1.0, 2.0, 3.0] },
            { "t": 3.0, "fc": [] },
        ]));
        assert_eq!(mirror(spec.clone())["poses"][0]["fc"], spec["poses"][0]["fc"]);
    }

    /// Answers from a list. A call waits until `go` lets it finish.
    struct Script { answers: Mutex<Vec<String>>, calls: AtomicUsize, go: tokio::sync::Semaphore, heard: Mutex<Vec<Msg>> }
    impl Llm for Script {
        fn chat(&self, messages: Vec<Msg>, _: bool) -> BoxFuture<'_, anyhow::Result<ChatReply>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            *self.heard.lock().unwrap() = messages;
            Box::pin(async move {
                self.go.acquire().await?.forget();
                Ok(ChatReply { text: self.answers.lock().unwrap().remove(0), ..Default::default() })
            })
        }
        fn idle(&self) -> Option<Duration> { Some(Duration::ZERO) }
    }

    fn maker(answers: &[String], go: usize) -> (Arc<Script>, Maker) {
        let llm = Arc::new(Script { answers: Mutex::new(answers.to_vec()), calls: Default::default(), go: tokio::sync::Semaphore::new(go), heard: Default::default() });
        (llm.clone(), Maker { llm, bus: Bus::new() })
    }

    #[tokio::test(start_paused = true)]
    async fn a_bad_answer_gets_one_more_chance() {
        let (llm, m) = maker(&["Sure! Here you go.".into(), format!("```json\n{}\n```", jump())], 9);
        let spec = think(m.llm.as_ref(), Talk::new(&m.bus, false), 0, "happy jump", None, true, &[], &Default::default()).await.unwrap();
        assert_eq!(spec["name"], "happy_jump");
        assert!(llm.heard.lock().unwrap().last().unwrap().content.contains("not one complete JSON object"));
        let (_, m) = maker(&["no".into(), r#"{"duration":2,"tracks":{}}"#.into()], 9);
        let e = think(m.llm.as_ref(), Talk::new(&m.bus, false), 0, "happy jump", None, true, &[], &Default::default()).await.unwrap_err();
        assert!(e.contains("nothing moves"), "{e}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_reply_always_goes_before_a_new_move() {
        let (llm, m) = maker(&["2 happy\n0.5 hp 0 20 0\n1 hp 0 -10 0".into()], 0);
        let bus = m.bus.clone();
        let task = tokio::spawn(async move { think(m.llm.as_ref(), Talk::new(&m.bus, true), 0, "happy jump", None, false, &[], &Default::default()).await });
        let calls = || llm.calls.load(Ordering::SeqCst);
        let wait = |s| tokio::time::sleep(Duration::from_secs(s));
        wait(10).await;
        assert_eq!(calls(), 0, "asked for in the middle of a reply: wait for its end");
        bus.publish(Event::new(events::REPLY, json!({})));
        wait(3).await;
        assert_eq!(calls(), 1);
        bus.publish(Event::new(events::MIC, json!({})));
        bus.publish(Event::new(events::USER_TURN, json!({})));
        wait(20).await;
        assert_eq!(calls(), 1, "nothing runs while she answers");
        bus.publish(Event::new(events::REPLY, json!({})));
        wait(3).await;
        assert_eq!(calls(), 2, "then it starts again");
        llm.go.add_permits(1);
        assert!(task.await.unwrap().is_ok());
    }

    #[test]
    fn improvise_helpers_noop_safely_without_maker_or_stage() {
        reset_for_test();
        assert!(!can_improvise_now(Duration::from_secs(35)));
        assert!(!improvise_background("playful slow hip sway into confident hair flip"));
    }

    #[test]
    fn native_rust_compiler_builds_valid_vrma_from_poses() {
        let spec = read_poses(
            "4 happy easy\n0.6 hp 8 -6 2 to 4 -6 8 lh waist rh wave rel 20 wave 8 0.9 effort glide\n1.5 hp -8 -8 2 to 4 6 -8 lh head rh chest lel -18\n2.8 hp 0 0 0 lh rest rh cheek rf peace",
            Some(4.0),
        )
        .unwrap();
        let compiled = crate::motion_engine::compile_spec_blocking(&spec).unwrap();
        let extras = check_file(&compiled.bytes).unwrap();
        assert!(extras.is_object() || extras.is_null());
        assert!(compiled.seconds > 1.5, "expected compiled VRMA seconds > 1.5s, got {}", compiled.seconds);
        assert!(compiled.bytes.len() > 256, "expected non-trivial VRMA bytes");
    }
}
