# Nova's local VRM stage

Run `cargo run --release --locked --bin listen -- --no-window` from the repository root with your usual audio and brain settings. Open [Avatar studio](http://127.0.0.1:8765/avatar) or use **Open her stage** in the console. No CDN, Node server, or VR app is needed. For a silent smoke test without models for ASR or an API key, run `cargo run --release --locked --example avatar_preview` and open the URL it prints. It cycles synthetic vowels, not audio.

With the 3D stage built, select **Bow Room** in the scene picker for the sculpted red bow and two modeled Hello Kitty props. Use **Far** to see the full set. In the **Stage** tab, **Day to night** blends the room into its night palette. **Key light** and **Fill light** adjust the studio lighting, and **Set lights** dims the illuminated props and their spill. Nova remembers these settings for Bow Room.

## OBS

Add a Browser Source at 1920 x 1080, 60 FPS. Use `http://127.0.0.1:8765/avatar?transparent=1&cam=half`. `cam=bust` (default), `half`, and `full` are fixed framings. `hud=0` also enables transparent capture. Enable hardware acceleration in the browser source. The stage caps rendering at 60 FPS and pixel ratio at 1.5, with no shadow maps or postprocessing. Each open tab or OBS source renders independently.

### 3D show sets

With the motion stage built (`scripts/build-stage.sh`), use `http://127.0.0.1:8765/stage` as the Browser Source. Set the source and canvas to **1080 x 1920** for vertical TikTok or **1920 x 1080** for widescreen. Pick a set live in **Avatar Studio -> Stage -> Scene** or **Avatar & Stage** in the desktop console.

| Set | On-air use | Scene ID |
| --- | --- | --- |
| Streamer Office | Chat and gaming from a desk setup with dual monitors and a boom microphone | `streameroffice` |
| After Hours | Late-night chat set with a city view and velvet seating | `afterhours` |
| Neon Arcade | Gaming intros and between-round segments, with neon and original arcade cabinets | `neonarcade` |
| Moon Garden | Quiet chats or an intermission, with a moon gate and lanterns over water | `moongarden` |

Use **Chest up** for a host close-up or **Far** to show more of the set. For one OBS source per set, use the URL below and change the value of `scene`. Each source keeps its set while following live camera controls, voice, and gestures.

```text
http://127.0.0.1:8765/embed/?nova=1&heavy=motion&lang=en&cameraIntro=0&controls=0&model=/avatar/model.vrm&scene=streameroffice&sceneLock=1
```

In studio, drag to orbit and scroll to zoom. Drop a self-contained VRM 0.x or 1.0 file or use the file picker. Drop a `.vrma` to loop its first animation; Stop returns to procedural motion. These changes are local to the tab, not uploads. Reload to restore the configured avatar.

```toml
[avatar]
enabled = true
backend = "dry-run"
vrm_path = "assets/avatars/default.vrm"
osc_addr = "127.0.0.1:9000"
```

`vrm_path` is the avatar to start with. More avatars go next to it, each in a folder of its own with the `.vrm` file inside. They can be picked on the avatar page, and the choice is kept in `data/avatar_wardrobe.json`. `/avatar/model.vrm` serves the one in use. If the default file is absent, the binary serves a bundled copy of [Polydancer (CC0)](AVATAR-MODEL.md). `scripts/fetch-avatar.sh` installs the same verified asset in the ignored directory. A missing custom path returns 404. Put your own model in such a folder and pick it, or use a separate filename, change `vrm_path` and restart `listen`. Refresh OBS after that. Only configure files you are comfortable exposing to local clients.

The sample is a stylized humanoid with vowel shapes and blink. It shows mood through posture but lacks dedicated emotion presets. Use a VRM with happy, angry, sad, relaxed and surprised expressions, blink, vowels, eye tracking and spring bones for the full performance. Motions and facial expressions depend on the rig's bindings.

## Performance

See the [December studio review](NOVA-STUDIO-REVIEW.md) for the recorded behavior, motion settings, fixes and comparison procedure.

`voice_start` and `voice_end` guide listening; `user_turn` and `reply` bracket thinking. Speech adds mood-driven cadence. The voice engine schedules 20 ms PCM windows when `pw-play` accepts them. `speech_viseme` carries `{viseme, weight, rms}` over `/events`. RMS is measured after ducking. Vowels use aligned characters, with an RMS jaw fallback. The estimated playhead excludes queued PCM but cannot measure PipeWire device latency. `FakeTts` approximates each word. Interruptions discard pending frames and clear mouth, speaking and movement. The stage ignores stale frames and closes the jaw after 220 ms without updates.

Example line: `{gesture:wave} Hey! [chuckles] {look:away} I saw that.` Stage directions are stripped before subtitles and synthesis. Use `present`, `dismiss`, `wave`, `nod`, `shake`, `shrug`, `bow`, `point`, `laugh`, `think`, `sigh`, `scoff` or `gasp` for short gestures. The bundled full-body clips are `stretch`, `laugh_hard`, `victory`, `cheer`, `slump` and `dance`. Gaze accepts `away` or `camera`. During voiced replies, inline gestures, facial changes and vocal reactions follow spoken character positions on the audio playback clock. Timing is approximate without alignment and normalization can shift it. Gaze and inferred actions still start at dispatch. Without voice, all cues run at dispatch. Audio tags stay in the ElevenLabs request. Studio controls affect only that preview.

## OSC

Set `backend = "osc"` to mirror output while keeping the browser stage active. Start the receiving application on the same host and enable OSC input on UDP `127.0.0.1:9000`. In VRChat enable OSC in the action menu and check the avatar's generated OSC configuration and animator mappings. For Warudo or VNyan, map the same addresses in an OSC receiver. These are OSC messages, **not** a VMC skeleton stream or a virtual microphone.

| OSC address | Payload |
| --- | --- |
| `/avatar/parameters/Expression` | int 0 through 9: neutral, happy, excited, teasing, sad, annoyed, surprised, shy, angry, calm |
| `/avatar/parameters/Speaking` | bool |
| `/avatar/parameters/Voice`, `/avatar/parameters/MouthOpen` | float 0..1, post-duck RMS and jaw weight respectively |
| `/avatar/parameters/GazeX`, `/avatar/parameters/GazeY` | float |
| `/avatar/parameters/Gesture` | string, for receivers supporting strings |
| `/input/MoveForward`, `/input/MoveHorizontal`, `/input/LookHorizontal` | float -1..1, reset to zero on stop |
| `/chatbox/input` | string, true |

These are not universally writable VRChat parameters. Use a custom writable float such as `MouthOpen` for a jaw animator; VRChat's built-in `Voice` is audio-driven. Gesture strings require a receiver or bridge, not a VRChat expression parameter. UDP has no acknowledgement. Untrusted inputs cannot send chatbox, movement, trackers or arbitrary parameters. The PCM path has fixed destinations only. All HTTP controls remain loopback-only with `x-vtuber: 1` required for POST; see [HTTP.md](HTTP.md).

For a local packet check, stop any receiver first, then run `NOVA_TEST_OSC_DEFAULT_PORT=1 cargo test --release --locked -- --test-threads=1`. The test binds the port before sending and checks the datagrams. Without that variable it uses an ephemeral loopback port.

## Updating browser dependencies

Maintainer-only, from the repository root. Commit the resulting file and review the bundled MIT notices in `src/ui/vendor/`. The app serves the compiled module directly.

```sh
d=$(mktemp -d)
npm install --prefix "$d" --ignore-scripts --no-audit --no-fund three@0.180.0 @pixiv/three-vrm@3.6.1 @pixiv/three-vrm-animation@3.6.1 esbuild@0.28.2
NODE_PATH="$d/node_modules" "$d/node_modules/.bin/esbuild" scripts/avatar-vendor.mjs --bundle --format=esm --minify --outfile=src/ui/vendor/avatar.js
cp -f "$d/node_modules/three/LICENSE" src/ui/vendor/THREE-LICENSE
cp -f "$d/node_modules/@pixiv/three-vrm/LICENSE" src/ui/vendor/VRM-LICENSE
```
