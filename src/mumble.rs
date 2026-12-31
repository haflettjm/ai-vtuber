//! App-owned Mumble connection and persistent bot identity.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

const DIR: &str = "data/mumble";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct MumbleSettings {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub channel: String,
    pub ca_file: String,
    pub insecure: bool,
}

impl Default for MumbleSettings {
    fn default() -> Self {
        Self { host: String::new(), port: 64738, username: "Nova".into(), channel: String::new(), ca_file: String::new(), insecure: false }
    }
}

impl MumbleSettings {
    /// Settings intentionally contain no password; that remains in memory only.
    pub fn load() -> Result<Self> { Self::load_from(Path::new(DIR)) }
    pub fn save(&self) -> Result<()> { self.save_to(Path::new(DIR)) }

    fn load_from(dir: &Path) -> Result<Self> {
        match std::fs::read(dir.join("settings.json")) {
            Ok(data) => serde_json::from_slice(&data).context("reading Mumble settings"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).context("reading Mumble settings"),
        }
    }
    fn save_to(&self, dir: &Path) -> Result<()> {
        private_dir(dir)?;
        let path = dir.join("settings.json");
        let temp = dir.join(format!(".settings-{}-{}.tmp", std::process::id(), nonce()));
        let result = (|| -> Result<()> {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
            file.write_all(&serde_json::to_vec_pretty(self)?)?;
            file.sync_all()?;
            std::fs::rename(&temp, &path)?;
            Ok(())
        })();
        if result.is_err() { let _ = std::fs::remove_file(&temp); }
        result.context("saving Mumble settings")
    }
}

fn nonce() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos()
}

fn private_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

async fn validate_identity(cert: &Path, key: &Path) -> Result<()> {
    let cert_pub = Command::new("openssl").args(["x509", "-in"]).arg(cert)
        .args(["-pubkey", "-noout"]).stdin(Stdio::null()).output().await.context("checking Mumble certificate (openssl required)")?;
    let key_pub = Command::new("openssl").args(["pkey", "-in"]).arg(key)
        .arg("-pubout").stdin(Stdio::null()).output().await.context("checking Mumble private key (openssl required)")?;
    if !cert_pub.status.success() || !key_pub.status.success() || cert_pub.stdout != key_pub.stdout {
        bail!("Mumble certificate and private key are invalid or do not match; existing identity was preserved");
    }
    Ok(())
}

/// Create once; never replace either half of an existing or broken identity.
async fn identity(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    use std::os::unix::fs::PermissionsExt;
    private_dir(dir)?;
    let cert = dir.join("nova-cert.pem");
    let key = dir.join("nova-key.pem");
    match (cert.exists(), key.exists()) {
        (true, true) => {
            validate_identity(&cert, &key).await?;
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600))?;
            return Ok((cert, key));
        }
        (true, false) | (false, true) => bail!("Mumble identity is incomplete; existing certificate or key was preserved"),
        (false, false) => {}
    }
    let staging = dir.join(format!(".identity-{}-{}", std::process::id(), nonce()));
    std::fs::create_dir(&staging)?;
    std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700))?;
    let tmp_cert = staging.join("cert.pem");
    let tmp_key = staging.join("key.pem");
    let result = async {
        let status = Command::new("openssl").args(["req", "-x509", "-newkey", "rsa:2048", "-sha256", "-nodes", "-days", "3650", "-subj", "/CN=Nova", "-keyout"])
            .arg(&tmp_key).arg("-out").arg(&tmp_cert).stdout(Stdio::null()).stderr(Stdio::null())
            .status().await.context("creating Nova's Mumble identity (openssl required)")?;
        if !status.success() { bail!("could not create Nova's Mumble identity"); }
        std::fs::set_permissions(&tmp_key, std::fs::Permissions::from_mode(0o600))?;
        validate_identity(&tmp_cert, &tmp_key).await?;
        // hard_link is create-only, so concurrent starts cannot replace a certificate.
        std::fs::hard_link(&tmp_key, &key).context("saving Mumble private key without replacement")?;
        std::fs::hard_link(&tmp_cert, &cert).context("saving Mumble certificate without replacement")?;
        Ok::<(), anyhow::Error>(())
    }.await;
    let _ = std::fs::remove_dir_all(&staging);
    result?;
    Ok((cert, key))
}

#[derive(Deserialize)]
struct Ready {
    source: Option<String>,
    sink: Option<String>,
    error: Option<String>,
}

