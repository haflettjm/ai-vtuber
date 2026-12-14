# Native monitor

Run `cargo run --release --bin listen -- --native`. Add `--file recording.wav` to use a recording. Closing the window stops the listener. During startup, shutdown waits for any synchronous model load to return. The default browser and `--no-window` loopback modes remain available. Build with `--no-default-features --features gpu` to omit the desktop toolkit, or `--no-default-features --features desktop` for CPU inference with a window.

The native path uses eframe and egui on the main thread. The same toolkit provides immediate drawing for the rig and plots, AccessKit, local font support, Wayland and X11. OpenGL leaves Vulkan device selection to Whisper. On this Linux system the first release listener weighed 115 MiB. The tradeoffs are a larger dependency tree and limited complex text shaping. Color emoji, animated images and screen reader behavior need separate verification.

The Tokio worker owns the listener. Native mode starts no browser or UI server. Model and voice backends still follow your config. The monitor subscribes before session start, drains events in bounded batches, and samples the latest meters. Its 500-event buffer lives only for this run. M toggles input outside the composer. Interrupt requests cancellation through the brain. Neither action holds future replies.

## Reading the monitor

- F2 focuses the composer. Enter sends the text. Tab and Shift+Tab move between controls. M toggles input when the composer is unfocused.
- F3 toggles Preview. F4 toggles Mind. Hide both for a wide conversation. The header keeps microphone and interrupt controls visible.
- F5 expands Pipeline for trends and session statistics. F6 opens or closes the lower drawer. Select a log name to open that view directly, and select it again to collapse.
- In Mind, choose a heading to expand or fold it. In conversation, expand Details to see the information attached to a turn, then Raw event for the full payload.
- The **Bones** viewport draws estimated command intent. Front and Side switch views. Pause freezes animation time. The Commands menu also offers local sample poses. The Avatar tab is reserved for a rendered video source.
- **Diagnostics** in the lower pane shows the most recent sample, mean and nearest-rank p95, with sparklines for recent values. Missing values are excluded. Exact percentiles require one number per valid sample for the length of the session.
- The right pane shows facts learned in recent thoughts. Persisted memory search and TikTok moderation are separate Beads tasks under vt-cej.
- The monitor displays local operator data. Keep the whole window out of your broadcast capture.
