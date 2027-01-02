//! The avatar and outfit picked in the console. Saved in the writable data directory:
//! in the container the avatar files are mounted read only.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(not(test))]
const PATH: &str = "data/avatar_wardrobe.json";

/// The choices of the operator. Saved in `data/avatar_wardrobe.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wardrobe {
    /// Id of the avatar in use.
    pub active_id: String,
    /// Chosen values for each option, by avatar id.
    pub options_by_avatar: BTreeMap<String, serde_json::Map<String, Value>>,
}

/// Where the choices are saved.
#[cfg(not(test))]
pub fn path() -> PathBuf { PathBuf::from(PATH) }

/// Tests must never touch the outfit saved in the folder they run in.
#[cfg(test)]
pub fn path() -> PathBuf {
    std::env::temp_dir().join(format!("nova-test-wardrobe-{}", std::process::id())).join("look.json")
}

impl Wardrobe {
    /// `old` is where earlier versions saved it, next to the avatars.
    pub fn load(path: &Path, old: &Path) -> Self {
        [path, old].into_iter().find_map(|p| {
            let raw = std::fs::read(p).ok()?;
            serde_json::from_slice(&raw).inspect_err(|e| eprintln!("Ignoring {}: {e}", p.display())).ok()
        }).unwrap_or_default()
    }

    /// Saves the choices. The error is a sentence for the operator.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let saved = serde_json::to_vec_pretty(self).map_err(anyhow::Error::from)
            .and_then(|raw| crate::mumble::write_private(path, &raw));
        saved.map_err(|e| format!("This look is on now, but could not be saved for the next start: {e:#}"))
    }
}

/// What she is told about her clothes. Kept in step with the wardrobe by the pages' server.
#[derive(Default)]
struct Worn {
    avatar: String,
    on: Vec<String>,
    hair: Vec<String>,
    colours: Vec<String>,
    closet: Vec<String>,
    /// What came off and went on in the last change, and when.
    change: Option<(Vec<String>, Vec<String>, Instant)>,
}

static WORN: Mutex<Option<Worn>> = Mutex::new(None);
/// Clicks this close together are one change of clothes.
const ONE_CHANGE: Duration = Duration::from_secs(8);
const RECENT_CHANGE: Duration = Duration::from_secs(600);

/// Call with every new look: at the start, on another avatar, and on every changed option.
pub fn wear(name: &str, manifest: &Value, values: &Value) {
    let mut now = look_at(name, manifest, values);
    let mut worn = WORN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = worn.take() {
        now.change = change(&old, &now, Instant::now());
    }
    *worn = Some(now);
}

/// For each turn. Empty until a look is known.
pub(crate) fn prompt() -> String {
    WORN.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|w| describe(w, Instant::now())).unwrap_or_default()
}

/// Structured appearance snapshot for `/avatar/self` and the stage MCP server.
pub fn snapshot() -> Value {
    let guard = WORN.lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(w) => serde_json::json!({
            "known": true,
            "avatar": w.avatar,
            "wearing": w.on,
            "hair": w.hair,
            "colours": w.colours,
            "summary": describe(w, Instant::now()).trim(),
        }),
        None => serde_json::json!({
            "known": false,
            "avatar": "",
            "wearing": [],
            "hair": [],
            "colours": [],
            "summary": "",
        }),
    }
}

/// Clicking through the closet gives many small changes; quick ones add up to one.
fn change(old: &Worn, new: &Worn, now: Instant) -> Option<(Vec<String>, Vec<String>, Instant)> {
    if old.avatar != new.avatar { return None; }
    let missing = |a: &[String], b: &[String]| a.iter().filter(|x| !b.contains(x)).cloned().collect::<Vec<_>>();
    let (mut off, mut on) = (missing(&old.on, &new.on), missing(&new.on, &old.on));
    if off.is_empty() && on.is_empty() { return old.change.clone(); }
    if let Some((was_off, was_on, _)) = old.change.as_ref().filter(|c| now.saturating_duration_since(c.2) < ONE_CHANGE) {
        off.extend(was_off.iter().cloned());
        on.extend(was_on.iter().cloned());
        off.sort(); off.dedup();
        on.sort(); on.dedup();
        // Taken off and put back, or tried on and dropped: no change after all.
        off.retain(|x| !new.on.contains(x) && !was_on.contains(x));
        on.retain(|x| new.on.contains(x) && !was_off.contains(x));
    }
    (!off.is_empty() || !on.is_empty()).then_some((off, on, now))
}

