//! Keeps Nova in a voice call, Mumble or Discord. Joining or leaving restarts the listening program
//! with a fixed audio route, so sound can never switch devices half way.
use crate::mumble::{MumbleConnection, MumbleSettings};
use crate::discord::{DiscordConnection, DiscordSettings};
use crate::rejoin::{self, LastCall, Rejoin};
use anyhow::{Result, bail};
use futures::future::BoxFuture;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// The Mumble state for the console.
#[derive(Clone, Serialize)]
pub struct MumbleStatus {
    /// The last settings that were tried. They hold no password.
    pub settings: MumbleSettings,
    /// "connected", "waiting", "disconnected" or "restarting".
    pub state: String,
    /// For the operator, with the reason after a failure.
    pub message: String,
    /// Process id of Nova. A page sees from a new one that the restart is over.
    pub pid: u32,
}

/// The Discord state for the console.
#[derive(Clone, Serialize)]
pub struct DiscordStatus {
    /// The last settings that were tried. They hold no token.
    pub settings: DiscordSettings,
    /// "connected", "disconnected" or "restarting".
    pub state: String,
    /// For the operator, with the reason after a failure.
    pub message: String,
    /// Process id of Nova, as in [`MumbleStatus::pid`].
    pub pid: u32,
}

/// What the program should do when it starts again.
///
/// Credentials are only held in memory until the replacement process is started.
pub enum RestartTarget {
    /// Join Mumble with the saved settings and this password, if any.
    Mumble(Option<String>),
    /// Back to the call she was in, without falling back to the local microphone.
    Rejoin(Option<String>, Rejoin),
    /// Join Discord with this bot token.
    Discord(String),
    /// Use the local microphone and speakers.
    Local,
}

/// Opens a Mumble connection; replaced in tests.
type Join = Box<dyn Fn(MumbleSettings, Option<String>) -> BoxFuture<'static, Result<MumbleConnection>> + Send + Sync>;

/// The one call she is in.
pub enum VoiceConnection {
    Mumble(MumbleConnection),
    Discord(DiscordConnection),
}

impl VoiceConnection {
    /// Whether the bridge program is still alive.
    pub fn is_running(&mut self) -> bool {
        match self {
            Self::Mumble(connection) => connection.is_running(),
            Self::Discord(connection) => connection.is_running(),
        }
    }

