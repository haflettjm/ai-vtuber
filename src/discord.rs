//! App-owned experimental Discord voice adapter. The bot token is never persisted.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

const DIR: &str = "data/discord";

/// Where to join. Saved in `data/discord/settings.json`; the bot token never is.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default, deny_unknown_fields)]
pub struct DiscordSettings {
    /// Id of the server, a number as Discord shows it.
    pub guild_id: String,
    /// Id of the voice channel.
    pub channel_id: String,
}

impl DiscordSettings {
    /// Checks the form of the ids, not whether they exist.
    pub fn validate(&self) -> Result<()> {
        for (label, id) in [("guild", &self.guild_id), ("voice channel", &self.channel_id)] {
            if id.is_empty() || !id.bytes().all(|c| c.is_ascii_digit()) || id.parse::<u64>().ok().filter(|n| *n > 0).is_none() {
                bail!("Discord {label} ID must be a positive numeric ID");
            }
        }
        Ok(())
    }
    /// A missing file gives the defaults; a broken one is an error.
    pub fn load() -> Result<Self> { Self::load_from(Path::new(DIR)) }
    /// Saves for the next start, readable by this user only.
    pub fn save(&self) -> Result<()> { self.save_to(Path::new(DIR)) }

    fn load_from(dir: &Path) -> Result<Self> {
        match std::fs::read(dir.join("settings.json")) {
            Ok(data) => serde_json::from_slice(&data).context("reading Discord settings"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).context("reading Discord settings"),
        }
    }
    fn save_to(&self, dir: &Path) -> Result<()> {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        self.validate()?;
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
        let temp = dir.join(format!(".settings-{}-{nonce}.tmp", std::process::id()));
        let result = (|| -> Result<()> {
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
            file.write_all(&serde_json::to_vec_pretty(self)?)?;
            file.sync_all()?;
            std::fs::rename(&temp, dir.join("settings.json"))?;
            Ok(())
        })();
        if result.is_err() { let _ = std::fs::remove_file(&temp); }
        result.context("saving Discord settings")
    }
}

#[derive(Deserialize)]
struct Ready { source: Option<String>, sink: Option<String>, error: Option<String> }

/// A running bridge program, with Nova in the voice channel.
pub struct DiscordConnection {
    /// PipeWire device with what the others say.
    pub source: String,
    /// PipeWire device that plays into the call.
    pub sink: String,
    child: Option<Child>,
}

impl DiscordConnection {
    /// Returns after the adapter reports that its connection and PipeWire routes are ready.
    pub async fn connect(settings: &DiscordSettings, token: &str) -> Result<Self> {
        let node = std::env::var_os("NOVA_DISCORD_NODE").unwrap_or_else(|| "node".into());
        Self::connect_using(settings, token, &node).await
    }

    async fn connect_using(settings: &DiscordSettings, token: &str, node: &std::ffi::OsStr) -> Result<Self> {
        settings.validate()?;
        if token.trim().is_empty() { bail!("Discord bot token is required"); }
        let mut command = Command::new(node);
        command.arg("scripts/discord/nova-discord.mjs")
            .args(["--guild", &settings.guild_id, "--channel", &settings.channel_id])
            .env("DISCORD_BOT_TOKEN", token)
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = command.spawn().context("starting Discord bridge; install scripts/discord dependencies with npm ci")?;
        let stdout = child.stdout.take().context("opening Discord bridge status")?;
        let mut connection = Self { source: String::new(), sink: String::new(), child: Some(child) };
        let mut lines = BufReader::new(stdout).lines();
        let result = async {
            let line = tokio::time::timeout(Duration::from_secs(35), lines.next_line()).await
                .context("Discord connection timed out")??.context("Discord bridge stopped before connecting; check Node 22.12+ and install scripts/discord dependencies with npm ci")?;
            let response: Ready = serde_json::from_str(&line).context("invalid Discord bridge status")?;
            if let Some(error) = response.error {
                let redacted = error.replace(token, "[redacted]");
                bail!("Discord connection failed: {redacted}");
            }
            let source = response.source.filter(|s| !s.is_empty()).context("Discord bridge did not provide an input device")?;
            let sink = response.sink.filter(|s| !s.is_empty()).context("Discord bridge did not provide an output device")?;
            Ok::<_, anyhow::Error>((source, sink))
        }.await;
        match result {
            Ok((source, sink)) => { connection.source = source; connection.sink = sink; Ok(connection) }
            Err(e) => { connection.stop().await; Err(e) }
        }
    }
    /// Whether the bridge program is still alive. It ends when the call does.
    pub fn is_running(&mut self) -> bool {
        self.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }
    /// Leaves the call. The bridge gets 8 seconds to clean up and is then killed.
    pub async fn stop(mut self) {
        if let Some(mut child) = self.child.take() {
            signal_child(&mut child);
            if !matches!(tokio::time::timeout(Duration::from_secs(8), child.wait()).await, Ok(Ok(_))) {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
        }
    }
}

// Asks the program to end, so that it can remove its audio devices.
fn signal_child(child: &mut Child) {
    if !matches!(child.try_wait(), Ok(None)) { return; }
    if let Some(id) = child.id() {
        let sent = std::process::Command::new("kill").args(["-TERM", &id.to_string()])
            .stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
        if !sent { let _ = child.start_kill(); }
    }
}

impl Drop for DiscordConnection {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() { signal_child(child); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn validate_ids_and_reject_invalid() {
        let good = DiscordSettings { guild_id: "123456789012345678".into(), channel_id: "123456789012345679".into() };
        assert!(good.validate().is_ok());
        for id in ["", "0", "1 2", "-1", "1a", "18446744073709551616"] {
            let mut bad = good.clone(); bad.channel_id = id.into();
            assert!(bad.validate().is_err(), "accepted {id:?}");
        }
    }

    #[test]
    fn settings_persist_only_ids_with_private_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let settings = DiscordSettings { guild_id: "123".into(), channel_id: "456".into() };
        settings.save_to(dir.path()).unwrap();
        assert_eq!(DiscordSettings::load_from(dir.path()).unwrap(), settings);
        let file = dir.path().join("settings.json");
        let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 2);
        assert!(value.get("token").is_none());
        assert_eq!(std::fs::metadata(file).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[tokio::test]
    async fn startup_error_is_redacted_and_helper_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("fake-node");
        std::fs::write(&helper, "#!/bin/sh\nprintf '{\"error\":\"bad %s\"}\\n' \"$DISCORD_BOT_TOKEN\"\n").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let settings = DiscordSettings { guild_id: "123".into(), channel_id: "456".into() };
        let result = DiscordConnection::connect_using(&settings, "secret-value", helper.as_os_str()).await;
        let error = match result { Ok(_) => panic!("unexpected success"), Err(e) => e.to_string() };
        assert!(error.contains("[redacted]"));
        assert!(!error.contains("secret-value"));
    }
}
