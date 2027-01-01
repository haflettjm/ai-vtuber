//! Remembers whether Nova was in a Mumble call, so a restart or a dropped connection
//! brings her back. The server password is never written here, only that one was needed.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// Where the last call is remembered.
pub const PATH: &str = "data/mumble/call.json";
/// A call that lasted this long starts the waits over when it drops.
pub const STEADY: Duration = Duration::from_secs(60);
const LONGEST_WAIT_S: u64 = 60;

/// Shown when she cannot come back by herself, because passwords are not saved.
pub const NEEDS_PASSWORD: &str =
    "This server needs a password, and Nova never saves it. Enter it and press Connect to rejoin the call.";

/// Whether she was in a Mumble call when the program ended.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastCall {
    /// True from joining until someone disconnects her on purpose.
    pub connected: bool,
    /// The server asked for a password, so she cannot join alone.
    pub needed_password: bool,
}

impl LastCall {
    /// A missing or damaged file means she was not in a call.
    pub fn load(path: &Path) -> Self {
        match std::fs::read(path) {
            Ok(data) => serde_json::from_slice(&data).unwrap_or_else(|e| {
                eprintln!("Ignoring {}: {e}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    /// Writes the file, and its folder when that is missing.
    pub fn save(&self, path: &Path) -> Result<()> {
        crate::mumble::write_private(path, &serde_json::to_vec_pretty(self)?).context("saving the last Mumble call")
    }
}

/// How the replacement process should go back to the call. Handed over in its environment.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rejoin {
    /// Attempts in a row that did not lead to a steady call.
    pub tries: u32,
    /// Do not try by herself: tell this to the operator and wait for Connect.
    pub hold: Option<String>,
    /// Why the last attempt failed.
    pub last_error: Option<String>,
}

/// At once, then 5, 10, 20, 40 and from there every 60 seconds. Mumble servers ban an
/// address for a while after ten attempts in two minutes, so never go much faster.
pub fn wait(tries: u32) -> Duration {
    match tries {
        0 => Duration::ZERO,
        n => Duration::from_secs((5u64 << (n - 1).min(5)).min(LONGEST_WAIT_S)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_grow_and_stay_bounded() {
        let waits: Vec<u64> = (0..7).map(|n| wait(n).as_secs()).collect();
        assert_eq!(waits, [0, 5, 10, 20, 40, 60, 60]);
        assert_eq!(wait(u32::MAX).as_secs(), 60);
    }

    #[test]
    fn last_call_survives_a_restart_and_damage_means_not_connected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mumble/call.json");
        assert!(!LastCall::load(&path).connected);
        let call = LastCall { connected: true, needed_password: true };
        call.save(&path).unwrap();
        assert_eq!(LastCall::load(&path), call);
        std::fs::write(&path, b"{\"connected\":").unwrap();
        assert!(!LastCall::load(&path).connected);
    }
}
