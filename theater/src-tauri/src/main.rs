//! Nova on the desktop: a clear window that shows the stage of the Nova running on this computer.

mod fence;
mod nova;
mod shape;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use gtk::cairo::{RectangleInt, Region};
use gtk::prelude::*;
use serde::{Deserialize, Serialize};
use shape::{Mask, Rect, Shape};
use tauri::ipc::CapabilityBuilder;
use webkit2gtk::WebViewExt;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, State, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent, Wry};

const SIZE: (f64, f64) = (480.0, 760.0);

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(default)]
struct Saved {
    place: Option<(i32, i32)>,
    size: Option<(u32, u32)>,
    on_top: bool,
}

impl Default for Saved {
    fn default() -> Self {
        Self { place: None, size: None, on_top: true }
    }
}

struct Pet {
    page: Url,
    shape: Mutex<Shape>,
    saved: Mutex<Saved>,
    file: PathBuf,
    menu: Menu<Wry>,
    on_top: CheckMenuItem<Wry>,
    ghost: CheckMenuItem<Wry>,
    waiting: AtomicBool,
}

type Shared<'a> = State<'a, Pet>;

/// Changes the shape and gives the result to the window.
fn reshape(window: &WebviewWindow, change: impl FnOnce(&mut Shape)) {
    let parts = {
        let pet = window.state::<Pet>();
        let mut shape = pet.shape.lock().unwrap();
        change(&mut shape);
        shape.parts()
    };
    let target = window.clone();
    let _ = window.run_on_main_thread(move || {
        let Some(surface) = target.gtk_window().ok().and_then(|w| w.window()) else { return };
        let region = parts.map(|parts| {
            let boxes: Vec<RectangleInt> = parts
                .iter()
                .map(|r| RectangleInt::new(r.x.floor() as i32, r.y.floor() as i32, r.width.ceil() as i32, r.height.ceil() as i32))
                .collect();
            Region::create_rectangles(&boxes)
        });
        // No region at all means that the whole window takes the mouse again.
        let whole = Region::create_rectangle(&RectangleInt::new(0, 0, surface.width(), surface.height()));
        surface.input_shape_combine_region(region.as_ref().unwrap_or(&whole), 0, 0);
    });
}

#[tauri::command]
fn set_passthrough_enabled(window: WebviewWindow, enabled: bool) {
    reshape(&window, |s| s.follow = enabled);
}

#[tauri::command]
fn set_is_interacting(window: WebviewWindow, interacting: bool) {
    reshape(&window, |s| s.busy = interacting);
}

#[tauri::command]
fn set_dom_blocks_passthrough(window: WebviewWindow, blocks: bool) {
    reshape(&window, |s| s.blocked = blocks);
}

#[tauri::command]
fn update_interactive_rects(window: WebviewWindow, rects: Vec<Rect>) {
    reshape(&window, |s| s.controls = rects);
}

#[tauri::command]
fn update_alpha_bitmask(window: WebviewWindow, width: usize, height: usize, window_width: f64, window_height: f64, mask: Vec<u8>) -> Result<(), String> {
    let mask = Mask { columns: width, rows: height, window: (window_width, window_height), bits: mask };
    if !mask.ok() {
        return Err("The outline does not fit its size".into());
    }
    reshape(&window, |s| s.mask = Some(mask));
    Ok(())
}

