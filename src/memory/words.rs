//! How two facts compare by their words. The distance between embeddings is not enough: with
//! the real model "plays bass" and "plays drums" are 0.12 apart, while two wordings of the
//! same fact are up to 0.35 apart.

use super::one_line;

/// Words that say nothing about what a fact is about.
const FILLER: &[&str] = &[
    "a", "an", "the", "is", "are", "was", "were", "be", "been", "am", "to", "of", "in", "on", "at", "as", "and", "or", "for", "with", "via", "by", "from",
    "it", "its", "that", "this", "they", "them", "their", "he", "him", "his", "she", "her", "you", "your", "i", "me", "my", "we", "our", "user", "s",
    "very", "really", "also", "still", "now", "just", "currently", "always", "often", "usually", "every", "some", "who", "which", "has", "have", "had", "do", "does", "did",
    // How it was said, not what was said.
    "claim", "claims", "claimed", "say", "says", "said", "self", "identifies", "identify", "identified", "describes", "calls", "called", "named", "name", "considers", "thinks", "apparently", "reportedly", "himself", "herself", "themselves",
];
/// Words that turn a fact around. One side having any of them means that it changed.
const NEGATIVE: &[&str] = &["not", "no", "never", "longer", "hate", "hates", "hated", "dislike", "dislikes", "avoids", "quit", "stopped", "left", "former", "formerly", "anymore", "cannot",
    "dont", "doesnt", "isnt", "arent", "cant", "wont", "didnt", "wasnt"];
/// Taste and denial are compared by [`NEGATIVE`], not as words of the matter itself.
const TASTE: &[&str] = &["like", "likes", "liked", "love", "loves", "loved", "enjoy", "enjoys", "hate", "hates", "hated", "dislike", "dislikes", "not", "no", "never", "longer", "quit", "stopped", "anymore",
    "dont", "doesnt", "isnt", "arent", "cant", "wont", "didnt", "wasnt", "cannot"];
/// The fact is then about somebody close to the person, not about the person.
const RELATIVES: &[&str] = &["brother", "sister", "mother", "father", "mom", "mum", "dad", "wife", "husband", "partner", "girlfriend", "boyfriend", "son", "daughter", "friend", "cousin", "uncle", "aunt", "boss", "roommate"];

/// Lower case words. An apostrophe disappears, so "doesn't" is one word and "mogg's" is "moggs".
pub fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase().replace(['\'', '\u{2019}'], "").split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(String::from).collect()
}

/// The form a name is looked up by.
pub fn name_key(name: &str) -> String {
    let t = tokens(name);
    let t = if t.len() > 1 && t[0] == "the" { &t[1..] } else { &t[..] };
    t.join(" ")
}

/// Names that sound nearly alike get the same key: speech recognition writes "Mog" for "mogg".
pub fn sound_key(name: &str) -> String {
    let mut out = String::new();
    for c in name_key(name).replace("ph", "f").replace("ck", "k").chars().filter(|c| !c.is_whitespace()) {
        let c = match c { 'c' | 'q' => 'k', 'y' => 'i', 'z' => 's', c => c };
        if !out.ends_with(c) { out.push(c); }
    }
    out
}

/// Whether a name (as [`name_key`]) is said in a text (as [`tokens`]), also as "mogg's".
pub fn says_name(said: &[String], key: &str) -> bool {
    let key: Vec<&str> = key.split(' ').filter(|k| !k.is_empty()).collect();
    let Some((last, first)) = key.split_last() else { return false };
    said.windows(key.len()).any(|w| {
        let end = &w[first.len()];
        first.iter().zip(w).all(|(a, b)| a == b) && (end == last || end.strip_suffix('s') == Some(last))
    })
}

/// The names of everybody, for finding them in many texts quickly.
pub struct Names { by_key: std::collections::HashMap<String, i64>, longest: usize }

impl Names {
    /// Takes pairs of a name, as [`name_key`], and an id. Empty names are left out.
    pub fn new(names: impl Iterator<Item = (String, i64)>) -> Self {
        let by_key: std::collections::HashMap<String, i64> = names.filter(|(k, _)| !k.is_empty()).collect();
        Self { longest: by_key.keys().map(|k| k.split(' ').count()).max().unwrap_or(0), by_key }
    }

