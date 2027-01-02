//! Performance scripts from the actor pass: parse, keep only Orpheus's sound tags and
//! known emotion labels, and fall back to plain text so a reply is never lost.
//!
//! A reply arrives as `MOOD: emotion | happiness | energy | label | reason`, then the words, or as
//! JSON. The words carry three kinds of marks: `{gesture:nod}` moves the body, `[laughs]` and
//! `<laugh>` are sounds for the voice, and everything else is spoken. `performance` takes the body
//! cues out, [`to_elevenlabs_text`] prepares the sounds, and [`plain_text_str`] leaves only words.

use serde::{Deserialize, Serialize};

/// Sound tags Orpheus can perform.
pub const TAGS: [&str; 8] = ["laugh", "chuckle", "sigh", "cough", "sniffle", "groan", "yawn", "gasp"];
/// Inline audio tags supported by ElevenLabs Eleven v4 Turbo.
pub const AUDIO_TAGS: [&str; 25] = [
    "laughs", "chuckles", "giggles", "snorts", "scoffs", "sighs", "whispers", "gasps",
    "sarcastic", "excited", "curious", "coughs", "groans", "yawns", "deadpan", "pause",
    "warmly", "softly", "mischievously", "annoyed", "angry", "sad", "surprised", "nervous", "shouts",
];
/// The emotions a line can have. The first one stands in for anything unknown.
pub const EMOTIONS: [&str; 10] =
    ["neutral", "happy", "excited", "teasing", "sad", "annoyed", "surprised", "shy", "angry", "calm"];

/// A piece of a reply that is spoken in one emotion.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Line {
    /// One of [`EMOTIONS`].
    pub emotion: String,
    /// The words, still with their marks.
    pub text: String,
}

/// A whole reply, ready to perform.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Script {
    /// In the order they are spoken. [`parse`] never returns an empty list.
    pub lines: Vec<Line>,
    /// How the reply changes her mood, if it says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mood: Option<crate::persona::MoodChange>,
}

/// What had to be repaired in a model's answer. It goes to the event log.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Validation {
    /// Marks that nothing can perform. They were dropped.
    pub removed_tags: Vec<String>,
    /// Emotions outside [`EMOTIONS`] that became `neutral`.
    pub fixed_emotions: usize,
    /// The answer could not be read, so its plain words are used.
    pub fallback: bool,
}

/// Keeps known `<tag>` and `[audio_tag]` markers, dropping unknown or malformed brackets. A model
/// that puts a swear word in brackets means it as a word, so that is kept without them. Returns the
/// text and what was dropped.
pub fn clean_tags(text: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len());
    let mut removed = vec![];
    let mut rest = text;
    while !rest.is_empty() {
        let Some(pos) = rest.find(['<', '[', ']']) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos]);
        let ch = rest.as_bytes()[pos];
        let after = &rest[pos + 1..];
        match ch {
            b'<' => {
                if let Some(end) = after.find('>') {
                    let inner = &after[..end];
                    if inner.contains('<') {
                        removed.push("<".into());
                        rest = after;
                        continue;
                    }
                    let name = inner.trim().trim_start_matches('/').to_lowercase();
                    if TAGS.contains(&name.as_str()) && !inner.starts_with('/') {
                        out.push('<');
                        out.push_str(&name);
                        out.push('>');
                    } else {
                        removed.push(inner.to_string());
                    }
                    rest = &after[end + 1..];
                } else {
                    removed.push("<".into());
                    rest = after;
                }
            }
            b'[' => {
                if let Some(end) = after.find(']') {
                    let inner = &after[..end];
                    if inner.contains('[') {
                        removed.push("[".into());
                        rest = after;
                        continue;
                    }
                    let name = inner.trim().to_lowercase();
                    if AUDIO_TAGS.contains(&name.as_str()) {
                        out.push('[');
                        out.push_str(&name);
                        out.push(']');
                    } else if is_spoken_bracket_word(inner) {
                        out.push_str(inner.trim());
                    } else {
                        removed.push(inner.to_string());
                    }
                    rest = &after[end + 1..];
                } else {
                    removed.push("[".into());
                    rest = after;
                }
            }
            _ => {
                removed.push("]".into());
                rest = after;
            }
        }
    }
    (collapse_ws(&strip_spoken_dashes(&out)), removed)
}

/// Whether a bracket holds up to four words with a swear word or slang among them.
fn is_spoken_bracket_word(inner: &str) -> bool {
    let words: Vec<&str> = inner.split_whitespace().collect();
    if words.is_empty() || words.len() > 4 {
        return false;
    }
    words.iter().any(|w| {
        let clean = w.trim_matches(|c: char| c.is_ascii_punctuation()).to_ascii_lowercase();
        matches!(
            clean.as_str(),
            "fuck"
                | "fucking"
                | "fucked"
                | "fucker"
                | "motherfucker"
                | "shit"
                | "bullshit"
                | "shitty"
                | "damn"
                | "goddamn"
                | "hell"
                | "ass"
                | "asshole"
                | "bitch"
                | "bastard"
                | "crap"
                | "piss"
                | "dick"
                | "cock"
                | "wtf"
                | "stfu"
                | "lmao"
                | "lmfao"
                | "bruh"
                | "bro"
                | "dude"
        )
    })
}

/// Removes em and en dashes from spoken lines while leaving `{...}` cue tags intact.
fn strip_spoken_dashes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_cue = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' => { in_cue = true; out.push(c); }
            '}' => { in_cue = false; out.push(c); }
            '\u{2014}' | '\u{2013}' if !in_cue => {
                while out.ends_with(' ') { out.pop(); }
                while chars.peek() == Some(&' ') { chars.next(); }
                if !out.is_empty() && !out.ends_with([',', '.', '!', '?', ':', ';']) {
                    out.push(',');
                }
                if chars.peek().is_some_and(|n| !matches!(n, ',' | '.' | '!' | '?' | ':' | ';')) {
                    out.push(' ');
                }
            }
            _ => out.push(c),
        }
    }
    out
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Extracts and strips `{search: ...}` tags so Nova's speaker can trigger Pi web search without
/// speaking the markup aloud.
pub fn extract_search_cues(text: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(text.len());
    let mut queries = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find('{') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        let Some(end) = after.find('}') else {
            out.push('{');
            rest = after;
            break;
        };
        let inner = after[..end].trim();
        let low = inner.to_ascii_lowercase();
        if let Some(prefix_len) = low.strip_prefix("search:").map(|_| 7) {
            let q = inner[prefix_len..].trim();
            if !q.is_empty() && queries.len() < 2 {
                queries.push(q.to_string());
            }
        } else {
            out.push('{');
            out.push_str(&after[..end]);
            out.push('}');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    (collapse_ws(&out), queries)
}

/// The ElevenLabs name for a sound tag of Orpheus.
fn map_legacy_tag(tag: &str) -> Option<&'static str> {
    match tag {
        "laugh" => Some("laughs"),
        "chuckle" => Some("chuckles"),
        "sigh" | "sniffle" => Some("sighs"),
        "cough" => Some("coughs"),
        "gasp" => Some("gasps"),
        "groan" => Some("groans"),
        "yawn" => Some("yawns"),
        _ => None,
    }
}

