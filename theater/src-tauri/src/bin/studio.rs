//! Nova Studio native desktop window: renders the real Nova Studio web app inside a
//! decorated, resizable Tauri 2 + WebKitGTK window with a system tray menu and popup support.

#[path = "../fence.rs"]
mod fence;

use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, PhysicalSize, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};

const DEFAULT_SIZE: (f64, f64) = (1440.0, 900.0);
const MIN_SIZE: (f64, f64) = (920.0, 600.0);

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(default)]
struct StudioWindowState {
    size: Option<(u32, u32)>,
    maximized: bool,
}

impl Default for StudioWindowState {
    fn default() -> Self {
        Self { size: None, maximized: false }
    }
}

struct StudioApp {
    studio_url: Url,
    origin: String,
    saved: Mutex<StudioWindowState>,
    file: PathBuf,
    waiting: AtomicBool,
    popup_seq: AtomicU64,
}

fn validate_loopback_url(raw: &str, default_path: &str) -> Result<Url, String> {
    let url = Url::parse(raw.trim()).map_err(|e| format!("Invalid Studio URL: {e}"))?;
    let is_loopback = matches!(url.host_str(), Some("127.0.0.1" | "localhost"));
    if url.scheme() != "http" || !is_loopback || url.port().is_none() {
        return Err("Studio URL must be http://127.0.0.1:<port> or http://localhost:<port>".into());
    }
    if url.path() == "/" && url.query().is_none() && url.fragment().is_none() {
        url.join(default_path).map_err(|e| e.to_string())
    } else {
        Ok(url)
    }
}

fn tcp_reachable(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(350)).is_ok()
}

fn probe_studio_url() -> Url {
    if let Ok(raw) = std::env::var("NOVA_STUDIO_URL") {
        if let Ok(url) = validate_loopback_url(&raw, "/studio/") {
            return url;
        }
    }
    if let Ok(raw) = std::env::var("NOVA_URL") {
        if let Ok(url) = validate_loopback_url(&raw, "/studio/") {
            return url;
        }
    }
    for port in [8767u16, 8766u16, 8765u16] {
        if tcp_reachable(port) {
            return Url::parse(&format!("http://127.0.0.1:{port}/studio/")).expect("valid fallback URL");
        }
    }
    Url::parse("http://127.0.0.1:8766/studio/").expect("valid default URL")
}

fn studio_fence(port: u16) -> String {
    let allow_ip = format!("^http://127\\.0\\.0\\.1:{port}/");
    let allow_local = format!("^http://localhost:{port}/");
    let mut rules = vec![serde_json::json!({
        "trigger": { "url-filter": ".*" },
        "action": { "type": "block" }
    })];
    for allowed in [allow_ip.as_str(), allow_local.as_str(), "^blob:", "^data:", "^ipc:", "^tauri:"] {
        rules.push(serde_json::json!({
            "trigger": { "url-filter": allowed },
            "action": { "type": "ignore-previous-rules" }
        }));
    }
    serde_json::Value::Array(rules).to_string()
}

fn is_server_up(url: &Url) -> bool {
    let port = url.port().unwrap_or(80);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_secs(1)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = write!(s, "GET /__desktop/status HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    let _ = s.flush();
    true
}

fn navigate_path(app: &AppHandle, path_and_frag: &str) {
    let state = app.state::<StudioApp>();
    let base = match state.studio_url.join(path_and_frag) {
        Ok(u) => u,
        Err(_) => return,
    };
    if let Some(window) = app.get_webview_window("studio") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        let _ = window.navigate(base);
    }
}

fn open_popup(app: &AppHandle, target: Url, title: &str) {
    let state = app.state::<StudioApp>();
    let seq = state.popup_seq.fetch_add(1, Ordering::Relaxed);
    let label = format!("nova-popup-{seq}");
    let title = title.to_string();
    let origin = state.origin.clone();
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let builder = WebviewWindowBuilder::new(&handle, &label, WebviewUrl::External(target))
            .title(&title)
            .inner_size(1280.0, 820.0)
            .min_inner_size(640.0, 480.0)
            .decorations(true)
            .transparent(false)
            .resizable(true)
            .on_navigation(move |to| {
                to.scheme() == "tauri" || to.origin().ascii_serialization() == origin
            })
            .on_new_window(|_, _| NewWindowResponse::Deny);
        if let Err(e) = builder.build() {
            eprintln!("Could not open popup window: {e}");
        }
    });
}

fn load_when_ready(app: &AppHandle) {
    let state = app.state::<StudioApp>();
    if state.waiting.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let state = app.state::<StudioApp>();
        while !is_server_up(&state.studio_url) {
            std::thread::sleep(Duration::from_millis(500));
        }
        if let Some(window) = app.get_webview_window("studio") {
            let _ = window.navigate(state.studio_url.clone());
        }
        state.waiting.store(false, Ordering::SeqCst);
    });
}

fn save_window_state(state: &StudioApp) {
    let saved = *state.saved.lock().unwrap();
    let write = || -> std::io::Result<()> {
        if let Some(parent) = state.file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&state.file, serde_json::to_vec_pretty(&saved)?)
    };
    if let Err(e) = write() {
        eprintln!("Could not save Studio window settings: {e}");
    }
}

fn keep_saved(app: AppHandle) {
    std::thread::spawn(move || {
        let state = app.state::<StudioApp>();
        let mut before = *state.saved.lock().unwrap();
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let now = *state.saved.lock().unwrap();
            if now != before {
                save_window_state(&state);
                before = now;
            }
        }
    });
}

