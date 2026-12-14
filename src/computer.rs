//! Permission-tiered computer interaction: typed actions, deterministic policy,
//! kill switch, and DryRunComputer backend. No dependency on brain or llm.

use anyhow::Result;
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[repr(u8)]
pub enum Tier {
    Tier0 = 0,
    Tier1 = 1,
    Tier2 = 2,
    Tier3 = 3,
    Tier4 = 4,
}

impl Tier {
    pub fn as_u8(self) -> u8 {
        self as u8
    }

    pub fn as_i64(self) -> i64 {
        self as i64
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ComputerAction {
    Emote { emotion: String },
    Clock,
    ActiveWindow,
    Recall { query: String },
    OscParam { name: String, value: f32 },
    ObsScene { scene: String },
    KeyTap { window: String, key: String },
    TypeText { window: String, text: String },
    MouseClick { window: String, x: i32, y: i32 },
    OpenPath { path: String },
    ShellNote { cmd: String },
}

impl ComputerAction {
    pub fn tier(&self) -> Tier {
        match self {
            Self::Emote { .. } => Tier::Tier0,
            Self::Clock | Self::ActiveWindow | Self::Recall { .. } => Tier::Tier1,
            Self::OscParam { .. } | Self::ObsScene { .. } => Tier::Tier2,
            Self::KeyTap { .. } | Self::TypeText { .. } | Self::MouseClick { .. } => Tier::Tier3,
            Self::OpenPath { .. } | Self::ShellNote { .. } => Tier::Tier4,
        }
    }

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

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ComputerConfig {
    pub enabled: bool,
    pub backend: String,
    pub allow_tier2_bridges: bool,
    pub allow_targets: Vec<String>,
    pub allow_tier3_input: bool,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PolicyDecision {
    Allow,
    Deny(String),
    NeedsApproval(String),
}

#[derive(Debug, Clone)]
pub struct Policy {
    cfg: ComputerConfig,
}

impl Policy {
    pub fn new(cfg: ComputerConfig) -> Self {
        Self { cfg }
    }

    pub fn config(&self) -> &ComputerConfig {
        &self.cfg
    }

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

#[derive(Debug, Clone, Default)]
pub struct KillSwitch(Arc<AtomicBool>, tokio::sync::watch::Sender<()>);

impl KillSwitch {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn trips(&self) -> tokio::sync::watch::Receiver<()> {
        self.1.subscribe()
    }

    pub fn trip(&self) {
        self.0.store(true, Ordering::SeqCst);
        self.1.send_replace(());
    }

    pub fn clear(&self) {
        self.0.store(false, Ordering::SeqCst);
    }

    pub fn is_tripped(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

pub trait ComputerBackend: Send + Sync {
    fn execute(&self, action: &ComputerAction) -> BoxFuture<'_, Result<String>>;
}

#[derive(Default)]
pub struct DryRunComputer {
    recorded: Mutex<Vec<ComputerAction>>,
}

impl DryRunComputer {
    pub fn new() -> Self {
        Self::default()
    }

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
}
