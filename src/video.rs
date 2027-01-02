//! Nova's camera in a Mumble call. A hidden browser draws the avatar page and encodes it; each
//! picture comes in through the console's local server and goes on to the Mumble bridge, which
//! sends it as Nova's own video. Always off when a call starts, like a camera.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::process::{Child, Command};

/// When the last picture went out, in milliseconds since the start. 0: the camera is off.
static LAST_PICTURE: AtomicU64 = AtomicU64::new(0);

/// Whether people in the call can see her right now.
pub(crate) fn live() -> bool {
    let last = LAST_PICTURE.load(Ordering::Relaxed);
    last > 0 && crate::events::now() - last as f64 / 1000.0 < NEXT_PICTURE.as_secs_f64()
}

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FPS: u32 = 30;
// Bits per second.
const BITRATE: u32 = 2_500_000;
/// Loading the avatar can take a while; a running one never pauses this long.
const FIRST_PICTURE: Duration = Duration::from_secs(60);
const NEXT_PICTURE: Duration = Duration::from_secs(30);
const MAX_AUTO_RESTARTS: u32 = 3;

/// The bridge's news about the stream.
#[derive(Debug, Default, Deserialize)]
pub struct Report {
    /// State of the stream as the bridge sees it, such as "refused". None: no news.
    pub video: Option<String>,
    /// The bridge's own words for the operator.
    #[serde(default)]
    pub reason: String,
    /// Someone just joined and needs a whole picture before the small changes.
    #[serde(default)]
    pub keyframe: bool,
}

/// The camera for the console.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct VideoStatus {
    /// Switched on, even when no picture has come yet.
    pub on: bool,
    /// "off", "starting" or "live".
    pub state: &'static str,
    /// For the operator; holds the reason when it stopped.
    pub message: String,
}

struct Shared {
    status: VideoStatus,
    /// Only the browser started for this stream knows it, so no other page can send pictures.
    token: String,
    last: Instant,
    pictures: u64,
}

/// Her camera in a Mumble call. A hidden browser draws the stage and sends the pictures back to
/// Nova, which passes them on to the bridge through `pipe`.
pub struct VideoLink {
    shared: Mutex<Shared>,
    keyframe: AtomicBool,
    pipe: Arc<tokio::sync::Mutex<Box<dyn AsyncWrite + Send + Unpin>>>,
    browser: tokio::sync::Mutex<Option<Child>>,
}

fn spawn_camera_browser(program: &str, port: u16, token: &str) -> Result<Child> {
    let profile = std::env::temp_dir().join("nova-camera");
    Command::new(program)
        // It only ever opens Nova's own page. The sandbox needs rights a container lacks.
        .args([
            "--headless=new", "--no-sandbox", "--disable-dev-shm-usage", "--mute-audio", "--no-first-run",
            "--disable-extensions", "--disable-background-networking", "--disable-sync",
            "--disable-background-timer-throttling", "--disable-renderer-backgrounding",
            "--disable-backgrounding-occluded-windows", "--disable-dbus",
            "--autoplay-policy=no-user-gesture-required", "--ignore-gpu-blocklist",
            "--use-gl=angle", "--use-angle=gl-egl", "--hide-scrollbars",
        ])
        .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
        .arg(format!("--window-size={WIDTH},{HEIGHT}"))
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg(format!("http://127.0.0.1:{port}{}#camera={token}", crate::stage::page()))
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .kill_on_drop(true).spawn()
        .with_context(|| format!("starting the browser that draws her ({program})"))
}

// The page must show this, so that no other page can send pictures into the call.
fn token() -> Result<String> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

impl VideoLink {
    /// The camera starts switched off.
    pub fn new(pipe: impl AsyncWrite + Send + Unpin + 'static) -> Arc<Self> {
        Arc::new(Self {
            shared: Mutex::new(Shared {
                status: VideoStatus { state: "off", ..Default::default() },
                token: String::new(), last: Instant::now(), pictures: 0,
            }),
            keyframe: AtomicBool::new(false),
            pipe: Arc::new(tokio::sync::Mutex::new(Box::new(pipe))),
            browser: tokio::sync::Mutex::new(None),
        })
    }

    /// The state right now.
    pub fn status(&self) -> VideoStatus { self.shared.lock().unwrap().status.clone() }

    // A message is the kind, the length as four bytes with the highest first, and the body.
    async fn tell(&self, kind: u8, body: &[u8]) -> Result<()> {
        let mut message = Vec::with_capacity(5 + body.len());
        message.push(kind);
        message.extend_from_slice(&(body.len() as u32).to_be_bytes());
        message.extend_from_slice(body);
        // In a task of its own: a request that is dropped half way must not leave half a message behind.
        let pipe = self.pipe.clone();
        let sent = tokio::spawn(async move { pipe.lock().await.write_all(&message).await });
        tokio::time::timeout(Duration::from_secs(2), sent).await
            .context("the Mumble bridge is not taking pictures")???;
        Ok(())
    }