fn handle_menu(app: &AppHandle, id: &str) {
    match id {
        "show" => {
            if let Some(window) = app.get_webview_window("studio") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }
        "conversation" => navigate_path(app, "/studio/#conversation"),
        "performance" => navigate_path(app, "/studio/#performance"),
        "avatar" => navigate_path(app, "/studio/#avatar"),
        "memory" => navigate_path(app, "/memory"),
        "learning" => navigate_path(app, "/learning"),
        "theater" => {
            let state = app.state::<StudioApp>();
            if let Ok(url) = state.studio_url.join("/theater/") {
                open_popup(app, url, "Nova Theater");
            }
        }
        "console" => navigate_path(app, "/studio/#console"),
        "connect" => navigate_path(app, "/__desktop/connect"),
        "reload" => load_when_ready(app),
        "quit" => app.exit(0),
        _ => {}
    }
}

fn fence_then_load(app: &AppHandle, window: &WebviewWindow) -> tauri::Result<()> {
    let folder = app.path().app_cache_dir()?.join("studio-filters");
    let port = app.state::<StudioApp>().studio_url.port().unwrap_or(80);
    let rules = studio_fence(port);
    let app = app.clone();
    window.with_webview(move |view| {
        fence::add(&view.inner(), &folder, &rules, move |made| match made {
            Ok(()) => load_when_ready(&app),
            Err(e) => {
                eprintln!("Could not set up Studio request filter: {e}");
                load_when_ready(&app);
            }
        });
    })
}

fn setup(app: &mut tauri::App, studio_url: Url) -> Result<(), Box<dyn std::error::Error>> {
    let file = app.path().app_config_dir()?.join("studio-window.json");
    let saved: StudioWindowState = std::fs::read(&file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let origin = studio_url.origin().ascii_serialization();

    let item = |id: &str, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
    let line = || PredefinedMenuItem::separator(app);
    let menu = Menu::with_items(
        app,
        &[
            &item("show", "Show Nova Studio")?,
            &line()?,
            &item("conversation", "Conversation")?,
            &item("performance", "Performance")?,
            &item("avatar", "Avatar")?,
            &item("memory", "Memory")?,
            &item("learning", "Learning")?,
            &item("theater", "Open Theater")?,
            &item("console", "Console")?,
            &line()?,
            &item("connect", "Switch Nova Backend...")?,
            &item("reload", "Reload")?,
            &line()?,
            &item("quit", "Quit")?,
        ],
    )?;

    app.manage(StudioApp {
        studio_url,
        origin: origin.clone(),
        saved: Mutex::new(saved),
        file,
        waiting: AtomicBool::new(false),
        popup_seq: AtomicU64::new(1),
    });

    let nav_origin = origin.clone();
    let popup_origin = origin.clone();
    let popup_handle = app.handle().clone();
    let window = WebviewWindowBuilder::new(app, "studio", WebviewUrl::App("studio.html".into()))
        .title("Nova Studio")
        .inner_size(DEFAULT_SIZE.0, DEFAULT_SIZE.1)
        .min_inner_size(MIN_SIZE.0, MIN_SIZE.1)
        .decorations(true)
        .transparent(false)
        .resizable(true)
        .on_navigation(move |to| {
            to.scheme() == "tauri" || to.origin().ascii_serialization() == nav_origin
        })
        .on_new_window(move |to, _features| {
            if to.origin().ascii_serialization() == popup_origin {
                let title = if to.path().starts_with("/theater") {
                    "Nova Theater"
                } else {
                    "Nova Studio"
                };
                open_popup(&popup_handle, to, title);
            }
            NewWindowResponse::Deny
        })
        .build()?;

    if let Some((w, h)) = saved.size {
        if w >= MIN_SIZE.0 as u32 && h >= MIN_SIZE.1 as u32 {
            let _ = window.set_size(PhysicalSize::new(w, h));
        }
    }
    if saved.maximized {
        let _ = window.maximize();
    }

    let handle = app.handle().clone();
    window.on_window_event(move |event| {
        let state = handle.state::<StudioApp>();
        match event {
            WindowEvent::Resized(s) => {
                if let Some(win) = handle.get_webview_window("studio") {
                    let maximized = win.is_maximized().unwrap_or(false);
                    let mut saved = state.saved.lock().unwrap();
                    saved.maximized = maximized;
                    if !maximized && s.width >= MIN_SIZE.0 as u32 && s.height >= MIN_SIZE.1 as u32 {
                        saved.size = Some((s.width, s.height));
                    }
                }
            }
            _ => {}
        }
    });

    if let Some(icon) = app.default_window_icon().cloned() {
        TrayIconBuilder::with_id("nova-studio")
            .icon(icon)
            .title("Nova Studio")
            .tooltip("Nova Studio")
            .menu(&menu)
            .build(app)?;
    }
    app.on_menu_event(|app, event| handle_menu(app, event.id().as_ref()));
    keep_saved(app.handle().clone());
    fence_then_load(app.handle(), &window)?;
    Ok(())
}

fn main() {
    let studio_url = probe_studio_url();
    // Enable SharedArrayBuffer for Three.js / WebGL motion workers inside WebKitGTK.
    std::env::set_var("JSC_useSharedArrayBuffer", "1");
    // Avoid WebKitGTK Wayland DMA-BUF WebGL tile corruption on AMD Radeon GPUs.
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }

    tauri::Builder::default()
        .setup(move |app| setup(app, studio_url))
        .build(tauri::generate_context!())
        .expect("Nova Studio could not start")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                save_window_state(&app.state::<StudioApp>());
            }
        });
}