/// A body cue, and how many spoken characters (without spaces) come before it. The stage turns that
/// into a time.
#[derive(Debug, PartialEq)]
pub(crate) enum Cue {
    Gesture(&'static str, usize),
    Expression(&'static str, usize),
    /// Composable built-in rig facial recipe (for example `"smirk:1.3+bedroom_eyes+blush"`).
    Face(String, usize),
    /// True to look away, false to look back at the camera.
    LookAway(bool),
    /// Turn her body toward a horizontal yaw offset in degrees (-180..=180).
    Turn(i16, usize),
    /// Streamer-mode camera shot and optional movement.
    Camera(&'static str, &'static str, usize),
    /// Fine-grained live 60 Hz canonical mannequin target.
    Mannequin(serde_json::Value, usize),
}

/// Parses `{mannequin: ...}` or `{pose: ...}` into a structured JSON target for the 60 Hz mannequin.
pub(crate) fn parse_mannequin_cue(raw: &str) -> Option<serde_json::Value> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "clear" || trimmed == "rest" {
        return Some(serde_json::json!("clear"));
    }
    if !trimmed.contains('=') {
        let preset = match trimmed.replace(['-', ' '], "_").as_str() {
            "sassy_hip" | "hips" | "hands_on_hips" => serde_json::json!({"lh":"waist","rh":"waist","lf":"soft","rf":"soft","hp":[7,0,2],"to":[3,0,-4],"effort":"glide"}),
            "body_wave" | "wave_body" => serde_json::json!({"wave":[12,0.85],"hp":[6,-4,3],"lh":"waist","rh":"out","effort":"float"}),
            "shy_chin" | "shy" => serde_json::json!({"lh":"chin","lf":"soft","hd":[6,10,-8],"to":[4,-6,0],"effort":"float"}),
            "cheek_pose" | "cheek" => serde_json::json!({"rh":"cheek","rf":"soft","hd":[4,-10,6],"effort":"glide"}),
            "cat_paws" | "paws" => serde_json::json!({"lh":"paws","rh":"paws","lf":"fist","rf":"fist","to":[6,0,0],"effort":"dab"}),
            _ => serde_json::json!({"rh": trimmed, "rf": "soft"}),
        };
        return Some(preset);
    }
    let mut map = serde_json::Map::new();
    for tok in trimmed.split_whitespace() {
        let Some((k, v)) = tok.split_once('=') else { continue };
        match k {
            "lh" | "rh" | "lf" | "rf" | "ll" | "rl" | "effort" => {
                if v.contains(',') {
                    let nums: Vec<f64> = v.split(',').filter_map(|p| p.parse::<f64>().ok()).collect();
                    if nums.len() == 3 {
                        map.insert(k.into(), serde_json::json!(nums));
                    }
                } else {
                    map.insert(k.into(), serde_json::json!(v));
                }
            }
            "hd" if v == "back" => {
                map.insert(k.into(), serde_json::json!("back"));
            }
            "lel" | "rel" | "lk" | "rk" | "weight" | "turn_deg" | "crouch" | "sway" | "hold" => {
                if let Ok(n) = v.parse::<f64>() {
                    map.insert(k.into(), serde_json::json!(n));
                }
            }
            "to" | "hd" | "hp" | "pelvis" | "lwr" | "rwr" | "lsh" | "rsh" | "wave" | "hip_circle" => {
                let nums: Vec<f64> = v.split(',').filter_map(|p| p.parse::<f64>().ok()).collect();
                if !nums.is_empty() && nums.len() <= 3 {
                    map.insert(k.into(), serde_json::json!(nums));
                }
            }
            _ => {}
        }
    }
    (!map.is_empty()).then_some(serde_json::Value::Object(map))
}

/// Canonicalizes a single composable facial-rig token (artist morphs + ARKit equivalents).
fn map_face_part(raw: &str) -> Option<&'static str> {
    let s = raw.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    match s.as_str() {
        "smile" | "soft_smile" => Some("smile"),
        "grin" | "big_smile" | "smile_wide" => Some("grin"),
        "smirk" | "half_smile" => Some("smirk"),
        "lipbite" | "bite" | "lip_bite" => Some("lipbite"),
        "pout" | "pouty" => Some("pout"),
        "kiss" | "pucker" | "duckface" => Some("kiss"),
        "tongue" | "blep" | "tongue_out" => Some("tongue"),
        "cat_mouth" | "triangle" | "triangle_mouth" => Some("cat_mouth"),
        "disgust" | "cringe" | "ick" => Some("disgust"),
        "worry_mouth" => Some("worry_mouth"),
        "frown" => Some("frown"),
        "gasp" | "o_mouth" | "oh" => Some("gasp"),
        "relax_mouth" | "relaxed_mouth" => Some("relax_mouth"),
        "wink" | "wink_l" | "wink_left" => Some("wink"),
        "wink_r" | "wink_right" => Some("wink_r"),
        "bedroom_eyes" | "sleepy_eyes" | "half_lidded" | "half" | "heavy_lids" | "sultry" => Some("bedroom_eyes"),
        "happy_eyes" | "joy_eyes" | "smiling_eyes" => Some("happy_eyes"),
        "wide_eyes" | "wide" | "big_eyes" | "surprise_eyes" => Some("wide_eyes"),
        "sad_eyes" | "puppy_eyes" => Some("sad_eyes"),
        "squint" | "narrow_eyes" => Some("squint"),
        "shut" | "closed_eyes" | "eyes_closed" => Some("shut"),
        "eyeroll" | "eye_roll" => Some("eyeroll"),
        "raise_brow" | "arch_brow" | "brow" | "think_brow" | "skeptical_brow" => Some("raise_brow"),
        "angry_brow" | "mad_brow" | "mad" | "furrow" => Some("angry_brow"),
        "sad_brow" => Some("sad_brow"),
        "worry_brow" | "worry" => Some("worry_brow"),
        "serious_brow" | "focused_brow" => Some("serious_brow"),
        "happy_brow" => Some("happy_brow"),
        "surprise_brow" => Some("surprise_brow"),
        "blush" | "flushed" => Some("blush"),
        "tears" | "cry" | "teary" => Some("tears"),
        "angry_mark" | "vein" | "anger_mark" => Some("angry_mark"),
        "sweat" | "nervous_sweat" | "sweatdrop" => Some("sweat"),
        _ => None,
    }
}

