//! Is a line in a call meant for Nova? Uses who she last spoke to, who has spoken since, who is
//! in the call, and the words themselves. Whole sentences come from Whisper, so names are spelled
//! loosely and commas are a hint, not a promise.
use crate::operator::OperatorState;
use std::time::{Duration, Instant};

/// Other people's lines further back than this no longer count as an ongoing talk.
const TALK_KEEP: Duration = Duration::from_secs(60);
/// She answers within this time or the person has moved on.
const ANSWER_WAIT: Duration = Duration::from_secs(10);

/// Follows the call: who spoke to whom, and when. Owned by the brain's event loop.
#[derive(Default)]
pub struct Exchange {
    /// Whoever the turn being answered came from; empty when she starts on her own.
    answering: String,
    /// That turn is a quip into talk between others, not an answer.
    pub quip: bool,
    /// Whom her last line was for (empty: nobody in particular), and what it was.
    spoke_to: String,
    said: String,
    spoke_at: Option<Instant>,
    /// Lines with words in them since she last spoke, newest last.
    since: Vec<(String, Instant)>,
    /// The last line taken as meant for her.
    for_her: Option<(String, Instant)>,
    /// The turn being collected holds a line meant for her.
    turn_for_her: bool,
}

impl Exchange {
    /// Call when a turn begins. `speaker` is who gets the answer; a quip answers nobody.
    pub fn answering(&mut self, speaker: &str) {
        self.answering = if self.quip { String::new() } else { speaker.to_string() };
    }

    /// Her voice began to play. From now on the line counts as said to the person she is answering.
    pub fn nova_started(&mut self, now: Instant) {
        self.spoke_to = self.answering.clone();
        self.spoke_at = Some(now);
        self.since.clear();
        self.for_her = None;
    }

    /// The text of her reply is known, whether or not it is heard. An `unprompted` line is for
    /// nobody in particular.
    pub fn nova_said(&mut self, text: &str, unprompted: bool, now: Instant) {
        if unprompted {
            self.spoke_to.clear();
        } else if !self.answering.is_empty() {
            self.spoke_to = self.answering.clone();
            self.since.clear();
            self.for_her = None;
        }
        self.said = text.to_string();
        self.spoke_at = Some(now);
    }

    /// Her voice ended. Without an interruption, whatever was said under the line is forgotten.
    pub fn nova_stopped(&mut self, interrupted: bool, now: Instant) {
        // Talk under a line she finished does not end the exchange; talk that cut her off may.
        if !interrupted { self.since.clear(); }
        self.spoke_at = Some(now);
        self.answering.clear();
    }

    /// Populates Nova's previous utterance metadata without mutating call turn-continuation state.
    pub fn fill_last_nova(&self, st: &mut OperatorState, now: Instant) {
        st.nova_spoke_to = self.spoke_to.clone();
        st.nova_last_line = self.said.clone();
        st.nova_last_words = st.nova_last_line.split_whitespace().count();
        st.nova_was_ranting = st.nova_last_words >= 32;
        st.nova_asked_question = st.nova_last_line.trim_end().ends_with('?');
        if let Some(at) = self.spoke_at {
            let s = if st.nova_currently_speaking { 0.0 } else { now.duration_since(at).as_secs_f64() };
            st.seconds_since_nova_spoke = Some(st.seconds_since_nova_spoke.map_or(s, |old| old.min(s)));
        }
    }

