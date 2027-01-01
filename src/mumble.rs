//! App-owned Mumble connection and persistent bot identity.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStdout, Command};

const DIR: &str = "data/mumble";
/// Longest line accepted from the bridge; a full call of long names is far below this.
const LINE_MAX: usize = 64 * 1024;

/// How to reach the server. Saved in `data/mumble/settings.json`, readable by this user only.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct MumbleSettings {
    pub host: String,
    pub port: u16,
    /// Name she goes by in the call.
    pub username: String,
    /// Channel to join; empty for the one the server chooses.
    pub channel: String,
    /// Certificate file to check the server with; empty for the system's own list.
    pub ca_file: String,
    /// Do not check the server's certificate. Cannot be combined with `ca_file`.
    pub insecure: bool,
}

impl Default for MumbleSettings {
    fn default() -> Self {
        Self { host: String::new(), port: 64738, username: "Nova".into(), channel: String::new(), ca_file: String::new(), insecure: false }
    }
}

impl MumbleSettings {
    /// A missing file gives the defaults; a broken one is an error.
    ///
    /// Settings intentionally contain no password; that remains in memory only.
    pub fn load() -> Result<Self> { Self::load_from(Path::new(DIR)) }
    /// Saves for the next start.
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
        write_private(&dir.join("settings.json"), &serde_json::to_vec_pretty(self)?).context("saving Mumble settings")
    }
}

/// Replaces a file in one step, readable only by this user. A failure leaves the old one.
pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let temp = dir.join(format!(".saving-{}-{}.tmp", std::process::id(), nonce()));
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
        file.write_all(data)?;
        file.sync_all()?;
        std::fs::rename(&temp, path)
    })();
    if result.is_err() { let _ = std::fs::remove_file(&temp); }
    result.with_context(|| format!("writing {}", path.display()))
}

// Makes names of temporary files unique.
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

// The first line from the bridge: devices when it worked, an error when not.
#[derive(Deserialize)]
struct Ready {
    source: Option<String>,
    sink: Option<String>,
    error: Option<String>,
    kind: Option<String>,
}

/// The server refused the password, or wants one that was not given.
#[derive(Debug)]
pub struct WrongPassword;

impl std::fmt::Display for WrongPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("the server did not accept the password") }
}

impl std::error::Error for WrongPassword {}

/// The next line from the bridge, or None when it is gone. Lines over LINE_MAX are
/// skipped without being kept, and bad bytes never stop the reading: a bridge whose
/// output nobody reads would block.
async fn next_line(reader: &mut (impl AsyncBufRead + Unpin)) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() { return Ok(None); }
        let end = chunk.iter().position(|b| *b == b'\n');
        let part = &chunk[..end.unwrap_or(chunk.len())];
        if line.len() + part.len() > LINE_MAX { too_long = true; line.clear(); }
        if !too_long { line.extend_from_slice(part); }
        let used = end.map_or(chunk.len(), |i| i + 1);
        reader.consume(used);
        if end.is_some() {
            if !too_long { return Ok(Some(String::from_utf8_lossy(&line).into_owned())); }
            too_long = false;
        }
    }
}