/// Parses a composable `{face: ...}` expression recipe like `"smirk:1.3+bedroom_eyes+blush"`.
pub(crate) fn normalize_face_recipe(raw: &str) -> Option<String> {
    let mut parts = Vec::new();
    for tok in raw.split(['+', ',']).map(str::trim).filter(|s| !s.is_empty()).take(6) {
        let (name_raw, weight_opt) = match tok.split_once(':') {
            Some((n, w)) => (n.trim(), Some(w.trim())),
            None => (tok, None),
        };
        let canonical = map_face_part(name_raw)
            .or_else(|| map_emotion_synonym(name_raw))?;
        if let Some(w_str) = weight_opt {
            if let Ok(w) = w_str.parse::<f32>() {
                if w.is_finite() {
                    let clamped = (w.clamp(0.2, 1.6) * 100.0).round() / 100.0;
                    parts.push(format!("{canonical}:{clamped}"));
                    continue;
                }
            }
        }
        parts.push(canonical.to_string());
    }
    (!parts.is_empty()).then(|| parts.join("+"))
}

/// Parses a body facing direction or angle in degrees (-180..=180).
pub(crate) fn parse_turn_deg(raw: &str) -> Option<i16> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let num = trimmed.trim_end_matches("deg").trim_end_matches('°').trim();
    if let Ok(d) = num.parse::<i16>() {
        return (-180..=180).contains(&d).then_some(d);
    }
    let s = trimmed.replace('-', "_").replace(' ', "_");
    match s.as_str() {
        "front" | "center" | "camera" | "forward" | "reset" => Some(0),
        "slight_left" | "angle_left" | "quarter_left" => Some(28),
        "left" | "side_left" | "profile_left" => Some(65),
        "slight_right" | "angle_right" | "quarter_right" => Some(-28),
        "right" | "side_right" | "profile_right" => Some(-65),
        "over_shoulder" | "shoulder" | "look_back" => Some(132),
        "back" | "around" | "turn_around" => Some(180),
        _ => None,
    }
}

/// Parses a streamer camera cue into `(shot, movement)`.
pub(crate) fn parse_camera_cue(raw: &str) -> Option<(&'static str, &'static str)> {
    let s = raw.trim().to_ascii_lowercase().replace('-', "_").replace(' ', "_");
    match s.as_str() {
        "close_up" | "closeup" | "close" | "intimate" | "whisper" => Some(("close_up", "none")),
        "extreme_close_up" | "eyes" | "macro" => Some(("extreme_close_up", "none")),
        "medium_close_up" | "reaction" => Some(("medium_close_up", "none")),
        "push_in" | "zoom_in" | "lean_in" | "closer" => Some(("medium_close_up", "push_in")),
        "pull_out" | "zoom_out" | "step_back" => Some(("full", "pull_out")),
        "full" | "full_body" | "outfit" | "fit_check" => Some(("full", "none")),
        "wide" | "stage" => Some(("wide", "none")),
        "low" | "dramatic_low" | "hero" => Some(("dramatic_low", "none")),
        "pedestal_up" | "pan_up" | "scan_up" => Some(("full", "pedestal_up")),
        "orbit" | "orbit_subtle" => Some(("medium", "orbit_subtle")),
        "sweep" | "arc_sweep" => Some(("medium", "arc_sweep")),
        "tilt" | "dutch_tilt" => Some(("medium_close_up", "dutch_tilt")),
        "medium" | "normal" | "default" | "reset" => Some(("default", "none")),
        _ => None,
    }
}

/// The gestures and scripted emotes that are built into the stage.
const GESTURES: [&str; 45] = [
    "present", "dismiss", "wave", "big_wave", "nod", "shake", "shrug", "bow", "salute", "point", "laugh", "think", "sigh", "scoff", "gasp",
    "stretch", "laugh_hard", "victory", "cheer", "slump", "dance",
    "heart", "hug", "paws", "cat_paws", "puppy_paws", "cute_fists", "dimple", "fidget", "pout", "shh",
    "look_around", "frame", "impatient", "jump", "tantrum", "showcase", "model_pose", "rumba",
    "belly_dance", "check_time", "airplane", "encourage", "narrate", "struggle",
];

/// The gesture that a model means by a word, or `None`.
fn map_gesture_synonym(raw: &str) -> Option<&'static str> {
    let g = raw.trim().to_ascii_lowercase();
    if let Some(&exact) = GESTURES.iter().find(|&&x| x == g) {
        return Some(exact);
    }
    match g.as_str() {
        "peace" | "win" | "gg" | "v" | "pose" => Some("victory"),
        "belly_laugh" | "cackle" | "rofl" | "lmao" | "dying" => Some("laugh_hard"),
        "hype" | "pump" | "fistpump" | "fist_pump" | "celebrate" => Some("cheer"),
        "yawn" | "reach" | "arms_up" => Some("stretch"),
        "groan" | "defeat" | "tilt" | "slouch" | "droop" => Some("slump"),
        "boogie" | "groove" | "vibe" | "shimmy" | "riverdance" | "bop" | "bounce" | "twerk" | "sway" => Some("dance"),
        "salsa" | "latin" => Some("rumba"),
        "twirl" | "spin" | "turn_around" => Some("showcase"),
        "body_roll" | "hip_roll" | "whine" => Some("belly_dance"),
        "curtsy" => Some("bow"),
        "flex" => Some("victory"),
        "wink" | "cheek_poke" => Some("dimple"),
        "smirk" => Some("shh"),
        "kiss" | "blow_kiss" | "hand_heart" | "handheart" => Some("heart"),
        "joyful_jump" | "happy_jump" | "hop" => Some("jump"),
        "catpaws" => Some("cat_paws"),
        "puppypaws" => Some("puppy_paws"),
        "fist_cute" => Some("cute_fists"),
        "poke_cheek" | "poke_dimple" | "pokedimple" => Some("dimple"),
        "poke_fingers" | "pokefingers" | "shy_fidget" => Some("fidget"),
        "pout_hum" | "pouthum" | "sulk" => Some("pout"),
        "shush" | "shh_lean" | "shhlean" | "quiet" => Some("shh"),
        "impatient_wait" | "impatientwait" | "tap_foot" => Some("impatient"),
        "angry_jump" | "angryjump" | "stomp" => Some("tantrum"),
        "show_off" | "show_full_body" | "showfullbody" | "full_body" | "outfit" => Some("showcase"),
        "belly_wave" | "bellydance" | "bellydancewave" => Some("belly_dance"),
        "scoffs" | "eyeroll" | "eye_roll" => Some("scoff"),
        "laughs" | "giggle" | "giggles" | "chuckle" | "chuckles" => Some("laugh"),
        "sighs" => Some("sigh"),
        "shrugs" => Some("shrug"),
        "nods" => Some("nod"),
        "waves" => Some("wave"),
        "points" => Some("point"),
        "bows" => Some("bow"),
        "salutes" => Some("salute"),
        "cheers" => Some("cheer"),
        "dances" => Some("dance"),
        "stretches" => Some("stretch"),
        "gasps" => Some("gasp"),
        "hugs" => Some("hug"),
        "winks" => Some("dimple"),
        "smirks" => Some("shh"),
        "pouts" => Some("pout"),
        "shakes" | "headshake" | "head_shake" => Some("shake"),
        "eyebrow_raise" | "brow_raise" => Some("think"),
        "rumbadance" => Some("rumba"),
        "modelpose" | "catwalk" => Some("model_pose"),
        "gaze_observe" | "gazeobserve" | "observe" => Some("look_around"),
        "finger_observe" | "fingerobserve" => Some("frame"),
        "checktime" | "watch" => Some("check_time"),
        "airplane_glide" | "airplaneglide" | "glide" => Some("airplane"),
        "gentle_encourage" | "gentleencourage" => Some("encourage"),
        "lifted_struggle" | "liftedstruggle" | "flail" => Some("struggle"),
        _ => None,
    }
}