    /// Fills in what is known around the newest line, then remembers it. `people` are the others
    /// in the call; `pending` says earlier lines still wait to be answered together with this one.
    pub fn judge(&mut self, st: &mut OperatorState, line: &str, mut people: Vec<String>, pending: bool, threshold: f64, now: Instant) {
        let me = st.speaker_name.clone();
        self.since.retain(|(_, at)| now.duration_since(*at) < TALK_KEEP);
        // Someone heard from a linked room is not on the list.
        if !people.is_empty() && !unnamed(&me) && !people.iter().any(|p| shares_name(p, &me)) {
            people.push(me.clone());
        }
        st.newest_line = line.to_string();
        st.people = people;
        self.fill_last_nova(st, now);
        st.others_since = self.since.iter().any(|(who, _)| !shares_name(who, &me));
        st.speaking_to_nova = self.for_her.as_ref().is_some_and(|(who, at)| {
            let wait = if unnamed(who) { ANSWER_WAIT / 3 } else { ANSWER_WAIT };
            shares_name(who, &me) && now.duration_since(*at) < wait
        })
            && self.since.last().is_none_or(|(who, _)| shares_name(who, &me));
        self.turn_for_her &= pending;
        st.turn_for_nova = self.turn_for_her;

        let for_her = score(st) >= threshold;
        if for_her {
            // A line that only counts as a continuation does not start a new wait.
            if !st.speaking_to_nova && !st.turn_for_nova { self.for_her = Some((me.clone(), now)); }
            self.turn_for_her = true;
        }
        if !is_reaction(line) { self.since.push((me, now)); }
    }

    /// Typed lines are always for her.
    pub fn typed(&mut self, speaker: &str, now: Instant) {
        self.for_her = Some((speaker.to_string(), now));
        self.turn_for_her = true;
    }
}

/// How likely `st` is meant for Nova (0..1), judged from its newest line.
pub fn score(st: &OperatorState) -> f64 {
    let line = if st.newest_line.is_empty() { &st.user_utterance } else { &st.newest_line };
    let words = tokens(line);
    if st.channel == "stream_chat" {
        return if words.iter().any(|t| t.word == "nova") { 0.85 } else { 0.20 };
    }
    let owner_alone = st.situation.starts_with("direct_chat") && st.speaker_role != "guest";
    let one_on_one = owner_alone || st.people.len() == 1;
    let named = names_nova(&words, &st.people);
    if named == Named::Called || st.turn_for_nova {
        return 0.95;
    }
    if is_laughter(line) || calls_someone_else(&words, &st.people, &st.speaker_name) {
        return 0.10;
    }
    if one_on_one {
        return 0.88;
    }
    if named == Named::About || has(&words, &["guys", "everyone", "everybody", "y'all", "yall"]) {
        return 0.15;
    }
    if st.speaking_to_nova {
        return 0.80;
    }

    let you = has(&words, &["you", "your", "yours", "you're", "you've", "you'll", "you'd", "yourself"]);
    let about_her = !you && has(&words, &["she", "she's", "her", "hers", "she'll", "she'd"]);
    let asks = line.trim_end().ends_with('?')
        || words.first().is_some_and(|t| ASKING.contains(&t.word.as_str()));
    let since = st.seconds_since_nova_spoke.unwrap_or(f64::INFINITY);
    let she_asked = st.nova_last_line.trim_end().ends_with('?');
    let nobody = st.nova_spoke_to.is_empty();
    let unnamed = unnamed(&st.speaker_name) || unnamed(&st.nova_spoke_to);
    let same = !nobody && !unnamed && shares_name(&st.nova_spoke_to, &st.speaker_name);
    // She brought this person up, so what they say next is for her.
    let teased = !unnamed && tokens(&st.nova_last_line).iter().any(|t| is_name_of(&t.word, &st.speaker_name));

    if st.others_since || about_her {
        return 0.20;
    }
    // No call and nobody else known to be here: a question or a bare "Hello?" is for her.
    if st.people.is_empty() && !st.others_since {
        let greeting = words.len() == 1 && matches!(words[0].word.as_str(), "hey" | "hi" | "hello");
        if greeting || (st.situation.starts_with("direct_chat") && (you || asks)) { return 0.75; }
    }
    if is_reaction(line) {
        return if she_asked && since <= 12.0 && (same || unnamed || nobody) { 0.80 } else { 0.20 };
    }
    let hers = if same || (teased && since <= 8.0) {
        since <= 20.0 || (since <= 45.0 && (you || asks))
    } else if nobody {
        since <= 10.0 && (you || asks || she_asked)
    } else if unnamed {
        since <= 12.0 || (since <= 30.0 && (you || asks))
    } else {
        since <= 8.0 && (you || (asks && words.len() <= 4))
    };
    if hers { 0.78 } else { 0.20 }
}