    /// Whom a text names, in the order of the words. "Mogg's" and "moggs" count as well.
    pub fn said_in(&self, said: &[String]) -> Vec<i64> {
        let mut out = vec![];
        for at in 0..said.len() {
            for len in (1..=self.longest.min(said.len() - at)).rev() {
                let name = said[at..at + len].join(" ");
                if let Some(id) = self.by_key.get(&name).or_else(|| name.strip_suffix('s').and_then(|n| self.by_key.get(n))) {
                    if !out.contains(id) { out.push(*id); }
                    break;
                }
            }
        }
        out
    }
}

/// Cuts common English endings, so that "plays" and "playing" match. Short words stay whole.
fn stem(w: &str) -> String {
    if w.chars().count() <= 3 { return w.into(); }
    for end in ["ing", "ed", "es", "s", "e"] {
        if let Some(cut) = w.strip_suffix(end).filter(|c| c.chars().count() >= 3) { return cut.into(); }
    }
    w.into()
}

/// The stems of the words that matter, each once, in the order of the text.
fn kept(text: &str, names: &[String], also_drop: &[&str]) -> Vec<String> {
    let own: Vec<&str> = names.iter().flat_map(|n| n.split(' ')).collect();
    let mut out: Vec<String> = vec![];
    for w in tokens(text) {
        let named = own.iter().any(|n| *n == w || w.strip_suffix('s') == Some(n));
        if named || FILLER.contains(&w.as_str()) || also_drop.contains(&w.as_str()) { continue; }
        let w = stem(&w);
        if !out.contains(&w) { out.push(w); }
    }
    out
}

/// What a fact says, without filler and without the names of whom it is about.
pub fn content(text: &str, names: &[String]) -> Vec<String> { kept(text, names, &[]) }

fn has(text: &str, list: &[&str]) -> bool { tokens(text).iter().any(|w| list.contains(&w.as_str())) }

/// How two facts relate. See [`compare`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Same {
    /// The same thing in other words.
    Repeat,
    /// The same matter, but what it says has changed.
    Changed,
    /// They are about different things.
    No,
}

/// Compares two facts about the same one. `names`: of the one both are about. `distance`: between
/// their embeddings. `close`: the distance at which the embedding alone is enough.
pub fn compare(old: &str, new: &str, names: &[String], distance: f64, close: f64) -> Same {
    if one_line(old, 999).eq_ignore_ascii_case(&one_line(new, 999)) { return Same::Repeat; }
    let relatives = |t: &str| tokens(t).iter().filter_map(|w| RELATIVES.iter().find(|r| w == *r || w.strip_suffix('s') == Some(r))).copied().collect::<Vec<_>>();
    if relatives(old) != relatives(new) { return Same::No; }
    let split = |t: &str| kept(t, names, TASTE).into_iter().partition::<Vec<String>, _>(|w| w.chars().all(|c| c.is_ascii_digit()));
    let ((na, a), (nb, b)) = (split(old), split(new));
    let shared = a.iter().filter(|w| b.contains(w)).count();
    let same_words = match a.len().min(b.len()) {
        0 => false,
        1 => shared == 1 && a.len().max(b.len()) <= 2,
        n => shared as f64 >= 0.8 * n as f64,
    };
    if !(same_words || distance <= close && shared > 0 || distance <= close / 2.0) { return Same::No; }
    if has(old, NEGATIVE) != has(new, NEGATIVE) || (!na.is_empty() && !nb.is_empty() && na != nb) { return Same::Changed; }
    Same::Repeat
}

/// Whether the new wording says all of the old one and more.
pub fn says_more(old: &str, new: &str, names: &[String]) -> bool {
    let (a, b) = (content(old, names), content(new, names));
    b.len() > a.len() && a.iter().all(|w| b.contains(w))
}

