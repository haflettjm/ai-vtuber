//! Controls Mumble by restarting the listening runtime with a fixed audio route.
use crate::mumble::{MumbleConnection, MumbleSettings};
use crate::discord::{DiscordConnection, DiscordSettings};
use anyhow::{Result, bail};
use serde::Serialize;
use std::sync::{Arc, Mutex, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::watch;

#[derive(Clone, Serialize)]
pub struct MumbleStatus {
    pub settings: MumbleSettings,
    pub state: String,
    pub message: String,
    pub pid: u32,
}

#[derive(Clone, Serialize)]
pub struct DiscordStatus {
    pub settings: DiscordSettings,
    pub state: String,
    pub message: String,
    pub pid: u32,
}

/// Credentials are only held in memory until the replacement process is started.
pub enum RestartTarget { Mumble(Option<String>), Discord(String), Local }

pub enum VoiceConnection {
    Mumble(MumbleConnection),
    Discord(DiscordConnection),
}

impl VoiceConnection {
    pub fn is_running(&mut self) -> bool {
        match self {
            Self::Mumble(connection) => connection.is_running(),
            Self::Discord(connection) => connection.is_running(),
        }
    }

    pub async fn stop(self) {
        match self {
            Self::Mumble(connection) => connection.stop().await,
            Self::Discord(connection) => connection.stop().await,
        }
    }

    fn service(&self) -> Service {
        match self { Self::Mumble(_) => Service::Mumble, Self::Discord(_) => Service::Discord }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Service { Mumble, Discord }

fn output_for(active: Option<Service>, route: crate::mute::MuteRoute) -> bool {
    matches!((active, route),
        (Some(Service::Mumble), crate::mute::MuteRoute::MumbleOutput)
        | (Some(Service::Discord), crate::mute::MuteRoute::DiscordOutput))
}

fn ensure_disconnected(active: Option<Service>, requested: Service) -> Result<()> {
    match active {
        None => Ok(()),
        Some(Service::Mumble) if requested == Service::Mumble => bail!("Disconnect the current Mumble connection first"),
        Some(Service::Discord) if requested == Service::Discord => bail!("Disconnect the current Discord connection first"),
        Some(Service::Mumble) => bail!("Disconnect Mumble before connecting Discord"),
        Some(Service::Discord) => bail!("Disconnect Discord before connecting Mumble"),
    }
}

/// The password exists only in memory and in the replacement process's environment.
pub struct RestartCoordinator {
    pub quit: watch::Sender<bool>,
    target: Mutex<Option<RestartTarget>>,
}
impl RestartCoordinator {
    pub fn new() -> (Arc<Self>, watch::Receiver<bool>) {
        let (quit, rx) = watch::channel(false);
        (Arc::new(Self { quit, target: Mutex::new(None) }), rx)
    }
    pub fn request(&self, target: RestartTarget) -> Result<()> {
        let mut pending = self.target.lock().unwrap();
        if pending.is_some() || *self.quit.borrow() { bail!("Nova is already restarting"); }
        *pending = Some(target);
        self.quit.send_replace(true);
        Ok(())
    }
    pub fn take_target(&self) -> Option<RestartTarget> { self.target.lock().unwrap().take() }
    fn is_pending(&self) -> bool { self.target.lock().unwrap().is_some() || *self.quit.borrow() }
    fn close_without_restart(&self) {
        *self.target.lock().unwrap() = None;
        self.quit.send_replace(true);
    }
}

pub struct MumbleController {
    connection: tokio::sync::Mutex<Option<VoiceConnection>>,
    active: Option<Service>,
    status: Mutex<MumbleStatus>,
    discord_status: Mutex<DiscordStatus>,
    restart: Arc<RestartCoordinator>,
    can_connect: bool,
    mutes: Mutex<Option<crate::mute::MuteStore>>,
    local_muted: Mutex<Option<Arc<AtomicBool>>>,
    actions: tokio::sync::Mutex<()>,
}

impl MumbleController {
    pub fn new(connection: Option<VoiceConnection>, restart: Arc<RestartCoordinator>,
               can_connect: bool, startup_error: Option<String>, startup_discord: bool) -> Arc<Self> {
        let (settings, load_error) = match MumbleSettings::load() {
            Ok(settings) => (settings, String::new()),
            Err(e) => (MumbleSettings::default(), format!("Could not load Mumble settings: {e:#}")),
        };
        let (discord_settings, discord_load_error) = match DiscordSettings::load() {
            Ok(settings) => (settings, String::new()),
            Err(e) => (DiscordSettings::default(), format!("Could not load Discord settings: {e:#}")),
        };
        let active = connection.as_ref().map(VoiceConnection::service);
        let mumble_connected = active == Some(Service::Mumble);
        let discord_connected = active == Some(Service::Discord);
        let message = if !startup_discord { startup_error.clone() } else { None }
            .unwrap_or_else(|| if mumble_connected { "Connected to Mumble".into() } else { load_error });
        let discord_message = if startup_discord { startup_error } else { None }
            .unwrap_or_else(|| if discord_connected { "Connected to Discord".into() } else { discord_load_error });
        let this = Arc::new(Self { connection: tokio::sync::Mutex::new(connection),
            active,
            status: Mutex::new(MumbleStatus { settings, state: if mumble_connected { "connected" } else { "disconnected" }.into(), message, pid: std::process::id() }),
            discord_status: Mutex::new(DiscordStatus { settings: discord_settings, state: if discord_connected { "connected" } else { "disconnected" }.into(), message: discord_message, pid: std::process::id() }),
            restart, can_connect, mutes: Mutex::new(None), local_muted: Mutex::new(None),
            actions: tokio::sync::Mutex::new(()) });
        let weak: Weak<Self> = Arc::downgrade(&this);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let Some(this) = weak.upgrade() else { break };
                let _action = this.actions.lock().await;
                let mut connection = this.connection.lock().await;
                if connection.as_mut().is_some_and(|c| !c.is_running()) {
                    if this.unsaved_mutes() {
                        this.restart.close_without_restart();
                        this.set_service_state(this.active.unwrap(), "restarting", "Mute could not be saved; closing Nova");
                    } else if this.restart.request(RestartTarget::Local).is_ok() {
                        this.set_service_state(this.active.unwrap(), "restarting", "Connection ended; restarting local audio");
                    }
                    break;
                }
            }
        });
        this
    }
    pub fn status(&self) -> MumbleStatus { self.status.lock().unwrap().clone() }
    pub fn discord_status(&self) -> DiscordStatus { self.discord_status.lock().unwrap().clone() }
    pub fn output_is_active(&self, route: crate::mute::MuteRoute) -> bool {
        output_for(self.active, route)
    }
    pub fn attach_mutes(&self, store: crate::mute::MuteStore, local_muted: Arc<AtomicBool>) {
        *self.mutes.lock().unwrap() = Some(store);
        *self.local_muted.lock().unwrap() = Some(local_muted);
    }
    pub fn mute_snapshot(&self) -> Option<crate::mute::MuteSettings> {
        self.mutes.lock().unwrap().as_ref().map(|s| s.snapshot())
    }
    fn unsaved_mutes(&self) -> bool {
        self.mutes.lock().unwrap().as_ref().is_some_and(|s| s.has_unsaved_mutes())
    }
    pub async fn set_mute(&self, route: crate::mute::MuteRoute, muted: bool) -> Result<()> {
        let _action = self.actions.lock().await;
        let store = self.mutes.lock().unwrap().clone().ok_or_else(|| anyhow::anyhow!("Mute controls unavailable"))?;
        let result = store.set(route, muted);
        if route == crate::mute::MuteRoute::LocalInput {
            if let Some(flag) = self.local_muted.lock().unwrap().as_ref() { flag.store(store.get(route), Ordering::Relaxed); }
        }
        if self.unsaved_mutes() && self.restart.is_pending() {
            self.restart.close_without_restart();
        }
        if result.is_err() && muted && self.output_is_active(route) {
            // The helper cannot observe an unwritable settings file. Stop the
            // active connection instead of allowing audio to keep transmitting.
            if let Some(connection) = self.connection.lock().await.take() { connection.stop().await; }
            if self.unsaved_mutes() { self.restart.close_without_restart(); }
            else { let _ = self.restart.request(RestartTarget::Local); }
            if let Some(service) = self.active {
                self.set_service_state(service, "restarting", "Mute could not be saved; disconnecting for safety");
            }
        }
        result.map_err(Into::into)
    }
    fn set_state(&self, state: &str, message: &str) {
        let mut status = self.status.lock().unwrap();
        status.state = state.into(); status.message = message.into();
    }
    fn set_service_state(&self, service: Service, state: &str, message: &str) {
        match service {
            Service::Mumble => self.set_state(state, message),
            Service::Discord => {
                let mut status = self.discord_status.lock().unwrap();
                status.state = state.into(); status.message = message.into();
            }
        }
    }
    pub async fn connect(&self, settings: MumbleSettings, password: Option<String>) -> Result<()> {
        let _action = self.actions.lock().await;
        let result = self.request_connect(settings, password).await;
        if let Err(e) = &result {
            self.status.lock().unwrap().message = format!("Connection failed: {e:#}");
        }
        result
    }
    async fn request_connect(&self, settings: MumbleSettings, password: Option<String>) -> Result<()> {
        if self.unsaved_mutes() { bail!("A mute could not be saved; fix storage before switching audio"); }
        if !self.can_connect { bail!("Mumble cannot be connected while listening to a file"); }
        if settings.host.trim().is_empty() || settings.username.trim().is_empty() || settings.port == 0 {
            bail!("Mumble server, port and username are required");
        }
        if settings.insecure && !settings.ca_file.trim().is_empty() {
            bail!("choose either a server CA certificate or disabled certificate verification");
        }
        let guard = self.connection.lock().await;
        ensure_disconnected(guard.as_ref().map(VoiceConnection::service), Service::Mumble)?;
        if self.restart.is_pending() { bail!("Nova is already restarting"); }
        settings.save()?;
        self.status.lock().unwrap().settings = settings;
        self.restart.request(RestartTarget::Mumble(password))?;
        self.set_state("restarting", "Restarting Nova to connect to Mumble…");
        Ok(())
    }
    pub async fn disconnect(&self) {
        let _action = self.actions.lock().await;
        let guard = self.connection.lock().await;
        if !matches!(guard.as_ref(), Some(VoiceConnection::Mumble(_))) { return; }
        if self.unsaved_mutes() {
            self.restart.close_without_restart();
            self.set_state("restarting", "Mute could not be saved; closing Nova");
        } else if self.restart.request(RestartTarget::Local).is_ok() {
            self.set_state("restarting", "Restarting Nova with local audio…");
        }
    }
    pub async fn connection_lost(&self) {
        let _action = self.actions.lock().await;
        if self.unsaved_mutes() {
            self.restart.close_without_restart();
        } else if self.restart.request(RestartTarget::Local).is_ok() {
            if let Some(service) = self.active {
                self.set_service_state(service, "restarting", "Call audio ended; restarting local audio…");
            }
        }
    }
    pub async fn discord_connect(&self, settings: DiscordSettings, token: String) -> Result<()> {
        let _action = self.actions.lock().await;
        let result = self.request_discord_connect(settings, token).await;
        if let Err(e) = &result {
            self.discord_status.lock().unwrap().message = format!("Connection failed: {e:#}");
        }
        result
    }
    async fn request_discord_connect(&self, settings: DiscordSettings, token: String) -> Result<()> {
        if self.unsaved_mutes() { bail!("A mute could not be saved; fix storage before switching audio"); }
        if !self.can_connect { bail!("Discord cannot be connected while listening to a file"); }
        settings.validate()?;
        if token.trim().is_empty() { bail!("Discord bot token is required"); }
        let guard = self.connection.lock().await;
        ensure_disconnected(guard.as_ref().map(VoiceConnection::service), Service::Discord)?;
        if self.restart.is_pending() { bail!("Nova is already restarting"); }
        settings.save()?;
        self.discord_status.lock().unwrap().settings = settings;
        self.restart.request(RestartTarget::Discord(token))?;
        self.set_service_state(Service::Discord, "restarting", "Restarting Nova to connect to Discord…");
        Ok(())
    }
    pub async fn discord_disconnect(&self) {
        let _action = self.actions.lock().await;
        let guard = self.connection.lock().await;
        if !matches!(guard.as_ref(), Some(VoiceConnection::Discord(_))) { return; }
        if self.unsaved_mutes() {
            self.restart.close_without_restart();
            self.set_service_state(Service::Discord, "restarting", "Mute could not be saved; closing Nova");
        } else if self.restart.request(RestartTarget::Local).is_ok() {
            self.set_service_state(Service::Discord, "restarting", "Restarting Nova with local audio…");
        }
    }
    /// Called during runtime shutdown; leaves the old sink selected until all tasks stop.
    pub async fn shutdown(&self) {
        if let Some(connection) = self.connection.lock().await.take() { connection.stop().await; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inactive_service_output_mute_does_not_interrupt_active_output() {
        use crate::mute::MuteRoute;
        assert!(output_for(Some(Service::Mumble), MuteRoute::MumbleOutput));
        assert!(!output_for(Some(Service::Mumble), MuteRoute::DiscordOutput));
        assert!(output_for(Some(Service::Discord), MuteRoute::DiscordOutput));
        assert!(!output_for(Some(Service::Discord), MuteRoute::MumbleOutput));
        assert!(!output_for(None, MuteRoute::MumbleOutput));
    }

    #[tokio::test]
    async fn failed_input_mute_blocks_or_cancels_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mutes.json");
        let store = crate::mute::MuteStore::open(&path).unwrap();
        std::fs::write(&path, b"invalid").unwrap();
        let local = Arc::new(AtomicBool::new(false));
        let (restart, quit) = RestartCoordinator::new();
        let controller = MumbleController::new(None, restart.clone(), true, None, false);
        controller.attach_mutes(store.clone(), local.clone());
        assert!(controller.set_mute(crate::mute::MuteRoute::LocalInput, true).await.is_err());
        assert!(local.load(Ordering::Relaxed));
        assert!(store.has_unsaved_mutes());
        assert!(controller.discord_connect(DiscordSettings { guild_id:"1".into(), channel_id:"2".into() }, "token".into()).await.is_err());
        assert!(!*quit.borrow());
        restart.request(RestartTarget::Mumble(None)).unwrap();
        assert!(controller.set_mute(crate::mute::MuteRoute::LocalInput, true).await.is_err());
        assert!(*quit.borrow());
        assert!(restart.take_target().is_none());
    }

    #[test]
    fn restart_request_keeps_password_in_memory_and_rejects_second_request() {
        let (restart, quit) = RestartCoordinator::new();
        restart.request(RestartTarget::Mumble(Some("secret".into()))).unwrap();
        assert!(*quit.borrow());
        assert!(restart.request(RestartTarget::Local).is_err());
        match restart.take_target().unwrap() {
            RestartTarget::Mumble(password) => assert_eq!(password.as_deref(), Some("secret")),
            _ => panic!("unexpected restart target"),
        }
        assert!(restart.take_target().is_none());
    }

    #[tokio::test]
    async fn validation_error_remains_visible_in_status() {
        let (restart, _) = RestartCoordinator::new();
        let controller = MumbleController::new(None, restart, true, None, false);
        assert!(controller.connect(MumbleSettings::default(), None).await.is_err());
        let status = controller.status();
        assert_eq!(status.state, "disconnected");
        assert!(status.message.contains("server"));
    }

    #[test]
    fn connections_are_mutually_exclusive() {
        assert!(ensure_disconnected(None, Service::Mumble).is_ok());
        assert!(ensure_disconnected(None, Service::Discord).is_ok());
        for active in [Service::Mumble, Service::Discord] {
            for requested in [Service::Mumble, Service::Discord] {
                assert!(ensure_disconnected(Some(active), requested).is_err());
            }
        }
    }

    #[tokio::test]
    async fn startup_error_is_shown_only_for_the_requested_service() {
        let (restart, _) = RestartCoordinator::new();
        let c = MumbleController::new(None, restart, true, Some("Discord startup failed".into()), true);
        assert_eq!(c.status().state, "disconnected");
        assert!(!c.status().message.contains("Discord startup failed"));
        assert_eq!(c.discord_status().state, "disconnected");
        assert_eq!(c.discord_status().message, "Discord startup failed");
        let (restart, _) = RestartCoordinator::new();
        let c = MumbleController::new(None, restart, true, Some("Mumble startup failed".into()), false);
        assert_eq!(c.status().message, "Mumble startup failed");
        assert!(!c.discord_status().message.contains("Mumble startup failed"));
    }

    #[tokio::test]
    async fn discord_validation_error_is_visible_and_token_stays_out_of_status() {
        let (restart, _) = RestartCoordinator::new();
        let c = MumbleController::new(None, restart, true, None, false);
        assert!(c.discord_connect(DiscordSettings::default(), "secret-token".into()).await.is_err());
        let status = c.discord_status();
        assert_eq!(status.state, "disconnected");
        assert!(status.message.contains("ID"));
        assert!(!serde_json::to_string(&status).unwrap().contains("secret-token"));
        assert!(c.status().message.is_empty() || !c.status().message.contains("secret-token"));
    }

    #[tokio::test]
    async fn pending_restart_does_not_change_either_saved_settings() {
        let (restart, _) = RestartCoordinator::new();
        let c = MumbleController::new(None, restart.clone(), true, None, false);
        let old_discord = c.discord_status().settings;
        let old_mumble = c.status().settings;
        restart.request(RestartTarget::Local).unwrap();
        let discord = DiscordSettings { guild_id: "123".into(), channel_id: "456".into() };
        assert!(c.discord_connect(discord, "token".into()).await.unwrap_err().to_string().contains("restarting"));
        let mumble = MumbleSettings { host: "example.org".into(), ..MumbleSettings::default() };
        assert!(c.connect(mumble, None).await.unwrap_err().to_string().contains("restarting"));
        assert_eq!(c.discord_status().settings, old_discord);
        assert_eq!(c.status().settings, old_mumble);
    }
}
