//! The last check on her words before they are spoken or shown, and a splitter that cuts text into
//! clauses without breaking stage directions. When in doubt the text is replaced.

// Beginnings of API keys. Compared with capitals, anywhere in the text.
const SECRET_PREFIXES: &[&str] = &[
    "sk_",
    "sk-",
    "ghp_",
    "gho_",
    "ghs_",
    "xai-",
    "AKIA",
    "PRIVATE KEY",
];

// Home folders carry the name of a person.
const PATH_PREFIXES: &[&str] = &["/home/", "/Users/"];

/// The answer of [`SafetyGate::check`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SafetyVerdict {
    /// Fine to say. Holds the text without spaces at the ends.
    Pass(String),
    /// Say `replacement` instead.
    Filtered {
        replacement: String,
        /// "empty_or_control", "secret_leak", "path_leak" or "blocked_term".
        reason: &'static str,
    },
}

/// The `[safety]` section of config.toml.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SafetyConfig {
    /// Off: nothing is checked, not even for keys.
    pub enabled: bool,
    /// Words she must not say. Capitals do not matter, and parts of longer words count too.
    pub blocked_terms: Vec<String>,
    /// Said in place of a blocked line.
    pub replacement: String,
}

impl Default for SafetyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            blocked_terms: Vec::new(),
            replacement: "Filtered.".into(),
        }
    }
}

/// The check itself. The default one blocks keys and home folders but no extra words.
#[derive(Debug, Clone)]
pub struct SafetyGate {
    pub enabled: bool,
    pub blocked_terms: Vec<String>,
    pub replacement: String,
}

impl Default for SafetyGate {
    fn default() -> Self {
        Self {
            enabled: true,
            blocked_terms: Vec::new(),
            replacement: "Filtered.".into(),
        }
    }
}

static IN_USE: std::sync::OnceLock<SafetyGate> = std::sync::OnceLock::new();

/// Puts the owner's `[safety]` settings to work for everything she says. Called once at the
/// start; without it the defaults apply.
pub fn use_settings(cfg: &SafetyConfig) {
    let _ = IN_USE.set(SafetyGate::from_config(cfg));
}

/// The gate that her spoken lines go through.
pub fn in_use() -> &'static SafetyGate {
    static DEFAULT: std::sync::LazyLock<SafetyGate> = std::sync::LazyLock::new(SafetyGate::default);
    IN_USE.get().unwrap_or(&DEFAULT)
}

impl SafetyGate {
    /// Takes over the settings of the config.
    pub fn from_config(cfg: &SafetyConfig) -> Self {
        Self {
            enabled: cfg.enabled,
            blocked_terms: cfg.blocked_terms.clone(),
            replacement: cfg.replacement.clone(),
        }
    }

    /// Checks one line. Empty text and control characters are blocked as well.
    pub fn check(&self, text: &str) -> SafetyVerdict {
        let trimmed = text.trim();
        if !self.enabled {
            return SafetyVerdict::Pass(trimmed.to_string());
        }
        if trimmed.is_empty() || has_control_spam(trimmed) {
            return self.filtered("empty_or_control");
        }
        if SECRET_PREFIXES.iter().any(|p| trimmed.contains(p)) {
            return self.filtered("secret_leak");
        }
        if PATH_PREFIXES.iter().any(|p| trimmed.contains(p)) {
            return self.filtered("path_leak");
        }
        if self.has_blocked_term(trimmed) {
            return self.filtered("blocked_term");
        }
        SafetyVerdict::Pass(trimmed.to_string())
    }

    fn filtered(&self, reason: &'static str) -> SafetyVerdict {
        SafetyVerdict::Filtered {
            replacement: self.replacement.clone(),
            reason,
        }
    }

    fn has_blocked_term(&self, text: &str) -> bool {
        if self.blocked_terms.is_empty() {
            return false;
        }
        let lower = text.to_lowercase();
        self.blocked_terms
            .iter()
            .any(|term| !term.is_empty() && lower.contains(&term.to_lowercase()))
    }
}

