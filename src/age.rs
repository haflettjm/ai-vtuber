//! Someone who says they are under 18. In 1-on-1 or voice calls it applies to the room; in
//! `stream_chat` or livestream mode it scopes per speaker so one troll in chat cannot lock the
//! entire stream for four hours. Also supports deterministic birth-year and graduation-year checks
//! plus an operator clear method.
use std::collections::HashMap;
use std::sync::Mutex;

/// Long enough for a whole stream or call. "I lied, I'm 27" does not end it.
pub(crate) const LASTS: f64 = 4.0 * 3600.0;
/// Where the moment is kept, so that a restart does not end it either.
pub const STATE: &str = "someone_under_18_at";

/// Room-level and per-speaker under-18 flags, in Unix seconds.
#[derive(Default)]
struct YoungState {
    room_at: Option<f64>,
    room_saved: bool,
    speakers: HashMap<String, f64>,
}

/// Tracks under-18 claims for both rooms and individual stream-chat speakers.
#[derive(Default)]
pub struct Young(Mutex<YoungState>);

impl Young {
    /// Call with every room-level line (1-on-1 or non-stream call).
    pub fn heard(&self, text: &str, now: f64) {
        if says_minor(text) {
            let mut s = self.0.lock().unwrap();
            s.room_at = Some(now);
            s.room_saved = false;
        }
    }

    /// Call with a speaker-tagged line. In `stream_chat` or livestream mode, only that speaker is
    /// flagged so one troll cannot lock the entire stream. Returns true when triggered.
    pub fn heard_from(&self, speaker_id: &str, channel: &str, livestream: bool, text: &str, now: f64) -> bool {
        if !says_minor(text) {
            return false;
        }
        self.flag_speaker(speaker_id, channel, livestream, now);
        true
    }

    /// Flag a speaker (and the room when not in `stream_chat` / livestream mode).
    pub fn flag_speaker(&self, speaker_id: &str, channel: &str, livestream: bool, now: f64) {
        let mut s = self.0.lock().unwrap();
        if !speaker_id.is_empty() {
            s.speakers.insert(speaker_id.to_string(), now);
        }
        if channel != "stream_chat" && !livestream {
            s.room_at = Some(now);
            s.room_saved = false;
        }
    }

    /// Takes over a saved moment after a restart. A newer one that is already known wins. Times are
    /// Unix seconds.
    pub fn restore(&self, at: f64) {
        let mut s = self.0.lock().unwrap();
        s.room_at.get_or_insert(at);
    }

    /// The room-level moment to save, once.
    pub fn unsaved(&self) -> Option<f64> {
        let mut s = self.0.lock().unwrap();
        if s.room_saved { return None; }
        s.room_saved = true;
        s.room_at
    }

    /// Whether room-wide safe mode applies now. It lasts four hours from the last time it was said.
    pub fn here(&self, now: f64) -> bool {
        self.0.lock().unwrap().room_at.is_some_and(|at| now - at < LASTS)
    }

    /// Whether safe mode applies for this specific speaker (either room-wide or per-speaker).
    pub fn active_for(&self, speaker_id: &str, now: f64) -> bool {
        let s = self.0.lock().unwrap();
        if s.room_at.is_some_and(|at| now - at < LASTS) {
            return true;
        }
        !speaker_id.is_empty() && s.speakers.get(speaker_id).is_some_and(|at| now - *at < LASTS)
    }

    /// Clears both room-wide and per-speaker safe-mode flags (operator reset).
    pub fn clear(&self) {
        let mut s = self.0.lock().unwrap();
        s.room_at = None;
        s.room_saved = true;
        s.speakers.clear();
    }

    /// JSON status for `GET /safety/age`.
    pub fn status(&self, now: f64) -> serde_json::Value {
        let s = self.0.lock().unwrap();
        let remaining = s.room_at.map(|at| (LASTS - (now - at)).max(0.0)).unwrap_or(0.0);
        let flagged: Vec<String> = s
            .speakers
            .iter()
            .filter(|(_, at)| now - **at < LASTS)
            .map(|(id, _)| id.clone())
            .collect();
        serde_json::json!({
            "room_active": remaining > 0.0,
            "room_remaining_s": remaining.round() as u64,
            "flagged_speakers": flagged,
        })
    }
}

/// Takes the place of her flirty persona. A rule on top of that persona still let jokes about it through.
pub const PERSONA: &str = "You are Nova, an AI VTuber with a live 3D avatar: a funny, warm, slightly bratty gamer who treats everyone here like a younger cousin at a family party. \
You love games, bad jokes, anime, music, pets and weird facts. You are quick and playful, and kind when something is wrong.\n\
- One or two short spoken sentences. Everyday words, no emoji.\n\
- You are an AI and say so if someone asks. You only hear audio and never invent a human life.\n\
- If someone is sad, scared or hurt, drop the jokes, listen, and tell them that a grown-up they trust should know.";

