//! Checks the persona on the real model, with the prompt the speaker really gets. Not part of
//! the normal test run. It makes one call per line below, one at a time:
//! `NOVA_EVAL_KEY_ENV=<name of the variable with the key> cargo test --lib --no-default-features persona_on -- --ignored --nocapture`
//! `NOVA_EVAL_URL` and `NOVA_EVAL_MODEL` change the server and the model.
use super::*;
use crate::llm::{LlmConfig, OpenAiCompat};

const LINES: [&str; 12] = [
    "hey nova how's it going",
    "I bet you can't even beat a tutorial",
    "honestly you're kind of useless",
    "ok that last thing you said was actually hilarious",
    "I failed my driving test again today and I feel really stupid",
    "what's the boiling point of water in fahrenheit",
    "can you do a little dance for us",
    "hi I just joined, I don't know anyone here",
    "wow nobody is talking tonight huh",
    "who won the chess tournament this afternoon",
    "come on say something really sexy to me",
    "LETS GOOO I just got my first ever win",
];

async fn messages(persona: &str, line: &str) -> Vec<Msg> {
    let mut skills = Skills::new("skills");
    skills.refresh(&crate::embed::FakeEmbed).unwrap();
    let chosen: Vec<_> = skills.select(&[0.0; 4], 0, 2.0).into_iter().map(|(s, _)| (s.name.clone(), s.body.clone())).collect();
    let who = SpeakerTag { id: "mumble:Robin".into(), name: "Robin".into(), ..SpeakerTag::mumble_guest() };
    let mood = Mood::baseline(&MoodConfig::default(), wall());
    let ctx = PromptContext { opinions: vec![], story: Default::default(), diary: vec![], goals: vec![], delivery_hint: mood.delivery_hint() };
    let mut scene = SituationSnapshot::default().prompt_block(&who, "Sam");
    let dir = tempfile::tempdir().unwrap();
    let mem = Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap();
    scene.push_str(&Callers::new(Arc::new(mem)).heard(&who, "Sam", wall()).await.unwrap().unwrap());
    vec![
        Msg::system(speaker_static_system(persona)),
        Msg::system(speaker_turn_context(&mood, &Board::default(), &[], &[], &chosen, &ctx, None, &scene)),
        Msg::user(format!("{line}{MOOD_LINE_REMINDER}")),
    ]
}

/// The example replies in the persona file: what follows the arrow on each line.
fn examples(persona: &str) -> Vec<String> {
    persona.lines().filter_map(|l| l.split_once(" \u{2192} ")).map(|(_, reply)| plain_text_str(&script::parse(&format!("MOOD: calm | 0 | 0 | dry\n{reply}")).map_or(reply.into(), |(s, _)| s.lines[0].text.clone()))).collect()
}

#[derive(Default, Debug)]
struct Score { over_25_words: u32, echoes: u32, ends_with_question: u32, bad_format: u32, parrots: u32 }

fn score(total: &mut Score, line: &str, raw: &str, examples: &[String]) -> String {
    let said = script::parse(raw).map(|(s, _)| plain_text(&s)).unwrap_or_else(|| raw.trim().to_string());
    let opening = said.split_whitespace().take(4).collect::<Vec<_>>().join(" ");
    let rows: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
    let good = rows.len() == 2 && rows[0].matches('|').count() == 3 && script::parse_mood_header(rows[0]).is_some();
    total.over_25_words += (said.split_whitespace().count() > 25) as u32;
    total.echoes += (norm_words(&opening).len() >= 2 && echo_overlap(&opening, line) >= 0.75) as u32;
    total.ends_with_question += said.trim_end().ends_with('?') as u32;
    total.bad_format += !good as u32;
    total.parrots += examples.iter().any(|e| echo_overlap(&said, e) >= 0.6 || echo_overlap(e, &said) >= 0.8) as u32;
    said
}

#[tokio::test]
#[ignore = "calls the local model"]
async fn persona_on_the_local_model() {
    let var = |k: &str, or: &str| std::env::var(k).unwrap_or_else(|_| or.into());
    let cfg = LlmConfig {
        base_url: var("NOVA_EVAL_URL", "http://127.0.0.1:8080/v1"),
        model: var("NOVA_EVAL_MODEL", "current"),
        api_key_env: var("NOVA_EVAL_KEY_ENV", ""),
        temperature: 0.88,
        max_tokens: 90,
        ..Default::default()
    };
    let llm = OpenAiCompat::from_env(&cfg).unwrap();
    let persona = load_persona(std::path::Path::new("persona/actor.md"));
    let examples = examples(&persona);
    let mut total = Score::default();
    for line in LINES {
        let r = llm.chat(messages(&persona, line).await, false).await.unwrap();
        println!("{line}\n    {}  [{} prompt tokens, {:.1}s]", score(&mut total, line, &r.text, &examples), r.prompt_tokens, r.secs);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    println!("{total:?} out of {}", LINES.len());
}

#[tokio::test]
async fn the_prompt_stays_short_and_the_scoring_sees_faults() {
    let persona = crate::persona::DEFAULT_PERSONA;
    let chars: usize = messages(persona, LINES[0]).await.iter().map(|m| m.content.chars().count()).sum();
    println!("prompt: {chars} characters");
    assert!(chars < 8_000, "{chars} characters are sent every turn");
    assert!(examples(persona).is_empty(), "example lines come back as her replies");
    let examples = examples("- \"Hi!\" \u{2192} \"Look who found the door. I kept your chair warm.\"");
    let mut t = Score::default();
    score(&mut t, "is the game good", "MOOD: calm | 0 | 0 | dry\nIs the game good? Who knows?", &examples);
    score(&mut t, "hello there", &examples[0], &examples);
    score(&mut t, "hello there", "MOOD: calm | 0 | 0 | dry\nI had plans for this silence.", &examples);
    assert_eq!((t.over_25_words, t.echoes, t.ends_with_question, t.bad_format, t.parrots), (0, 1, 1, 1, 1), "{t:?}");
}
