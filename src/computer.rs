//! Permission-tiered computer interaction: typed actions, deterministic policy,
//! kill switch, DryRunComputer backend, and Wayland/Hyprland backend.
//! No dependency on brain or llm.

mod wayland;
pub use wayland::{
    capture_local_screen_frame, capture_window_frame, encode_base64, find_window_by_hint,
    has_wayland_env, parse_active_window, parse_clients, HyprWindow, WaylandComputer,
};

use anyhow::{bail, Result};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// How much harm an action can do. Higher tiers need more permission; see [`Policy::evaluate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[repr(u8)]
pub enum Tier {
    /// Her own expression.
    Tier0 = 0,
    /// Reading: the clock, the active window, her memory.
    Tier1 = 1,
    /// Bridges to other programs: avatar parameters and OBS scenes.
    Tier2 = 2,
    /// Keys, text and clicks in a window.
    Tier3 = 3,
    /// Files and shell commands.
    Tier4 = 4,
}

impl Tier {
    /// For events and JSON.
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    /// For the action log in the database.
    pub fn as_i64(self) -> i64 {
        self as i64
    }
}

/// Something the model asks the computer to do. The JSON form is tagged with `op`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ComputerAction {
    /// Show an emotion.
    Emote { emotion: String },
    /// Tell the time.
    Clock,
    /// Name the window in front.
    ActiveWindow,
    /// Look something up in her memory.
    Recall { query: String },
    /// Set an avatar parameter over OSC.
    OscParam { name: String, value: f32 },
    /// Switch the OBS scene.
    ObsScene { scene: String },
    /// Press a key in the named window.
    KeyTap { window: String, key: String },
    /// Type into the named window.
    TypeText { window: String, text: String },
    /// Click in the named window, in its own pixels.
    MouseClick { window: String, x: i32, y: i32 },
    /// Open a file or folder.
    OpenPath { path: String },
    /// Propose a shell command. No backend runs it.
    ShellNote { cmd: String },
}

impl ComputerAction {
    /// The tier is fixed per action; neither model nor config can lower it.
    pub fn tier(&self) -> Tier {
        match self {
            Self::Emote { .. } => Tier::Tier0,
            Self::Clock | Self::ActiveWindow | Self::Recall { .. } => Tier::Tier1,
            Self::OscParam { .. } | Self::ObsScene { .. } => Tier::Tier2,
            Self::KeyTap { .. } | Self::TypeText { .. } | Self::MouseClick { .. } => Tier::Tier3,
            Self::OpenPath { .. } | Self::ShellNote { .. } => Tier::Tier4,
        }
    }

    /// The same name as `op` in the JSON, for logs and events.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Emote { .. } => "emote",
            Self::Clock => "clock",
            Self::ActiveWindow => "active_window",
            Self::Recall { .. } => "recall",
            Self::OscParam { .. } => "osc_param",
            Self::ObsScene { .. } => "obs_scene",
            Self::KeyTap { .. } => "key_tap",
            Self::TypeText { .. } => "type_text",
            Self::MouseClick { .. } => "mouse_click",
            Self::OpenPath { .. } => "open_path",
            Self::ShellNote { .. } => "shell_note",
        }
    }

    /// What the action touches: the allow lists are compared with this. Empty for the clock and the
    /// active window.
    pub fn target(&self) -> &str {
        match self {
            Self::Emote { emotion } => emotion,
            Self::Clock | Self::ActiveWindow => "",
            Self::Recall { query } => query,
            Self::OscParam { name, .. } => name,
            Self::ObsScene { scene } => scene,
            Self::KeyTap { window, .. }
            | Self::TypeText { window, .. }
            | Self::MouseClick { window, .. } => window,
            Self::OpenPath { path } => path,
            Self::ShellNote { cmd } => cmd,
        }
    }
}

/// The `[computer]` section of config.toml.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ComputerConfig {
    /// Off: only tier 0 is allowed.
    pub enabled: bool,
    /// "dry-run", "wayland", or "auto" (uses wayland when WAYLAND_DISPLAY or HYPRLAND_INSTANCE_SIGNATURE is set).
    pub backend: String,
    /// Allow tier 2, for the names in `allow_targets`.
    pub allow_tier2_bridges: bool,
    /// Exact parameter and scene names for tier 2.
    pub allow_targets: Vec<String>,
    /// Allow tier 3, for the windows in `allow_windows`.
    pub allow_tier3_input: bool,
    /// Exact window names for tier 3.
    pub allow_windows: Vec<String>,
}