pub struct MumbleConnection {
    pub source: String,
    pub sink: String,
    child: Option<Child>,
}

impl MumbleConnection {
    /// Returns only after authentication, channel selection and both PipeWire routes are ready.
    pub async fn connect(settings: &MumbleSettings, password: Option<&str>) -> Result<Self> {
        if settings.host.trim().is_empty() || settings.username.trim().is_empty() || settings.port == 0 {
            bail!("Mumble server, port and username are required");
        }
        if settings.insecure && !settings.ca_file.trim().is_empty() {
            bail!("choose either a server CA certificate or disabled certificate verification");
        }
        let (cert, key) = identity(Path::new(DIR)).await?;
        let python = std::env::var_os("NOVA_MUMBLE_PYTHON")
            .unwrap_or_else(|| "data/mumble-venv/bin/python".into());
        let mut command = Command::new(python);
        command.arg("scripts/mumble/nova_mumble.py").arg("--managed")
            .args(["--port", &settings.port.to_string(), "--username", &settings.username])
            .arg("--cert-file").arg(cert).arg("--key-file").arg(key);
        if !settings.channel.trim().is_empty() { command.arg("--channel").arg(&settings.channel); }
        if !settings.ca_file.trim().is_empty() { command.arg("--ca-file").arg(&settings.ca_file); }
        if settings.insecure { command.arg("--insecure"); }
        command.arg("--").arg(&settings.host).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        if let Some(password) = password { command.env("MUMBLE_PASSWORD", password); }
        else { command.env_remove("MUMBLE_PASSWORD"); }
        // The helper performs orderly cleanup on SIGTERM. Do not use kill_on_drop (SIGKILL).
        let mut child = command.spawn().context("starting Mumble bridge; install its Python dependencies or set NOVA_MUMBLE_PYTHON")?;
        let stdout = child.stdout.take().context("opening Mumble bridge status")?;
        let mut connection = Self { source: String::new(), sink: String::new(), child: Some(child) };
        let mut lines = BufReader::new(stdout).lines();
        let line = tokio::time::timeout(Duration::from_secs(30), lines.next_line()).await
            .context("Mumble connection timed out")??.context("Mumble bridge stopped before connecting")?;
        let response: Ready = serde_json::from_str(&line).context("invalid Mumble bridge status")?;
        if let Some(error) = response.error { bail!("Mumble connection failed: {error}"); }
        connection.source = response.source.filter(|s| !s.is_empty()).context("Mumble bridge did not provide an input device")?;
        connection.sink = response.sink.filter(|s| !s.is_empty()).context("Mumble bridge did not provide an output device")?;
        Ok(connection)
    }

    pub fn is_running(&mut self) -> bool {
        self.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    pub async fn stop(mut self) {
        if let Some(mut child) = self.child.take() {
            signal_child(&mut child);
            if tokio::time::timeout(Duration::from_secs(8), child.wait()).await.is_err() {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
        }
    }
}

fn signal_child(child: &mut Child) {
    if !matches!(child.try_wait(), Ok(None)) { return; }
    if let Some(id) = child.id() {
        let sent = std::process::Command::new("kill").args(["-TERM", &id.to_string()])
            .stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
        if !sent { let _ = child.start_kill(); }
    }
}

impl Drop for MumbleConnection {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() { signal_child(child); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_without_password() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = MumbleSettings { host: "voice.example.org".into(), username: "NovaBot".into(), ..Default::default() };
        cfg.save_to(dir.path()).unwrap();
        assert_eq!(MumbleSettings::load_from(dir.path()).unwrap(), cfg);
        assert!(!std::fs::read_to_string(dir.path().join("settings.json")).unwrap().contains("password"));
    }

    #[tokio::test]
    async fn identity_is_stable_and_partial_or_corrupt_identity_is_preserved() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (cert, key) = identity(dir.path()).await.unwrap();
        let original = std::fs::read(&cert).unwrap();
        assert_eq!(std::fs::metadata(&key).unwrap().permissions().mode() & 0o777, 0o600);
        identity(dir.path()).await.unwrap();
        assert_eq!(std::fs::read(&cert).unwrap(), original);
        std::fs::remove_file(&key).unwrap();
        assert!(identity(dir.path()).await.is_err());
        assert_eq!(std::fs::read(&cert).unwrap(), original);
        std::fs::write(&key, b"bad key").unwrap();
        assert!(identity(dir.path()).await.is_err());
        assert_eq!(std::fs::read(&key).unwrap(), b"bad key");
    }
}
