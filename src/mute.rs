//! Mutes for every input and output, each on its own, kept in a file. The Mumble and Discord
//! bridges read the same file for their outputs.
//!
//! A mute must never fail open. An input mute works at once, even when it cannot be saved, and work
//! that began before it is thrown away: see [`MuteGate`].

use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// What a mute applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MuteRoute {
    /// The microphone of this computer.
    LocalInput,
    /// The speakers of this computer.
    LocalOutput,
    /// What she hears in a Mumble call.
    MumbleInput,
    /// What the others hear of her in a Mumble call.
    MumbleOutput,
    /// What she hears in a Discord call.
    DiscordInput,
    /// What the others hear of her in a Discord call.
    DiscordOutput,
    /// Every input at once, over the separate mutes, which it leaves as they are.
    Deafened,
}

/// `true` means muted. Missing settings default to unmuted.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MuteSettings {
    pub local_input: bool,
    pub local_output: bool,
    pub mumble_input: bool,
    pub mumble_output: bool,
    pub discord_input: bool,
    pub discord_output: bool,
    /// Closes all inputs at once. Their own settings stay as they were.
    pub deafened: bool,
}

impl MuteSettings {
    fn route_mut(&mut self, route: MuteRoute) -> &mut bool {
        match route {
            MuteRoute::LocalInput => &mut self.local_input,
            MuteRoute::LocalOutput => &mut self.local_output,
            MuteRoute::MumbleInput => &mut self.mumble_input,
            MuteRoute::MumbleOutput => &mut self.mumble_output,
            MuteRoute::DiscordInput => &mut self.discord_input,
            MuteRoute::DiscordOutput => &mut self.discord_output,
            MuteRoute::Deafened => &mut self.deafened,
        }
    }

    fn route(&self, route: MuteRoute) -> bool {
        match route {
            MuteRoute::LocalInput => self.local_input,
            MuteRoute::LocalOutput => self.local_output,
            MuteRoute::MumbleInput => self.mumble_input,
            MuteRoute::MumbleOutput => self.mumble_output,
            MuteRoute::DiscordInput => self.discord_input,
            MuteRoute::DiscordOutput => self.discord_output,
            MuteRoute::Deafened => self.deafened,
        }
    }
}

struct Inner {
    path: PathBuf,
    settings: Mutex<MuteSettings>,
    local_input: MuteGate,
    local_output: MuteGate,
    mumble_input: MuteGate,
    discord_input: MuteGate,
    deafened: MuteGate,
    // A mute is on that the file does not know about.
    unsaved_input_mutes: AtomicBool,
}

/// The state of a gate at one moment.
///
/// A revision changes on every transition, even if a rapid toggle returns to its prior value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputGateState { pub muted: bool, pub generation: u64 }

/// Tells whether sound that was heard earlier may still be used. Take the generation when the sound
/// comes in and ask again before the result goes out: if the gate was closed in between, even for a
/// moment, the answer is no. Clones share one gate.
#[derive(Clone)]
pub struct MuteGate {
    state: tokio::sync::watch::Sender<InputGateState>,
    // Replies that a mute has to stop.
    turns: Arc<Mutex<Vec<crate::harness::CancelToken>>>,
}