/// Keeps her on the screen after a move or a change of size.
#[tauri::command]
fn clamp_window_to_monitor(window: WebviewWindow) -> Result<(), String> {
    let Some(monitor) = window.current_monitor().map_err(|e| e.to_string())? else { return Ok(()) };
    let area = monitor.work_area();
    let at = window.outer_position().map_err(|e| e.to_string())?;
    let size = window.outer_size().map_err(|e| e.to_string())?;
    let fit = PhysicalSize::new(size.width.min(area.size.width), size.height.min(area.size.height));
    let inside = |at: i32, start: i32, room: u32, need: u32| at.clamp(start, start + (room - need) as i32);
    let to = PhysicalPosition::new(
        inside(at.x, area.position.x, area.size.width, fit.width),
        inside(at.y, area.position.y, area.size.height, fit.height),
    );
    if fit != size {
        window.set_size(fit).map_err(|e| e.to_string())?;
    }
    if to != at {
        window.set_position(to).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn open_menu(window: WebviewWindow, pet: Shared) -> Result<(), String> {
    window.popup_menu(&pet.menu).map_err(|e| e.to_string())
}

async fn launch_studio(url: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(gio_err) = gtk::gio::AppInfo::launch_default_for_uri(&url, None::<&gtk::gio::AppLaunchContext>) {
            std::process::Command::new("xdg-open")
                .arg(&url)
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("{gio_err}; xdg-open failed: {e}"))
        } else {
            Ok(())
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn open_studio(pet: Shared<'_>) -> Result<(), String> {
    launch_studio(nova::studio_address(&pet.page)).await
}

/// Shows the waiting page until Nova answers, then her stage.
fn load(app: &AppHandle) {
    let pet = app.state::<Pet>();
    if pet.waiting.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let pet = app.state::<Pet>();
        while !nova::is_up(&pet.page) {
            std::thread::sleep(Duration::from_secs(2));
        }
        if let Some(window) = app.get_webview_window("main") {
            reshape(&window, |s| *s = Shape { ghost: s.ghost, ..Default::default() });
            let _ = window.navigate(pet.page.clone());
        }
        pet.waiting.store(false, Ordering::SeqCst);
    });
}

fn show(window: &WebviewWindow) {
    let _ = window.show();
    // Some window managers forget this while a window is hidden.
    let _ = window.set_always_on_top(window.state::<Pet>().saved.lock().unwrap().on_top);
}

/// The first size, at the bottom right of the main screen, so that she stands on its edge.
fn stand_in_corner(window: &WebviewWindow) {
    let Some(screen) = window.primary_monitor().ok().flatten().or_else(|| window.current_monitor().ok().flatten()) else { return };
    let (area, scale) = (screen.work_area(), screen.scale_factor());
    let size = PhysicalSize::new(((SIZE.0 * scale) as u32).min(area.size.width), ((SIZE.1 * scale) as u32).min(area.size.height));
    let _ = window.set_size(size);
    let _ = window.set_position(PhysicalPosition::new(
        area.position.x + (area.size.width - size.width) as i32,
        area.position.y + (area.size.height - size.height) as i32,
    ));
}

fn choose(app: &AppHandle, id: &str) {
    let Some(window) = app.get_webview_window("main") else { return };
    let pet = app.state::<Pet>();
    match id {
        "show" if window.is_visible().unwrap_or(false) => drop(window.hide()),
        "show" => show(&window),
        "talk" => {
            let _ = pet.ghost.set_checked(false);
            reshape(&window, |s| s.ghost = false);
            show(&window);
            let _ = window.set_focus();
            let _ = window.eval("window.dispatchEvent(new Event('nova-talk'))");
        }
        "studio" => {
            let url = nova::studio_address(&pet.page);
            tauri::async_runtime::spawn(async move {
                if let Err(error) = launch_studio(url).await {
                    let _ = window.run_on_main_thread(move || {
                        let dialog = gtk::MessageDialog::builder()
                            .text("Could not open Nova Studio")
                            .secondary_text(error)
                            .message_type(gtk::MessageType::Error)
                            .buttons(gtk::ButtonsType::Close)
                            .build();
                        dialog.connect_response(|dialog, _| dialog.close());
                        dialog.show();
                    });
                }
            });
        }
        "on_top" => {
            let on = pet.on_top.is_checked().unwrap_or(true);
            pet.saved.lock().unwrap().on_top = on;
            let _ = window.set_always_on_top(on);
        }
        "ghost" => {
            let on = pet.ghost.is_checked().unwrap_or(false);
            reshape(&window, |s| s.ghost = on);
        }
        "reset" => {
            stand_in_corner(&window);
            show(&window);
        }
        "reload" => {
            eprintln!("Reload was chosen.");
            load(app)
        }
        "quit" => app.exit(0),
        _ => {}
    }
}

fn save(pet: &Pet) {
    let saved = *pet.saved.lock().unwrap();
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(pet.file.parent().unwrap())?;
        std::fs::write(&pet.file, serde_json::to_vec_pretty(&saved)?)
    };
    if let Err(e) = write() {
        eprintln!("Could not save the window settings: {e}");
    }
}

/// Saves the place and size when they have stopped changing.
fn keep_saved(app: AppHandle) {
    std::thread::spawn(move || {
        let pet = app.state::<Pet>();
        let mut before = *pet.saved.lock().unwrap();
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let now = *pet.saved.lock().unwrap();
            if now != before {
                save(&pet);
                before = now;
            }
        }
    });
}

fn on_a_screen(window: &WebviewWindow, (x, y): (i32, i32)) -> bool {
    window.available_monitors().unwrap_or_default().iter().any(|m| {
        let (at, size) = (m.position(), m.size());
        (at.x..at.x + size.width as i32 - 40).contains(&x) && (at.y..at.y + size.height as i32 - 40).contains(&y)
    })
}

/// Loads her only once the page cannot ask anyone but Nova.
fn fence_then_load(app: &AppHandle, window: &WebviewWindow) -> tauri::Result<()> {
    let folder = app.path().app_cache_dir()?.join("filters");
    let rules = nova::fence(&app.state::<Pet>().page);
    let app = app.clone();
    window.with_webview(move |view| {
        let again = app.clone();
        view.inner().connect_web_process_terminated(move |_, why| {
            eprintln!("The page stopped ({why:?}). Loading Nova again.");
            load(&again);
        });
        fence::add(&view.inner(), &folder, &rules, move |made| match made {
            Ok(()) => load(&app),
            Err(e) => {
                eprintln!("Could not set up the request filter, so Nova was not loaded: {e}");
                app.exit(1);
            }
        });
    })
}