/// One of her own gestures, or a move she learned.
fn find_gesture(raw: &str) -> Option<&'static str> {
    map_gesture_synonym(raw).or_else(|| crate::moves::known(raw))
}

/// Words that already are a cue, so no learned move may take them.
pub(crate) fn built_in_cue(word: &str) -> bool {
    map_gesture_synonym(word).is_some() || map_emotion_synonym(word).is_some()
        || matches!(word, "sarcasm" | "eyeroll")
}

/// The emotion that a model means by a word, or `None`.
fn map_emotion_synonym(raw: &str) -> Option<&'static str> {
    let e = raw.trim().to_ascii_lowercase();
    if let Some(&exact) = EMOTIONS.iter().find(|&&x| x == e) {
        return Some(exact);
    }
    match e.as_str() {
        "playful" | "cheeky" | "smug" | "sarcastic" | "sarcasm" | "sassy" | "mischievous" | "wry" => Some("teasing"),
        "amused" | "warm" | "glad" | "joyful" | "proud" | "cheerful" => Some("happy"),
        "hyped" | "pumped" | "thrilled" | "energetic" | "eager" => Some("excited"),
        "wistful" | "melancholy" | "lonely" | "gloomy" | "somber" | "dramatic" | "hurt" | "down" | "depressed" => Some("sad"),
        "salty" | "frustrated" | "irritated" | "unimpressed" | "skeptical" | "deadpan" | "dry" | "bored" | "exasperated" => Some("annoyed"),
        "furious" | "mad" | "pissed" | "livid" | "defensive" => Some("angry"),
        "curious" | "intrigued" | "confused" | "shocked" | "startled" | "alert" | "baffled" => Some("surprised"),
        "flustered" | "embarrassed" | "awkward" | "nervous" | "sheepish" | "bashful" => Some("shy"),
        "chill" | "relaxed" | "mellow" | "thoughtful" | "reflective" | "attentive" | "content" => Some("calm"),
        _ => None,
    }
}

/// Takes the body cues out of a text and returns what is left with the cues in order. Vocal tags
/// are kept for the synthesizer, but stage directions are never spoken, unsupported ones included.
/// Only cues on fixed lists, and moves she learned, can drive the body.
pub(crate) fn performance(text: &str) -> (String, Vec<Cue>) {
    let mut cues = Vec::new();
    let mut spoken_chars = 0;
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(['{', '[', '<', '*']) {
        spoken_chars += rest[..pos].chars().filter(|c| !c.is_whitespace()).count();
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        let open = rest.as_bytes()[0];
        if open == b'*' {
            if let Some(end) = rest[1..].find('*') {
                let inner = rest[1..1 + end].trim();
                let words: Vec<&str> = inner.split_whitespace().collect();
                rest = &rest[1 + end + 1..];
                if words.len() == 1 {
                    spoken_chars += words[0].chars().count();
                    out.push_str(words[0]);
                } else if (2..=6).contains(&words.len()) {
                    let low = inner.to_ascii_lowercase();
                    if low.contains("sad") || low.contains("melancholy") {
                        cues.push(Cue::Expression("sad", spoken_chars));
                    } else if low.contains("happy") || low.contains("excited") {
                        cues.push(Cue::Expression("happy", spoken_chars));
                    } else if low.contains("angry") || low.contains("annoyed") {
                        cues.push(Cue::Expression("annoyed", spoken_chars));
                    }
                    if low.contains("sigh") {
                        cues.push(Cue::Gesture("sigh", spoken_chars));
                    } else if low.contains("laugh") || low.contains("giggle") || low.contains("chuckle") {
                        cues.push(Cue::Gesture("laugh", spoken_chars));
                    } else if low.contains("dance") || low.contains("groove") {
                        cues.push(Cue::Gesture("dance", spoken_chars));
                    } else if low.contains("stretch") {
                        cues.push(Cue::Gesture("stretch", spoken_chars));
                    } else if low.contains("cheer") || low.contains("fist") {
                        cues.push(Cue::Gesture("cheer", spoken_chars));
                    } else if low.contains("victory") || low.contains("peace") {
                        cues.push(Cue::Gesture("victory", spoken_chars));
                    } else if low.contains("slump") || low.contains("slouch") {
                        cues.push(Cue::Gesture("slump", spoken_chars));
                    } else if low.contains("shrug") {
                        cues.push(Cue::Gesture("shrug", spoken_chars));
                    } else if low.contains("wave") {
                        cues.push(Cue::Gesture("wave", spoken_chars));
                    }
                }
                continue;
            }
            out.push('*');
            rest = &rest[1..];
            continue;
        }
        let close = match open { b'{' => '}', b'[' => ']', _ => '>' };
        let Some(end) = rest.find(close) else {
            out.push_str(&rest[..1]);
            rest = &rest[1..];
            continue;
        };
        let tag = rest[1..end].trim().to_ascii_lowercase();
        let raw = &rest[..=end];
        rest = &rest[end + 1..];
        if open == b'{' {
            match tag.split_once(':').map(|(k, v)| (k.trim(), v.trim())) {
                Some(("gesture" | "emote", name)) => {
                    for part in name.split("->").flat_map(|s| s.split('+')).map(str::trim).filter(|s| !s.is_empty()).take(4) {
                        if let Some(mapped) = find_gesture(part) {
                            cues.push(Cue::Gesture(mapped, spoken_chars));
                        }
                    }
                }
                Some(("face" | "emotion", emo)) => {
                    let has_combo = emo.contains('+') || emo.contains(',') || emo.contains(':');
                    if !has_combo {
                        if let Some(mapped) = map_emotion_synonym(emo) {
                            cues.push(Cue::Expression(mapped, spoken_chars));
                        } else if let Some(recipe) = normalize_face_recipe(emo) {
                            cues.push(Cue::Face(recipe, spoken_chars));
                        }
                    } else if let Some(recipe) = normalize_face_recipe(emo) {
                        cues.push(Cue::Face(recipe, spoken_chars));
                    }
                }
                Some(("look", "away")) => cues.push(Cue::LookAway(true)),
                Some(("look", "camera")) => cues.push(Cue::LookAway(false)),
                Some(("look", _)) => (),
                Some(("turn" | "facing" | "face_dir", dir)) => {
                    if let Some(deg) = parse_turn_deg(dir) {
                        cues.push(Cue::Turn(deg, spoken_chars));
                    }
                }
                Some(("camera" | "cam" | "shot", spec)) => {
                    if let Some((shot, movement)) = parse_camera_cue(spec) {
                        cues.push(Cue::Camera(shot, movement, spoken_chars));
                    }
                }
                Some(("mannequin" | "pose", spec)) => {
                    if let Some(goal) = parse_mannequin_cue(spec) {
                        cues.push(Cue::Mannequin(goal, spoken_chars));
                    }
                }
                None => {
                    if tag == "pause" || tag == "beat" {
                        out.push_str("[pause]");
                    } else if matches!(tag.as_str(), "eyeroll" | "eye roll") {
                        cues.push(Cue::Gesture("scoff", spoken_chars));
                        cues.push(Cue::Face("eyeroll".into(), spoken_chars));
                    } else if matches!(tag.as_str(), "sarcasm" | "sarcastic" | "deadpan") {
                        cues.push(Cue::Gesture("scoff", spoken_chars));
                        cues.push(Cue::Expression("teasing", spoken_chars));
                    } else if let Some(name) = find_gesture(&tag) {
                        cues.push(Cue::Gesture(name, spoken_chars));
                    } else if let Some(mapped) = map_emotion_synonym(&tag) {
                        cues.push(Cue::Expression(mapped, spoken_chars));
                    } else if let Some(recipe) = normalize_face_recipe(&tag) {
                        cues.push(Cue::Face(recipe, spoken_chars));
                    }
                }
                _ => (),
            }
            continue;
        }
        out.push_str(raw);
        let vocal = if open == b'<' { map_legacy_tag(&tag).unwrap_or("") } else { &tag };
        let name = match vocal {
            "laughs" | "chuckles" | "giggles" | "snorts" => "laugh",
            "sighs" | "groans" | "yawns" => "sigh",
            "scoffs" | "deadpan" | "sarcastic" => "scoff",
            "gasps" => "gasp",
            "curious" => "think",
            "excited" => "nod",
            _ => continue,
        };
        cues.push(Cue::Gesture(name, spoken_chars));
    }
    out.push_str(rest);
    (collapse_ws(&out), cues)
}