    /// Switches the camera on. `port` is the console's, where the browser finds the page. Does
    /// nothing when it is already on. Fails when no browser can be started.
    pub async fn start(self: &Arc<Self>, port: u16) -> Result<()> {
        let mut browser = self.browser.lock().await;
        if self.status().on { return Ok(()); }
        let token = token()?;
        let program = std::env::var("NOVA_BROWSER").unwrap_or_else(|_| "chromium".into());
        {
            let mut shared = self.shared.lock().unwrap();
            shared.status = VideoStatus { on: true, state: "starting", message: "Starting her camera…".into() };
            shared.token = token.clone();
            shared.last = Instant::now();
            shared.pictures = 0;
        }
        let result = async {
            let start = json!({"width": WIDTH, "height": HEIGHT, "fps": FPS, "bandwidth": BITRATE});
            self.tell(b'S', start.to_string().as_bytes()).await?;
            let child = spawn_camera_browser(&program, port, &token)?;
            *browser = Some(child);
            Ok::<(), anyhow::Error>(())
        }.await;
        drop(browser);
        if let Err(e) = &result {
            self.end(format!("Could not start her camera: {e:#}")).await;
            return result;
        }
        let this = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut restarts = 0u32;
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let Some(this) = this.upgrade() else { return };
                let (mine, waited, seen) = {
                    let s = this.shared.lock().unwrap();
                    (s.status.on && s.token == token, s.last.elapsed(), s.pictures > 0)
                };
                if !mine { return; }
                let limit = if seen { NEXT_PICTURE } else { FIRST_PICTURE };
                if waited > limit {
                    if restarts < MAX_AUTO_RESTARTS {
                        restarts += 1;
                        let mut browser = this.browser.lock().await;
                        if let Some(mut old) = browser.take() { let _ = old.kill().await; }
                        match spawn_camera_browser(&program, port, &token) {
                            Ok(child) => {
                                *browser = Some(child);
                                let mut s = this.shared.lock().unwrap();
                                if s.status.on && s.token == token {
                                    s.last = Instant::now();
                                    s.pictures = 0;
                                    s.status.state = "starting";
                                    s.status.message = format!("Restarting her camera (attempt {restarts}/{MAX_AUTO_RESTARTS})...");
                                }
                                continue;
                            }
                            Err(_) => {}
                        }
                    }
                    this.end("Her camera stopped: no picture from the avatar page".into()).await;
                    return;
                }
            }
        });
        Ok(())
    }

    /// Switches the camera off and closes the browser.
    pub async fn stop(&self) { self.end(String::new()).await; }

    async fn end(&self, message: String) {
        {
            let mut shared = self.shared.lock().unwrap();
            shared.status = VideoStatus { on: false, state: "off", message };
            LAST_PICTURE.store(0, Ordering::Relaxed);
            shared.token.clear();
        }
        if let Some(mut child) = self.browser.lock().await.take() { let _ = child.kill().await; }
        let _ = self.tell(b'X', b"").await;
    }

    /// Takes one encoded picture. Returns whether the next should stand on its own (a keyframe),
    /// or None when this page is not the current camera.
    pub async fn picture(&self, token: &str, keyframe: bool, data: &[u8]) -> Result<Option<bool>> {
        {
            let mut shared = self.shared.lock().unwrap();
            if token.is_empty() || !shared.status.on || shared.token != token { return Ok(None); }
            shared.last = Instant::now();
            shared.pictures += 1;
            LAST_PICTURE.store((crate::events::now() * 1000.0) as u64 + 1, Ordering::Relaxed);
            if shared.status.state != "live" {
                shared.status.state = "live";
                shared.status.message = "On camera".into();
            }
        }
        if data.is_empty() { bail!("empty picture"); }
        self.tell(if keyframe { b'K' } else { b'D' }, data).await?;
        Ok(Some(self.keyframe.swap(false, Ordering::Relaxed)))
    }

    /// Takes in what the bridge says about the stream. The camera goes off when the server refuses
    /// video.
    pub async fn heard(&self, report: Report) {
        if report.keyframe { self.keyframe.store(true, Ordering::Relaxed); }
        if matches!(report.video.as_deref(), Some("refused" | "unsupported")) { self.end(report.reason).await; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    fn on(link: &VideoLink) {
        let mut s = link.shared.lock().unwrap();
        s.status.on = true;
        s.token = "secret".into();
    }

    #[tokio::test]
    async fn only_the_current_camera_page_can_send_pictures() {
        let (ours, mut bridge) = tokio::io::duplex(1024);
        let link = VideoLink::new(ours);
        assert_eq!(link.picture("", true, b"x").await.unwrap(), None);
        on(&link);
        assert_eq!(link.picture("other", true, b"x").await.unwrap(), None);
        assert_eq!(link.picture("secret", true, b"abc").await.unwrap(), Some(false));
        let mut got = [0u8; 8];
        bridge.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"K\0\0\0\x03abc");
        assert_eq!(link.status().state, "live");
        link.heard(Report { keyframe: true, ..Default::default() }).await;
        assert_eq!(link.picture("secret", false, b"d").await.unwrap(), Some(true));
        assert_eq!(link.picture("secret", false, b"d").await.unwrap(), Some(false));
    }

    #[tokio::test]
    async fn a_refusal_turns_the_camera_off_and_says_why() {
        let (ours, _bridge) = tokio::io::duplex(1024);
        let link = VideoLink::new(ours);
        on(&link);
        link.heard(Report { video: Some("unsupported".into()), reason: "no video here".into(), ..Default::default() }).await;
        assert_eq!(link.status(), VideoStatus { on: false, state: "off", message: "no video here".into() });
        assert_eq!(link.picture("secret", true, b"x").await.unwrap(), None);
    }
}