fn setup(app: &mut tauri::App, page: Url) -> Result<(), Box<dyn std::error::Error>> {
    let file = app.path().app_config_dir()?.join("window.json");
    let saved: Saved = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();

    let item = |id: &str, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
    let on_top = CheckMenuItem::with_id(app, "on_top", "Always on top", true, saved.on_top, None::<&str>)?;
    let ghost = CheckMenuItem::with_id(app, "ghost", "Clicks pass through her", true, false, None::<&str>)?;
    let line = || PredefinedMenuItem::separator(app);
    let menu = Menu::with_items(app, &[
        &item("studio", "Open Studio")?, &item("talk", "Talk to Nova")?, &item("show", "Show or hide")?, &line()?,
        &on_top, &ghost, &item("reset", "Reset size and place")?, &item("reload", "Reload")?, &line()?,
        &item("quit", "Quit")?,
    ])?;

    let origin = page.origin().ascii_serialization();
    // Nova's page gets these window controls and nothing else.
    let mut grant = CapabilityBuilder::new("nova").window("main").local(false).remote(format!("{origin}/*"));
    for allowed in [
        "core:window:allow-start-dragging",
        "core:window:allow-start-resize-dragging",
        "allow-set-passthrough-enabled",
        "allow-set-is-interacting",
        "allow-set-dom-blocks-passthrough",
        "allow-update-interactive-rects",
        "allow-update-alpha-bitmask",
        "allow-clamp-window-to-monitor",
        "allow-open-menu",
        "allow-open-studio",
    ] {
        grant = grant.permission(allowed);
    }
    app.add_capability(grant)?;

    app.manage(Pet {
        page, saved: Mutex::new(saved), file, menu: menu.clone(), on_top, ghost,
        shape: Mutex::default(), waiting: AtomicBool::new(false),
    });

    let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("Project Nova")
        .inner_size(SIZE.0, SIZE.1)
        .min_inner_size(240.0, 320.0)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(saved.on_top)
        .visible_on_all_workspaces(true)
        .skip_taskbar(true)
        .visible(false)
        .on_navigation(move |to| to.scheme() == "tauri" || to.origin().ascii_serialization() == origin)
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .build()?;
    if let Some((w, h)) = saved.size {
        window.set_size(PhysicalSize::new(w, h))?;
    }
    match saved.place {
        Some(place) if on_a_screen(&window, place) => window.set_position(PhysicalPosition::new(place.0, place.1))?,
        _ => stand_in_corner(&window),
    }
    let handle = app.handle().clone();
    window.on_window_event(move |event| {
        let pet = handle.state::<Pet>();
        match event {
            WindowEvent::Moved(p) => pet.saved.lock().unwrap().place = Some((p.x, p.y)),
            WindowEvent::Resized(s) => pet.saved.lock().unwrap().size = Some((s.width, s.height)),
            _ => {}
        }
    });
    show(&window);
    reshape(&window, |_| {});

    TrayIconBuilder::with_id("nova")
        .icon(app.default_window_icon().cloned().ok_or("no icon")?)
        .title("Project Nova")
        .tooltip("Project Nova")
        .menu(&menu)
        .build(app)?;
    app.on_menu_event(|app, event| choose(app, event.id().as_ref()));
    keep_saved(app.handle().clone());
    fence_then_load(app.handle(), &window)?;
    Ok(())
}

fn main() {
    let page = nova::address(std::env::var("NOVA_URL").ok()).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2);
    });
    // Wayland does not let an app keep itself on top or remember its place. Through XWayland both work.
    if std::env::var_os("GDK_BACKEND").is_none() {
        std::env::set_var("GDK_BACKEND", "x11,wayland");
    }
    // Nova's page is isolated, so it may share memory between threads. WebKitGTK keeps this off by default.
    std::env::set_var("JSC_useSharedArrayBuffer", "1");
    // Avoid WebKitGTK Wayland DMA-BUF WebGL tile corruption on AMD Radeon GPUs.
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                show(&window);
            }
        }))
        .invoke_handler(tauri::generate_handler![
            set_passthrough_enabled, set_is_interacting, set_dom_blocks_passthrough, update_interactive_rects,
            update_alpha_bitmask, clamp_window_to_monitor, open_menu, open_studio
        ])
        .setup(move |app| setup(app, page))
        .build(tauri::generate_context!())
        .expect("Project Nova could not start")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                save(&app.state::<Pet>());
            }
        });
}