/// Converts `<tag>` markers to ElevenLabs `[tag]` audio tags and keeps valid `[..]` tags.
pub fn to_elevenlabs_text(text: &str) -> String {
    let (cleaned, _) = clean_tags(&performance(text).0);
    let mut out = String::with_capacity(cleaned.len());
    let mut rest = cleaned.as_str();
    while let Some(pos) = rest.find('<') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        if let Some(end) = after.find('>') {
            let tag = &after[..end];
            if let Some(mapped) = map_legacy_tag(tag) {
                out.push('[');
                out.push_str(mapped);
                out.push(']');
            }
            rest = &after[end + 1..];
        } else {
            rest = after;
        }
    }
    out.push_str(rest);
    collapse_ws(&out)
}

/// Strips both `<..>` and `[..]` inline tags, leaving only spoken words.
pub fn plain_text_str(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_angle = false;
    let mut in_square = false;
    for c in performance(text).0.chars() {
        match c {
            '<' if !in_square => in_angle = true,
            '>' if in_angle => in_angle = false,
            '[' if !in_angle => in_square = true,
            ']' if in_square => in_square = false,
            _ if !in_angle && !in_square => out.push(c),
            _ => {}
        }
    }
    collapse_ws(&out)
}

fn strip_fences(s: &str) -> &str {
    crate::llm::strip_think_and_fences(s)
}

fn normalize_emotion(raw: &str, v: &mut Validation) -> String {
    let e = raw.trim().to_lowercase();
    if EMOTIONS.contains(&e.as_str()) {
        e
    } else {
        v.fixed_emotions += 1;
        "neutral".into()
    }
}

/// Reads a mood line: `MOOD: emotion | happiness | energy | label | reason`, or the short form
/// `MOOD: emotion | happiness | label`. A number that cannot be read counts as 0. `None` when it is
/// not a mood line.
pub fn parse_mood_header(header_line: &str) -> Option<(String, crate::persona::MoodChange, Validation)> {
    let header = header_line.trim();
    let rest = if header.len() >= 5 && header[..5].eq_ignore_ascii_case("MOOD:") {
        header[5..].trim()
    } else {
        return None;
    };
    let parts: Vec<&str> = rest.split('|').map(str::trim).collect();
    if parts.len() < 3 {
        return None;
    }
    let mut v = Validation::default();
    let valence_delta = parts[1].parse::<f32>().unwrap_or(0.0);
    let (energy_delta, label, reason) = if parts.len() == 3 {
        (0.0, parts[2].to_string(), String::new())
    } else {
        let e = parts[2].parse::<f32>().unwrap_or(0.0);
        let lbl = parts[3].to_string();
        let rsn = parts.get(4).map(|s| s.to_string()).unwrap_or_default();
        (e, lbl, rsn)
    };
    let emotion = if let Some(mapped) = map_emotion_synonym(parts[0]) {
        mapped.to_string()
    } else if let Some(mapped_lbl) = map_emotion_synonym(&label) {
        mapped_lbl.to_string()
    } else {
        normalize_emotion(parts[0], &mut v)
    };
    Some((
        emotion,
        crate::persona::MoodChange {
            valence_delta,
            energy_delta,
            label,
            reason,
        },
        v,
    ))
}

/// Where the next mood note starts: `MOOD:` with a `|` after it on the same line.
fn find_mood_note(s: &str) -> Option<usize> {
    s.char_indices().map(|(i, _)| i).find(|&i| {
        s.get(i..i + 5).is_some_and(|w| w.eq_ignore_ascii_case("MOOD:"))
            && !s[..i].ends_with(char::is_alphanumeric)
            && s[i..].lines().next().is_some_and(|l| l.contains('|'))
    })
}