/// Openers of a request or question.
const ASKING: [&str; 22] = [
    "what", "why", "who", "when", "where", "how", "which", "can", "could", "do", "does", "did", "are", "is",
    "say", "tell", "sing", "repeat", "explain", "stop", "shut", "whose",
];
/// Words said before a name when calling someone.
const LEAD_IN: [&str; 30] = [
    "hey", "hi", "hello", "yo", "ok", "okay", "so", "and", "but", "well", "um", "uh", "oh", "alright", "right",
    "no", "yeah", "yes", "yep", "wait", "thanks", "thank", "you", "good", "morning", "night", "sup", "now", "please", "sorry",
];
const GREETING: [&str; 6] = ["hey", "hi", "hello", "yo", "thanks", "sup"];
/// "Nova is slow" talks about her; "Nova, is it late?" talks to her.
const ABOUT_VERBS: [&str; 30] = [
    "is", "was", "has", "had", "does", "did", "doesn't", "didn't", "isn't", "wasn't", "keeps", "kept", "said", "says",
    "just", "needs", "will", "would", "won't", "sounds", "seems", "got", "gets", "thinks", "went", "broke", "crashed",
    "and", "or", "still",
];
const HER_SUBJECT: [&str; 9] = ["it", "that", "this", "there", "he", "they", "the", "my", "you"];
/// Words that make a name after them the topic: "ask Nova", "about Nova".
const TOPIC_BEFORE: [&str; 43] = [
    "to", "about", "with", "for", "from", "of", "the", "on", "at", "by", "ask", "tell", "told", "asked", "call",
    "called", "named", "is", "like", "and", "love", "hate", "put", "got", "restart", "fix", "mute", "unmute", "gave",
    "give", "that", "than", "if", "when", "know", "met", "meet", "meeting", "saw", "see", "seen", "my", "friend",
];

// One word in lower case, with the punctuation around it.
struct Token {
    word: String,
    capital: bool,
    /// A comma or the end of a sentence follows.
    pause: bool,
}

fn tokens(line: &str) -> Vec<Token> {
    let mut out: Vec<Token> = vec![];
    for raw in line.split_whitespace() {
        let bare = raw.trim_matches(|c: char| !c.is_alphanumeric());
        if bare.is_empty() {
            if let Some(last) = out.last_mut() { last.pause = true; }
            continue;
        }
        let word = bare.to_lowercase().replace('\u{2019}', "'");
        let pause = raw.ends_with([',', '.', '?', '!', ';', ':']) || raw.ends_with('-');
        // Whisper sometimes hears "Nova" as two words.
        if word == "va" && out.last().is_some_and(|t| matches!(t.word.as_str(), "no" | "know") && !t.pause) {
            *out.last_mut().unwrap() = Token { word: "nova".into(), capital: true, pause };
            continue;
        }
        out.push(Token { word, capital: bare.starts_with(char::is_uppercase), pause });
    }
    out
}

fn has(words: &[Token], any: &[&str]) -> bool {
    words.iter().any(|t| any.contains(&t.word.as_str()))
}

#[derive(Debug, Clone, Copy, PartialEq)]
// How a line uses her name.
enum Named {
    Called,
    About,
    No,
}

/// Close mishearings of her name. Some are real names, so a person in the call wins.
fn sounds_like_nova(word: &str, people: &[String]) -> bool {
    matches!(word, "novah" | "nover" | "nava" | "nova" | "novo" | "nora" | "noah" | "novia" | "noba" | "nofa" | "nowa" | "knova" | "ova")
        && !people.iter().any(|p| is_name_of(word, p))
}

/// True when the word at `i` opens a sentence or clause, past any "hey" or "okay so".
fn opens(words: &[Token], i: usize) -> bool {
    let from = words[..i].iter().rposition(|t| t.pause).map_or(0, |p| p + 1);
    words[from..i].iter().all(|t| LEAD_IN.contains(&t.word.as_str()))
}

