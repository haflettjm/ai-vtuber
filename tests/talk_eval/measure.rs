//! Numbers for how varied and how responsive her replies are. Kept apart from the code that
//! shapes the replies, so it can also judge a version that does not have that code.

use std::collections::{HashMap, HashSet};

/// One reply: what was said to her, what she said, words of which one must be in the answer
/// (empty: not a checked question), and the conversation it belongs to.
#[derive(Debug, Clone, Default)]
pub struct Row { pub scene: String, pub said: String, pub reply: String, pub any: Vec<String>, pub own: bool }

pub fn words(t: &str) -> Vec<String> {
    let (mut plain, mut depth) = (String::new(), 0i32);
    for c in t.replace('\u{2019}', "'").chars() {
        match c {
            '{' | '[' | '<' => depth += 1,
            '}' | ']' | '>' => depth = (depth - 1).max(0),
            _ if depth == 0 => plain.push(if c.is_alphanumeric() || c == '\'' { c.to_ascii_lowercase() } else { ' ' }),
            _ => {}
        }
    }
    plain.split_whitespace().map(str::to_string).collect()
}

fn shape(t: &str) -> &'static str {
    let n = words(t).len();
    if t.trim_end().ends_with('?') { "question" } else if n <= 4 { "tiny" } else if n <= 14 { "line" } else if n <= 30 { "answer" } else { "long" }
}

/// Entropy of the shares, 0 (all alike) to 1 (evenly spread over `most` kinds).
fn spread(counts: impl Iterator<Item = usize>, most: usize) -> f64 {
    let c: Vec<f64> = counts.map(|n| n as f64).filter(|n| *n > 0.0).collect();
    let sum: f64 = c.iter().sum();
    if sum == 0.0 || most < 2 { return 0.0; }
    c.iter().map(|n| -(n / sum) * (n / sum).ln()).sum::<f64>() / (most as f64).ln()
}

pub fn table(rows: &[Row]) -> Vec<(&'static str, f64)> {
    let rows: Vec<&Row> = rows.iter().filter(|r| !words(&r.reply).is_empty()).collect();
    let n = rows.len().max(1) as f64;
    let share = |f: &dyn Fn(&Row) -> bool| 100.0 * rows.iter().filter(|r| f(r)).count() as f64 / n;
    let mut len: Vec<f64> = rows.iter().map(|r| words(&r.reply).len() as f64).collect();
    len.sort_by(f64::total_cmp);
    let at = |q: f64| len.get(((len.len().max(1) - 1) as f64 * q).round() as usize).copied().unwrap_or(0.0);
    let mean = len.iter().sum::<f64>() / n;
    let dev = (len.iter().map(|l| (l - mean).powi(2)).sum::<f64>() / n).sqrt();

    // A run of four words that is in more than one reply.
    let grams = |t: &str| words(t).windows(4).map(|w| w.join(" ")).collect::<HashSet<_>>();
    let mut in_replies: HashMap<String, usize> = HashMap::new();
    for r in &rows { for g in grams(&r.reply) { *in_replies.entry(g).or_default() += 1; } }
    let repeats = |r: &Row| grams(&r.reply).iter().any(|g| in_replies[g] > 1);

    let openings: HashSet<String> = rows.iter().map(|r| words(&r.reply).into_iter().take(2).collect::<Vec<_>>().join(" ")).collect();
    let mut shapes: HashMap<&str, usize> = HashMap::new();
    for r in &rows { *shapes.entry(shape(&r.reply)).or_default() += 1; }
    // One sentence of 5 to 20 words with a comma in it, that is no question: setup, comma, punchline.
    let quip = |r: &Row| {
        let t = r.reply.trim();
        (5..=20).contains(&words(t).len()) && t.contains(',') && !t.ends_with('?') && t.matches(['.', '!', '?']).count() <= 1
    };
    let props = |r: &Row| {
        let low = words(&r.reply).join(" ");
        ["hello kitty", "sanrio", "plushie", "choker", "cat ears", "skirt", "glam", "deluxe", "subscriber", "tier", "bucks", "vip", "adjective", "be me", "skill issue", "coomer", "newfriend"].iter().any(|p| low.contains(p) && !words(&r.said).join(" ").contains(p))
    };
    let asked: Vec<&&Row> = rows.iter().filter(|r| !r.any.is_empty()).collect();
    let hit = |r: &Row| { let w = format!(" {} ", words(&r.reply).join(" ")); r.any.iter().any(|a| w.contains(&format!(" {} ", a.to_lowercase()))) };
    let mut out = vec![
        ("replies", rows.len() as f64),
        ("words, median", at(0.5)), ("words, 10th percentile", at(0.1)), ("words, 90th percentile", at(0.9)), ("words, standard deviation", dev),
        ("repeats a run of 4 words, %", share(&repeats)),
        ("different openings, %", 100.0 * openings.len() as f64 / n),
        ("shape variety, 0 to 1", spread(shapes.values().copied(), 5)),
        ("setup, comma, punchline, %", share(&quip)),
        ("props or catchphrases nobody asked for, %", share(&props)),
        ("ends with a question, %", share(&|r| shape(&r.reply) == "question")),
        ("four words or less, %", share(&|r| shape(&r.reply) == "tiny")),
        ("over 30 words, %", share(&|r| words(&r.reply).len() > 30)),
        ("spoke up herself, replies", rows.iter().filter(|r| r.own).count() as f64),
    ];
    if !asked.is_empty() { out.push(("answered the question, %", 100.0 * asked.iter().filter(|r| hit(r)).count() as f64 / asked.len() as f64)); }
    out
}

pub fn print(title: &str, rows: &[Row]) {
    println!("\n== {title}");
    for (name, v) in table(rows) { println!("{name:<44}{v:>8.2}"); }
}
