# Nova's 3D stage

This is a fork of [project-xiaochun](https://github.com/FireTable/project-xiaochun)
at commit 3fb992f (MIT, see `LICENSE`). Nova uses it for her stage (`/stage`),
her call camera and the full app (`/theater/`).

## What we changed

- `src/nova/`: the driver. It takes Nova's events and voice and moves her
  avatar, wardrobe, face, gestures and camera.
- `src/embed/EmbedApp.tsx`, `src/components/TopHeader.tsx`: load Nova's avatar.
- `src/core/vrmEngine.ts`: hooks for the driver; the chat box asks Nova's brain;
  avatars with a tracked face keep all their shapes.
- `src/routes/theater.tsx`: the full app at `/theater/`.
- `src/components/NovaChoiceDialog.tsx`, `src/nova/choice.ts`: "Brain and voice"
  in the chat menu. Nova's own brain and voice are the default. The owner can
  pick a model in the browser or a service of their own, and switch back.
- `src/nova/pageVoice.ts`: a reply that is not Nova's own is read by her voice
  (`/read-out`) or by the owner's service. The page plays sound only while it
  holds the floor (`/floor`), and Nova waits until it is free.
- `src/nova/ear.ts`: the microphone button. The browser records, Nova's Whisper
  writes it down (`/hear`), and the text goes to the chat box.
- `src/nova/models.ts`: a model is downloaded only after a button that states
  its size and source, and only from Hugging Face and the MLC project's GitHub.
  Without that, nothing falls back to another model.
- `src/nova/StageNotice.tsx`, `src/nova/trouble.ts`: the page says what is wrong and what to do when
  Nova is not running, her avatar does not load, the browser has no 3D or loading takes long. It stays
  hidden in her call camera and in OBS.
- The gear on `/theater/` opens her outfit and body controls. The author's full developer panel is at
  `/theater/?dev=1`. Parts of it are in Chinese.
- The theater has the Studio's orange. A tab of its own has a Studio button at the top that leads back.
- `src/config.ts`: every address of the author's servers is gone.

## New moves

"Make a move" in the Studio (Avatar, Moves), or `{newmove:...}` in one of her replies, starts a move.
`src/moves.rs` gets keyframes from her language model and checks them. Every open stage then gets
a `build` message on `/avatar/voice`, `src/nova/moves/` makes the .vrma file and sends it to
`/avatar/move-file/<id>`. Nova keeps the first good file in `data/moves`, so a stage page must be
open to finish a move. A `build` message with `trial: true` is only measured: the numbers go to
`/avatar/trial/<id>` and nothing is kept.

With `#clips` at the end of its address, inside another page of Nova, the stage shows single moves
that this page sends (`nova-clip`), and answers `nova-clip-ready`, `nova-clip-over` and
`nova-clip-failed`. It then listens to nothing else. The learning page compares moves this way.

The file builder and the smoothing come from
[text-to-vrma](https://github.com/Kirakun0328/text-to-vrma), commit b5b24b6 (MIT).

## What we left out

Edge TTS, because it sends each line to Microsoft. The browser's own speech
recognition models, because Nova already runs Whisper.

The author's avatar, outfits and raw clips. Their licence does not allow reuse.
The animation clips in `public/vrm/motion` have no clear licence. Replace them
before you use this in public.

## Build

Run `sh scripts/build-stage.sh` from the repository root. The result goes to
`stage/`, which the container image copies. `runtime/` holds the EMAGE models
(Apache 2.0) and the ONNX runtime files; both are too large for git.

## Desktop app

`src-tauri/` is Nova's own small Tauri app for Linux. It replaces the author's
app: no updater, no deep links and no author's icons. `sh scripts/build-desktop.sh`
builds it in a container and puts it in `desktop-app/`. Start it with
`desktop-app/project-nova`.

- The window shows `/embed/?nova=1&scene=transparent` from the Nova on this
  computer. It waits if she is not running. `NOVA_URL` changes the port; other
  computers are refused.
- `src/nova/NovaDesktop.tsx` is the box to type to her, the menu button and the
  corners. Click her to show them. Drag her to move the window, use the wheel to
  zoom, and hold Ctrl while you drag to turn her.
- Clicks beside her go to the window behind. "Clicks pass through her" in the
  tray menu makes every click do so.
- The page may only move and resize the window and set its shape. A WebKit filter
  blocks every request that does not go to Nova.
- It runs through XWayland, because Wayland does not let an app stay on top or
  remember its place.
- `scripts/desktop-standin.py` is a silent stand-in for Nova, for tests.
  `sh scripts/build-desktop.sh check` runs the Rust tests.