fn names_nova(words: &[Token], people: &[String]) -> Named {
    let word = |i: usize| words.get(i).map_or("", |t| t.word.as_str());
    let mut about = false;
    for (i, t) in words.iter().enumerate() {
        let base = t.word.strip_suffix("'s").unwrap_or(&t.word);
        let exact = base == "nova";
        // "Hey AI" and "okay, robot" can only mean her.
        let kind = matches!(base, "ai" | "bot" | "robot") && i > 0 && GREETING.contains(&word(i - 1));
        if !exact && !kind && !sounds_like_nova(base, people) { continue; }
        let possessive = t.word.ends_with("'s");
        let next = word(i + 1);
        let invited = (matches!(word(i.wrapping_sub(1)), "does" | "would" | "do") && matches!(next, "think" | "say" | "know"))
            || (matches!(word(i.wrapping_sub(1)), "can" | "could") && i == 1)
            || (word(i.wrapping_sub(1)) == "ask" && (i == 1 || matches!(word(i.wrapping_sub(2)), "let's" | "just" | "should")));
        let called = if opens(words, i) {
            !possessive && (t.pause || next.is_empty() || !ABOUT_VERBS.contains(&next) || HER_SUBJECT.contains(&word(i + 2)))
        } else {
            let ends = t.pause || next.is_empty() || matches!(next, "please" | "right" | "though");
            let set_off = words[i - 1].pause;
            ends && !possessive && (set_off || !TOPIC_BEFORE.contains(&word(i - 1)))
        };
        if called || (exact && invited) { return Named::Called; }
        // A loose match in the middle of a sentence is just another word.
        about |= exact;
    }
    if about { Named::About } else { Named::No }
}

fn is_name_of(word: &str, person: &str) -> bool {
    let person = person.to_lowercase();
    person.split(|c: char| !c.is_alphabetic()).any(|part| part.len() >= 2 && part == word)
        || (word.len() >= 4 && person.starts_with(word))
}

/// "Bo, are you coming?", "see you later, Bo", "Hey Mira, look at this."
fn calls_someone_else(words: &[Token], people: &[String], me: &str) -> bool {
    words.iter().enumerate().any(|(i, t)| {
        let greeted = i > 0 && GREETING.contains(&words[i - 1].word.as_str());
        let set_off = i > 0 && words[i - 1].pause;
        let last = i + 1 == words.len();
        let known = people.iter().any(|p| !shares_name(p, me) && is_name_of(&t.word, p));
        if known {
            let asked = words.get(i + 1).is_some_and(|n| n.word == "you" || ASKING.contains(&n.word.as_str()));
            return (opens(words, i) && (t.pause || greeted || (asked && t.word != "will"))) || (last && (set_off || !TOPIC_BEFORE.contains(&words[i.saturating_sub(1)].word.as_str())));
        }
        // Someone who is not listed, for instance in the same room as the speaker.
        greeted && !words[i - 1].pause && t.capital && t.pause && t.word != "i" && !matches!(t.word.as_str(), "there" | "ai" | "man" | "all" | "again")
    })
}

fn unnamed(speaker: &str) -> bool {
    speaker == "Other voice"
}

/// Speaker names can hold two people ("Al and Bo").
fn shares_name(a: &str, b: &str) -> bool {
    a.split(" and ").any(|x| b.split(" and ").any(|y| x == y))
}

/// "Ha ha", "lol" and nothing else.
pub(crate) fn is_laughter(line: &str) -> bool {
    let words = tokens(line);
    !words.is_empty() && words.iter().all(|t| {
        let w = t.word.replace('-', "");
        matches!(w.as_str(), "lol" | "lmao" | "heh" | "hehe" | "haha" | "ha" | "hah" | "ah" | "oh"
            | "laughs" | "laughing" | "chuckles" | "chuckling" | "giggles" | "giggling" | "snickers" | "snorts")
            || (w.len() >= 4 && w.chars().all(|c| matches!(c, 'h' | 'a' | 'e')))
    }) && words.iter().any(|t| !matches!(t.word.as_str(), "ah" | "oh"))
}

