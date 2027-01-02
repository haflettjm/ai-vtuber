//! Local desktop avatar launcher. Runs `project-nova` directly on this client
//! display with `NOVA_URL` pointed at the local gateway origin, or signals the
//! gateway to proxy `/avatar/desktop` upstream when no local binary or display exists.
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

#[derive(Default)]
pub struct LocalDesktopAvatar {
    child: Option<Child>,
}

pub fn find_local_binary() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(env_bin) = std::env::var_os("NOVA_DESKTOP_BIN") {
        candidates.push(PathBuf::from(env_bin));
    }
    candidates.push(PathBuf::from("desktop-app/project-nova"));
    candidates.push(PathBuf::from("theater/src-tauri/target/release/project-nova-desktop"));
    candidates.into_iter().find(|p| p.is_file())
}

pub fn has_local_display() -> bool {
    std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

pub fn can_run_locally() -> bool {
    find_local_binary().is_some() && has_local_display()
}

impl LocalDesktopAvatar {
    fn reap(&mut self) {
        if let Some(child) = self.child.as_mut()
            && matches!(child.try_wait(), Ok(Some(_)) | Err(_))
        {
            self.child = None;
        }
    }

    pub fn status(&mut self) -> Value {
        self.reap();
        let (running, mode, pid) = match self.child.as_ref() {
            Some(child) => (true, "desktop-app", Some(child.id())),
            None => (false, "none", None),
        };
        json!({
            "running": running,
            "mode": mode,
            "pid": pid,
            "binary_ready": find_local_binary().is_some(),
            "display": has_local_display(),
        })
    }

    pub fn set(&mut self, gateway_origin: &str, want: Option<bool>) -> Result<Value, String> {
        self.reap();
        let running = self.child.is_some();
        let target = want.unwrap_or(!running);
        if !target {
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
            return Ok(self.status());
        }
        if running {
            return Ok(self.status());
        }
        let Some(bin) = find_local_binary() else {
            return Err("Local desktop avatar binary not found. Run scripts/build-desktop.sh.".into());
        };
        if !has_local_display() {
            return Err("No local display (DISPLAY/WAYLAND_DISPLAY) available.".into());
        }
        let child = Command::new(&bin)
            .env("NOVA_URL", gateway_origin)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not spawn desktop avatar {}: {e}", bin.display()))?;
        self.child = Some(child);
        Ok(self.status())
    }
}
