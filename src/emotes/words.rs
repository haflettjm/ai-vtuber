//! Reads what someone said right after an emote. It answers from a closed list, so whatever they
//! say, nothing of their wording gets any further than this file.

use super::What;
use crate::moves::remark;

/// Her ready-made gestures and scripted emotes, with the words people use for them.
const GESTURES: [(&str, &str, &[&str]); 45] = [
    ("present", "open hands", &["present"]), ("dismiss", "waving it off", &["dismiss"]), ("wave", "wave", &["wave", "waves", "waved", "waving"]),
    ("big_wave", "big wave", &["bigwave", "wave", "waves", "waved", "waving"]),
    ("nod", "nod", &["nod", "nods", "nodded", "nodding"]), ("shake", "head shake", &["headshake"]), ("shrug", "shrug", &["shrug", "shrugs", "shrugged", "shrugging"]),
    ("bow", "bow", &["bow", "bows", "bowed", "bowing"]), ("salute", "salute", &["salute", "salutes", "saluted", "saluting"]), ("point", "pointing", &["pointing", "pointed"]), ("laugh", "small laugh", &["laugh", "laughs", "laughed", "laughing", "giggle", "chuckle"]),
    ("think", "thinking pose", &["thinking"]), ("sigh", "sigh", &["sigh", "sighs", "sighed", "sighing"]), ("scoff", "scoff", &["scoff", "scoffs", "scoffed", "eyeroll"]),
    ("gasp", "gasp", &["gasp", "gasps", "gasped"]), ("stretch", "stretch", &["stretch", "stretches", "stretched", "stretching"]),
    ("laugh_hard", "big laugh", &["laugh", "laughs", "laughed", "laughing", "cackle", "cackling"]), ("victory", "victory pose", &["victory", "pose", "posed", "posing", "peace"]),
    ("cheer", "cheer", &["cheer", "cheers", "cheered", "cheering"]), ("slump", "slump", &["slump", "slumps", "slumped", "slouch"]),
    ("dance", "dance", &["dance", "dances", "danced", "dancing", "groove"]),
    ("heart", "hand heart", &["handheart"]), ("hug", "hug", &["hug", "hugs", "hugged"]),
    ("paws", "paws", &["paws"]), ("cat_paws", "cat paws", &["catpaws"]), ("puppy_paws", "puppy paws", &["puppypaws"]),
    ("cute_fists", "fist bounce", &["fistbounce"]), ("dimple", "cheek poke", &["dimple"]), ("fidget", "finger fidget", &["fidget", "fidgeting"]),
    ("pout", "pout hum", &["pouthum"]), ("shh", "shh lean", &["shh", "shush"]), ("look_around", "look around", &["lookaround"]),
    ("frame", "finger frame", &["fingerframe"]), ("impatient", "impatient wait", &["impatient"]), ("jump", "joyful jump", &["joyfuljump"]),
    ("tantrum", "stomp hop", &["tantrum"]), ("showcase", "outfit showcase", &["showcase"]), ("model_pose", "model pose", &["catwalk"]),
    ("rumba", "rumba", &["rumba"]), ("belly_dance", "belly dance", &["bellydance"]), ("check_time", "check time", &["wristwatch"]),
    ("airplane", "airplane glide", &["airplane"]), ("encourage", "encourage", &["encourage"]), ("narrate", "story hands", &["narrate", "gesturing"]), ("struggle", "flail", &["flail", "flailing"]),
];
/// Her faces, with the words people use for them.
const FACES: [(&str, &[&str]); 9] = [
    ("happy", &["smile", "smiles", "smiled", "smiling", "grin"]), ("excited", &[]), ("teasing", &["smirk", "smirks", "smirked", "smirking"]), ("sad", &["pout", "pouting", "frown"]),
    ("annoyed", &["glare", "glaring"]), ("surprised", &[]), ("shy", &["blush", "blushing"]), ("angry", &["scowl"]), ("calm", &[]),
];
/// Moves she makes up are never the same twice, so they are counted by kind.
const KINDS: [&str; 38] = [
    "twirl", "spin", "jump", "hop", "bow", "curtsy", "wave", "clap", "salute", "stretch", "sway", "stomp", "skip", "peace", "heart", "laugh", "dance", "nod", "shrug", "pose",
    "wink", "kiss", "tease", "flirt", "beckon", "hip", "hair",
    "dougie", "jerk", "roll", "lean", "squat", "kick", "point", "groove", "shimmy", "bounce", "custom",
];

/// The kind of a move from the description of it, if it has one of ours.
pub(crate) fn kind_of(about: &str) -> Option<&'static str> {
    words(about).iter().find_map(|w| KINDS.iter().copied().find(|k| w == k || w.strip_suffix('s') == Some(*k)))
}

/// Whether a key from the database is one that this version knows.
pub(super) fn known(key: &str) -> bool {
    match key.split_once(':') {
        Some(("gesture", g)) => GESTURES.iter().any(|x| x.0 == g),
        Some(("face", f)) => FACES.iter().any(|x| x.0 == f),
        Some(("kind", k)) => KINDS.contains(&k),
        Some(("move", m)) => (1..=40).contains(&m.len()) && m.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') && clean(&m.replace('_', " ")),
        _ => false,
    }
}

/// In plain words, for the page and for the learning run.
pub(crate) fn label(key: &str) -> String {
    match key.split_once(':') {
        Some(("gesture", g)) => GESTURES.iter().find(|x| x.0 == g).map_or(g, |x| x.1).into(),
        Some(("face", f)) => format!("{f} face"),
        Some(("kind", k)) => format!("{k} she makes up"),
        Some(("move", m)) => format!("move \"{}\"", m.replace('_', " ")),
        _ => String::new(),
    }
}

