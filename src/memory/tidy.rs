//! Proposals to tidy up what is stored: merges, clearer wording, kinds, links and drops. This
//! only suggests. Nothing changes before the owner accepts it, and then it can be undone.

use super::book::{importance_of, kind_of, FactRow};
use super::words::{compare, content, name_key, passing, plain_line, tokens, Same};
use super::{Who, HERSELF};
use serde::Serialize;

/// One suggestion for the memory page.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Proposal {
    /// Counts from 1 within one search. It is how the page says which ones were accepted.
    pub id: usize,
    /// merge, change or drop.
    pub action: String,
    /// The facts it touches. For a merge the first one stays.
    pub facts: Vec<i64>,
    /// Their wording when this was proposed.
    pub before: Vec<String>,
    /// The new wording. Empty for a drop.
    pub text: String,
    pub kind: String,
    pub importance: i64,
    /// Whom it is about, by name, and what kind of entry that is.
    pub about: Option<String>,
    pub about_kind: String,
    /// Another name of theirs that the fact tells.
    pub also: Option<String>,
    /// As in [`super::NewFact`]: empty for her owner, else the name.
    pub heard_from: String,
    pub first_hand: bool,
    /// The reason, in words for the owner.
    pub why: String,
}

/// Verbs that go on about the same person after a comma.
const VERBS: &[&str] = &["is", "was", "has", "had", "claims", "says", "self", "identifies", "likes", "loves", "hates", "dislikes", "works", "plays", "owes", "lives", "wants", "plans", "builds", "makes", "runs",
    "knows", "keeps", "enjoys", "prefers", "studies", "streams", "owns", "calls", "goes", "uses", "hosts", "writes", "draws", "joined", "asked"];
/// Words at the start of a fact that are not somebody's name.
const NO_NAME: &[&str] = &["there", "mumble", "discord", "house", "nova", "user", "the", "all", "it", "this", "that", "she", "he", "they", "someone", "everyone", "a", "an", "call", "stream", "running", "her", "his", "their"];

fn is_joke(f: &FactRow) -> bool {
    let t = format!(" {} ", tokens(&f.text).join(" "));
    f.kind == "running joke" || [" house rule ", " running joke ", " inside joke ", " rule bit "].iter().any(|p| t.contains(p))
}

/// Cuts a fact into its parts, each with the separator before it.
fn parts(text: &str) -> Vec<(&'static str, String)> {
    let mut out = vec![("", text.to_string())];
    for (cut, sep) in [("; ", "; "), (" - ", " - "), (", ", ", "), (" and keeps ", " and keeps ")] {
        out = out.into_iter().flat_map(|(first, part)| {
            part.split(cut).enumerate().map(|(i, p)| (if i == 0 { first } else { sep }, p.trim().to_string())).collect::<Vec<_>>()
        }).collect();
    }
    out
}

/// What is left of a fact without its passing parts and without jokes that have their own entry.
/// None when nothing is.
fn lasting(f: &FactRow, name: &str, jokes: &[Vec<String>]) -> Option<String> {
    if is_joke(f) { return Some(f.text.clone()); }
    let all = parts(&f.text);
    let told = |p: &str| {
        let words = content(p, &[name_key(name)]);
        words.len() >= 2 && jokes.iter().any(|j| words.iter().filter(|w| j.contains(w)).count() * 4 >= words.len() * 3)
    };
    let gone: Vec<bool> = all.iter().map(|(sep, p)| passing(p) || *sep == " and keeps " && passing(&format!("keeps {p}")) || told(p)).collect();
    if !gone.contains(&true) { return if passing(&f.text) { None } else { Some(f.text.clone()) }; }
    let mut out = String::new();
    for ((sep, p), gone) in all.iter().zip(&gone) {
        // After a cut only what goes on about the same person still makes sense alone.
        let goes_on = tokens(p).first().is_some_and(|w| VERBS.contains(&w.as_str()));
        if *gone || (gone_before(&all, p) && !goes_on) { continue; }
        if out.is_empty() { out = if sep.is_empty() { p.clone() } else { format!("{name} {p}") }; } else { out.push_str(sep); out.push_str(p); }
    }
    (out.split_whitespace().count() >= 2 && !out.starts_with(' ')).then_some(out)
}