/// A line that only acknowledges: it neither asks for a reply nor takes the floor.
pub(crate) fn is_reaction(line: &str) -> bool {
    let words = tokens(line);
    is_laughter(line)
        || (words.len() <= 4 && words.iter().all(|t| {
            matches!(t.word.as_str(), "yeah" | "yes" | "yep" | "yup" | "ok" | "okay" | "right" | "nice" | "cool" | "wow" | "mhm" | "mm" | "hmm"
                | "uh-huh" | "uh" | "um" | "huh" | "thanks" | "thank" | "you" | "true" | "real" | "sure" | "alright" | "oh" | "no" | "nope" | "bet" | "damn" | "so"
                | "sighs" | "groans" | "yawns" | "clears" | "throat")
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operator::OperatorConfig;

    const ONE: &[&str] = &["Al"];
    const TWO: &[&str] = &["Al", "Bo"];
    const FIVE: &[&str] = &["Al", "Bo", "Mira", "Tomas", "Pixel_Fox"];

    /// Who is there, what was said before (speaker, line, seconds ago), the newest line, and
    /// whether it is meant for Nova. "Nova" answers the line before hers; "Nova*" speaks unprompted.
    type Case = (&'static [&'static str], &'static [(&'static str, &'static str, f64)], (&'static str, &'static str), bool);

    const HI: (&str, &str, f64) = ("Al", "Nova, what should I cook tonight?", 9.0);
    const SOUP: (&str, &str, f64) = ("Nova", "Soup. You always end up at soup anyway.", 4.0);

    const CASES: &[Case] = &[
        // One other person: nearly everything is for her.
        (ONE, &[], ("Al", "What are you up to?"), true),
        (ONE, &[], ("Al", "I finally fixed the garage door."), true),
        (ONE, &[("Nova", "Nice work.", 90.0)], ("Al", "Do you think it will rain later?"), true),
        (ONE, &[HI, SOUP], ("Al", "Fair enough, soup it is."), true),
        (ONE, &[("Nova", "That was my best joke.", 5.0)], ("Al", "Ha ha ha."), false),
        (ONE, &[], ("Al", "Hey Grandma, I'm on a call, give me a minute."), false),
        (ONE, &[], ("Al", "Nova is so slow today."), true),
        // Two people.
        (TWO, &[], ("Al", "Nova, are you there?"), true),
        (TWO, &[], ("Al", "Bo, are you coming on Friday?"), false),
        (TWO, &[("Al", "Bo, are you coming on Friday?", 3.0)], ("Bo", "Yeah, after work."), false),
        (TWO, &[("Al", "I got the new wheels today.", 4.0)], ("Bo", "Where did you order them?"), false),
        (TWO, &[HI, SOUP], ("Al", "What kind of soup?"), true),
        (TWO, &[HI, SOUP], ("Al", "I had that yesterday."), true),
        (TWO, &[HI, SOUP], ("Bo", "Why are you so mean to him?"), true),
        (TWO, &[HI, SOUP], ("Bo", "My oven has been broken since Monday."), false),
        (TWO, &[HI, SOUP, ("Bo", "We could just order pizza.", 2.0)], ("Al", "Pizza sounds better."), false),
        (TWO, &[HI, SOUP, ("Bo", "Haha.", 2.0)], ("Al", "How long does it need to boil?"), true),
        (TWO, &[], ("Al", "What do you think, Nova?"), true),
        (TWO, &[], ("Al", "I was telling Bo about Nova yesterday."), false),
        (TWO, &[HI, ("Nova", "Do you have any carrots?", 3.0)], ("Al", "Yeah."), true),
        (TWO, &[HI, SOUP], ("Al", "Okay."), false),
        (TWO, &[("Nova", "Good night then.", 300.0)], ("Al", "Did you lock the car?"), false),
        // Five people.
        (FIVE, &[], ("Mira", "Has anyone seen the new trailer?"), false),
        (FIVE, &[], ("Tomas", "Hey, how are you guys doing?"), false),
        (FIVE, &[], ("Tomas", "Hey Nova, how are you doing?"), true),
        (FIVE, &[], ("Mira", "Okay so Nova, pick a number."), true),
        (FIVE, &[], ("Mira", "Hey Novah, tell us a story."), true),
        (FIVE, &[], ("Mira", "No va, can you hear me?"), true),
        (FIVE, &[], ("Bo", "Nova's voice sounds different today."), false),
        (FIVE, &[], ("Bo", "Nova just crashed again."), false),
        (FIVE, &[], ("Bo", "Can you mute Nova for a second?"), false),
        (FIVE, &[], ("Bo", "Let's ask Nova."), true),
        (FIVE, &[], ("Bo", "What does Nova think about that?"), true),
        (FIVE, &[], ("Mira", "Tomas, did you bring the charger?"), false),
        (FIVE, &[("Mira", "Tomas, did you bring the charger?", 3.0)], ("Tomas", "No, I thought you had it."), false),
        (FIVE, &[("Mira", "Are you still on the old phone?", 6.0), ("Tomas", "Yes, sadly.", 3.0)], ("Mira", "You should really upgrade."), false),
        (FIVE, &[("Bo", "Nova, who won?", 9.0), ("Nova", "Nobody. It was a draw.", 3.0)], ("Bo", "Are you sure about that?"), true),
        (FIVE, &[("Bo", "Nova, who won?", 9.0), ("Nova", "Nobody. It was a draw.", 3.0)], ("Mira", "How do you know that?"), true),
        (FIVE, &[("Bo", "Nova, who won?", 9.0), ("Nova", "Nobody. It was a draw.", 3.0)], ("Mira", "Tomas, are you watching this?"), false),
        (FIVE, &[("Bo", "Nova, who won?", 9.0), ("Nova", "Nobody. It was a draw.", 3.0)], ("Tomas", "I need to go feed the cat."), false),
        (FIVE, &[("Bo", "Nova, who won?", 9.0), ("Nova", "Nobody. It was a draw.", 3.0)], ("Bo", "See, she gets it wrong every time."), false),
        (FIVE, &[("Bo", "Nova, who won?", 40.0), ("Nova", "Nobody. It was a draw.", 35.0), ("Mira", "I missed the end.", 20.0), ("Tomas", "Same.", 12.0)], ("Bo", "You two never watch anything."), false),
        (FIVE, &[("Bo", "Nova, who won?", 2.0)], ("Bo", "The match last night, I mean."), true),
        (FIVE, &[], ("Al", "Push left, he is one hit."), false),
        (FIVE, &[], ("Al", "Why is it so cold in here?"), false),
        (FIVE, &[], ("Al", "Hello?"), false),
        (FIVE, &[], ("Al", "Pixel, can you invite me?"), false),
        (FIVE, &[], ("Al", "Are you joining tonight, Mira?"), false),
        (FIVE, &[("Nova*", "Quiet in here. Who is still awake?", 4.0)], ("Tomas", "Me, barely."), true),
        (FIVE, &[("Nova*", "I still say cats run this place.", 4.0)], ("Tomas", "Why would you say that?"), true),
        (FIVE, &[("Nova*", "I still say cats run this place.", 4.0)], ("Al", "So the update is ready to test."), false),
        (FIVE, &[("Al", "Nova, say hi to my brother.", 9.0), ("Nova", "Hi, Al's brother.", 4.0)], ("Al", "Now say it in French."), true),
        (FIVE, &[("Al", "Nova, say hi to my brother.", 9.0), ("Nova", "Hi, Al's brother.", 4.0)], ("Al", "Bo, that was pretty good, right?"), false),
        (FIVE, &[], ("Mira", "Hey Dana, close the door please."), false),
        (FIVE, &[], ("Mira", "Hey AI, what's the capital of Peru?"), true),
        (FIVE, &[], ("Mira", "Good morning Nova!"), true),
    ];

    #[test]
    fn talk_under_her_line_does_not_cost_the_asker_a_follow_up() {
        for (interrupted, for_her) in [(false, true), (true, false)] {
            let t = Instant::now();
            let at = |s| t + Duration::from_secs(s);
            let people = || FIVE.iter().map(|p| p.to_string()).collect::<Vec<_>>();
            let mut call = Exchange::default();
            call.answering("Al");
            call.nova_started(at(0));
            let mut st = state("Bo", "The oven is still on.");
            st.nova_currently_speaking = true;
            call.judge(&mut st, "The oven is still on.", people(), false, 0.3, at(1));
            call.nova_stopped(interrupted, at(3));
            let mut st = state("Al", "How long does it take?");
            call.judge(&mut st, "How long does it take?", people(), false, 0.3, at(5));
            assert_eq!(score(&st) >= 0.3, for_her);
        }
    }

    #[test]
    fn a_name_at_the_end_can_be_the_topic() {
        let people: Vec<String> = TWO.iter().map(|p| p.to_string()).collect();
        for (line, other) in [("Do you know Bo?", false), ("I am meeting Bo.", false), ("See you later Bo.", true), ("Look at that, Bo.", true)] {
            assert_eq!(calls_someone_else(&tokens(line), &people, "Al"), other, "{line}");
        }
    }

    const GAME: (&str, &str, f64) = ("Mira", "Nova, which class should I play?", 14.0);
    const HEALER: (&str, &str, f64) = ("Nova", "Healer. Somebody has to keep Bo alive.", 6.0);

    /// Written after the rules, which got precision 0.85 and recall 0.69 here at first sight.
    /// Some stay wrong: only the topic or the tone of voice tells them apart.
    const UNSEEN: &[Case] = &[
        (FIVE, &[GAME, HEALER], ("Mira", "I always play healer though."), true),
        (FIVE, &[GAME, HEALER], ("Bo", "Wow, rude."), true),
        (FIVE, &[GAME, HEALER], ("Bo", "I died once. Once!"), true),
        (FIVE, &[GAME, HEALER], ("Tomas", "She is not wrong."), false),
        (FIVE, &[GAME, HEALER, ("Bo", "I died once.", 3.0)], ("Tomas", "You died nine times."), false),
        (FIVE, &[GAME, HEALER, ("Mira", "Which one is best for beginners?", 1.5)], ("Al", "The priest, probably."), false),
        (FIVE, &[GAME, HEALER], ("Al", "Is the server down for anyone else?"), false),
        (FIVE, &[GAME, HEALER], ("Mira", "Okay cool, joining the lobby now."), false),
        (FIVE, &[GAME, HEALER, ("Al", "Lobby is open.", 3.0)], ("Mira", "Nova, any other tips?"), true),
        (FIVE, &[], ("Pixel_Fox", "Is Nova listening right now?"), false),
        (FIVE, &[], ("Pixel_Fox", "Yo Nova you alive?"), true),
        (FIVE, &[], ("Pixel_Fox", "Can we get Nova to sing?"), true),
        (FIVE, &[], ("Pixel_Fox", "I think Nova is lagging."), false),
        (FIVE, &[], ("Pixel_Fox", "Shut up, Nova."), true),
        (FIVE, &[], ("Pixel_Fox", "Tell Nova she owes me ten bucks."), false),
        (FIVE, &[], ("Al", "Mira you have to see this."), false),
        (FIVE, &[], ("Al", "Did you get my message?"), false),
        (FIVE, &[], ("Al", "Do you guys want to play another round?"), false),
        (FIVE, &[], ("Al", "Thanks Tomas."), false),
        (FIVE, &[], ("Al", "Hi everyone, sorry I am late."), false),
        (FIVE, &[], ("Al", "Hey, your mic is echoing."), false),
        (FIVE, &[("Al", "Noah is coming over later.", 5.0)], ("Bo", "Is Noah bringing the board game?"), false),
        (FIVE, &[("Al", "Nova, set a timer for ten minutes.", 12.0), ("Nova", "I can't do timers, but I can count badly.", 7.0)], ("Al", "Then count to ten."), true),
        (FIVE, &[("Al", "Nova, set a timer for ten minutes.", 12.0), ("Nova", "I can't do timers, but I can count badly.", 7.0)], ("Al", "Bro she is useless."), false),
        (FIVE, &[("Al", "Nova, set a timer for ten minutes.", 32.0), ("Nova", "I can't do timers, but I can count badly.", 27.0)], ("Al", "Dinner is here, back in a bit."), false),
        (TWO, &[("Bo", "Nova, what is the tallest tree?", 11.0), ("Nova", "A redwood. Want to know how tall?", 5.0)], ("Bo", "Sure."), true),
        (TWO, &[("Bo", "Nova, what is the tallest tree?", 11.0), ("Nova", "A redwood. Want to know how tall?", 5.0)], ("Al", "Yes please."), true),
        (TWO, &[("Bo", "Nova, what is the tallest tree?", 11.0), ("Nova", "A redwood.", 5.0)], ("Al", "I saw one of those in California."), false),
        (TWO, &[("Bo", "Nova, what is the tallest tree?", 11.0), ("Nova", "A redwood.", 5.0)], ("Bo", "Al, did you know that?"), false),
        (TWO, &[("Bo", "I bought a tent.", 8.0), ("Al", "For the summer trip?", 5.0)], ("Bo", "Yeah, you still want to come?"), false),
        (TWO, &[], ("Bo", "Nova? Hello?"), true),
        (TWO, &[], ("Bo", "Give me one second, the door."), false),
        (TWO, &[("Nova*", "I have decided I like Tuesdays.", 5.0)], ("Al", "Since when?"), true),
        (TWO, &[("Nova*", "I have decided I like Tuesdays.", 5.0)], ("Al", "Tuesdays are the worst."), true),
        (ONE, &[], ("Al", "Hello?"), true),
        (ONE, &[("Nova", "So what happened then?", 6.0)], ("Al", "He just left."), true),
        (ONE, &[], ("Al", "Yeah Mom, coming!"), false),
        (ONE, &[], ("Al", "Tell me something weird."), true),
    ];

    fn state(speaker: &str, line: &str) -> OperatorState {
        OperatorState {
            user_utterance: line.into(),
            situation: "voice_call".into(),
            speaker_name: speaker.into(),
            speaker_role: "guest".into(),
            channel: "mumble".into(),
            ..Default::default()
        }
    }

    fn replay((people, before, (speaker, line), _): &Case) -> OperatorState {
        let cfg = OperatorConfig::default();
        let end = Instant::now() + Duration::from_secs(600);
        let mut call = Exchange::default();
        let people: Vec<String> = people.iter().map(|p| p.to_string()).collect();
        let mut last = "";
        for (who, text, ago) in before.iter() {
            let at = end - Duration::from_secs_f64(*ago);
            if who.starts_with("Nova") {
                if *who == "Nova" { call.answering(last); }
                call.nova_started(at - Duration::from_secs(2));
                call.nova_said(text, *who == "Nova*", at - Duration::from_secs(2));
                call.nova_stopped(false, at);
            } else {
                let mut st = state(who, text);
                call.judge(&mut st, text, people.clone(), false, cfg.addressed_no, at);
                last = who;
            }
        }
        let mut st = state(speaker, line);
        call.judge(&mut st, line, people, false, cfg.addressed_no, end);
        st
    }

    /// The rule this module replaced, kept only to compare against.
    fn before_this_module(st: &OperatorState) -> f64 {
        let words = tokens(&st.user_utterance);
        if has(&words, &["nova"]) { return 0.95; }
        let close = st.seconds_since_nova_spoke.is_some_and(|s| s <= 25.0);
        if close || has(&words, &["you", "your", "you're", "hi", "hey", "hello"]) { 0.75 } else { 0.20 }
    }

    /// (precision, recall, mistakes)
    fn measure(cases: &[Case], rule: impl Fn(&OperatorState) -> f64) -> (f64, f64, Vec<String>) {
        let (mut hit, mut extra, mut missed, mut wrong) = (0.0, 0.0, 0.0, vec![]);
        for case in cases {
            let for_her = rule(&replay(case)) >= OperatorConfig::default().addressed_no;
            match (for_her, case.3) {
                (true, true) => hit += 1.0,
                (true, false) => extra += 1.0,
                (false, true) => missed += 1.0,
                _ => {}
            }
            if for_her != case.3 { wrong.push(format!("{}: {:?}", case.2 .0, case.2 .1)); }
        }
        (hit / (hit + extra), hit / (hit + missed), wrong)
    }

    #[test]
    fn lines_in_context_reach_her_only_when_meant_for_her() {
        for (cases, least) in [(CASES, 1.0), (UNSEEN, 0.80)] {
            let (old_p, old_r, _) = measure(cases, before_this_module);
            let (p, r, wrong) = measure(cases, score);
            eprintln!("{} lines: before precision {old_p:.2} recall {old_r:.2}; now precision {p:.2} recall {r:.2}", cases.len());
            assert!(p >= least && r >= least && p > old_p, "misjudged: {wrong:#?}");
        }
    }
}