/// Splits a reply into its mood note and the words to say. The model is asked for the note
/// on a line of its own, first. It sometimes puts the words on that same line, or says them
/// before the note, and the note must never be spoken.
pub fn split_mood_note(cleaned: &str) -> Option<(String, &str)> {
    let at = find_mood_note(cleaned)?;
    let before = cleaned[..at].trim();
    let note = &cleaned[at..];
    let (line, after) = note.split_once('\n').unwrap_or((note, ""));
    // A second note means the model started over: what follows repeats what came before.
    let after = find_mood_note(after).map_or(after, |end| &after[..end]);

    let last = line.rfind('|')? + 1;
    let field = line[last..].trim_start();
    let word_end = field.find(char::is_whitespace).unwrap_or(field.len());
    let rest = field[word_end..].trim();
    let is_speech = !rest.is_empty()
        && line.matches('|').count() <= 3
        && (after.trim().is_empty() || rest.contains(['.', '!', '?', '[', '{']) || rest.split_whitespace().count() > 3);
    if is_speech {
        let label_end = last + (line[last..].len() - field.len()) + word_end;
        let header = line[..label_end].trim().to_string();
        let words = note[label_end..].trim_start();
        return Some((header, find_mood_note(words).map_or(words, |end| &words[..end])));
    }
    let body = if after.trim().is_empty() { before } else { after };
    Some((line.trim().to_string(), body))
}

/// The first part of a reply that is still being written, so that the voice can start early.
#[derive(Debug, Clone, PartialEq)]
pub struct EarlyClause {
    pub emotion: String,
    pub mood: crate::persona::MoodChange,
    /// The words of it, cleaned but still with their marks.
    pub clause_text: String,
    pub validation: Validation,
    /// Byte offset into the raw body after the mood note, where the remaining text begins.
    pub body_rest_offset: usize,
}

/// Every bracket that was opened is closed, so a cut here does not split a mark.
fn has_balanced_tags(s: &str) -> bool {
    let mut sq = 0usize;
    let mut cu = 0usize;
    let mut an = 0usize;
    for ch in s.chars() {
        match ch {
            '[' => sq += 1,
            ']' => sq = sq.saturating_sub(1),
            '{' => cu += 1,
            '}' => cu = cu.saturating_sub(1),
            '<' => an += 1,
            '>' => an = an.saturating_sub(1),
            _ => {}
        }
    }
    sq == 0 && cu == 0 && an == 0
}

/// Extract the earliest complete, speakable prefix once the next clause starts. It has at least
/// three spoken words. `None` while the mood line, or such a prefix, is not complete.
pub fn split_early_clause(streamed_raw: &str) -> Option<EarlyClause> {
    let trimmed = streamed_raw.trim_start();
    if trimmed.starts_with("<think>") && !trimmed.contains("</think>") {
        return None;
    }
    let cleaned = strip_fences(streamed_raw);
    // The note is complete only once its line has ended.
    cleaned[find_mood_note(cleaned)?..].find('\n')?;
    let (header, after_nl) = split_mood_note(cleaned)?;
    let (emotion, mood, mut validation) = parse_mood_header(&header)?;
    let clauses = crate::safety::split_clauses(after_nl);
    // A short opener ("A robot?") can share a segment with the next clause.
    // Keep offsets in the original body, before any whitespace or tag cleanup.
    let mut rest = after_nl;
    for clause in clauses.iter().take(clauses.len().saturating_sub(1)) {
        rest = rest.trim_start().strip_prefix(clause.as_str())?;
        let pos = after_nl.len() - rest.len();
        let prefix = after_nl[..pos].trim_start();
        if !has_balanced_tags(prefix) {
            continue;
        }
        let (clause_text, removed) = clean_tags(prefix);
        if plain_text_str(&clause_text).split_whitespace().count() < 3 {
            continue;
        }
        validation.removed_tags.extend(removed);
        return Some(EarlyClause {
            emotion,
            mood,
            clause_text,
            validation,
            body_rest_offset: pos,
        });
    }
    None
}

/// Reads the form with a `MOOD:` line. The lines after it become one line of speech.
fn parse_compact(raw: &str) -> Option<(Script, Validation)> {
    let (header, body) = split_mood_note(raw)?;
    let (emotion, mood, mut v) = parse_mood_header(&header)?;
    let body = body.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
    let (text, removed) = clean_tags(&body);
    v.removed_tags.extend(removed);
    if text.is_empty() {
        return None;
    }
    Some((
        Script {
            lines: vec![Line { emotion, text }],
            mood: Some(mood),
        },
        v,
    ))
}

/// Parses actor output (JSON or compact `MOOD:` format). On failure returns None.
pub fn parse(raw: &str) -> Option<(Script, Validation)> {
    let cleaned = strip_fences(raw);
    if let Ok(mut script) = serde_json::from_str::<Script>(cleaned) {
        let mut v = Validation::default();
        for line in &mut script.lines {
            let words = split_mood_note(&line.text).map_or(line.text.as_str(), |(_, words)| words);
            let (text, removed) = clean_tags(words);
            line.text = text;
            v.removed_tags.extend(removed);
            line.emotion = normalize_emotion(&line.emotion, &mut v);
        }
        script.lines.retain(|l| !l.text.is_empty());
        return (!script.lines.is_empty()).then_some((script, v));
    }
    parse_compact(cleaned)
}

