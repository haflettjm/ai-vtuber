//! Local desktop avatar launcher. Runs `project-nova` directly on this client
//! display with `NOVA_URL` pointed at the connected backend, or falls back to
//! `POST /avatar/desktop` on the backend when no local binary or display exists.
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

#[derive(Default)]
pub struct LocalDesktopAvatar {
    child: Option<Child>,
}

pub enum ToggleOutcome {
    LocalToggled { running: bool, note: String },
    UseRemote,
}

fn find_local_binary() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(env_bin) = std::env::var_os("NOVA_DESKTOP_BIN") {
        candidates.push(PathBuf::from(env_bin));
    }
    candidates.push(PathBuf::from("desktop-app/project-nova"));
    candidates.push(PathBuf::from("theater/src-tauri/target/release/project-nova-desktop"));
    candidates.into_iter().find(|p| p.is_file())
}

fn has_local_display() -> bool {
    std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

impl LocalDesktopAvatar {
    fn reap(&mut self) {
        if let Some(child) = self.child.as_mut()
            && matches!(child.try_wait(), Ok(Some(_)) | Err(_))
        {
            self.child = None;
        }
    }

    pub fn is_local_running(&mut self) -> bool {
        self.reap();
        self.child.is_some()
    }

    pub fn toggle(&mut self, backend_url: &str) -> ToggleOutcome {
        self.reap();
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
            return ToggleOutcome::LocalToggled {
                running: false,
                note: "Stopped local desktop avatar".into(),
            };
        }
        let Some(bin) = find_local_binary() else {
            return ToggleOutcome::UseRemote;
        };
        if !has_local_display() {
            return ToggleOutcome::UseRemote;
        }
        match Command::new(&bin)
            .env("NOVA_URL", backend_url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => {
                self.child = Some(child);
                ToggleOutcome::LocalToggled {
                    running: true,
                    note: format!("Spawned local {} ({backend_url})", bin.display()),
                }
            }
            Err(e) => ToggleOutcome::LocalToggled {
                running: false,
                note: format!("Local desktop avatar failed: {e}"),
            },
        }
    }
}
