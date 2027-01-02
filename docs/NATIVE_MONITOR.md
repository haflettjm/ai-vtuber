# Native desktop console and monitor

Project Nova ships two Tauri 2 + WebKitGTK desktop apps (built from `theater/src-tauri/` with `scripts/build-desktop.sh`), a lightweight local edge gateway (`console`), and an optional all-in-one local listener monitor (`listen --native`).

1. **`desktop-app/nova-studio` + `console` (recommended desktop app)**: opens the real **Nova Studio** web app (`/studio/`) inside a decorated, resizable native window with full Three.js WebGL 3D avatar rendering, `/embed/`, `/theater/` popups, `/memory`, `/learning`, Performance & Jev billing, and the embedded Console (`/?embed=studio`). `console` runs a loopback-only HTTP/SSE edge gateway so the control surface sits on your machine while Nova runs locally, inside Podman (`127.0.0.1:8766`), or on a remote GPU server.
2. **`desktop-app/project-nova` (transparent corner avatar pet)**: the always-on-top companion window launched from **Controls → Show desktop avatar** in Studio. Its **Open Studio** button and tray item open Studio in your default browser through the companion’s current Nova connection.
3. **`listen --native` (all-in-one local listener monitor)**: runs the full audio/model listener alongside an embedded `eframe`/`egui` operator window in one process.

## Building the desktop apps

```sh
sh scripts/build-desktop.sh
```

This builds both `desktop-app/project-nova` and `desktop-app/nova-studio` inside the `localhost/nova-desktop-build` container image matching your host Fedora WebKitGTK libraries.

## Launching Nova Studio on the desktop

Run `./scripts/start-desktop-console.sh` (builds `target/release/console` if missing) or run directly:

```sh
cargo run --release --bin console -- --url http://127.0.0.1:8766
```

- **Backend discovery**: resolves `--url`, then `NOVA_URL`, then `data/console.json` (probing loopback URLs and falling back to live `127.0.0.1:8766` or `127.0.0.1:8765`), then defaulting to `http://127.0.0.1:8766`.
- **Switch backend at runtime**: use the tray menu item **Switch Nova Backend...** or visit `/__desktop/connect` on the local gateway URL.
- **Auth**: pass `--token <TOKEN>` or set `NOVA_API_TOKEN` to inject `Authorization: Bearer ...` on upstream requests without writing tokens to disk.
- **Local Desktop Avatar**: `GET/POST /avatar/desktop` runs directly on the host desktop via `desktop-app/project-nova` pointed at the local gateway origin, so the corner avatar works even when Nova runs in a container or on a remote host.

## All-in-one native monitor (`listen --native`)

Run `cargo run --release --bin listen -- --native`. Add `--file recording.wav` to use a recording. Closing the window stops the listener. The default browser and `--no-window` loopback modes remain available.
