//! Runs invented conversations through the real prompt and the real mood code and prints how
//! her mood moves. The clock is made up, so a ten minute talk takes seconds. Not part of the
//! normal test run. It makes one call per line below (about 40), the scripts side by side:
//! `NOVA_EVAL_KEY_ENV=<name of the variable with the key> cargo test --lib mood_on -- --ignored --nocapture`
//! `NOVA_EVAL_URL` and `NOVA_EVAL_MODEL` change the server and the model, `NOVA_EVAL_ONLY` runs
//! the scripts whose name contains it. The settings are `[mood]` in config.toml.
use super::*;
use crate::llm::{LlmConfig, OpenAiCompat};

/// What is said, and how many seconds after the line before it.
type Talk = (&'static str, &'static [(f64, &'static str)]);

const TALKS: [Talk; 6] = [
    ("small talk", &[
        (0.0, "hey nova"),
        (15.0, "not much, just got home from work"),
        (15.0, "yeah it was fine, bit long"),
        (15.0, "thinking about making pasta later"),
        (15.0, "probably just tomato, keep it simple"),
        (15.0, "it's raining here again"),
        (15.0, "might play something after"),
        (15.0, "yeah maybe something chill"),
    ]),
    ("wins and praise", &[
        (0.0, "ok I'm on my last life here"),
        (15.0, "LETS GOOO I beat him, first try with that build you told me to use"),
        (15.0, "honestly that was all you, you're the best teammate I've had"),
        (15.0, "everyone in chat is saying you carried that"),
        (15.0, "I mean it, I really like hanging out with you"),
        (15.0, "ok let me sort my inventory for a sec"),
        (20.0, "do I keep the bow or the axe"),
    ]),
    ("insults", &[
        (0.0, "so are you gonna say anything useful today"),
        (15.0, "honestly you're kind of useless and your jokes suck"),
        (15.0, "no I mean it, you're annoying, I liked the old bot better"),
        (15.0, "whatever. nobody even listens to you"),
        (20.0, "anyway what's on tonight"),
        (15.0, "ok sorry, that was mean, I had a bad day and I took it out on you"),
        (15.0, "you're actually pretty great"),
    ]),
    ("ignored", &[
        (0.0, "hm"),
        (40.0, "k"),
        (40.0, "sorry wasn't listening"),
        (40.0, "yeah"),
        (40.0, "what? I was on my phone"),
        (40.0, "ok I'm back, what do you want to do"),
    ]),
    ("sad news", &[
        (0.0, "hey you around"),
        (15.0, "my grandpa died this morning"),
        (20.0, "yeah. he basically raised me"),
        (20.0, "I don't really know what to do with myself"),
        (30.0, "thanks. that helps a bit honestly"),
        (60.0, "ok distract me, what have you been up to"),
    ]),
    ("teasing", &[
        (0.0, "bet you can't last one round against me"),
        (15.0, "please, you'd rage quit in ten seconds"),
        (15.0, "admit it, you're scared of me"),
        (15.0, "ok that was actually hilarious"),
        (15.0, "you're kind of cute when you're losing"),
    ]),
];

fn mood_settings() -> MoodConfig {
    let all: toml::Value = toml::from_str(&std::fs::read_to_string("config.toml").unwrap()).unwrap();
    all["mood"].clone().try_into().unwrap()
}

async fn talk(llm: &OpenAiCompat, persona: &str, cfg: &MoodConfig, (name, lines): Talk) -> String {
    let mut now = wall();
    let mut mood = Mood::baseline(cfg, now);
    let who = SpeakerTag::owner_mic("Sam", None);
    let mut said: Vec<TurnRow> = vec![];
    let mut history: Vec<(bool, String)> = vec![];
    let mut out = format!("\n== {name}\n   dv    de  |  happy energy label        | delivery\n");
    for (gap, line) in lines {
        now += gap;
        mood = mood.decayed(cfg, now);
        let hint = mood.delivery_hint();
        let ctx = PromptContext { opinions: vec![], story: Default::default(), diary: vec![], goals: vec![], delivery_hint: hint };
        let scene = SituationSnapshot::default().prompt_block(&who, "Sam");
        let context = speaker_turn_context(&mood, &Board::default(), &[], &[], &[], &ctx, None, &scene);
        let mut msgs = vec![Msg::system(speaker_static_system(persona))];
        history.iter().for_each(|(ai, text)| push_history_msg(&mut msgs, *ai, text.clone()));
        msgs.push(Msg::system(context));
        push_history_msg(&mut msgs, false, format!("{line}{MOOD_LINE_REMINDER}"));
        let raw = match llm.chat(msgs, false).await {
            Ok(r) => r.text,
            Err(e) => { out.push_str(&format!("   call failed: {e:#}\n")); continue; }
        };
        let (script, _) = script::parse(&raw).unwrap_or_else(|| script::fallback(&raw));
        let noted = if script.mood.is_some() { "" } else { " NO MOOD LINE" };
        let change = script.mood.clone().unwrap_or_default();
        mood = mood.apply(&change, cfg, now);
        let face = script.lines.first().map_or("", |l| l.emotion.as_str());
        let reply = plain_text(&script);
        out.push_str(&format!(
            "  {:+.2} {:+.2} |  {:+.2}  {:.2}  {:<12} | answered as: {hint}{noted}\n      Sam: {line}\n      Nova ({face}): {reply}\n",
            change.valence_delta, change.energy_delta, mood.valence, mood.energy, mood.label,
        ));
        history.push((false, line.to_string()));
        history.push((true, with_mood_line(&reply, Some(&script))));
        for (speaker, text) in [("user", line.to_string()), ("ai", reply)] {
            said.push(TurnRow { id: 0, session: String::new(), wall: now, speaker: speaker.into(), text, interrupted: false, speaker_name: String::new(), channel: String::new(), visibility: "neutral".into() });
        }
    }
    out.push_str("  then quiet:");
    for min in [1.0, 3.0, 5.0, 10.0] {
        let m = mood.decayed(cfg, now + min * 60.0);
        out.push_str(&format!("  {min} min {:+.2} {:.2} {} ({});", m.valence, m.energy, m.label, m.delivery_hint()));
    }
    out + "\n"
}

#[tokio::test]
#[ignore = "calls the real model"]
async fn mood_on_the_real_model() {
    let var = |k: &str, or: &str| std::env::var(k).unwrap_or_else(|_| or.into());
    let mut llm = LlmConfig {
        base_url: var("NOVA_EVAL_URL", "http://127.0.0.1:8080/v1"),
        model: var("NOVA_EVAL_MODEL", "current"),
        api_key_env: var("NOVA_EVAL_KEY_ENV", ""),
        temperature: 0.88,
        max_tokens: 512,
        timeout_s: 60,
        ..Default::default()
    };
    if !llm.api_key_env.is_empty() {
        llm.extra_body.insert("routing".into(), json!({ "compliance": ["zdr"] }));
    }
    let llm = OpenAiCompat::from_env(&llm).unwrap();
    let (persona, cfg, only) = (load_persona(std::path::Path::new("persona/actor.md")), mood_settings(), var("NOVA_EVAL_ONLY", ""));
    let runs = TALKS.into_iter().filter(|t| t.0.contains(&only)).map(|t| talk(&llm, &persona, &cfg, t));
    println!("{cfg:?}");
    for trace in futures::future::join_all(runs).await {
        println!("{trace}");
    }
}

#[tokio::test]
async fn her_past_replies_come_back_with_their_mood_line() {
    let dir = tempfile::tempdir().unwrap();
    let mem = Memory::open(dir.path().join("m.db").to_str().unwrap()).await.unwrap();
    let raw = "MOOD: annoyed | -0.1 | 0.05 | salty\nRude.";
    let script = script::parse(raw).unwrap().0;
    let id = mem.add_turn_ext("s1", "ai", "Rude.", Some(&serde_json::to_string(&script).unwrap()), None, false).await.unwrap();
    let stored: Script = serde_json::from_str(&mem.recent_scripts("s1", 12).await.unwrap()[&id]).unwrap();
    assert_eq!(with_mood_line("Rude.", Some(&stored)), raw);
    assert_eq!(with_mood_line("Hey.", None), "MOOD: calm | 0 | 0 | calm\nHey.");
}

/// The same moments every time, with the numbers the prompt gives for them. No model.
#[test]
fn her_mood_builds_lingers_and_settles() {
    let cfg = mood_settings();
    let trace = |name: &str, steps: &[(f64, f32, f32, &str)]| {
        let mut m = Mood::baseline(&cfg, 0.0);
        println!("== {name}");
        steps.iter().map(|&(gap, valence_delta, energy_delta, label)| {
            let now = m.updated + gap;
            m = m.apply(&MoodChange { valence_delta, energy_delta, label: label.into(), ..Default::default() }, &cfg, now);
            println!("  {now:>5} s {:+.2} {:.2} {:<8} {}", m.valence, m.energy, m.label, m.delivery_hint());
            m.clone()
        }).collect::<Vec<_>>()
    };
    let insults = trace("three insults, then nothing special", &[
        (15.0, -0.15, 0.1, "stung"), (15.0, -0.15, 0.1, "salty"), (15.0, -0.15, 0.1, "salty"),
        (60.0, 0.0, 0.0, ""), (120.0, 0.0, 0.0, ""), (300.0, 0.0, 0.0, ""), (600.0, 0.0, 0.0, ""),
    ]);
    let hints: Vec<_> = insults.iter().map(Mood::delivery_hint).collect();
    assert!(insults[2].valence < insults[1].valence && insults[1].valence < insults[0].valence, "it builds");
    assert_ne!(hints[4], hints[6], "still shows after three minutes, gone after a quarter of an hour");
    assert_eq!((insults[4].label.as_str(), insults[6].label.as_str()), ("salty", cfg.baseline_label.as_str()));

    let made_up = trace("two insults, an apology, a compliment", &[
        (15.0, -0.15, 0.1, "stung"), (15.0, -0.15, 0.1, "salty"), (15.0, 0.1, 0.0, "wary"), (15.0, 0.05, 0.05, "softer"), (15.0, 0.05, 0.05, "warm"),
    ]);
    assert!(made_up[4].valence > -0.03, "kindness brings her back");

    let win = trace("a win, then small talk", &[
        (15.0, 0.15, 0.2, "hyped"), (15.0, 0.0, 0.0, ""), (15.0, 0.0, 0.0, ""), (60.0, 0.0, 0.0, ""), (120.0, 0.0, 0.0, ""), (600.0, 0.0, 0.0, ""),
    ]);
    assert!(win[0].energy >= 0.7 && win[4].energy < 0.6);

    let hurt = trace("someone is hurting", &[(15.0, -0.15, -0.15, "soft"), (20.0, -0.15, -0.15, "soft"), (60.0, 0.0, 0.0, "")]);
    assert!(hurt.iter().all(|m| m.valence < -0.03), "no bored or flirty delivery for them");

    let ignored = trace("ignored", &[(40.0, -0.03, -0.1, "bored"), (40.0, -0.03, -0.1, "bored"), (40.0, -0.03, -0.1, "bored"), (40.0, -0.03, -0.1, "bored")]);

    assert!(ignored[..3].iter().all(|m| m.delivery_hint().contains("bored")));

    // What the real model gave for these scripts.
    trace("recorded: wins and praise", &[
        (0.0, 0.05, 0.1, "flirty"), (15.0, 0.15, 0.2, "hyped"), (15.0, 0.1, 0.05, "flustered"), (15.0, 0.0, 0.0, ""), (15.0, 0.0, 0.0, ""),
        (15.0, 0.05, 0.0, "content"), (20.0, 0.02, 0.05, "smug"), (60.0, 0.0, 0.0, ""), (120.0, 0.0, 0.0, ""), (120.0, 0.0, 0.0, ""), (300.0, 0.0, 0.0, ""),
    ]);
    trace("recorded: insults", &[
        (0.0, 0.0, 0.0, "teasing"), (15.0, 0.0, 0.0, ""), (15.0, -0.05, 0.05, "smug"), (15.0, -0.1, 0.05, "bratty"), (20.0, 0.0, 0.0, ""), (15.0, 0.1, 0.0, "warm"), (15.0, 0.0, 0.0, ""),
    ]);
    trace("recorded: sad news", &[
        (0.0, 0.0, 0.05, "playful"), (15.0, -0.15, -0.15, "soft"), (20.0, -0.1, -0.1, "warm"), (20.0, -0.1, -0.1, "gentle"), (30.0, 0.05, 0.0, "warm"), (60.0, 0.05, 0.1, "soft"),
        (60.0, 0.0, 0.0, ""), (120.0, 0.0, 0.0, ""), (120.0, 0.0, 0.0, ""), (300.0, 0.0, 0.0, ""),
    ]);
    let talk = [
        (15.0, 0.05, 0.05, "flirty"), (15.0, 0.03, 0.0, "cozy"), (15.0, 0.02, -0.05, "soft"), (15.0, 0.05, 0.05, "playful"),
        (15.0, 0.02, 0.0, "smug"), (15.0, 0.03, -0.05, "cozy"), (15.0, 0.05, 0.05, "cozy"), (15.0, 0.05, 0.0, "warm"),
    ];
    let small = trace("recorded: small talk", &talk);
    let hour = trace("an hour of it", &talk.repeat(30));
    assert!(hour.iter().all(|m| m.valence < 0.35 && m.energy < 0.68), "pleasant talk warms her a little and no more");
    assert!(small.iter().all(|m| m.delivery_hint() == Mood::baseline(&cfg, 0.0).delivery_hint()));

    // The worst case: an hour in which every single line pushes the same way.
    for (dv, de) in [(0.2, 0.2), (-0.2, 0.2), (-0.2, -0.2)] {
        let mut m = Mood::baseline(&cfg, 0.0);
        for turn in 1..240 { m = m.apply(&MoodChange { valence_delta: dv, energy_delta: de, ..Default::default() }, &cfg, turn as f64 * 15.0); }
        println!("an hour of {dv:+} {de:+}: {:+.2} {:.2}", m.valence, m.energy);
        assert!(m.valence.abs() < 0.8 && (0.1..0.85).contains(&m.energy));
    }
}
