# Native desktop console and monitor

Project Nova ships two native desktop binaries built on `eframe` and `egui` (enabled by the default `desktop` feature):

1. **`console` (recommended standalone control UI)**: runs strictly as a lightweight HTTP + SSE (`GET /events`) client on your desktop machine. It never loads Whisper, Silero VAD, ONNX models, Turso DB, or local PipeWire audio devices, so it starts immediately and works whether Nova is running locally, inside a container (`127.0.0.1:8766` or `8765`), or on a remote GPU host via SSH port-forward or reverse proxy.
2. **`listen --native` (all-in-one local listener monitor)**: runs the full audio/model listener alongside an embedded operator window in one process.

Build with `--no-default-features --features gpu` to omit the desktop toolkit, or `--no-default-features --features desktop` for CPU inference with a window.

## Standalone desktop console (`console`)

Launch with `./scripts/start-desktop-console.sh` (builds `target/release/console` if missing) or run directly:

```sh
cargo run --release --bin console -- --url http://127.0.0.1:8765
```

- **Backend discovery**: resolves `--url`, then `NOVA_URL`, then `data/console.json`, then auto-probes `http://127.0.0.1:8766` and `http://127.0.0.1:8765`. Use the editable **Backend** bar and **Connect** button in the top bar to switch instances at runtime (saved to `data/console.json`).
- **Auth**: pass `--token <TOKEN>` or set `NOVA_API_TOKEN` to send `Authorization: Bearer ...` behind an authenticated reverse proxy. All `POST` requests include `x-vtuber: 1`.
- **Smart Desktop Avatar button**: checks `NOVA_DESKTOP_BIN`, `./desktop-app/project-nova`, and `./theater/src-tauri/target/release/project-nova-desktop` on the local desktop when `DISPLAY` or `WAYLAND_DISPLAY` is set. If present, it launches the desktop pet locally with `NOVA_URL` pointed at the connected backend; otherwise it falls back to `POST /avatar/desktop` on the backend.
- **Five views**:
  - **Conversation**: persisted turns from `GET /conversation` merged with live SSE events, source filters (`All`, `Local mic`, `Typed`, `Mumble`, `Discord`, `TikTok & Chat`), emotion badges, and composer (`F2` focus, `Enter` send).
  - **Calls & Battles**: conversation mode, brain and voice switchers, live dBFS and speech probability meters, speaker enrollment, Mumble/Discord connect forms and roster, and the TikTok PK Stream Battle deck (scoreboard, clock, powerups, Top 3 MVPs, and test event triggers).
  - **Avatar & Stage**: live 3D rig preview driven by SSE events, avatar wardrobe selector, stage scene/time/shot/lighting controls, one-click emotes and camera moves, and live motion tuning sliders.
  - **Performance**: `GET /telemetry` and `GET /usage` dashboard with CPU/RAM/VRAM/GPU meters, rolling 5m and session `p50 / p95 / p99` stage latency waterfall, bus rate/lag counters, clickable trace spans, and per-model token/TTS usage.
  - **Thoughts & Pi**: live `GET /thoughts` list with click-to-inspect prompts, reasoning, and responses (`GET /thoughts/{id}`), plus the interactive Pi Harness task runner (`GET /pi/status`, `POST /pi/task`).

## All-in-one native monitor (`listen --native`)

Run `cargo run --release --bin listen -- --native`. Add `--file recording.wav` to use a recording. Closing the window stops the listener. During startup, shutdown waits for any synchronous model load to return. The default browser and `--no-window` loopback modes remain available.

The native path uses eframe and egui on the main thread. The same toolkit provides immediate drawing for the rig and plots, AccessKit, local font support, Wayland and X11. OpenGL leaves Vulkan device selection to Whisper. On this Linux system the first release listener weighed 115 MiB. The tradeoffs are a larger dependency tree and limited complex text shaping. Color emoji, animated images and screen reader behavior need separate verification.

The Tokio worker owns the listener. Native mode serves the loopback UI without opening a browser. Model and voice backends still follow your config. The monitor subscribes before session start, drains events in bounded batches, and samples the latest meters. Conversation, Session, Thoughts and Actions retain the current session. Only the raw Events view rolls over after 500 events. High-frequency mouth frames, partial transcripts and performance samples stay out of the session timeline. The session log in `runs/` includes those samples. Accepted turns and spoken replies are saved separately in the configured memory database. M toggles input outside the composer. Interrupt requests cancellation through the brain. Neither action holds future replies.

## Reading the monitor

- F2 focuses the composer. Enter sends the text. Tab and Shift+Tab move between controls. M toggles input when the composer is unfocused.
- F3 toggles Setup on the left, where you can choose a conversation mode and Nova’s voice, enroll the host microphone, and preview the rig. F4 toggles the Inspector on the right. Hide both for a wide conversation. The header keeps microphone and interrupt controls visible.
- F5 expands Stats above the logs to show session averages and p95 timings. F6 opens or closes the lower drawer. Select a log name to open that view directly, and select it again to collapse.
- In the Inspector, the turn gate shows the latest reply decision. Use the headings below it to expand or fold mood, focus, and memory. In conversation, expand Details to see the information attached to a turn, then Raw event for the full payload.
- The **Bones** viewport draws estimated command intent. Front and Side switch views. Pause freezes animation time. The Commands menu also offers local sample poses. The Avatar tab is reserved for a rendered video source.
- **Diagnostics** in the lower pane shows the most recent sample, mean and nearest-rank p95, with sparklines for recent values. Missing values are excluded. Exact percentiles require one number per valid sample for the length of the session.
- The right pane shows facts learned in recent thoughts. Persisted memory search and TikTok moderation are separate Beads tasks under vt-cej.
- The monitor displays local operator data. Keep the whole window out of your broadcast capture.
