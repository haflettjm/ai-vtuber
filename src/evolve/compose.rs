//! Picks among the edits that were tried. An edit has to fix the turn it is for, pass the gate,
//! and be at least as short and at least as much herself as today: short and bland loses. What is
//! left is a small Pareto front (the idea of GEPA), and the best all-round edit on it is staged.

use serde::{Deserialize, Serialize};

/// What the tests say about one edit. Every pair is today, then with the edit.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Scores {
    /// 0 to 1, today and with the edit. 1 is 1 to 25 words on casual turns.
    pub brevity: (f64, f64),
    /// How often the judge preferred the reply with the edit; 0.5 is as good as today.
    pub personality: f64,
    /// Tries that did what the owner asked, today and with the edit.
    pub follows: (usize, usize),
    /// Tries without a fault in script, face or cue tags, today and with the edit.
    pub valid: (usize, usize),
    /// How many replies were made for the turn, with each of the two prompts.
    pub tries: usize,
    /// The turn went right: see `follows`, or the judge's choice when nobody said what to change.
    pub fixed: bool,
    /// Golden turns whose prompt the edit changes. The others cannot get worse.
    pub golden_tried: usize,
    /// Why the gate refused it; empty when it passed.
    pub gate: Vec<String>,
    /// Characters added.
    pub growth: i64,
}

/// Averages of a few replies wobble; less than this is no difference.
const NOISE: f64 = 0.02;

/// Why an edit is out, or None when it may be staged.
pub fn refusal(s: &Scores) -> Option<String> {
    if let Some(g) = s.gate.first() { return Some(format!("the gate refused it: {g}")); }
    if s.valid.1 < s.valid.0 { return Some(format!("it breaks the form of her replies ({} of {} valid, before {})", s.valid.1, s.tries, s.valid.0)); }
    if !s.fixed { return Some(format!("it does not fix the turn ({} of {} replies did what was asked, before {})", s.follows.1, s.tries, s.follows.0)); }
    if s.brevity.1 + NOISE < s.brevity.0 { return Some(format!("her replies move away from 1 to 25 words (brevity {:.2}, before {:.2})", s.brevity.1, s.brevity.0)); }
    if s.personality < 0.5 { return Some(format!("she gets blander (preferred {:.0}% of the time)", 100.0 * s.personality)); }
    None
}

/// As good on both scores and better on one.
fn beats(a: &Scores, b: &Scores) -> bool {
    let (x, y) = ((a.brevity.1, a.personality), (b.brevity.1, b.personality));
    x.0 >= y.0 && x.1 >= y.1 && x != y
}

/// The edits that may be staged and that no other one beats on both scores, best first.
pub fn front(all: &[Scores]) -> Vec<usize> {
    let ok: Vec<usize> = (0..all.len()).filter(|&i| refusal(&all[i]).is_none()).collect();
    let mut out: Vec<usize> = ok.iter().copied().filter(|&i| !ok.iter().any(|&j| beats(&all[j], &all[i]))).collect();
    let total = |i: usize| all[i].brevity.1 + all[i].personality;
    out.sort_by(|&a, &b| total(b).total_cmp(&total(a)).then(all[a].growth.cmp(&all[b].growth)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(brevity: f64, personality: f64, growth: i64) -> Scores {
        Scores { brevity: (0.7, brevity), personality, follows: (0, 3), valid: (3, 3), tries: 3, fixed: true, growth, ..Default::default() }
    }

    #[test]
    fn short_but_bland_loses() {
        let (bland, good) = (s(1.0, 0.3, 10), s(0.8, 0.7, 90));
        assert!(refusal(&bland).unwrap().contains("blander"));
        assert_eq!(front(&[bland.clone(), good]), [1]);
        assert!(front(&[bland]).is_empty());
    }

    #[test]
    fn it_must_fix_the_turn_pass_the_gate_and_not_ramble() {
        assert!(refusal(&Scores { fixed: false, ..s(1.0, 0.9, 0) }).unwrap().contains("does not fix"));
        assert!(refusal(&Scores { gate: vec!["says \"babe\"".into()], ..s(1.0, 0.9, 0) }).unwrap().contains("babe"));
        assert!(refusal(&Scores { valid: (3, 2), ..s(1.0, 0.9, 0) }).is_some());
        assert!(refusal(&s(0.5, 0.9, 0)).unwrap().contains("1 to 25"));
        assert!(refusal(&s(0.7, 0.5, 0)).is_none(), "as good as today is enough once the turn is fixed");
    }

    #[test]
    fn the_front_keeps_trade_offs_and_drops_what_is_beaten() {
        let all = [s(0.9, 0.6, 50), s(0.8, 0.9, 50), s(0.8, 0.6, 5), s(0.8, 0.9, 20)];
        assert_eq!(front(&all), [3, 1, 0]);
    }
}
