//! Typed, bounded requests from the window. Run these in the listener runtime
//! so cancellation can also dispatch the avatar's stop commands.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::mpsc;
use vtuber::{
    brain::Brain,
    events::{Bus, Event, TYPED_TEXT},
};

pub enum Command {
    Say(String),
    ToggleMute,
    Interrupt,
    SetVoice(String),
    SetSituation(String),
    EnrollOwnerVoice,
}

pub async fn serve(
    mut rx: mpsc::Receiver<Command>,
    bus: Bus,
    muted: Arc<AtomicBool>,
    brain: Option<Arc<Brain>>,
) {
    while let Some(cmd) = rx.recv().await {
        match cmd {
            Command::ToggleMute => {
                muted.fetch_xor(true, Ordering::Relaxed);
            }
            Command::Say(text) => {
                let text: String = text.trim().chars().take(2000).collect();
                if !text.is_empty() {
                    bus.publish(Event::new(TYPED_TEXT, serde_json::json!({"text":text})));
                }
            }
            Command::Interrupt => {
                if let Some(brain) = &brain {
                    brain.cancel_active_turn("ui_interrupt");
                }
            }
            Command::SetVoice(voice) => {
                if let Err(e) = vtuber::voice::set_voice_id_in_file(std::path::Path::new("config.toml"), &voice) {
                    eprintln!("voice switch failed: {e}");
                }
            }
            Command::SetSituation(mode) => {
                if let Some(brain) = &brain {
                    brain.set_situation_mode(&mode);
                }
            }
            Command::EnrollOwnerVoice => {
                if let Some(brain) = &brain {
                    if let Err(e) = brain.enroll_last_speaker("Host", "owner").await {
                        eprintln!("voice enroll failed: {e}");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bounded_commands_survive_brain_off_and_close() {
        let bus = Bus::new();
        let mut events = bus.subscribe();
        let muted = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel(4);
        tx.try_send(Command::ToggleMute).unwrap();
        tx.try_send(Command::Interrupt).unwrap();
        tx.try_send(Command::Say("  ".into())).unwrap();
        tx.try_send(Command::Say("é".repeat(2001))).unwrap();
        assert!(tx.try_send(Command::ToggleMute).is_err());
        drop(tx);
        serve(rx, bus, muted.clone(), None).await;
        assert!(muted.load(Ordering::Relaxed));
        let e = events.try_recv().unwrap();
        assert_eq!(e.kind, TYPED_TEXT);
        assert_eq!(e.text().chars().count(), 2000);
        assert!(events.try_recv().is_err());
    }
}