    /// Leaves the call and waits for the bridge to clean up.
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

// Only one service at a time.
fn ensure_disconnected(active: Option<Service>, requested: Service) -> Result<()> {
    match active {
        None => Ok(()),
        Some(Service::Mumble) if requested == Service::Mumble => bail!("Disconnect the current Mumble connection first"),
        Some(Service::Discord) if requested == Service::Discord => bail!("Disconnect the current Discord connection first"),
        Some(Service::Mumble) => bail!("Disconnect Mumble before connecting Discord"),
        Some(Service::Discord) => bail!("Disconnect Discord before connecting Mumble"),
    }
}

/// Ends the program in order and remembers what to start next.
///
/// The password exists only in memory and in the replacement process's environment.
pub struct RestartCoordinator {
    /// True once the program should end. Everything that runs for long watches it.
    pub quit: watch::Sender<bool>,
    target: Mutex<Option<RestartTarget>>,
}
impl RestartCoordinator {
    /// Also returns a watcher for `quit`.
    pub fn new() -> (Arc<Self>, watch::Receiver<bool>) {
        let (quit, rx) = watch::channel(false);
        (Arc::new(Self { quit, target: Mutex::new(None) }), rx)
    }
    /// Asks for a restart. Fails when one is already on its way.
    pub fn request(&self, target: RestartTarget) -> Result<()> {
        let mut pending = self.target.lock().unwrap();
        if pending.is_some() || *self.quit.borrow() { bail!("Nova is already restarting"); }
        *pending = Some(target);
        self.quit.send_replace(true);
        Ok(())
    }
    /// What to start next, once. None: just end.
    pub fn take_target(&self) -> Option<RestartTarget> { self.target.lock().unwrap().take() }
    // Also true when Nova is ending without a restart.
    fn is_pending(&self) -> bool { self.target.lock().unwrap().is_some() || *self.quit.borrow() }
    fn close_without_restart(&self) {
        *self.target.lock().unwrap() = None;
        self.quit.send_replace(true);
    }
}

/// Runs the call for the console: connect, disconnect, mutes, and coming back after a drop.
pub struct MumbleController {
    connection: tokio::sync::Mutex<Option<VoiceConnection>>,
    voices: Mutex<Option<Arc<crate::call_voices::CallVoices>>>,
    // The service this process was started for. It never changes.
    active: Option<Service>,
    /// Set when the call starts, which can be after a wait to rejoin.
    video: Mutex<Option<Arc<crate::video::VideoLink>>>,
    status: Mutex<MumbleStatus>,
    discord_status: Mutex<DiscordStatus>,
    restart: Arc<RestartCoordinator>,
    // False while a file is played instead of a microphone.
    can_connect: bool,
    mutes: Mutex<Option<crate::mute::MuteStore>>,
    local_muted: Mutex<Option<Arc<AtomicBool>>>,
    // One change at a time.
    actions: tokio::sync::Mutex<()>,
    /// The current call, or the one she is waiting to get back to.
    call: Mutex<Call>,
    // Where it is remembered that she was in a call.
    last_call: PathBuf,
}

/// Held in memory only.
#[derive(Default)]
struct Call {
    password: Option<String>,
    tries: u32,
    joined: Option<Instant>,
    /// On her way back into the call: she has no connection and hears nothing.
    waiting: bool,
}

impl MumbleController {
    /// `connection` is the call that was joined at the start; None for local audio. `startup_error`
    /// is shown for the service that was tried, Discord when `startup_discord` is set. Also starts
    /// watching for a lost connection.
    pub fn new(connection: Option<VoiceConnection>, restart: Arc<RestartCoordinator>,
               can_connect: bool, startup_error: Option<String>, startup_discord: bool) -> Arc<Self> {
        Self::build(connection, restart, can_connect, startup_error, startup_discord, Call::default(), rejoin::PATH.into())
    }

    /// In a Mumble call. `password` is kept to come back by herself when the connection drops.
    pub fn in_call(connection: MumbleConnection, restart: Arc<RestartCoordinator>, password: Option<String>) -> Arc<Self> {
        let call = Call { password, joined: Some(Instant::now()), ..Default::default() };
        let this = Self::build(Some(VoiceConnection::Mumble(connection)), restart, true, None, false, call, rejoin::PATH.into());
        this.remember(true);
        this
    }

    /// Not in the call yet, but meant to be: tries until it works, or waits for Connect when
    /// `rejoin.hold` says why. `on_join` gets the new connection before anyone else.
    pub fn waiting(restart: Arc<RestartCoordinator>, password: Option<String>, rejoin: Rejoin,
                   on_join: impl Fn(&mut MumbleConnection) + Send + Sync + 'static) -> Arc<Self> {
        let join: Join = Box::new(|settings, password| Box::pin(async move {
            MumbleConnection::connect(&settings, password.as_deref()).await
        }));
        Self::waiting_with(restart, password, rejoin, on_join, join, rejoin::PATH.into())
    }