fn has_control_spam(text: &str) -> bool {
    text.chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

/// Cuts text into pieces that can be spoken one by one, at the end of sentences and at commas once
/// a piece has six words. Text in `[...]` and `<...>` is never cut. Every dot ends a piece, also
/// the one in "3.5".
pub fn split_clauses(text: &str) -> Vec<String> {
    let mut clauses = Vec::new();
    let mut start = 0;
    let mut words = 0usize;
    let mut in_word = false;
    let mut square_depth = 0usize;
    let mut angle_depth = 0usize;
    let mut iter = text.char_indices().peekable();

    while let Some((idx, ch)) = iter.next() {
        let rest = &text[idx + ch.len_utf8()..];
        if update_tag_depth(ch, rest, &mut square_depth, &mut angle_depth) {
            in_word = false;
            continue;
        }
        if square_depth > 0 || angle_depth > 0 {
            continue;
        }
        update_word_count(ch, &mut words, &mut in_word);
        let next = iter.peek().map(|&(_, c)| c);
        if is_clause_split(ch, next, words) {
            push_clause(&mut clauses, &text[start..idx + ch.len_utf8()]);
            start = idx + ch.len_utf8();
            words = 0;
            in_word = false;
        }
    }

    push_clause(&mut clauses, &text[start..]);
    clauses
}

// Returns whether `ch` belongs to a tag itself.
fn update_tag_depth(ch: char, rest: &str, square: &mut usize, angle: &mut usize) -> bool {
    if *angle == 0 && ch == '[' {
        *square += 1;
        return true;
    }
    if *square > 0 && ch == ']' {
        *square -= 1;
        return true;
    }
    if *square == 0 && *angle == 0 && ch == '<' && is_angle_tag_open(rest) {
        *angle += 1;
        return true;
    }
    if *angle > 0 && ch == '>' {
        *angle -= 1;
        return true;
    }
    false
}

// `<` is only a tag when a name and `>` follow without a space, so "a < b" is not one.
fn is_angle_tag_open(rest: &str) -> bool {
    let mut chars = rest.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() && first != '/' {
        return false;
    }
    for c in chars {
        if c == '>' {
            return true;
        }
        if c.is_whitespace() || c == '<' {
            return false;
        }
    }
    false
}

fn update_word_count(ch: char, words: &mut usize, in_word: &mut bool) {
    if ch.is_whitespace() {
        *in_word = false;
        return;
    }
    if !*in_word && ch.is_alphanumeric() {
        *words += 1;
        *in_word = true;
    }
}

fn is_clause_split(ch: char, next: Option<char>, words: usize) -> bool {
    if words == 0 {
        return false;
    }
    if ch == ',' {
        return words >= 6;
    }
    if !matches!(ch, '.' | '!' | '?' | ';') {
        return false;
    }
    !matches!(next, Some('.' | '!' | '?' | ';'))
}

fn push_clause(clauses: &mut Vec<String>, slice: &str) {
    let trimmed = slice.trim();
    if !trimmed.is_empty() {
        clauses.push(trimmed.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_text_passes_trimmed() {
        let gate = SafetyGate::default();
        assert_eq!(
            gate.check("  Hello chat!  "),
            SafetyVerdict::Pass("Hello chat!".into())
        );
    }

    #[test]
    fn secret_prefix_is_filtered() {
        let gate = SafetyGate::default();
        assert_eq!(
            gate.check("Here is my key sk_live_12345"),
            SafetyVerdict::Filtered {
                replacement: "Filtered.".into(),
                reason: "secret_leak",
            }
        );
    }

    #[test]
    fn home_path_leak_is_blocked() {
        let gate = SafetyGate::default();
        assert_eq!(
            gate.check("Look in /home/alice/notes.txt"),
            SafetyVerdict::Filtered {
                replacement: "Filtered.".into(),
                reason: "path_leak",
            }
        );
    }

    #[test]
    fn custom_blocked_term_is_case_insensitive() {
        let gate = SafetyGate {
            blocked_terms: vec!["ForbiddenWord".into()],
            ..SafetyGate::default()
        };
        assert_eq!(
            gate.check("Wait, did someone say forbiddenword?"),
            SafetyVerdict::Filtered {
                replacement: "Filtered.".into(),
                reason: "blocked_term",
            }
        );
    }

    #[test]
    fn split_clauses_keeps_leading_tag_attached() {
        let clauses = split_clauses("[laughs] Wait, that actually worked! Let's go.");
        assert_eq!(
            clauses,
            vec![
                "[laughs] Wait, that actually worked!",
                "Let's go.",
            ]
        );
    }

    #[test]
    fn split_clauses_handles_unclosed_bracket_safely() {
        let clauses = split_clauses("First sentence. [unclosed tag with. punctuation");
        assert_eq!(
            clauses,
            vec![
                "First sentence.",
                "[unclosed tag with. punctuation",
            ]
        );
    }

    #[test]
    fn split_clauses_does_not_treat_math_lt_as_tag() {
        assert_eq!(split_clauses("a < b. next"), vec!["a < b.", "next"]);
        assert_eq!(split_clauses("a <b. next"), vec!["a <b.", "next"]);
        assert_eq!(split_clauses("<laugh> hi. next"), vec!["<laugh> hi.", "next"]);
    }

    #[test]
    fn safety_gate_from_config_respects_enabled_and_terms() {
        let disabled = SafetyGate::from_config(&SafetyConfig {
            enabled: false,
            blocked_terms: vec!["secret".into()],
            ..Default::default()
        });
        assert_eq!(disabled.check("sk_live_123"), SafetyVerdict::Pass("sk_live_123".into()));

        let custom = SafetyGate::from_config(&SafetyConfig {
            enabled: true,
            blocked_terms: vec!["spoiler".into()],
            replacement: "Nope.".into(),
        });
        assert_eq!(
            custom.check("Big spoiler ahead"),
            SafetyVerdict::Filtered {
                replacement: "Nope.".into(),
                reason: "blocked_term",
            }
        );
    }
}
