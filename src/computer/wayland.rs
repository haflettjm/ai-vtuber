//! Wayland and Hyprland backend for active-window inspection, screenshot capture, and Tier 3 input.

use super::{ComputerAction, ComputerBackend, KillSwitch};
use anyhow::{bail, Result};
use futures::future::BoxFuture;
use serde::Deserialize;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::process::Command;

/// Parsed subset of `hyprctl activewindow -j` or `hyprctl clients -j` entries.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct HyprWindow {
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub at: [i32; 2],
    #[serde(default)]
    pub size: [i32; 2],
}

impl HyprWindow {
    /// Returns `class | title` for status strings and logs.
    pub fn display(&self) -> String {
        format!("{} | {}", self.class, self.title)
    }

    /// Case-insensitive substring match against window class or title.
    pub fn matches_hint(&self, hint: &str) -> bool {
        let needle = hint.trim().to_lowercase();
        if needle.is_empty() {
            return true;
        }
        self.class.to_lowercase().contains(&needle) || self.title.to_lowercase().contains(&needle)
    }

    /// Formats `X,Y WxH` for `grim -g`, or `None` when dimensions are missing.
    pub fn geometry(&self) -> Option<String> {
        if self.size[0] <= 0 || self.size[1] <= 0 {
            return None;
        }
        Some(format!(
            "{},{} {}x{}",
            self.at[0], self.at[1], self.size[0], self.size[1]
        ))
    }
}

/// Returns true when a Wayland or Hyprland session appears to be present.
pub fn has_wayland_env() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some_and(|v| !v.is_empty())
}

/// Parses one JSON window object from `hyprctl activewindow -j`.
pub fn parse_active_window(json: &str) -> Option<HyprWindow> {
    let win: HyprWindow = serde_json::from_str(json).ok()?;
    if win.class.is_empty() && win.title.is_empty() {
        return None;
    }
    Some(win)
}

/// Parses the JSON array from `hyprctl clients -j`.
pub fn parse_clients(json: &str) -> Vec<HyprWindow> {
    serde_json::from_str::<Vec<HyprWindow>>(json).unwrap_or_default()
}

/// Finds the first client window matching `hint`.
pub fn find_window_by_hint<'a>(clients: &'a [HyprWindow], hint: &str) -> Option<&'a HyprWindow> {
    clients.iter().find(|w| w.matches_hint(hint))
}

/// Standard base64 encoder with `=` padding.
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

async fn hyprctl_json(args: &[&str]) -> Option<String> {
    let output = Command::new("hyprctl").args(args).output().await.ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

async fn probe_active_window() -> Option<HyprWindow> {
    let raw = hyprctl_json(&["activewindow", "-j"]).await?;
    parse_active_window(&raw)
}

/// Captures a JPEG screenshot of the matching window (or active window when `window_hint` is empty).
/// Returns `Ok(None)` cleanly when headless or when Wayland capture tools are unavailable.
pub async fn capture_window_frame(window_hint: Option<&str>) -> Result<Option<String>> {
    if !has_wayland_env() {
        return Ok(None);
    }
    let target = match window_hint.map(str::trim).filter(|s| !s.is_empty()) {
        Some(hint) => {
            let Some(raw) = hyprctl_json(&["clients", "-j"]).await else {
                return Ok(None);
            };
            let clients = parse_clients(&raw);
            find_window_by_hint(&clients, hint).cloned()
        }
        None => probe_active_window().await,
    };
    let Some(geom) = target.and_then(|w| w.geometry()) else {
        return Ok(None);
    };
    let output = match Command::new("grim")
        .args(["-g", &geom, "-t", "jpeg", "-q", "72", "-"])
        .output()
        .await
    {
        Ok(out) => out,
        Err(_) => return Ok(None),
    };
    if !output.status.success() || output.stdout.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!(
        "data:image/jpeg;base64,{}",
        encode_base64(&output.stdout)
    )))
}

async fn run_tool(bin: &str, args: &[&str], install_hint: &str) -> Result<String> {
    let output = Command::new(bin).args(args).output().await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            anyhow::anyhow!("missing required tool `{bin}` ({install_hint})")
        } else {
            anyhow::anyhow!("failed to run `{bin}`: {e}")
        }
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("`{bin}` exited with {}: {}", output.status, stderr.trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Wayland/Hyprland computer backend with strict active-window verification and kill-switch re-check.
pub struct WaylandComputer {
    kill: KillSwitch,
}

impl WaylandComputer {
    pub fn new(kill: KillSwitch) -> Self {
        Self { kill }
    }

    fn ensure_not_killed(&self) -> Result<()> {
        if self.kill.is_tripped() {
            bail!("kill switch active");
        }
        Ok(())
    }

    async fn verify_active_window(&self, expected: &str) -> Result<HyprWindow> {
        let Some(win) = probe_active_window().await else {
            bail!("cannot verify active window for `{expected}` (hyprctl unavailable or no active window)");
        };
        if !win.matches_hint(expected) {
            bail!(
                "active window `{}` does not match target `{expected}`",
                win.display()
            );
        }
        Ok(win)
    }
}

impl ComputerBackend for WaylandComputer {
    fn execute(&self, action: &ComputerAction) -> BoxFuture<'_, Result<String>> {
        let action = action.clone();
        Box::pin(async move {
            match action {
                ComputerAction::Clock => {
                    let secs = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    Ok(format!("unix:{secs}"))
                }
                ComputerAction::ActiveWindow => Ok(match probe_active_window().await {
                    Some(w) => w.display(),
                    None => "wayland:no-active-window".into(),
                }),
                ComputerAction::KeyTap { window, key } => {
                    self.ensure_not_killed()?;
                    self.verify_active_window(&window).await?;
                    self.ensure_not_killed()?;
                    run_tool("wtype", &["-k", &key], "install wtype for Wayland key input").await?;
                    Ok(format!("wayland: key_tap {key} in {window}"))
                }
                ComputerAction::TypeText { window, text } => {
                    self.ensure_not_killed()?;
                    self.verify_active_window(&window).await?;
                    self.ensure_not_killed()?;
                    run_tool("wtype", &["--", &text], "install wtype for Wayland text input").await?;
                    Ok(format!("wayland: type_text ({} chars) in {window}", text.chars().count()))
                }
                ComputerAction::MouseClick { window, x, y } => {
                    self.ensure_not_killed()?;
                    let win = self.verify_active_window(&window).await?;
                    let abs_x = win.at[0].saturating_add(x);
                    let abs_y = win.at[1].saturating_add(y);
                    self.ensure_not_killed()?;
                    run_tool(
                        "hyprctl",
                        &["dispatch", "movecursor", &abs_x.to_string(), &abs_y.to_string()],
                        "ensure Hyprland hyprctl is installed and running",
                    )
                    .await?;
                    self.ensure_not_killed()?;
                    run_tool(
                        "ydotool",
                        &["click", "0xC0"],
                        "install ydotool and start ydotoold for Wayland mouse clicks",
                    )
                    .await?;
                    Ok(format!("wayland: mouse_click ({abs_x},{abs_y}) in {window}"))
                }
                other => Ok(format!("wayland: unsupported {}", other.kind())),
            }
        })
    }
}