impl Default for ComputerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            backend: "dry-run".into(),
            allow_tier2_bridges: false,
            allow_targets: vec![],
            allow_tier3_input: false,
            allow_windows: vec![],
        }
    }
}

/// The answer of the policy. The texts say why, for the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PolicyDecision {
    /// Run it.
    Allow,
    /// Never run it under this config.
    Deny(String),
    /// Do not run it now: the owner would have to say yes.
    NeedsApproval(String),
}

/// Decides which actions may run. Plain rules without a model, so the same question always gets the
/// same answer.
#[derive(Debug, Clone)]
pub struct Policy {
    cfg: ComputerConfig,
}

impl Policy {
    /// The config is fixed from here on; a change needs a restart.
    pub fn new(cfg: ComputerConfig) -> Self {
        Self { cfg }
    }

    /// The config it judges by.
    pub fn config(&self) -> &ComputerConfig {
        &self.cfg
    }

    /// Judges one action. `stimulus_trusted` says whether the person behind it is trusted, which
    /// tier 2 and up need. `killed` is the state of the kill switch and refuses everything. Tier 4
    /// is never allowed, only marked as needing approval.
    pub fn evaluate(&self, action: &ComputerAction, stimulus_trusted: bool, killed: bool) -> PolicyDecision {
        if killed {
            return PolicyDecision::Deny("kill switch active".into());
        }
        let tier = action.tier();
        if !self.cfg.enabled && tier > Tier::Tier0 {
            return PolicyDecision::Deny("computer interactions disabled".into());
        }
        if !stimulus_trusted && tier >= Tier::Tier2 {
            return PolicyDecision::Deny("untrusted input cannot trigger computer actions".into());
        }
        match tier {
            Tier::Tier0 | Tier::Tier1 => PolicyDecision::Allow,
            Tier::Tier2 => {
                let target = action.target();
                if self.cfg.allow_tier2_bridges && self.cfg.allow_targets.iter().any(|t| t == target) {
                    PolicyDecision::Allow
                } else {
                    PolicyDecision::Deny("tier 2 bridge or target not allowed".into())
                }
            }
            Tier::Tier3 => {
                let window = action.target();
                if self.cfg.allow_tier3_input && self.cfg.allow_windows.iter().any(|w| w == window) {
                    PolicyDecision::Allow
                } else {
                    PolicyDecision::Deny("tier 3 input or window not allowed".into())
                }
            }
            Tier::Tier4 => PolicyDecision::NeedsApproval("tier 4 action requires owner approval".into()),
        }
    }
}

/// Stops every action at once until it is cleared. Clones share the same switch.
#[derive(Debug, Clone, Default)]
// The channel only wakes those who wait; the flag is the truth.
pub struct KillSwitch(Arc<AtomicBool>, tokio::sync::watch::Sender<()>);

impl KillSwitch {
    /// Starts cleared: actions may run.
    pub fn new() -> Self {
        Self::default()
    }

    /// Wakes up each time the switch is thrown.
    pub(crate) fn trips(&self) -> tokio::sync::watch::Receiver<()> {
        self.1.subscribe()
    }

    /// Stops all actions. Throwing it twice is fine and wakes the waiting ones again.
    pub fn trip(&self) {
        self.0.store(true, Ordering::SeqCst);
        self.1.send_replace(());
    }

    /// Allows actions again. What was refused in the meantime does not run later.
    pub fn clear(&self) {
        self.0.store(false, Ordering::SeqCst);
    }