impl MuteGate {
    fn new(muted: bool) -> Self {
        Self { state: tokio::sync::watch::channel(InputGateState { muted, generation: 0 }).0,
               turns: Arc::new(Mutex::new(Vec::new())) }
    }
    /// The state right now.
    pub fn snapshot(&self) -> InputGateState { *self.state.borrow() }
    /// Wakes up on every change.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<InputGateState> { self.state.subscribe() }
    /// Whether the gate is open and was never closed since `generation`.
    pub fn permits(&self, generation: u64) -> bool {
        let state = self.snapshot();
        !state.muted && state.generation == generation
    }
    /// Serialize the last validity check and synchronous publication against a mute change.
    /// Runs `f` and returns true, or returns false when the gate has closed. A mute waits until `f`
    /// is done, so keep it short, and do not change the gate in it.
    pub fn if_permitted(&self, generation: u64, f: impl FnOnce()) -> bool {
        let state = self.state.borrow();
        if state.muted || state.generation != generation { return false; }
        f();
        true
    }
    /// Register a microphone-originated turn atomically with its generation check.
    /// Returns false and cancels the token when the gate has closed. Otherwise a later mute cancels
    /// the token.
    pub fn register_turn(&self, generation: u64, token: &crate::harness::CancelToken) -> bool {
        let state = self.state.borrow();
        if state.muted || state.generation != generation { token.cancel(); return false; }
        self.turns.lock().unwrap_or_else(|e| e.into_inner()).push(token.clone());
        true
    }
    /// Call when the turn is over.
    pub fn unregister_turn(&self, token: &crate::harness::CancelToken) {
        self.turns.lock().unwrap_or_else(|e| e.into_inner()).retain(|item| !item.ptr_eq(token));
    }
    // Changes the state, if it is a change, and cancels all registered turns.
    fn update(&self, muted: bool) {
        self.state.send_if_modified(|state| {
            if state.muted == muted { return false; }
            state.muted = muted;
            state.generation = state.generation.wrapping_add(1);
            for token in self.turns.lock().unwrap_or_else(|e| e.into_inner()).drain(..) { token.cancel(); }
            true
        });
    }
}

/// Clones share the same lock and settings. The file is read when opened and
/// checked again before each write so a corrupt or unreadable file is not replaced.
#[derive(Clone)]
pub struct MuteStore(Arc<Inner>);

impl MuteStore {
    /// A missing file means that nothing is muted. A broken one is an error, so that a lost mute is
    /// noticed.
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        if path.file_name().is_none() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "mute settings path must be a file"));
        }
        let settings = read_settings(&path)?.unwrap_or_default();
        Ok(Self(Arc::new(Inner {
            path,
            local_input: MuteGate::new(settings.local_input || settings.deafened),
            local_output: MuteGate::new(settings.local_output),
            mumble_input: MuteGate::new(settings.mumble_input || settings.deafened),
            discord_input: MuteGate::new(settings.discord_input || settings.deafened),
            deafened: MuteGate::new(settings.deafened),
            unsaved_input_mutes: AtomicBool::new(false),
            settings: Mutex::new(settings),
        })))
    }

    /// All mutes as they apply now, saved or not.
    pub fn snapshot(&self) -> MuteSettings {
        self.0.settings.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The mute itself. An input can also be closed because she is deafened.
    pub fn get(&self, route: MuteRoute) -> bool {
        self.0.settings.lock().unwrap_or_else(|e| e.into_inner()).route(route)
    }

    /// Whether a mute is on that could not be saved. It would be lost in a restart.
    pub fn has_unsaved_mutes(&self) -> bool { self.0.unsaved_input_mutes.load(Ordering::SeqCst) }

    /// The gate of an input, which also closes when she is deafened. None for other routes.
    pub fn input_gate(&self, route: MuteRoute) -> Option<MuteGate> {
        match route {
            MuteRoute::LocalInput => Some(self.0.local_input.clone()),
            MuteRoute::MumbleInput => Some(self.0.mumble_input.clone()),
            MuteRoute::DiscordInput => Some(self.0.discord_input.clone()),
            _ => None,
        }
    }

    /// The gate of the local speakers. Outputs of calls have none: their bridge reads the file.
    pub fn output_gate(&self) -> MuteGate { self.0.local_output.clone() }

    /// Closed while she is deafened; turns that no input gate covers register here.
    pub fn deafen_gate(&self) -> MuteGate { self.0.deafened.clone() }

    /// Publish the settings: an input is closed by its own mute or by deafening.
    fn publish(&self, s: &MuteSettings) {
        self.0.deafened.update(s.deafened);
        self.0.local_output.update(s.local_output);
        self.0.local_input.update(s.local_input || s.deafened);
        self.0.mumble_input.update(s.mumble_input || s.deafened);
        self.0.discord_input.update(s.discord_input || s.deafened);
    }

    fn gate_for_route(&self, route: MuteRoute) -> Option<MuteGate> {
        match route {
            MuteRoute::LocalOutput => Some(self.output_gate()),
            MuteRoute::Deafened => Some(self.deafen_gate()),
            _ => self.input_gate(route),
        }
    }

    /// Changes one mute and saves it. When saving fails, a new mute of anything with a gate stays
    /// on and the error is returned; taking a mute away then changes nothing.
    pub fn set(&self, route: MuteRoute, muted: bool) -> io::Result<()> {
        let mut state = self.0.settings.lock().unwrap_or_else(|e| e.into_inner());
        // Engage an input mute immediately, even if validation or persistence fails.
        // Failed unmute attempts never change the live gate.
        let safety_mute = muted && self.gate_for_route(route).is_some();
        if safety_mute { self.0.unsaved_input_mutes.store(true, Ordering::SeqCst); }
        if muted {
            if safety_mute {
                *state.route_mut(route) = true;
                self.publish(&state);
            }
        }
        // Validate the current file without replacing live fail-closed state with an
        // older on-disk value after a previous write failure.
        let result = (|| {
            let _ = read_settings(&self.0.path)?;
            let mut next = state.clone();
            *next.route_mut(route) = muted;
            write_atomic(&self.0.path, &next)?;
            Ok::<_, io::Error>(next)
        })();
        let next = match result {
            Ok(next) => next,
            Err(e) => {
                if safety_mute { self.0.unsaved_input_mutes.store(true, Ordering::SeqCst); }
                return Err(e);
            }
        };
        self.publish(&next);
        *state = next;
        self.0.unsaved_input_mutes.store(false, Ordering::SeqCst);
        Ok(())
    }
}

