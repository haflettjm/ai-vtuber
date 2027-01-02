// Naming the commands here makes Tauri refuse each one unless a permission allows it.
fn main() {
    let commands = &[
        "set_passthrough_enabled",
        "set_is_interacting",
        "set_dom_blocks_passthrough",
        "update_interactive_rects",
        "update_alpha_bitmask",
        "clamp_window_to_monitor",
        "open_menu",
        "open_studio",
    ];
    let manifest = tauri_build::AppManifest::new().commands(commands);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest)).expect("tauri build");
}