    fn waiting_with(restart: Arc<RestartCoordinator>, password: Option<String>, rejoin: Rejoin,
                    on_join: impl Fn(&mut MumbleConnection) + Send + Sync + 'static, join: Join, last_call: PathBuf) -> Arc<Self> {
        let call = Call { password, tries: rejoin.tries, joined: None, waiting: true };
        let this = Self::build(None, restart.clone(), true, None, false, call, last_call);
        if let Some(why) = rejoin.hold {
            this.set_state("waiting", &why);
            return this;
        }
        let weak = Arc::downgrade(&this);
        let mut quit = restart.quit.subscribe();
        let mut last_error = rejoin.last_error;
        tokio::spawn(async move {
            loop {
                let Some(this) = weak.upgrade() else { return };
                let wait = rejoin::wait(this.call.lock().unwrap().tries);
                if !wait.is_zero() {
                    let why = last_error.take().unwrap_or_else(|| "The call dropped".into());
                    this.set_state("waiting", &format!("{why}. Trying again in {} seconds. Nova is not listening to the local microphone.", wait.as_secs()));
                }
                let (settings, password) = (this.status().settings, this.call.lock().unwrap().password.clone());
                drop(this);
                tokio::select! {
                    _ = quit.wait_for(|q| *q) => return,
                    _ = tokio::time::sleep(wait) => {}
                }
                let Some(this) = weak.upgrade() else { return };
                this.set_state("waiting", "Joining the Mumble call…");
                drop(this);
                let result = tokio::select! {
                    _ = quit.wait_for(|q| *q) => return,
                    result = join(settings, password) => result,
                };
                let Some(this) = weak.upgrade() else { return };
                let _action = this.actions.lock().await;
                match result {
                    // Connect, Disconnect or a stop came first.
                    Ok(connection) if this.restart.is_pending() => return connection.stop().await,
                    Ok(mut connection) => {
                        on_join(&mut connection);
                        *this.video.lock().unwrap() = Some(connection.video.clone());
                        *this.connection.lock().await = Some(VoiceConnection::Mumble(connection));
                        {
                            let mut call = this.call.lock().unwrap();
                            call.waiting = false;
                            call.joined = Some(Instant::now());
                        }
                        this.set_state("connected", "Connected to Mumble");
                        this.remember(true);
                        return;
                    }
                    Err(e) if e.is::<crate::mumble::WrongPassword>() => {
                        this.set_state("waiting", rejoin::NEEDS_PASSWORD);
                        return;
                    }
                    Err(e) => {
                        last_error = Some(format!("{e:#}"));
                        let mut call = this.call.lock().unwrap();
                        call.tries = call.tries.saturating_add(1);
                    }
                }
            }
        });
        this
    }