    /// Whether actions are stopped right now.
    pub fn is_tripped(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Carries out actions that the policy allowed.
pub trait ComputerBackend: Send + Sync {
    /// Runs one action and returns its result as text. Permission was checked by the caller,
    /// [`ActionRunner`](crate::harness::ActionRunner).
    fn execute(&self, action: &ComputerAction) -> BoxFuture<'_, Result<String>>;
}

/// Changes nothing on the computer. Only the clock gives a real answer; the rest is recorded.
#[derive(Default)]
pub struct DryRunComputer {
    recorded: Mutex<Vec<ComputerAction>>,
}

impl DryRunComputer {
    /// Starts with an empty record.
    pub fn new() -> Self {
        Self::default()
    }

    /// Actions so far, oldest first, without the clock and the active window.
    pub fn recorded(&self) -> Vec<ComputerAction> {
        self.recorded.lock().unwrap().clone()
    }
}

impl ComputerBackend for DryRunComputer {
    fn execute(&self, action: &ComputerAction) -> BoxFuture<'_, Result<String>> {
        let action = action.clone();
        Box::pin(async move {
            match action {
                ComputerAction::Clock => {
                    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
                    Ok(format!("unix:{secs}"))
                }
                ComputerAction::ActiveWindow => Ok("dry-run:no-window-probe".into()),
                other => {
                    let kind = other.kind();
                    self.recorded.lock().unwrap().push(other);
                    Ok(format!("dry-run: {kind}"))
                }
            }
        })
    }
}

/// Builds the computer backend named in `[computer] backend` ("dry-run", "wayland", or "auto").
pub fn backend_from_config(cfg: &ComputerConfig, kill: KillSwitch) -> Result<Arc<dyn ComputerBackend>> {
    match cfg.backend.as_str() {
        "dry-run" => Ok(Arc::new(DryRunComputer::new())),
        "wayland" => Ok(Arc::new(WaylandComputer::new(kill))),
        "auto" => {
            if has_wayland_env() {
                Ok(Arc::new(WaylandComputer::new(kill)))
            } else {
                Ok(Arc::new(DryRunComputer::new()))
            }
        }
        other => bail!("unknown [computer] backend \"{other}\" (use dry-run, wayland, or auto)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emote() -> ComputerAction {
        ComputerAction::Emote { emotion: "happy".into() }
    }

    fn osc() -> ComputerAction {
        ComputerAction::OscParam { name: "wave".into(), value: 1.0 }
    }

    fn key() -> ComputerAction {
        ComputerAction::KeyTap { window: "editor".into(), key: "space".into() }
    }

    fn shell() -> ComputerAction {
        ComputerAction::ShellNote { cmd: "ls".into() }
    }

    #[test]
    fn policy_truth_table() {
        let default_pol = Policy::new(ComputerConfig::default());

        // Kill switch denies everything, including tier 0.
        assert_eq!(default_pol.evaluate(&emote(), true, true), PolicyDecision::Deny("kill switch active".into()));
        assert_eq!(default_pol.evaluate(&ComputerAction::Clock, true, true), PolicyDecision::Deny("kill switch active".into()));

        // Disabled denies tier > 0, allows tier 0.
        let disabled = Policy::new(ComputerConfig { enabled: false, ..Default::default() });
        assert_eq!(disabled.evaluate(&emote(), true, false), PolicyDecision::Allow);
        assert_eq!(
            disabled.evaluate(&ComputerAction::Clock, true, false),
            PolicyDecision::Deny("computer interactions disabled".into())
        );

        // Prompt injection: untrusted input cannot trigger tier >= 2 even if allowlisted.
        let permissive = Policy::new(ComputerConfig {
            enabled: true,
            backend: "dry-run".into(),
            allow_tier2_bridges: true,
            allow_targets: vec!["wave".into()],
            allow_tier3_input: true,
            allow_windows: vec!["editor".into()],
        });
        assert_eq!(permissive.evaluate(&emote(), false, false), PolicyDecision::Allow);
        assert_eq!(permissive.evaluate(&ComputerAction::Clock, false, false), PolicyDecision::Allow);
        assert_eq!(
            permissive.evaluate(&osc(), false, false),
            PolicyDecision::Deny("untrusted input cannot trigger computer actions".into())
        );
        assert_eq!(
            permissive.evaluate(&key(), false, false),
            PolicyDecision::Deny("untrusted input cannot trigger computer actions".into())
        );
        assert_eq!(
            permissive.evaluate(&shell(), false, false),
            PolicyDecision::Deny("untrusted input cannot trigger computer actions".into())
        );

        // Trusted tier 2 & 3 require bridge/input flag + allowlist membership.
        assert_eq!(default_pol.evaluate(&osc(), true, false), PolicyDecision::Deny("tier 2 bridge or target not allowed".into()));
        assert_eq!(permissive.evaluate(&osc(), true, false), PolicyDecision::Allow);
        assert_eq!(
            permissive.evaluate(&ComputerAction::ObsScene { scene: "other".into() }, true, false),
            PolicyDecision::Deny("tier 2 bridge or target not allowed".into())
        );
        assert_eq!(default_pol.evaluate(&key(), true, false), PolicyDecision::Deny("tier 3 input or window not allowed".into()));
        assert_eq!(permissive.evaluate(&key(), true, false), PolicyDecision::Allow);
        assert_eq!(
            permissive.evaluate(&ComputerAction::TypeText { window: "browser".into(), text: "hi".into() }, true, false),
            PolicyDecision::Deny("tier 3 input or window not allowed".into())
        );

        // Tier 4 always needs approval when trusted and enabled.
        assert_eq!(
            permissive.evaluate(&shell(), true, false),
            PolicyDecision::NeedsApproval("tier 4 action requires owner approval".into())
        );
        assert_eq!(
            permissive.evaluate(&ComputerAction::OpenPath { path: "/tmp".into() }, true, false),
            PolicyDecision::NeedsApproval("tier 4 action requires owner approval".into())
        );
    }

    #[test]
    fn action_serde_round_trip_and_kill_switch() {
        let act = ComputerAction::MouseClick { window: "game".into(), x: 120, y: 240 };
        let j = serde_json::to_string(&act).unwrap();
        assert!(j.contains(r#""op":"mouse_click""#));
        let back: ComputerAction = serde_json::from_str(&j).unwrap();
        assert_eq!(back, act);

        let ks = KillSwitch::new();
        assert!(!ks.is_tripped());
        ks.trip();
        assert!(ks.is_tripped());
        ks.clear();
        assert!(!ks.is_tripped());
    }

    #[tokio::test]
    async fn dry_run_computer_records_and_probes() {
        let c = DryRunComputer::new();
        let ts = c.execute(&ComputerAction::Clock).await.unwrap();
        assert!(ts.starts_with("unix:"));
        assert_eq!(c.execute(&ComputerAction::ActiveWindow).await.unwrap(), "dry-run:no-window-probe");
        assert_eq!(c.execute(&emote()).await.unwrap(), "dry-run: emote");
        assert_eq!(c.recorded(), vec![emote()]);
    }

    #[test]
    fn backend_from_config_modes() {
        let ks = KillSwitch::new();
        let dry = ComputerConfig { backend: "dry-run".into(), ..Default::default() };
        assert!(backend_from_config(&dry, ks.clone()).is_ok());

        let wayland = ComputerConfig { backend: "wayland".into(), ..Default::default() };
        assert!(backend_from_config(&wayland, ks.clone()).is_ok());

        let auto = ComputerConfig { backend: "auto".into(), ..Default::default() };
        assert!(backend_from_config(&auto, ks.clone()).is_ok());

        let bad = ComputerConfig { backend: "x11".into(), ..Default::default() };
        assert!(backend_from_config(&bad, ks).is_err());
    }

    #[test]
    fn hypr_window_parsing_matching_and_geometry() {
        let active_raw = r#"{"class":"VRChat","title":"VRChat: Home","at":[10,20],"size":[1280,720]}"#;
        let win = parse_active_window(active_raw).unwrap();
        assert_eq!(win.display(), "VRChat | VRChat: Home");
        assert_eq!(win.geometry(), Some("10,20 1280x720".into()));
        assert!(win.matches_hint("vrchat"));
        assert!(win.matches_hint("home"));
        assert!(!win.matches_hint("firefox"));
        assert!(parse_active_window("{}").is_none());

        let clients_raw = r#"[
            {"class":"kitty","title":"shell","at":[0,0],"size":[800,600]},
            {"class":"steam_app_438100","title":"VRChat","at":[100,50],"size":[1920,1080]}
        ]"#;
        let clients = parse_clients(clients_raw);
        assert_eq!(clients.len(), 2);
        let found = find_window_by_hint(&clients, "vrchat").unwrap();
        assert_eq!(found.class, "steam_app_438100");
        assert_eq!(found.geometry(), Some("100,50 1920x1080".into()));

        let zero_size = HyprWindow { class: "x".into(), title: "y".into(), at: [0, 0], size: [0, 0] };
        assert_eq!(zero_size.geometry(), None);
    }

    #[tokio::test]
    async fn wayland_kill_switch_blocks_tier3_before_dispatch() {
        let ks = KillSwitch::new();
        ks.trip();
        let backend = WaylandComputer::new(ks);

        for act in [
            ComputerAction::KeyTap { window: "VRChat".into(), key: "space".into() },
            ComputerAction::TypeText { window: "VRChat".into(), text: "hi".into() },
            ComputerAction::MouseClick { window: "VRChat".into(), x: 10, y: 20 },
        ] {
            let err = backend.execute(&act).await.unwrap_err();
            assert!(err.to_string().contains("kill switch"), "unexpected error: {err}");
        }
    }

    #[test]
    fn base64_encodes_standard_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }
}