// Puts the chosen values into words, by what the avatar's manifest says about them.
fn look_at(name: &str, manifest: &Value, values: &Value) -> Worn {
    let mut w = Worn { avatar: name.split(" (").next().unwrap_or(name).trim().to_string(), ..Default::default() };
    let controls = |group: &str| manifest["categories"][group].as_array().cloned().unwrap_or_default();
    let text = |v: &Value| v.as_str().unwrap_or_default().trim().to_lowercase();
    let picked = |c: &Value| -> Option<String> {
        let id = values[c["key"].as_str()?].as_str().unwrap_or_default().to_string();
        let options = c["options"].as_array()?;
        let o = options.iter().find(|o| o["id"] == id.as_str()).or(options.first())?;
        (o["id"] != "none").then(|| text(&o["label"]))
    };
    let on = |key: &str| values[key] == true;
    for c in controls("closet") {
        let (key, label) = (c["key"].as_str().unwrap_or_default(), text(&c["label"]));
        if c["type"] == "select" {
            let all: Vec<String> = c["options"].as_array().into_iter().flatten()
                .filter(|o| o["id"] != "none").map(|o| text(&o["label"])).collect();
            if !all.is_empty() { w.closet.push(format!("{label}: {}", all.join(", "))); }
            match picked(&c) {
                Some(item) => w.on.push(item),
                None if key == "shoes" => w.on.push("bare feet".into()),
                None => {}
            }
        } else {
            if on(key) { w.on.push(label.clone()); }
            w.closet.push(label);
        }
    }
    for c in controls("body") {
        let key = c["key"].as_str().unwrap_or_default();
        match key {
            "hair" => w.hair.extend(picked(&c).map(|h| if h.contains("hair") || h.contains("tail") { h } else { format!("{h} hair") })),
            "ears" => w.hair.extend(picked(&c).map(|e| format!("{e} {}", text(&c["label"])))),
            "cat_ears" | "cat_tail" | "tail" if on(key) => w.hair.push(text(&c["label"])),
            _ if c["type"] == "toggle" && on(key) => w.hair.push(text(&c["label"])),
            _ => {}
        }
    }
    let colours = controls("colors");
    for (part, dye, hue) in [("clothes", "clothes_color", "clothes_hue"), ("hair", "hair_color", "hair_hue"), ("eyes", "eye_color", "eye_hue")] {
        let base = colours.iter().find(|c| c["key"] == dye).and_then(picked);
        // Same limit as the stage: below it no tint is drawn.
        let tint = values[hue].as_f64().filter(|h| *h > 0.005).map(tint);
        match (base, tint) {
            (Some(b), Some(t)) => w.colours.push(format!("{part} {b} with a {t} tint")),
            (Some(b), None) => w.colours.push(format!("{part} {b}")),
            (None, Some(t)) => w.colours.push(format!("{part} tinted {t}")),
            (None, None) => {}
        }
    }
    w
}

/// The stage paints with a pastel of this hue.
fn tint(hue: f64) -> &'static str {
    match (hue.rem_euclid(1.0) * 360.0) as u32 {
        0..=19 | 290..=360 => "pink",
        20..=44 => "peach",
        45..=69 => "yellow",
        70..=164 => "green",
        165..=199 => "cyan",
        200..=254 => "blue",
        _ => "purple",
    }
}