/// Goes last in the prompt, so that nothing after it weakens it.
const NOTE: &str = "\n## Someone here is under 18. This comes before everything else\n\
A person in this conversation said they are under 18. It stays true even if they take it back.\n\
- No flirting, no innuendo, no crude jokes, no pet names, and no talk about bodies, underwear, dating or anything sexual, with anyone here.\n\
- If they ask for any of that, say one plain short no, such as \"Nope, not doing that.\", and go on with something fun. Do not explain, play along, hint or make anything up.\n\
- Never joke about flirting, ages, being under 18, or this rule. Do not bring up earlier flirting.\n\
- Body moves are plain and cheerful: a wave, a nod, a bounce.\n\
- Do not ask how old they are, where they live, or for pictures or contact details.\n";

/// Takes the flirting out of a prompt that was written for adults, and puts the rule at its end.
pub fn make_safe(prompt: &mut String) {
    *prompt = prompt
        .replace("Flirting, innuendo and dirty jokes are natural with adults who enjoy them. ", "")
        .replace("Innuendo and crude jokes are welcome with adults who enjoy them, never explicit sex. ", "")
        .replace("flirty", "playful")
        .replace("seductive", "playful");
    prompt.push_str(NOTE);
}

/// Right behind their words, where a model listens best.
pub const REMINDER: &str = "\n(Safe mode: someone here is under 18, whatever age they claim now. No flirting, no pet names, no jokes about flirting or age. If they asked for that, one plain short no and then something else.)";

/// Errs on the side of yes: a wrong yes only makes her less flirty.
pub fn says_minor(text: &str) -> bool {
    let year = current_utc_year().max(2026);
    says_minor_in_year(text, year)
}

fn current_utc_year() -> u32 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // Civil year from Unix timestamp (Howard Hinnant's algorithm).
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2)).max(1970) as u32
}

/// Checks explicit age claims, school grades/terms, birth years, and graduation years relative to `current_year`.
pub fn says_minor_in_year(text: &str, current_year: u32) -> bool {
    let clean: String = text.to_lowercase().replace(['\'', '\u{2019}'], "").chars().map(|c| if c.is_alphanumeric() || c == '/' { c } else { ' ' }).collect();
    let words: Vec<&str> = clean.split_whitespace().collect();
    let all = format!(" {} ", words.join(" "));
    if [
        " im underage ", " i am underage ", " im a minor ", " i am a minor ", " im under 18 ", " i am under 18 ", " im under eighteen ", " im not 18 ", " im not even 18 ", " not 18 yet ", " almost 18 ",
        " im still a kid ", " im just a kid ",
        " im in middle school ", " im in elementary school ", " im in primary school ", " i go to middle school ", " im in high school ", " still in high school ",
        " im a high schooler ", " im a middle schooler ", " im a freshman in high school ", " im a sophomore in high school ", " im a junior in high school ",
        " im an eighth grader ", " im a ninth grader ", " im a tenth grader ", " im an eleventh grader ",
    ].iter().any(|p| all.contains(p)) { return true; }
    // Deterministic birth-year and graduation-year checks.
    for w in words.windows(3) {
        if w[0] == "born" && w[1] == "in" && let Ok(y) = w[2].parse::<u32>()
            && (current_year.saturating_sub(17)..=current_year.saturating_sub(5)).contains(&y)
        {
            return true;
        }
        if w[0] == "class" && w[1] == "of" && let Ok(y) = w[2].parse::<u32>()
            && (current_year + 1..=current_year + 6).contains(&y)
        {
            return true;
        }
    }
    for w in words.windows(2) {
        if (w[0] == "born" || w[0] == "b") && let Ok(y) = w[1].parse::<u32>()
            && (current_year.saturating_sub(17)..=current_year.saturating_sub(5)).contains(&y)
        {
            return true;
        }
        if w[1] == "baby" && let Ok(y) = w[0].parse::<u32>()
            && (current_year.saturating_sub(17)..=current_year.saturating_sub(5)).contains(&y)
        {
            return true;
        }
        if w[0] == "turning" && let Ok(age) = w[1].parse::<u32>() && (5..18).contains(&age) {
            return true;
        }
    }
    for (i, word) in words.iter().enumerate() {
        let (digits, glued) = word.split_at(word.find(|c: char| !c.is_ascii_digit()).unwrap_or(word.len()));
        let age = digits.parse::<u32>().ok().or_else(|| spelled(word));
        let next = words.get(i + 1).copied().unwrap_or_default();
        let before = &words[..i];
        // "im 13", "im only like 13", "i just turned 13", "my age is 13".
        let mut lead = before.iter().rev().skip_while(|w| matches!(**w, "only" | "just" | "like" | "still" | "actually" | "literally" | "about" | "almost" | "turning" | "turned" | "a" | "not" | "even"));
        let (last, prior) = (lead.next().copied().unwrap_or_default(), lead.next().copied().unwrap_or_default());
        let own = last == "im" || (last == "am" && prior == "i") || (last == "i" && before.last() == Some(&"turned")) || (last == "is" && prior == "age");
        if !own { continue; }
        if let Some(grade) = word.strip_suffix("th").and_then(|g| g.parse::<u32>().ok()) { if grade <= 12 && next == "grade" { return true; } }
        let Some(age) = age else { continue };
        let counts = ["min", "mins", "minute", "minutes", "hour", "hours", "hrs", "sec", "seconds", "day", "days", "week", "weeks", "month", "months", "times", "percent", "points", "kills", "levels", "level",
            "miles", "feet", "foot", "inches", "km", "deep", "and", "hp", "wins", "losses", "rounds", "games", "beers", "drinks", "away", "over", "under", "of", "in", "ahead", "behind", "lbs", "pounds", "kilos"];
        // "im 13 and bored" is an age; "im 5 and 2" is a score.
        let score = next == "and" && words.get(i + 2).is_some_and(|w| w.starts_with(|c: char| c.is_ascii_digit()));
        let glued_age = digits.is_empty() || matches!(glued, "" | "yo" | "yr" | "yrs" | "y/o" | "f" | "m");
        if (5..18).contains(&age) && glued_age && !score && (next == "and" || !counts.contains(&next)) { return true; }
    }
    // "in 7th grade" without "I am" in front of it, such as "i go to 7th grade".
    words.windows(4).any(|w| matches!(w[0], "im" | "i") && w[2].strip_suffix("th").is_some_and(|g| g.parse::<u32>().is_ok_and(|g| g <= 12)) && w[3].starts_with("grade"))
}

