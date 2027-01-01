//! Finds plain statements about whether people can see or hear her. Fixed phrases on purpose:
//! a missed one costs less than an invented one, and no words of a caller are ever passed on.
use super::Place;

/// What a claim is about: seeing her or hearing her.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Topic { Seen, Heard }

/// A claim that people can (`yes`) or cannot see or hear her.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Claim { pub topic: Topic, pub yes: bool }

/// Sentences as lowercase words with a space around each: "You're" becomes "youre".
fn sentences(text: &str) -> Vec<String> {
    let text = text.to_lowercase().replace(['\'', '\u{2019}'], "");
    text.split(['.', '!', '?', ';', '\n']).map(|s| {
        let words: Vec<&str> = s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        format!(" {} ", words.join(" ")).replace(" you are ", " youre ").replace(" i am ", " im ").replace(" can not ", " cannot ")
    }).filter(|s| s.trim() != "").collect()
}

fn has(s: &str, phrases: &[&str]) -> bool { phrases.iter().any(|p| s.contains(&format!(" {p} "))) }

/// Wishes, plans and questions state nothing.
fn unsure(s: &str) -> bool {
    has(s, &["if", "when", "once", "wish", "would", "could", "maybe", "imagine", "pretend"])
        || [" do ", " does ", " did ", " can ", " cant ", " are ", " is ", " will ", " should ", " so can ", " wait can ", " nova can ", " nova are "].iter().any(|p| s.starts_with(p))
}

/// What her own words, or a memory about her, say.
pub(super) fn hers(text: &str) -> Vec<Claim> {
    let mut out = vec![];
    for s in sentences(text) {
        let s = s.replace(" novas ", " my ").replace(" nova ", " me ");
        // What reaches her is another matter than what she sends.
        if unsure(&s) || has(&s, &["i only hear", "i hear", "i only get", "i get", "me only hears", "to me", "for me"]) { continue; }
        let about = has(&s, &["mumble", "discord", "call", "app", "client", "server", "here", "me", "my", "im", "i"]);
        if has(&s, &["cant see me", "cannot see me", "nobody can see me", "no one can see me", "nobody sees me", "no one sees me", "cant see my face", "cannot see my face", "nobody can see my face",
            "only hear me", "my camera is off", "im not on camera", "im not live", "me is not on camera"])
            || about && !has(&s, &["not", "isnt"]) && has(&s, &["audio only", "only audio", "voice only", "no video", "doesnt have video", "does not have video", "doesnt support video", "does not support video", "doesnt do video", "without video", "cant do video", "cannot do video"]) {
            out.push(Claim { topic: Topic::Seen, yes: false });
        } else if has(&s, &["you can see me", "you can see my face", "you can all see me", "people can see me", "they can see me", "everyone can see me", "my camera is on", "my camera is live", "im on camera", "me is on camera"]) {
            out.push(Claim { topic: Topic::Seen, yes: true });
        }
        if has(&s, &["cant hear me", "cannot hear me", "nobody can hear me", "no one can hear me", "nobody hears me", "im muted", "my voice is off", "my voice is muted"]) {
            out.push(Claim { topic: Topic::Heard, yes: false });
        } else if has(&s, &["you can hear me", "people can hear me", "they can hear me", "everyone can hear me", "im not muted"]) {
            out.push(Claim { topic: Topic::Heard, yes: true });
        }
    }
    out
}

/// She shows that she did not know she could be seen.
pub(super) fn unaware(text: &str) -> Vec<Claim> {
    let all = sentences(text).concat();
    let surprised = has(&all, &["nobody told me", "no one told me", "i had no idea", "i didnt know", "since when"]);
    if surprised && has(&all, &["video", "live", "camera", "see me", "streaming"]) { vec![Claim { topic: Topic::Seen, yes: false }] } else { vec![] }
}

/// What someone tells her about herself.
pub(super) fn theirs(text: &str) -> Vec<Claim> {
    let mut out = vec![];
    for s in sentences(text) {
        if unsure(&s) || has(&s, &["you can see your", "they said", "he said", "she said"]) { continue; }
        if has(&s, &["cant see you", "cannot see you", "cant see your face", "dont see you", "nobody can see you", "no one can see you", "your camera is off", "your video is off", "youre not on camera"]) {
            out.push(Claim { topic: Topic::Seen, yes: false });
        } else if has(&s, &["can see you", "can see your face", "can all see you", "can actually see you", "see your face right now", "streaming your video", "youre streaming video", "youre on camera", "youre on video",
            "your camera is on", "your camera is live", "your video is on", "your video is live"]) {
            out.push(Claim { topic: Topic::Seen, yes: true });
        }
        if has(&s, &["cant hear you", "cannot hear you", "dont hear you", "nobody can hear you", "no one can hear you", "youre muted"]) {
            out.push(Claim { topic: Topic::Heard, yes: false });
        } else if has(&s, &["can hear you", "can all hear you", "youre not muted"]) {
            out.push(Claim { topic: Topic::Heard, yes: true });
        }
    }
    out
}

/// "There's a Mumble video client": the app they say has video.
pub(super) fn video_exists(text: &str) -> Option<Place> {
    sentences(text).iter().find_map(|s| {
        let says = has(s, &["theres", "there is", "has", "have", "supports", "does", "using", "use", "with", "got"]);
        let video = has(s, &["video", "webcam", "webcams", "cameras"]);
        let no = has(s, &["no", "not", "never", "doesnt", "dont", "isnt", "cant", "cannot", "without", "game", "games"]);
        if !says || !video || no || unsure(s) { return None; }
        if has(s, &["mumble"]) { Some(Place::Mumble) } else if has(s, &["discord"]) { Some(Place::Discord) } else { None }
    })
}

/// The memory of that, in our words and not in theirs.
pub(super) fn video_fact(app: Place) -> &'static str {
    if app == Place::Discord { "Discord calls can carry video." } else { "There is a Mumble client that can show video." }
}

/// A line that says for good what changes from call to call.
pub(crate) fn states_own(text: &str) -> bool { !hers(text).is_empty() || !theirs(text).is_empty() }