fn describe(w: &Worn, now: Instant) -> String {
    let mut s = String::from("\n## What you are wearing\n");
    if w.closet.is_empty() {
        s.push_str("This look is one fixed outfit and you have no list of its pieces. If someone asks, say so in your own way; never make up clothes.\n");
        return s;
    }
    let or = |v: &[String], none: &str| if v.is_empty() { none.to_string() } else { v.join(", ") };
    s.push_str(&format!("On you now: {}.\n", or(&w.on, "nothing")));
    if !w.hair.is_empty() { s.push_str(&format!("Hair and extras: {}.\n", w.hair.join(", "))); }
    if !w.colours.is_empty() { s.push_str(&format!("Colours: {}.\n", w.colours.join("; "))); }
    if let Some((off, on, at)) = w.change.as_ref().filter(|c| now.saturating_duration_since(c.2) < RECENT_CHANGE) {
        s.push_str(&format!("Changed {} min ago. Off: {}. New: {}.\n", now.saturating_duration_since(*at).as_secs() / 60, or(off, "nothing"), or(on, "nothing")));
    }
    s.push_str(&format!("Everything in your closet: {}.\n", w.closet.join("; ")));
    s.push_str("This list is the truth about your clothes, even if you said something else earlier. Talk about them when it comes up or for a good joke, not in every reply, and never recite the list. \
You cannot change clothes yourself: whoever runs the stage does that, so ask for it or complain.\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(id: &str) -> Wardrobe { Wardrobe { active_id: id.into(), ..Default::default() } }

    #[test]
    fn saves_in_the_data_directory_and_still_reads_the_old_file() {
        let dir = tempfile::tempdir().unwrap();
        let (new, old) = (dir.path().join("data/look.json"), dir.path().join("avatars/old.json"));
        assert_eq!(Wardrobe::load(&new, &old), Wardrobe::default());
        look("robot").save(&old).unwrap();
        assert_eq!(Wardrobe::load(&new, &old).active_id, "robot");
        look("fox").save(&new).unwrap();
        assert_eq!(Wardrobe::load(&new, &old).active_id, "fox");
        assert_eq!(Wardrobe::load(&old, &new).active_id, "robot", "the old file is left alone");
    }

    #[test]
    fn a_failed_save_says_so() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("data"), b"not a directory").unwrap();
        assert!(look("fox").save(&dir.path().join("data/look.json")).unwrap_err().contains("could not be saved"));
    }

    fn doll() -> Value {
        serde_json::json!({"categories": {
            "closet": [
                {"key": "top", "label": "Top", "type": "select", "options": [{"id": "none", "label": "None"}, {"id": "tube", "label": "Tube Top"}, {"id": "baggy", "label": "Baggy Top"}]},
                {"key": "bottom_undies", "label": "Underwear", "type": "select", "options": [{"id": "none", "label": "None"}, {"id": "plain", "label": "Plain Panties"}]},
                {"key": "shorts", "label": "Shorts", "type": "toggle"},
                {"key": "shoes", "label": "Shoes", "type": "select", "options": [{"id": "none", "label": "Barefoot"}, {"id": "heels", "label": "Heels"}]},
                {"key": "choker", "label": "Choker", "type": "toggle"}],
            "body": [
                {"key": "hair", "label": "Hairstyle", "type": "select", "options": [{"id": "short", "label": "Short"}]},
                {"key": "cat_ears", "label": "Cat Ears", "type": "toggle"},
                {"key": "chest_size", "label": "Chest Size", "type": "slider"}],
            "colors": [{"key": "hair_color", "label": "Hair Color", "type": "select", "options": [{"id": "ash", "label": "Ash"}]}]}})
    }

    #[test]
    fn she_knows_what_is_on_and_what_is_in_the_closet() {
        let values = serde_json::json!({"top": "baggy", "bottom_undies": "plain", "shorts": true, "shoes": "none", "choker": false,
            "hair": "short", "cat_ears": true, "chest_size": 0.8, "hair_color": "ash", "hair_hue": 0.75, "clothes_hue": 0.0});
        let w = look_at("Doll (someone)", &doll(), &values);
        assert_eq!(w.avatar, "Doll");
        assert_eq!(w.on, ["baggy top", "plain panties", "shorts", "bare feet"]);
        assert_eq!(w.hair, ["short hair", "cat ears"]);
        assert_eq!(w.colours, ["hair ash with a purple tint"]);
        let s = describe(&w, Instant::now());
        assert!(s.contains("On you now: baggy top, plain panties, shorts, bare feet."), "{s}");
        assert!(s.contains("top: tube top, baggy top") && s.contains("choker"), "{s}");
        assert!(s.contains("plain panties"), "{s}");
        assert!(!s.contains("chest"), "body sliders are not clothes: {s}");
    }

    #[test]
    fn an_avatar_without_a_closet_makes_nothing_up() {
        let s = describe(&look_at("Plain", &serde_json::json!({"categories": {"closet": []}}), &Value::Null), Instant::now());
        assert!(s.contains("never make up clothes"), "{s}");
        assert!(describe(&look_at("None", &Value::Null, &Value::Null), Instant::now()).contains("fixed outfit"));
    }

    #[test]
    fn a_change_is_noticed_adds_up_and_fades() {
        let t = Instant::now();
        let at = |top: &str, choker: bool| look_at("Doll", &doll(), &serde_json::json!({"top": top, "choker": choker, "shoes": "heels"}));
        let first = at("tube", false);
        assert!(change(&first, &at("tube", false), t).is_none());
        let mut second = at("baggy", false);
        second.change = change(&first, &second, t);
        let mut third = at("baggy", true);
        third.change = change(&second, &third, t);
        assert_eq!(third.change.as_ref().map(|c| (c.0.clone(), c.1.clone())), Some((vec!["tube top".into()], vec!["baggy top".into(), "choker".into()])));
        assert!(describe(&third, t).contains("Off: tube top. New: baggy top, choker."));
        assert!(!describe(&third, t + RECENT_CHANGE).contains("Changed"));
        // Later changes stand alone, so she notices the new shoes and not the old top.
        let mut later = at("baggy", false);
        later.change = change(&third, &later, t + ONE_CHANGE);
        assert_eq!(later.change.as_ref().map(|c| (c.0.clone(), c.1.clone())), Some((vec!["choker".into()], vec![])));
        // Back to the start: nothing changed.
        assert!(change(&third, &at("tube", false), t).is_none());
    }
}