/// How much of it there is to see: a dance is noticed before the face that goes with it.
pub(super) fn presence(key: &str) -> f64 {
    match key.split_once(':') {
        Some(("gesture", "wave" | "big_wave" | "bow" | "salute" | "stretch" | "victory" | "cheer" | "slump" | "dance" | "laugh_hard"
            | "heart" | "hug" | "jump" | "tantrum" | "showcase" | "model_pose" | "rumba" | "belly_dance"
            | "airplane" | "struggle" | "shh" | "pout" | "cat_paws" | "puppy_paws" | "impatient") | ("kind" | "move", _)) => 1.0,
        Some(("gesture", _)) => 0.35,
        _ => 0.25,
    }
}

/// The words that mean this emote when people say them.
fn names(key: &str) -> Vec<&str> {
    match key.split_once(':') {
        Some(("gesture", g)) => GESTURES.iter().find(|x| x.0 == g).map_or(vec![], |x| x.2.to_vec()),
        Some(("face", f)) => FACES.iter().find(|x| x.0 == f).map_or(vec![], |x| x.1.to_vec()),
        Some(("kind", k)) => GESTURES.iter().find(|x| x.0 == k).map_or(vec![k], |x| x.2.to_vec()),
        Some(("move", m)) => m.split('_').filter(|w| w.len() > 3).collect(),
        _ => vec![],
    }
}

fn is_face(key: &str) -> bool { key.starts_with("face:") }

/// Lower case words. An apostrophe inside a word stays.
fn words(text: &str) -> Vec<String> {
    text.to_lowercase().replace('\u{2019}', "'").split(|c: char| !c.is_alphanumeric() && c != '\'').map(|w| w.trim_matches('\'').to_string()).filter(|w| !w.is_empty()).collect()
}

/// Filter out minor claims and slurs; adult compliments and flirty moves count normally.
fn clean(text: &str) -> bool {
    !crate::age::says_minor(text) && !crate::callers::has_slur(text)
}

/// Public check for callers in `emotes` before categorizing improvised moves.
pub(crate) fn is_clean(text: &str) -> bool { clean(text) }

/// What a sentence after an emote was.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Read {
    /// About what she showed. `at` is which one, when they named it.
    Comment { what: What, at: Option<usize> },
    Laugh,
    /// Told to be quiet: about her talking, at most a little about the emote.
    Stop,
    /// "Yeah", "ok": neither a comment nor another topic.
    Nothing,
    /// Something else. What comes after it may be about that.
    Other,
}

/// `shown` are the keys of what they could see, the newest last.
pub(super) fn read(text: &str, shown: &[&str]) -> Read {
    if crate::addressing::is_laughter(text) { return Read::Laugh; }
    let said = words(text);
    if said.is_empty() { return Read::Nothing; }
    if !clean(text) { return Read::Other; }
    let has = |w: &str| said.iter().any(|s| s == w);
    let any = |list: &[&str]| list.iter().any(|w| has(w));
    let best = |fits: &dyn Fn(&str) -> bool| (0..shown.len()).filter(|i| fits(shown[*i])).max_by(|a, b| presence(shown[*a]).total_cmp(&presence(shown[*b])).then(a.cmp(b)));
    let named = best(&|k| names(k).iter().any(|n| has(n)));
    let vocabulary = |w: &String| GESTURES.iter().any(|g| g.2.contains(&w.as_str())) || FACES.iter().any(|f| f.1.contains(&w.as_str())) || KINDS.contains(&w.as_str());
    // They talk about a move that she did not show just now.
    if named.is_none() && said.iter().any(vocabulary) { return Read::Other; }
    let at = named.or_else(|| {
        if any(&["face", "expression", "expressions"]) { best(&is_face) }
        else if any(&["move", "moves", "movement", "animation", "gesture", "motion", "emote", "emotes"]) { best(&|k| !is_face(k)) }
        else { None }
    });
    let not = any(&["not", "no", "don't", "dont", "never", "isn't", "wasn't"]);
    if at.is_some() && said.len() <= 7 && !text.contains('?') {
        if any(&["stop", "quit"]) || (has("enough") && !has("good")) || (any(&["don't", "dont"]) && has("do")) { return Read::Comment { what: What::Stop, at }; }
    }
    let again = any(&["again", "encore", "another"]) || (has("more") && any(&["one", "once"]));
    // The careful reading of remarks about moves, which knows no faces and not every emote.
    let plain: Vec<&str> = said.iter().map(|w| if matches!(w.as_str(), "face" | "expression" | "expressions" | "emote" | "emotes") || vocabulary(w) || at.is_some_and(|i| names(shown[i]).contains(&w.as_str())) { "move" } else { w }).collect();
    // "I love dancing" is about them.
    let about_them = (has("i") || has("my") || has("we")) && !any(&["that", "that's", "the", "your", "you", "it", "those"]);
    if !about_them && let Some(good) = remark(&format!("{}{}", plain.join(" "), if text.contains('?') { "?" } else { "" })) {
        return Read::Comment { what: if !good { What::Disliked } else if again { What::Again } else { What::Liked }, at };
    }
    if again && !not && said.len() <= if at.is_some() { 6 } else { 3 } { return Read::Comment { what: What::Again, at }; }
    if crate::operator::is_explicit_stop(text) || (said.len() <= 4 && (text.to_lowercase().contains("shut up") || text.to_lowercase().contains("be quiet"))) { return Read::Stop; }
    if crate::addressing::is_reaction(text) || crate::operator::is_backchannel(text) { return Read::Nothing; }
    Read::Other
}