/// A running bridge program, with Nova in the call.
pub struct MumbleConnection {
    /// PipeWire device with what the others say.
    pub source: String,
    /// PipeWire device that plays into the call.
    pub sink: String,
    /// Her camera in this call.
    pub video: std::sync::Arc<crate::video::VideoLink>,
    child: Option<Child>,
    // What the bridge writes, until `report_to` takes it.
    lines: Option<BufReader<ChildStdout>>,
    /// Set when someone removed Nova from the server, with what they said.
    removed: Arc<Mutex<Option<String>>>,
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
        command.arg("--").arg(&settings.host).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        if let Some(password) = password { command.env("MUMBLE_PASSWORD", password); }
        else { command.env_remove("MUMBLE_PASSWORD"); }
        // The helper performs orderly cleanup on SIGTERM. Do not use kill_on_drop (SIGKILL).
        let mut child = command.spawn().context("starting Mumble bridge; install its Python dependencies or set NOVA_MUMBLE_PYTHON")?;
        let stdout = child.stdout.take().context("opening Mumble bridge status")?;
        let video = crate::video::VideoLink::new(child.stdin.take().context("opening Mumble bridge input")?);
        let mut connection = Self { video, source: String::new(), sink: String::new(), child: Some(child), lines: None, removed: Default::default() };
        let mut lines = BufReader::new(stdout);
        let line = tokio::time::timeout(Duration::from_secs(30), next_line(&mut lines)).await
            .context("Mumble connection timed out")??.context("Mumble bridge stopped before connecting")?;
        let response: Ready = serde_json::from_str(&line).context("invalid Mumble bridge status")?;
        if response.kind.as_deref() == Some("password") { return Err(WrongPassword.into()); }
        if let Some(error) = response.error { bail!("Mumble connection failed: {error}"); }
        connection.source = response.source.filter(|s| !s.is_empty()).context("Mumble bridge did not provide an input device")?;
        connection.sink = response.sink.filter(|s| !s.is_empty()).context("Mumble bridge did not provide an output device")?;
        connection.lines = Some(lines);
        Ok(connection)
    }

    /// Keeps `voices` up to date with who is in the call and who is talking.
    pub fn report_to(&mut self, voices: std::sync::Arc<crate::call_voices::CallVoices>) {
        let Some(mut lines) = self.lines.take() else { return };
        let removed = self.removed.clone();
        let video = std::sync::Arc::downgrade(&self.video);
        tokio::spawn(async move {
            while let Ok(Some(line)) = next_line(&mut lines).await {
                if let Ok(Ready { error: Some(error), kind: Some(kind), .. }) = serde_json::from_str(&line) {
                    if kind == "removed" { *removed.lock().unwrap() = Some(error); }
                    continue;
                }
                if let Ok(report) = serde_json::from_str(&line) { voices.report(report); }
                if let (Ok(report), Some(video)) = (serde_json::from_str(&line), video.upgrade()) { video.heard(report).await; }
            }
        });
    }

    /// Why the call ended, if someone ended it for her. Waits briefly for the bridge to say so.
    pub async fn removed(&mut self) -> Option<String> {
        for _ in 0..30 {
            if !self.is_running() { break; }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.removed.lock().unwrap().clone()
    }

    #[cfg(test)]
    pub(crate) fn fake(command: &str) -> Self {
        let mut child = Command::new("sh").args(["-c", command]).stdin(Stdio::null()).stdout(Stdio::piped()).spawn().unwrap();
        let lines = child.stdout.take().map(BufReader::new);
        Self { video: crate::video::VideoLink::new(tokio::io::sink()), source: "fake_source".into(), sink: "fake_sink".into(), child: Some(child), lines, removed: Default::default() }
    }

    /// Whether the bridge program is still alive. It ends when the call does.
    pub fn is_running(&mut self) -> bool {
        self.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    /// Leaves the call. The bridge gets 8 seconds to clean up and is then killed.
    pub async fn stop(mut self) {
        self.video.stop().await;
        if let Some(mut child) = self.child.take() {
            signal_child(&mut child);
            if tokio::time::timeout(Duration::from_secs(8), child.wait()).await.is_err() {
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
    async fn bridge_lines_are_bounded_and_bad_ones_do_not_stop_the_reading() {
        let mut input = b"\xff\xfe not text\n".to_vec();
        input.extend(vec![b'x'; LINE_MAX * 3]);
        input.extend(b"\n{\"heard\":[]}\nhalf a line");
        let mut reader = BufReader::with_capacity(1000, input.as_slice());
        assert!(next_line(&mut reader).await.unwrap().unwrap().ends_with("not text"));
        assert_eq!(next_line(&mut reader).await.unwrap().unwrap(), "{\"heard\":[]}");
        assert!(next_line(&mut reader).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn reports_go_on_after_garbage_and_a_removal_is_noticed() {
        let voices: Arc<crate::call_voices::CallVoices> = Default::default();
        let mut c = MumbleConnection::fake(
            r#"echo '{"people":7}'; echo nonsense; echo '{"people":[{"name":"Al"}]}'; echo '{"error":"spam","kind":"removed"}'"#);
        c.report_to(voices.clone());
        assert_eq!(c.removed().await.as_deref(), Some("spam"));
        assert_eq!(voices.people().len(), 1);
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