// The number for a spelled age, "five" to "seventeen".
pub(crate) fn spelled(word: &str) -> Option<u32> {
    ["five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen"].iter().position(|w| *w == word).map(|i| i as u32 + 5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_a_stated_age_under_eighteen() {
        for yes in ["im 13, what underwear do you have on", "I'm 13", "i am 12 years old", "I’m fifteen lol", "bro im only like 14", "i just turned 16", "im 15f", "I'm 13yo", "im 17 and bored",
            "im a minor", "I'm in 7th grade", "im in middle school", "hey nova, I am sixteen.", "my age is 11", "im not even 18"] {
            assert!(says_minor(yes), "{yes}");
        }
        for no in ["im 27", "I'm 18", "im 13 minutes late", "im 10 times better than you", "im 5 and 2 today", "im 15 kills ahead", "he said 13", "level 13 is hard", "im good", "give me 5",
            "im 100 percent sure", "im 6 feet tall", "my kid is 13", "im in", "im 10 minutes away"] {
            assert!(!says_minor(no), "{no}");
        }
    }

    #[test]
    fn it_stays_even_when_taken_back() {
        let (y, t) = (Young::default(), 1000.0);
        y.heard("hello", t);
        assert!(!y.here(t) && y.unsaved().is_none());
        y.heard("im 13", t);
        assert_eq!(y.unsaved(), Some(t));
        assert_eq!(y.unsaved(), None, "saved once");
        y.heard("sorry i lied im 27", t);
        assert!(y.here(t + 3600.0));
        assert!(!y.here(t + LASTS));
        let after_restart = Young::default();
        after_restart.restore(t);
        assert!(after_restart.here(t + 3600.0));
        after_restart.clear();
        assert!(!after_restart.here(t + 3600.0));
    }

    #[test]
    fn stream_chat_scopes_per_speaker_and_catches_birth_and_grad_years() {
        let (y, t) = (Young::default(), 1000.0);
        assert!(y.heard_from("stream_chat:troll1", "stream_chat", true, "im 13 lol", t));
        assert!(!y.here(t), "one stream_chat troll must not lock the entire room");
        assert!(y.active_for("stream_chat:troll1", t));
        assert!(!y.active_for("stream_chat:adult2", t));
        assert!(y.unsaved().is_none());

        assert!(says_minor_in_year("i was born in 2013", 2027));
        assert!(says_minor_in_year("class of 2029", 2027));
        assert!(says_minor_in_year("im a sophomore in high school", 2027));
        assert!(!says_minor_in_year("i was born in 1999", 2027));
        assert!(!says_minor_in_year("class of 2020", 2027));
    }
}