/// Whether the fact began with something passing that is now cut away.
fn gone_before(all: &[(&'static str, String)], part: &str) -> bool { all.first().is_some_and(|(_, first)| first != part && passing(first)) }

/// Says plainly who claims what.
fn reworded(text: &str) -> String {
    let mut s = text.to_string();
    for (from, to) in [(" claims to be ", " says they are "), (" self-identifies as ", " says they are "), (" identifies as ", " says they are "), (" claims to have ", " says they have ")] { s = s.replace(from, to); }
    plain_line(&s, super::FACT_CHARS)
}

/// "finn calls him Ewan Montero" gives "Ewan Montero".
fn other_name(text: &str, name: &str) -> Option<String> {
    let at = ["calls him ", "calls her ", "calls them ", "also called ", "also known as ", "aka "].iter().find_map(|p| text.find(p).map(|i| i + p.len()))?;
    let words: Vec<&str> = text[at..].split_whitespace().take_while(|w| w.starts_with(char::is_uppercase)).take(3).collect();
    let found = super::usable_name(&words.join(" "))?;
    (name_key(&found) != name_key(name)).then_some(found)
}

/// A fact with what the rules made of it. `text` is `None` when nothing of it should stay.
struct Seen<'a> { fact: &'a FactRow, name: Option<String>, kind_of_name: String, text: Option<String>, joke: bool }

/// Proposals from fixed rules alone. `embed` gives the vector of a wording, to find repeats, and
/// `close` is the distance at which two wordings are the same. Pinned facts are left alone. Every
/// pair of facts about the same one is compared, so this is slow for long lists.
pub fn by_rule(facts: &[FactRow], who: &[Who], embed: &dyn Fn(&str) -> Vec<f32>, close: f64) -> Vec<Proposal> {
    let jokes: Vec<Vec<String>> = facts.iter().filter(|f| is_joke(f)).map(|f| content(&f.text, &[])).collect();
    let seen: Vec<Seen> = facts.iter().filter(|f| !f.pinned).map(|f| {
        let known = f.about.and_then(|id| who.iter().find(|w| w.id == id));
        let words: Vec<&str> = f.text.split_whitespace().take(2).collect();
        // "mogg claims ..." names somebody she has no entry for yet.
        let new = || match words[..] {
            [name, verb] if VERBS.contains(&tokens(verb).first().map_or("", String::as_str)) && !NO_NAME.contains(&name_key(name).as_str()) => super::usable_name(name),
            _ => None,
        };
        let joke = is_joke(f);
        // The one a sentence starts with counts more than a name further on.
        let known = known.filter(|_| f.linked || new().is_none_or(|n| who.iter().any(|w| w.keys().contains(&name_key(&n)))));
        let name = known.map(|w| w.name.clone()).or_else(|| if joke { Some("Nova".into()) } else { new() });
        let text = lasting(f, name.as_deref().unwrap_or_default(), &jokes).map(|t| reworded(&t));
        Seen { fact: f, kind_of_name: known.map_or(if joke { "self" } else { "person" }.into(), |w| w.kind.clone()), name, text, joke }
    }).collect();
    let vecs: Vec<Vec<f32>> = seen.iter().map(|s| s.text.as_deref().map(embed).unwrap_or_default()).collect();

    let mut out: Vec<Proposal> = vec![];
    let mut used = vec![false; seen.len()];
    for i in 0..seen.len() {
        if used[i] { continue; }
        let Some(text) = &seen[i].text else {
            out.push(Proposal { action: "drop".into(), facts: vec![seen[i].fact.id], before: vec![seen[i].fact.text.clone()], why: "This only mattered during that call.".into(), ..Default::default() });
            continue;
        };
        let names: Vec<String> = seen[i].name.iter().map(|n| name_key(n)).collect();
        let mut group = vec![i];
        for j in i + 1..seen.len() {
            let Some(other) = &seen[j].text else { continue };
            if used[j] || seen[j].name != seen[i].name { continue; }
            if compare(text, other, &names, 1.0 - crate::embed::cosine(&vecs[i], &vecs[j]) as f64, close) == Same::Repeat { group.push(j); }
        }
        // The wording that says the most stays, then the strongest.
        group.sort_by_key(|&g| { let f = seen[g].fact; std::cmp::Reverse((content(seen[g].text.as_deref().unwrap_or_default(), &names).len(), f.strength, f.recalls)) });
        for &g in &group { used[g] = true; }
        let best = &seen[group[0]];
        let facts: Vec<&FactRow> = group.iter().map(|&g| seen[g].fact).collect();
        let p = detail(&facts, best.text.clone().unwrap_or_default(), best.name.clone(), &best.kind_of_name, if best.joke { "running joke" } else { "" });
        out.extend(p);
    }
    out
}

/// Fills in kind, source, link and reason. None when nothing about a single fact would change.
fn detail(facts: &[&FactRow], text: String, name: Option<String>, kind_of_name: &str, kind: &str) -> Option<Proposal> {
    let first = facts[0];
    let kind = if !kind.is_empty() { kind.to_string() } else if first.kind != "other" { first.kind.clone() } else { kind_of(&text).to_string() };
    let top = facts.iter().map(|f| f.importance).max().unwrap_or(5);
    // 5 is what every entry got when nothing was known about it.
    let importance = if top == 5 { importance_of(&kind) } else { top };
    let (heard_from, first_hand) = source(facts, name.as_deref());
    let also = name.as_deref().and_then(|n| facts.iter().find_map(|f| other_name(&f.text, n)));
    let mut why = vec![];
    if facts.len() > 1 { why.push(format!("{} entries say the same.", facts.len())); }
    if text != first.text { why.push("Shorter and clearer, without what only mattered in that call.".into()); }
    if kind != first.kind { why.push(format!("It is of the kind \"{kind}\".")); }
    if !first.linked && let Some(n) = &name { why.push(format!("It is about {n}.")); }
    if let Some(a) = &also { why.push(format!("\"{a}\" is another name for the same person.")); }
    if heard_from != first.heard_from { why.push(if first_hand { format!("{heard_from} said it, not everybody who was there.") } else { format!("It came from {heard_from}.") }); }
    if why.is_empty() { return None; }
    Some(Proposal {
        id: 0, action: if facts.len() > 1 { "merge" } else { "change" }.into(), facts: facts.iter().map(|f| f.id).collect(), before: facts.iter().map(|f| f.text.clone()).collect(),
        text, kind, importance, about: name, about_kind: kind_of_name.into(), also, heard_from, first_hand, why: why.join(" "),
    })
}

/// Who really said it, when an old entry lists everybody who was in the call.
fn source(facts: &[&FactRow], about: Option<&str>) -> (String, bool) {
    if let Some(f) = facts.iter().find(|f| f.first_hand) { return (f.heard_from.clone(), true); }
    let from = &facts[0].heard_from;
    let list: Vec<&str> = from.split(", ").collect();
    if list.len() < 2 { return (from.clone(), false); }
    let key = about.map(name_key).unwrap_or_default();
    let said_so = facts.iter().any(|f| { let t = tokens(&f.text); t.iter().any(|w| matches!(w.as_str(), "claims" | "says" | "identifies")) });
    if let Some(own) = list.iter().find(|n| name_key(n) == key && said_so) { return (own.to_string(), true); }
    let teller = facts.iter().find_map(|f| { let t = tokens(&f.text); list.iter().find(|n| name_key(n) != key && super::words::says_name(&t, &name_key(n))) });
    (teller.map_or(from.clone(), |n| n.to_string()), false)
}

/// Joins what a model suggested with what the rules found. A model may only touch facts it was
/// shown, and its wording must stay with what the facts say.
pub fn choose(facts: &[FactRow], who: &[Who], rules: Vec<Proposal>, model: Vec<Proposal>) -> Vec<Proposal> {
    let mut checked: Vec<Proposal> = model.into_iter().filter_map(|m| {
        // The first one stays and the others go, so a number that comes twice would delete the one to keep.
        let mut ids: Vec<i64> = Vec::new();
        for id in &m.facts { if !ids.contains(id) { ids.push(*id); } }
        let rows: Vec<&FactRow> = ids.iter().filter_map(|id| facts.iter().find(|f| f.id == *id && !f.pinned)).collect();
        if rows.is_empty() || rows.len() != ids.len() { return None; }
        let why = plain_line(&m.why, 160);
        if m.action == "drop" {
            return Some(Proposal { action: "drop".into(), facts: ids, before: rows.iter().map(|f| f.text.clone()).collect(), why: if why.is_empty() { "Not worth keeping.".into() } else { why }, ..Default::default() });
        }
        let known = m.about.as_deref().and_then(|n| super::who::find(who, n, &[])).map(|(w, _)| w).or_else(|| rows[0].about.and_then(|id| who.iter().find(|w| w.id == id)));
        let name = known.map(|w| w.name.clone()).or_else(|| m.about.as_deref().and_then(super::usable_name));
        let names: Vec<String> = name.iter().map(|n| name_key(n)).collect();
        let old: Vec<String> = rows.iter().flat_map(|f| content(&f.text, &names)).collect();
        let text = plain_line(&m.text, super::FACT_CHARS);
        let new = content(&text, &names);
        let grounded = new.iter().filter(|w| old.iter().any(|o| o == *w || o.starts_with(w.as_str()) || w.starts_with(o.as_str()))).count();
        if text.split_whitespace().count() < 2 || grounded * 10 < new.len() * 6 { return None; }
        // One joined fact must not hide that two different people are meant.
        if rows.iter().any(|f| f.about.is_some() && rows[0].about.is_some() && f.about != rows[0].about) { return None; }
        let kind = if super::KINDS.contains(&m.kind.as_str()) { m.kind.as_str() } else { "" };
        let mut p = detail(&rows, text, name, known.map_or(if m.about_kind.is_empty() { "person" } else { &m.about_kind }, |w| &w.kind), kind)?;
        if m.importance > 0 { p.importance = m.importance.clamp(1, 9); }
        Some(p)
    }).collect();
    checked.extend(rules);
    // Bigger merges first; at the same size the model goes before the rules.
    checked.sort_by_key(|p| std::cmp::Reverse(if p.action == "merge" { p.facts.len() } else { 0 }));
    let mut out: Vec<Proposal> = vec![];
    for p in checked {
        if p.facts.iter().any(|f| out.iter().any(|o| o.facts.contains(f))) { continue; }
        out.push(p);
    }
    for (i, p) in out.iter_mut().enumerate() { p.id = i + 1; }
    debug_assert!(out.iter().all(|p| p.heard_from != HERSELF || !p.first_hand));
    out
}