/// Strips malformed pipe-less uppercase `MOOD:` prefixes (e.g. `MOOD:flirty_tease Twerk?`)
/// while leaving normal prose like `Mood: ruined.` intact.
fn strip_bare_uppercase_mood(raw: &str) -> &str {
    let trimmed = raw.trim_start();
    let Some(rest) = trimmed.strip_prefix("MOOD:") else { return raw };
    if let Some((first_line, tail)) = rest.split_once('\n') {
        let header_words: Vec<&str> = first_line.split_whitespace().collect();
        if !header_words.is_empty()
            && header_words.len() <= 3
            && header_words
                .iter()
                .all(|w| w.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
            && !tail.trim().is_empty()
        {
            return tail.trim_start();
        }
    }
    let mut after = rest.trim_start();
    for i in 0..3 {
        let end = after.find(char::is_whitespace).unwrap_or(after.len());
        let tok = &after[..end];
        let is_mood_tok = !tok.is_empty()
            && tok.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
        if !is_mood_tok {
            break;
        }
        let next = after[end..].trim_start();
        if next.is_empty() {
            return "";
        }
        if i == 0 || next.starts_with(|c: char| c.is_ascii_uppercase() || matches!(c, '{' | '[' | '"' | '\'')) {
            after = next;
            if next.starts_with(|c: char| c.is_ascii_uppercase() || matches!(c, '{' | '[' | '"' | '\'')) {
                break;
            }
        } else {
            break;
        }
    }
    after
}

/// Plain reply spoken as-is when the actor pass fails twice.
pub fn fallback(reply: &str) -> (Script, Validation) {
    let words = split_mood_note(reply).map_or_else(|| strip_bare_uppercase_mood(reply), |(_, words)| words);
    let (text, removed) = clean_tags(words);
    (
        Script { lines: vec![Line { emotion: "neutral".into(), text }], mood: None },
        Validation { removed_tags: removed, fixed_emotions: 0, fallback: true },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_directions_never_reach_subtitles_or_synthesis() {
        let text = "{gesture:wave} Hi [giggles] {look:away} there {gesture:move} {look:camera}";
        let (clean, cues) = performance(text);
        assert_eq!(clean, "Hi [giggles] there");
        assert_eq!(to_elevenlabs_text(text), clean);
        assert_eq!(plain_text_str(text), "Hi there");
        assert_eq!(cues, [Cue::Gesture("wave", 0), Cue::Gesture("laugh", 2), Cue::LookAway(true), Cue::LookAway(false)]);
        let (_, cues) = performance("<chuckle> [laughs] [sighs] [groans] [scoffs] [deadpan] [gasps]");
        assert_eq!(cues, ["laugh", "laugh", "sigh", "sigh", "scoff", "scoff", "gasp"].map(|name| Cue::Gesture(name, 0)));
    }

    #[test]
    fn keeps_known_tags_and_drops_unknown() {
        let (t, removed) = clean_tags("No way <laugh> that's <whisper>wild</whisper> <GASP>");
        assert_eq!(t, "No way <laugh> that's wild <gasp>");
        assert_eq!(removed, vec!["whisper", "/whisper"]);
    }

    #[test]
    fn parses_fenced_json_and_fixes_emotions() {
        let raw = "```json\n{\"lines\":[{\"emotion\":\"Excited\",\"text\":\"Hi! <chuckle>\"},{\"emotion\":\"smug\",\"text\":\"ok\"}],\
                   \"mood\":{\"valence_delta\":0.1,\"energy_delta\":0.2,\"label\":\"playful\",\"reason\":\"fun chat\"}}\n```";
        let (s, v) = parse(raw).unwrap();
        assert_eq!(s.lines[0], Line { emotion: "excited".into(), text: "Hi! <chuckle>".into() });
        assert_eq!(s.lines[1].emotion, "neutral");
        assert_eq!(v.fixed_emotions, 1);
        assert!(s.mood.is_some());
    }

    #[test]
    fn bad_json_is_none_and_fallback_keeps_reply() {
        assert!(parse("not json").is_none());
        assert!(parse("{\"lines\":[]}").is_none());
        let (s, v) = fallback("Sure thing <wink>");
        assert_eq!(s.lines[0].text, "Sure thing");
        assert!(v.fallback);
    }

    #[test]
    fn square_tags_mapping_and_plain_text_stripping() {
        let (t, removed) = clean_tags("[WHISPERS] secret [bogus] [pause] [unclosed");
        assert_eq!(t, "[whispers] secret [pause] unclosed");
        assert_eq!(removed, vec!["bogus", "["]);

        let mapped = to_elevenlabs_text("Hey <laugh> <sniffle> [whispers] look <gasp> [unknown]");
        assert_eq!(mapped, "Hey [laughs] [sighs] [whispers] look [gasps]");

        assert_eq!(
            plain_text_str("Hey <laugh> [whispers] look <gasp> [pause] here"),
            "Hey look here"
        );
    }

    #[test]
    fn parses_compact_mood_header_and_tagged_speech() {
        let raw = "MOOD: Annoyed | -0.20 | 0.10 | salty\n[sighs] Bro that joke was cooked.";
        let (s, v) = parse(raw).unwrap();
        assert_eq!(s.lines[0].emotion, "annoyed");
        assert_eq!(s.lines[0].text, "[sighs] Bro that joke was cooked.");
        assert_eq!(v.fixed_emotions, 0);
        let m = s.mood.unwrap();
        assert!((m.valence_delta - (-0.20)).abs() < 1e-5);
        assert!((m.energy_delta - 0.10).abs() < 1e-5);
        assert_eq!(m.label, "salty");
    }

    #[test]
    fn the_mood_note_is_never_spoken() {
        let said = |raw: &str| {
            let (s, v) = parse(raw).unwrap_or_else(|| panic!("not parsed: {raw}"));
            assert!(!v.fallback);
            (s.mood.unwrap().label, s.lines[0].text.clone())
        };
        let got = |label: &str, text: &str| (label.to_string(), text.to_string());
        // Both of these were spoken in a call on 2026-12-31.
        assert_eq!(said("MOOD: teasing | 0.1 | 0.1 | teasing Language."), got("teasing", "Language."));
        assert_eq!(
            said("Depends... who's your crush exactly.\nMOOD: teasing | 0.12 | 0.15 | teasing\nDepends... who's your crush exactly."),
            got("teasing", "Depends... who's your crush exactly.")
        );
        assert_eq!(said("Fine by me. MOOD: calm | 0.0 | 0.0 | calm"), got("calm", "Fine by me."));
        assert_eq!(said("MOOD: calm | 0.0 | 0.0 | calm One. Two?\nThree."), got("calm", "One. Two? Three."));
        assert_eq!(said("MOOD: calm | 0.0 | 0.0 | calm\nOne.\nMOOD: calm | 0.0 | 0.0 | calm\nOne."), got("calm", "One."));
        assert_eq!(said("MOOD: calm | 0.0 | 0.0 | very calm\nOne."), got("very calm", "One."));
        // Only a note: nothing to say, and the fallback must not read it out.
        let only = "MOOD: calm | 0.0 | 0.0 | calm";
        assert!(parse(only).is_none());
        assert_eq!(fallback(only).0.lines[0].text, "");
        // The note can also sit inside a JSON line.
        let (s, _) = parse(r#"{"lines":[{"emotion":"calm","text":"MOOD: calm | 0.0 | 0.0 | calm\nOne."}]}"#).unwrap();
        assert_eq!(s.lines[0].text, "One.");
        // The word itself is still hers to use.
        assert_eq!(fallback("Mood: ruined.").0.lines[0].text, "Mood: ruined.");
    }

    #[test]
    fn early_speech_matches_the_full_reply_wherever_the_note_is() {
        for raw in [
            "MOOD: calm | 0.0 | 0.0 | calm\nOne two three four. Five six seven eight. Nine ten.",
            "MOOD: calm | 0.0 | 0.0 | calm One two three four.\nFive six seven eight. Nine ten.",
            "One two three four. MOOD: calm | 0.0 | 0.0 | calm\nOne two three four. Five six seven eight. Nine ten.",
        ] {
            let ends = raw.char_indices().map(|(i, c)| i + c.len_utf8());
            let early = ends.filter_map(|n| split_early_clause(&raw[..n])).next().expect("early clause");
            let (_, words) = split_mood_note(raw).unwrap();
            let whole = format!("{} {}", early.clause_text, words[early.body_rest_offset..].trim());
            assert_eq!(collapse_ws(&whole), "One two three four. Five six seven eight. Nine ten.", "{raw}");
        }
    }

    #[test]
    fn bracketed_swears_unwrap_to_spoken_words_while_unknown_stage_tags_drop() {
        let (t1, r1) = clean_tags("[fuck] there, you happy now?");
        assert_eq!(t1, "fuck there, you happy now?");
        assert!(r1.is_empty());

        let (t2, r2) = clean_tags("[What the fuck!] [scoffs] [bogus]");
        assert_eq!(t2, "What the fuck! [scoffs]");
        assert_eq!(r2, vec!["bogus"]);
    }

    #[test]
    fn split_early_clause_waits_for_second_clause_and_preserves_rest() {
        assert!(split_early_clause("MOOD: teasing | 0.0 | 0.0 | smug\nStill typing clause one.").is_none());

        let streamed = "MOOD: teasing | 0.1 | 0.05 | smug\n[chuckles] {gesture:wave} First clause lands fast! Second";
        let early = split_early_clause(streamed).expect("early clause");
        assert_eq!(early.emotion, "teasing");
        assert_eq!(early.clause_text, "[chuckles] {gesture:wave} First clause lands fast!");
        let (_, after_nl) = streamed.split_once('\n').unwrap();
        let full_rem = format!("{} clause finishes.", &after_nl[early.body_rest_offset..]);
        assert_eq!(full_rem.trim(), "Second clause finishes.");
    }

    #[test]
    fn short_opening_waits_for_a_speakable_prefix_without_losing_the_tail() {
        let header = "MOOD: teasing | 0.1 | 0.05 | smug\n";
        let body = "  A robot?  {gesture:shrug} I’m still learning!";
        assert!(split_early_clause(&format!("{header}{body}")).is_none());
        assert!(split_early_clause(&format!("{header}A robot? [chuckles")).is_none());
        let streamed = format!("{body}  A robot? More");
        let early = split_early_clause(&format!("{header}{streamed}")).unwrap();
        assert_eq!(plain_text_str(&early.clause_text), "A robot? I’m still learning!");
        assert!(early.clause_text.contains("{gesture:shrug}"));
        assert_eq!(&streamed[early.body_rest_offset..], "  A robot? More");
    }

    #[test]
    fn parses_vrma_big_emotes_and_synonyms() {
        let (text, cues) = performance(
            "{gesture:victory} {emote:stretch} {cheer} {slump} {gesture:laugh_hard} {peace} {gesture:dance} {groove}",
        );
        assert_eq!(text, "");
        assert_eq!(
            cues,
            vec![
                Cue::Gesture("victory", 0),
                Cue::Gesture("stretch", 0),
                Cue::Gesture("cheer", 0),
                Cue::Gesture("slump", 0),
                Cue::Gesture("laugh_hard", 0),
                Cue::Gesture("victory", 0),
                Cue::Gesture("dance", 0),
                Cue::Gesture("dance", 0),
            ]
        );
    }

    #[test]
    fn parses_chained_gesture_combos() {
        let (text, cues) = performance("{gesture:wave + dance -> victory} Hey chat.");
        assert_eq!(text, "Hey chat.");
        assert_eq!(
            cues,
            vec![
                Cue::Gesture("wave", 0),
                Cue::Gesture("dance", 0),
                Cue::Gesture("victory", 0),
            ]
        );
    }

    #[test]
    fn parses_scripted_mocap_emotes() {
        let (text, cues) = performance("{emote:cat_paws} {gesture:shh} {emote:hand_heart} {gesture:belly_dance + showcase}");
        assert_eq!(text, "");
        assert_eq!(
            cues,
            vec![
                Cue::Gesture("cat_paws", 0),
                Cue::Gesture("shh", 0),
                Cue::Gesture("heart", 0),
                Cue::Gesture("belly_dance", 0),
                Cue::Gesture("showcase", 0),
            ]
        );
    }

    #[test]
    fn parses_turn_and_camera_cues_and_strips_them_from_speech() {
        let raw = "{turn:slight_left} Hey! {camera:push_in} Look closer. {turn:-45deg} {cam:outfit} {facing:front} {shot:reset}";
        let (text, cues) = performance(raw);
        assert_eq!(text, "Hey! Look closer.");
        assert_eq!(plain_text_str(raw), "Hey! Look closer.");
        assert_eq!(to_elevenlabs_text(raw), "Hey! Look closer.");
        assert_eq!(
            cues,
            vec![
                Cue::Turn(28, 0),
                Cue::Camera("medium_close_up", "push_in", 4),
                Cue::Turn(-45, 15),
                Cue::Camera("full", "none", 15),
                Cue::Turn(0, 15),
                Cue::Camera("default", "none", 15),
            ]
        );
        assert_eq!(parse_turn_deg("back"), Some(180));
        assert_eq!(parse_turn_deg("999"), None);
        assert_eq!(parse_camera_cue("unknown_shot"), None);
    }

    #[test]
    fn strip_spoken_dashes_preserves_cues_and_removes_em_en_dashes() {
        let raw = "{move:fast salsa \u{2014} quick steps} Hold on \u{2014} watch this \u{2013} cleaner footwork!";
        let cleaned = strip_spoken_dashes(raw);
        assert!(cleaned.starts_with("{move:fast salsa \u{2014} quick steps}"), "{cleaned}");
        assert!(!cleaned[cleaned.find('}').unwrap()..].contains('\u{2014}'), "{cleaned}");
        assert!(!cleaned[cleaned.find('}').unwrap()..].contains('\u{2013}'), "{cleaned}");
        assert!(cleaned.contains("Hold on, watch this, cleaner footwork!"), "{cleaned}");
    }

    #[test]
    fn strip_bare_uppercase_mood_keeps_normal_prose() {
        assert_eq!(fallback("MOOD:flirty_tease Twerk?").0.lines[0].text, "Twerk?");
        assert_eq!(fallback("MOOD: rumba Another go?").0.lines[0].text, "Another go?");
        assert_eq!(fallback("MOOD: lazy tease So you were just gonna stand there, huh?").0.lines[0].text, "So you were just gonna stand there, huh?");
        assert_eq!(fallback("Mood: ruined.").0.lines[0].text, "Mood: ruined.");
    }
}