    fn build(connection: Option<VoiceConnection>, restart: Arc<RestartCoordinator>, can_connect: bool,
             startup_error: Option<String>, startup_discord: bool, call: Call, last_call: PathBuf) -> Arc<Self> {
        let (settings, load_error) = match MumbleSettings::load() {
            Ok(settings) => (settings, String::new()),
            Err(e) => (MumbleSettings::default(), format!("Could not load Mumble settings: {e:#}")),
        };
        let (discord_settings, discord_load_error) = match DiscordSettings::load() {
            Ok(settings) => (settings, String::new()),
            Err(e) => (DiscordSettings::default(), format!("Could not load Discord settings: {e:#}")),
        };
        let active = connection.as_ref().map(VoiceConnection::service).or(call.waiting.then_some(Service::Mumble));
        let video = match &connection { Some(VoiceConnection::Mumble(c)) => Some(c.video.clone()), _ => None };
        let mumble_connected = active == Some(Service::Mumble) && !call.waiting;
        let discord_connected = active == Some(Service::Discord);
        let message = if !startup_discord { startup_error.clone() } else { None }
            .unwrap_or_else(|| if mumble_connected { "Connected to Mumble".into() } else { load_error });
        let discord_message = if startup_discord { startup_error } else { None }
            .unwrap_or_else(|| if discord_connected { "Connected to Discord".into() } else { discord_load_error });
        let this = Arc::new(Self { connection: tokio::sync::Mutex::new(connection),
            voices: Mutex::new(None),
            active,
            video: Mutex::new(video),
            status: Mutex::new(MumbleStatus { settings, state: if mumble_connected { "connected" } else if call.waiting { "waiting" } else { "disconnected" }.into(), message, pid: std::process::id() }),
            discord_status: Mutex::new(DiscordStatus { settings: discord_settings, state: if discord_connected { "connected" } else { "disconnected" }.into(), message: discord_message, pid: std::process::id() }),
            restart, can_connect, mutes: Mutex::new(None), local_muted: Mutex::new(None),
            actions: tokio::sync::Mutex::new(()), call: Mutex::new(call), last_call });
        let weak: Weak<Self> = Arc::downgrade(&this);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let Some(this) = weak.upgrade() else { break };
                let _action = this.actions.lock().await;
                let ended = this.connection.lock().await.as_mut().is_some_and(|c| !c.is_running());
                if ended {
                    this.restart_after_loss().await;
                    break;
                }
            }
        });
        this
    }
    /// The current Mumble state.
    pub fn status(&self) -> MumbleStatus { self.status.lock().unwrap().clone() }
    /// The current Discord state.
    pub fn discord_status(&self) -> DiscordStatus { self.discord_status.lock().unwrap().clone() }
    /// Whether `route` is the output of the call she is in.
    pub fn output_is_active(&self, route: crate::mute::MuteRoute) -> bool {
        output_for(self.active, route)
    }
    /// Gives access to who is in the call, for [`people`](Self::people).
    pub fn attach_voices(&self, voices: Arc<crate::call_voices::CallVoices>) { *self.voices.lock().unwrap() = Some(voices); }
    /// Her camera, while she is in a Mumble call.
    pub fn video(&self) -> Option<Arc<crate::video::VideoLink>> { self.video.lock().unwrap().clone() }
    /// Everyone in the call, and who is talking.
    pub fn people(&self) -> Vec<crate::call_voices::InCall> {
        self.voices.lock().unwrap().as_ref().map(|v| v.people()).unwrap_or_default()
    }
    /// Gives access to the mutes. `local_muted` is the older flag for the microphone and is kept in
    /// step.
    pub fn attach_mutes(&self, store: crate::mute::MuteStore, local_muted: Arc<AtomicBool>) {
        *self.mutes.lock().unwrap() = Some(store);
        *self.local_muted.lock().unwrap() = Some(local_muted);
    }
    /// The current mutes. None before [`attach_mutes`](Self::attach_mutes).
    pub fn mute_snapshot(&self) -> Option<crate::mute::MuteSettings> {
        self.mutes.lock().unwrap().as_ref().map(|s| s.snapshot())
    }
    /// In a call right now.
    pub fn is_connected(&self) -> bool {
        self.active.is_some() && !self.call.lock().unwrap().waiting
    }
    /// Where she is, and whether she is still on her way into that call.
    pub(crate) fn place(&self) -> (crate::awareness::Place, bool) {
        use crate::awareness::Place;
        let (place, state) = match self.active {
            None => return (Place::Local, false),
            Some(Service::Mumble) => (Place::Mumble, self.status().state),
            Some(Service::Discord) => (Place::Discord, self.discord_status().state),
        };
        (place, state != "connected")
    }
    /// Whether to be back in the Mumble call after a restart.
    fn remember(&self, connected: bool) {
        if self.active != Some(Service::Mumble) { return; }
        let needed_password = connected && self.call.lock().unwrap().password.is_some();
        if let Err(e) = (LastCall { connected, needed_password }).save(&self.last_call) {
            eprintln!("Mumble: {e:#}");
            // Never come back to a call the operator left.
            if !connected { let _ = std::fs::remove_file(&self.last_call); }
        }
    }
    /// A mute that is not on disk would be forgotten: stop, and do not come back into the call.
    fn close_for_mute(&self) {
        self.remember(false);
        self.restart.close_without_restart();
    }
    /// The call audio is gone. Mumble is joined again; Discord has no saved way back.
    async fn restart_after_loss(&self) {
        let Some(service) = self.active else { return };
        if self.unsaved_mutes() {
            self.close_for_mute();
            self.set_service_state(service, "restarting", "Mute could not be saved; closing Nova");
            return;
        }
        if self.restart.is_pending() { return; }
        if service == Service::Discord {
            if self.restart.request(RestartTarget::Local).is_ok() {
                self.set_service_state(service, "restarting", "Connection ended; restarting local audio");
            }
            return;
        }
        let removed = match self.connection.lock().await.as_mut() {
            Some(VoiceConnection::Mumble(c)) => c.removed().await,
            _ => None,
        };
        let (target, message) = {
            let call = self.call.lock().unwrap();
            let hold = removed.map(|why| {
                format!("Nova was removed from the Mumble server ({why}). Press Connect to join again, or Disconnect to use the local microphone.")
            });
            let steady = call.joined.is_some_and(|t| t.elapsed() >= rejoin::STEADY);
            let message = if hold.is_some() { "Removed from the call" } else { "Call dropped; joining again…" };
            let tries = if steady { 0 } else { call.tries.saturating_add(1) };
            (RestartTarget::Rejoin(call.password.clone(), Rejoin { tries, hold, last_error: None }), message)
        };
        if matches!(&target, RestartTarget::Rejoin(_, Rejoin { hold: Some(_), .. })) { self.remember(false); }
        if self.restart.request(target).is_ok() { self.set_state("restarting", message); }
    }
    fn unsaved_mutes(&self) -> bool {
        self.mutes.lock().unwrap().as_ref().is_some_and(|s| s.has_unsaved_mutes())
    }
    /// Changes one mute. Fails when it could not be saved. If that leaves the output of a running
    /// call open, the call is ended, because the bridge only reads the saved file.
    pub async fn set_mute(&self, route: crate::mute::MuteRoute, muted: bool) -> Result<()> {
        let _action = self.actions.lock().await;
        let store = self.mutes.lock().unwrap().clone().ok_or_else(|| anyhow::anyhow!("Mute controls unavailable"))?;
        let result = store.set(route, muted);
        if route == crate::mute::MuteRoute::LocalInput {
            if let Some(flag) = self.local_muted.lock().unwrap().as_ref() { flag.store(store.get(route), Ordering::Relaxed); }
        }
        if self.unsaved_mutes() && self.restart.is_pending() {
            self.close_for_mute();
        }
        if result.is_err() && muted && self.output_is_active(route) {
            // The helper cannot observe an unwritable settings file. Stop the
            // active connection instead of allowing audio to keep transmitting.
            if let Some(connection) = self.connection.lock().await.take() { connection.stop().await; }
            if self.unsaved_mutes() { self.close_for_mute(); }
            else { self.remember(false); let _ = self.restart.request(RestartTarget::Local); }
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
    /// Saves the settings and restarts into the call. `Ok` only means that the restart has begun.
    /// Fails when a call is active, a mute could not be saved or the settings are not complete.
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
    /// Leaves Mumble and goes back to local audio, by a restart. Does nothing when she is not
    /// there.
    pub async fn disconnect(&self) {
        let _action = self.actions.lock().await;
        let guard = self.connection.lock().await;
        let waiting = self.call.lock().unwrap().waiting;
        if !waiting && !matches!(guard.as_ref(), Some(VoiceConnection::Mumble(_))) { return; }
        self.remember(false);
        if self.unsaved_mutes() {
            self.close_for_mute();
            self.set_state("restarting", "Mute could not be saved; closing Nova");
        } else if self.restart.request(RestartTarget::Local).is_ok() {
            self.set_state("restarting", "Restarting Nova with local audio…");
        }
    }
    /// Call when the sound of the call stopped. Mumble is joined again; Discord goes back to local
    /// audio.
    pub async fn connection_lost(&self) {
        let _action = self.actions.lock().await;
        self.restart_after_loss().await;
    }
    /// The same as [`connect`](Self::connect) for Discord. The token is never saved.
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
        if self.call.lock().unwrap().waiting { self.remember(false); }
        self.restart.request(RestartTarget::Discord(token))?;
        self.set_service_state(Service::Discord, "restarting", "Restarting Nova to connect to Discord…");
        Ok(())
    }
    /// The same as [`disconnect`](Self::disconnect) for Discord.
    pub async fn discord_disconnect(&self) {
        let _action = self.actions.lock().await;
        let guard = self.connection.lock().await;
        if !matches!(guard.as_ref(), Some(VoiceConnection::Discord(_))) { return; }
        if self.unsaved_mutes() {
            self.close_for_mute();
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

    fn waiting(dir: &tempfile::TempDir, rejoin: Rejoin, password: Option<&str>, join: Join) -> (Arc<MumbleController>, Arc<RestartCoordinator>, Arc<AtomicBool>) {
        let (restart, _) = RestartCoordinator::new();
        let joined = Arc::new(AtomicBool::new(false));
        let flag = joined.clone();
        let c = MumbleController::waiting_with(restart.clone(), password.map(str::to_owned), rejoin,
            move |_| flag.store(true, Ordering::SeqCst), join, dir.path().join("call.json"));
        (c, restart, joined)
    }

    async fn state(c: &MumbleController, wanted: &str) {
        for _ in 0..200 {
            if c.status().state == wanted { return; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("still {}: {}", c.status().state, c.status().message);
    }

    #[tokio::test]
    async fn rejoins_the_call_and_goes_back_again_when_it_drops() {
        let dir = tempfile::tempdir().unwrap();
        let (c, restart, joined) = waiting(&dir, Rejoin::default(), Some("secret"), Box::new(|_, password| Box::pin(async move {
            assert_eq!(password.as_deref(), Some("secret"));
            Ok(MumbleConnection::fake("exec sleep 0.3"))
        })));
        assert!(!c.is_connected() && c.video().is_none());
        state(&c, "connected").await;
        assert!(joined.load(Ordering::SeqCst) && c.is_connected());
        assert!(c.video().is_some(), "her camera works after coming back too");
        let saved = std::fs::read_to_string(dir.path().join("call.json")).unwrap();
        assert!(!saved.contains("secret"));
        assert_eq!(serde_json::from_str::<LastCall>(&saved).unwrap(), LastCall { connected: true, needed_password: true });
        state(&c, "restarting").await;
        match restart.take_target().unwrap() {
            RestartTarget::Rejoin(password, rejoin) => {
                assert_eq!(password.as_deref(), Some("secret"));
                assert_eq!(rejoin, Rejoin { tries: 1, hold: None, last_error: None }, "a short call counts as a failed try");
            }
            _ => panic!("must not fall back to local audio"),
        }
        assert!(LastCall::load(&dir.path().join("call.json")).connected);
    }

    #[tokio::test]
    async fn an_unreachable_server_is_tried_again_and_disconnect_ends_the_waiting() {
        let dir = tempfile::tempdir().unwrap();
        LastCall { connected: true, needed_password: false }.save(&dir.path().join("call.json")).unwrap();
        let (c, restart, joined) = waiting(&dir, Rejoin::default(), None, Box::new(|_, _| Box::pin(async { bail!("no route to server") })));
        for _ in 0..100 {
            if c.status().message.contains("5 seconds") { break; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let status = c.status();
        assert_eq!(status.state, "waiting");
        assert!(status.message.contains("no route to server. Trying again in 5 seconds"), "{}", status.message);
        assert!(!joined.load(Ordering::SeqCst) && !*restart.quit.borrow());
        c.disconnect().await;
        assert!(matches!(restart.take_target(), Some(RestartTarget::Local)));
        assert!(!LastCall::load(&dir.path().join("call.json")).connected);
    }

    #[tokio::test]
    async fn a_missing_password_waits_for_connect() {
        let dir = tempfile::tempdir().unwrap();
        let (c, _, _) = waiting(&dir, Rejoin::default(), None, Box::new(|_, _| Box::pin(async { Err(crate::mumble::WrongPassword.into()) })));
        for _ in 0..100 {
            if c.status().message == rejoin::NEEDS_PASSWORD { break; }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!((c.status().state.as_str(), c.status().message.as_str()), ("waiting", rejoin::NEEDS_PASSWORD));
    }

    #[tokio::test]
    async fn someone_removing_her_is_respected() {
        let dir = tempfile::tempdir().unwrap();
        let (c, restart, _) = waiting(&dir, Rejoin::default(), None, Box::new(|_, _| Box::pin(async {
            let mut c = MumbleConnection::fake(r#"echo '{"error":"too loud","kind":"removed"}'; exec sleep 0.2"#);
            c.report_to(Default::default());
            Ok(c)
        })));
        state(&c, "restarting").await;
        match restart.take_target().unwrap() {
            RestartTarget::Rejoin(_, rejoin) => assert!(rejoin.hold.unwrap().contains("too loud")),
            _ => panic!("unexpected restart target"),
        }
        assert!(!LastCall::load(&dir.path().join("call.json")).connected);
    }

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