/// Things that only mattered during a call: who came, what was on, what somebody just asked.
pub fn passing(text: &str) -> bool {
    let t = format!(" {} ", tokens(text).join(" "));
    let says = |list: &[&str]| list.iter().any(|p| t.contains(&format!(" {p} ")));
    let call = says(&["mumble", "call", "stream", "voice chat", "channel", "discord", "lobby"]);
    says(&["asked whether", "asked if", "asked nova", "asked her", "just said", "checking in on", "checks in on", "re checking", "is speaking", "is talking", "can hear her", "can see her", "audio only"])
        || call && says(&["joined", "left", "is in the", "are in the", "is on", "streaming", "video client", "now has video", "disconnected", "reconnected", "muted", "unmuted", "connected"])
        || says(&["her face", "novas face"]) && says(&["streaming", "showing", "shows", "visible", "video"])
}

/// The wording as it is stored: one plain line without long dashes.
pub fn plain_line(raw: &str, max: usize) -> String {
    let s = raw.replace(" \u{2014} ", ", ").replace(" \u{2013} ", ", ").replace(['\u{2014}', '\u{2013}'], "-");
    one_line(&s, max).trim_start_matches(['-', '*', ' ']).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmp(a: &str, b: &str, d: f64) -> Same { compare(a, b, &["mogg".into()], d, 0.08) }

    #[test]
    fn wording_does_not_matter_but_what_is_said_does() {
        // The distances are those of the real embedding model.
        assert_eq!(cmp("mogg claims to be a big builder", "mogg self-identifies as a big builder", 0.17), Same::Repeat);
        assert_eq!(cmp("mogg self-identifies as a big builder", "mogg self-identifies as a big builder on the stage/avatar work", 0.10), Same::Repeat);
        assert_eq!(cmp("mogg loves pizza", "mogg's favourite food is pizza", 0.064), Same::Repeat);
        assert_eq!(cmp("mogg has a dog called Biscuit", "mogg's dog is named Biscuit", 0.021), Same::Repeat);
        assert_eq!(cmp("mogg plays bass", "mogg plays drums", 0.115), Same::No);
        assert_eq!(cmp("mogg's brother plays bass", "mogg plays bass", 0.104), Same::No);
        assert_eq!(cmp("mogg plays bass in a metal band", "mogg plays drums in a metal band", 0.1), Same::No);
    }

    #[test]
    fn a_turned_around_or_new_number_is_a_change() {
        assert_eq!(cmp("mogg likes cats", "mogg hates cats", 0.188), Same::Changed);
        assert_eq!(cmp("mogg works at Valve", "mogg no longer works at Valve", 0.1), Same::Changed);
        assert_eq!(cmp("mogg has 2 cats", "mogg has 3 cats", 0.05), Same::Changed);
    }

    #[test]
    fn names_are_found_as_they_are_said() {
        let said = tokens("Did you see what Mogg's cat did, Ewan Montero?");
        for name in ["mogg", "Ewan", "ewan montero"] { assert!(says_name(&said, &name_key(name)), "{name}"); }
        assert!(!says_name(&said, "mog") && !says_name(&said, "mon") && !says_name(&said, ""));
        assert_eq!(sound_key("Mog"), sound_key("mogg"));
        assert_eq!(sound_key("Tarvik"), sound_key("Tarrvik"));
        assert_ne!(sound_key("Dan"), sound_key("Dana"));
    }

    #[test]
    fn what_only_mattered_in_the_call_is_told_from_what_lasts() {
        for t in ["Mumble now has video and her face is streaming to the call", "mogg joined via mumble", "7Q asked whether Nova has mumble video; she said audio-only",
            "There is a working mumble video client showing Nova's face - builders knew before she did", "Robin is in the call"] { assert!(passing(t), "{t}"); }
        for t in ["mogg builds stages and avatars", "Ewan is part of the call crew", "Robin left their job at the bakery", "Mumble can show video", "Kim streams on Fridays", "Robin joined a rowing club"] { assert!(!passing(t), "{t}"); }
        assert_eq!(plain_line("mogg \u{2014} a builder\n2020\u{2013}2021", 99), "mogg, a builder 2020-2021");
    }
}
