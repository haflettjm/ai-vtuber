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
    SetMute(vtuber::mute::MuteRoute, bool),
    Interrupt,
    SetVoice(String),
    SetSituation(String),
    EnrollOwnerVoice,
    MumbleConnect(vtuber::mumble::MumbleSettings, String),
    MumbleDisconnect,
    DiscordConnect(vtuber::discord::DiscordSettings, String),
    DiscordDisconnect,
}

pub async fn serve(
    mut rx: mpsc::Receiver<Command>,
    bus: Bus,
    muted: Arc<AtomicBool>,
    brain: Option<Arc<Brain>>,
    mumble: Option<Arc<vtuber::mumble_control::MumbleController>>,
) {
    while let Some(cmd) = rx.recv().await {
        match cmd {
            Command::ToggleMute => {
                let next = !muted.load(Ordering::Relaxed);
                if let Some(mumble) = &mumble {
                    if let Err(e) = mumble.set_mute(vtuber::mute::MuteRoute::LocalInput, next).await { eprintln!("mute change failed: {e}"); }
                } else { muted.store(next, Ordering::Relaxed); }
            }
            Command::SetMute(route, value) => {
                if let Some(mumble) = &mumble {
                    match mumble.set_mute(route, value).await {
                        Ok(()) if value && mumble.output_is_active(route) => {
                            if let Some(brain) = &brain { brain.cancel_active_turn("output_muted"); }
                        }
                        Err(e) => eprintln!("mute change failed: {e}"),
                        _ => {}
                    }
                }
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
            Command::MumbleConnect(settings, password) => {
                if let Some(mumble) = &mumble {
                    let _ = mumble.connect(settings, (!password.is_empty()).then_some(password)).await;
                }
            }
            Command::MumbleDisconnect => {
                if let Some(mumble) = &mumble { mumble.disconnect().await; }
            }
            Command::DiscordConnect(settings, token) => {
                if let Some(mumble) = &mumble { let _ = mumble.discord_connect(settings, token).await; }
            }
            Command::DiscordDisconnect => {
                if let Some(mumble) = &mumble { mumble.discord_disconnect().await; }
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
        serve(rx, bus, muted.clone(), None, None).await;
        assert!(muted.load(Ordering::Relaxed));
        let e = events.try_recv().unwrap();
        assert_eq!(e.kind, TYPED_TEXT);
        assert_eq!(e.text().chars().count(), 2000);
        assert!(events.try_recv().is_err());
    }
}