// None when there is no file. A link is refused, since it could point to someone else's file.
fn read_settings(path: &Path) -> io::Result<Option<MuteSettings>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "mute settings path is a symlink"));
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid mute settings: {e}"))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // Check again in case a file appeared between the metadata check and read.
            match fs::symlink_metadata(path) {
                Ok(_) => Err(e),
                Err(meta) if meta.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(meta) => Err(meta),
            }
        }
        Err(e) => Err(e),
    }
}

fn write_atomic(path: &Path, settings: &MuteSettings) -> io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let data = serde_json::to_vec_pretty(settings).map_err(io::Error::other)?;
    // The temporary file lives alongside the target so rename is atomic.
    let (temporary, mut file) = loop {
        let mut name = path.file_name().unwrap().to_os_string();
        name.push(format!(".{}.{}.tmp", std::process::id(), NEXT_TEMP.fetch_add(1, Ordering::Relaxed)));
        let temporary = parent.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&temporary) {
            Ok(file) => break (temporary, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = (|| {
        file.write_all(&data)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_are_independent_and_persist_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings/mute.json");
        let store = MuteStore::open(&path).unwrap();
        assert_eq!(store.snapshot(), MuteSettings::default());
        let shared = store.clone();
        shared.set(MuteRoute::MumbleInput, true).unwrap();
        store.set(MuteRoute::DiscordOutput, true).unwrap();
        assert!(store.get(MuteRoute::MumbleInput));
        assert!(!store.get(MuteRoute::LocalInput));
        assert!(!store.get(MuteRoute::MumbleOutput));
        assert!(!store.get(MuteRoute::DiscordInput));
        assert!(store.get(MuteRoute::DiscordOutput));
        let reopened = MuteStore::open(path).unwrap();
        assert_eq!(reopened.snapshot(), store.snapshot());
        reopened.set(MuteRoute::MumbleInput, false).unwrap();
        assert!(!reopened.get(MuteRoute::MumbleInput));
        assert!(reopened.get(MuteRoute::DiscordOutput));
    }

    #[test]
    fn deafening_closes_every_input_and_gives_the_mutes_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mute.json");
        let store = MuteStore::open(&path).unwrap();
        let inputs = [MuteRoute::LocalInput, MuteRoute::MumbleInput, MuteRoute::DiscordInput];
        let closed = |store: &MuteStore| inputs.map(|r| store.input_gate(r).unwrap().snapshot().muted);
        store.set(MuteRoute::LocalInput, true).unwrap();
        let heard = crate::harness::CancelToken::new();
        let call = store.input_gate(MuteRoute::MumbleInput).unwrap();
        assert!(call.register_turn(call.snapshot().generation, &heard));
        store.set(MuteRoute::Deafened, true).unwrap();
        assert!(heard.is_cancelled(), "a reply to the call must stop");
        assert_eq!(closed(&store), [true; 3]);
        assert!(!store.output_gate().snapshot().muted);
        // Unmuting one input does not let her hear while deafened.
        store.set(MuteRoute::LocalInput, false).unwrap();
        store.set(MuteRoute::MumbleInput, true).unwrap();
        assert_eq!(closed(&store), [true; 3]);
        let reopened = MuteStore::open(&path).unwrap();
        assert!(reopened.get(MuteRoute::Deafened) && reopened.deafen_gate().snapshot().muted);
        assert_eq!(closed(&reopened), [true; 3]);
        reopened.set(MuteRoute::Deafened, false).unwrap();
        assert_eq!(closed(&reopened), [false, true, false]);
    }

    #[test]
    fn deafening_that_cannot_be_saved_still_holds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mute.json");
        let store = MuteStore::open(&path).unwrap();
        fs::write(&path, b"{not json").unwrap();
        assert!(store.set(MuteRoute::Deafened, true).is_err());
        assert!(store.has_unsaved_mutes());
        assert!(store.input_gate(MuteRoute::MumbleInput).unwrap().snapshot().muted);
        assert!(store.set(MuteRoute::Deafened, false).is_err());
        assert!(store.input_gate(MuteRoute::MumbleInput).unwrap().snapshot().muted);
    }

    #[test]
    fn corrupt_file_is_preserved_on_open_and_on_later_set() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mute.json");
        let bad = b"{not json";
        fs::write(&path, bad).unwrap();
        assert!(matches!(MuteStore::open(&path), Err(e) if e.kind() == io::ErrorKind::InvalidData));
        assert_eq!(fs::read(&path).unwrap(), bad);
        fs::remove_file(&path).unwrap();
        let store = MuteStore::open(&path).unwrap();
        fs::write(&path, bad).unwrap();
        assert_eq!(store.set(MuteRoute::LocalInput, true).unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&path).unwrap(), bad);
        assert!(store.get(MuteRoute::LocalInput));
        assert!(store.input_gate(MuteRoute::LocalInput).unwrap().snapshot().muted);
        assert!(store.has_unsaved_mutes());
        assert_eq!(store.set(MuteRoute::LocalInput, false).unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert!(store.get(MuteRoute::LocalInput));
        assert!(store.input_gate(MuteRoute::LocalInput).unwrap().snapshot().muted);
        fs::write(&path, b"{\"local_input\":false}").unwrap();
        store.set(MuteRoute::MumbleOutput, true).unwrap();
        assert!(!store.has_unsaved_mutes());
        assert!(MuteStore::open(&path).unwrap().get(MuteRoute::LocalInput));
    }

    #[test]
    fn cloned_store_serializes_concurrent_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mute.json");
        let store = MuteStore::open(&path).unwrap();
        let routes = [MuteRoute::LocalInput, MuteRoute::MumbleInput, MuteRoute::MumbleOutput,
            MuteRoute::DiscordInput, MuteRoute::DiscordOutput];
        std::thread::scope(|scope| {
            for route in routes {
                let store = store.clone();
                scope.spawn(move || store.set(route, true).unwrap());
            }
        });
        for route in routes {
            assert!(store.get(route));
            assert!(MuteStore::open(&path).unwrap().get(route));
        }
    }

    #[tokio::test]
    async fn rapid_toggle_advances_only_the_active_input_generation() {
        let dir = tempfile::tempdir().unwrap();
        let store = MuteStore::open(dir.path().join("mute.json")).unwrap();
        let local = store.input_gate(MuteRoute::LocalInput).unwrap();
        let remote = store.input_gate(MuteRoute::MumbleInput).unwrap();
        let mut changes = local.subscribe();
        store.set(MuteRoute::MumbleInput, true).unwrap();
        assert_eq!(local.snapshot().generation, 0);
        assert!(!changes.has_changed().unwrap());
        assert_eq!(remote.snapshot().generation, 1);
        store.set(MuteRoute::LocalInput, true).unwrap();
        store.set(MuteRoute::LocalInput, false).unwrap();
        changes.changed().await.unwrap();
        assert_eq!(*changes.borrow_and_update(), InputGateState { muted: false, generation: 2 });
        assert!(!local.permits(0));
        assert!(local.permits(2));
    }
}
