//! Offline stage smoke test without Whisper, microphone, API keys, or an OSC receiver.
use serde_json::json;
use std::time::Duration;
use vtuber::events::{Bus, Event, SPEECH_END, SPEECH_START, SPEECH_VISEME};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let bus = Bus::new();
    let url = vtuber::ui::serve(
        bus.clone(), Default::default(), Default::default(), Default::default(), 0,
    ).await?;
    println!("{url}avatar");
    loop {
        bus.publish(Event::new(SPEECH_START, json!({})));
        for vowel in ["aa", "ih", "ou", "ee", "oh"] {
            for i in 0..20 {
                let weight = if i < 10 { 0.8 } else { 0.0 };
                bus.publish(Event::new(SPEECH_VISEME, json!({
                    "viseme": vowel, "weight": weight, "rms": weight / 4.0,
                })));
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        bus.publish(Event::new(SPEECH_END, json!({})));
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}
