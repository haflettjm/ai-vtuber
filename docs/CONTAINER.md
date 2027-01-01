# Running Nova in a container

The image runs the browser console headlessly; the native desktop window is not included. On Linux it uses **host networking** so Nova can keep its HTTP console bound to `127.0.0.1` and can reach a host llama-server at `127.0.0.1:8080`. Open `http://127.0.0.1:8765/` on the same machine. Host networking also lets the container reach other host-network services; the console has no login and should remain loopback-only. Do not publish it on the LAN.

The container uses your existing host PipeWire session. Its audio sockets grant the container access to that session; it can capture and play audio and create temporary routing devices. The Mumble and experimental Discord voice helpers and their dependencies are baked into the image. Nova's client certificate, settings, memory and other runtime data live in the mounted data directory, not the image.

The build pins the Rust version, Cargo lockfile and Python package versions. Debian packages and the base image tag can change over time; use a base-image digest and a package snapshot if you need bit-for-bit reproducible builds.

Smart Turn v3.2 runs locally in Nova to estimate whether a speaker has finished; it does not replace Jev's separate addressed-to-Nova judgment. Run `scripts/fetch-models.sh` to download the pinned CPU model into `models/`. The model directory is mounted into the container. Smart Turn is enabled by default; set `[smart_turn] enabled = false` in the config to disable it. If the model cannot be loaded, Nova logs the failure and uses her normal silence-based endpointing.

Nova also listens for laughter and cheering with CED-tiny, a small sound tagger (Apache-2.0, 6.7 MB, CPU) that the same script downloads. A reaction is noted for her next reply and lifts her mood a little; it never starts a reply by itself. Settings are under `[reactions]`. If the model file is missing, the feature is off.

## Before starting

Run commands from the project directory. Install the normal Nova models into `models/` (including the ASR, Silero and embedding models), configure `config.toml`, and provide the voice/LLM credentials used by your setup. This image does not start llama-server or download model weights. With the default configuration, start your host llama-server separately; its default `127.0.0.1:8080` remains reachable through host networking. `codex-cli` is not included in the image; use the API backend or supply it separately.

The config is mounted writable because Nova's voice selector edits it. By default the container uses separate `container-data/` and `container-runs/` directories for its memory, settings, conversations and Mumble identity; the host `config.toml` is shared unless `NOVA_CONFIG` points to a copy. Models and avatar files are mounted read-only. Persona and skills are copied into the image; rebuild it after editing them, or explicitly mount updated copies. Skills that the owner approved on `/learning` are kept in `data/skills/`, so they outlive the container and the image. Do not put credentials in `config.toml` or the image. A custom Mumble server CA certificate must be accessible inside the container: for example, place it in the mounted data directory and use `data/mumble/server-ca.pem` in the Mumble settings.

Local microphone, Mumble listening/speech, and Discord listening/speech have independent saved mute settings. Nova currently uses either local audio or one call service at a time; a call replaces local input and output rather than mixing them. Output mute is checked by each call helper every 50 ms, so audio already sent or buffered cannot be recalled. If a mute cannot be saved, Nova holds that input muted in the running process and reports the error; fix the data directory before restarting.

```sh
mkdir -p models container-data container-runs assets/avatars
export NOVA_UID="$(id -u)" NOVA_GID="$(id -g)"
export NOVA_RUNTIME_DIR="${XDG_RUNTIME_DIR:?A running PipeWire session is required}"
# Export the keys actually used by your config; leave unused keys unset.
# export ELEVENLABS_API_KEY=... TYPESAFE_API_KEY=... OPENAI_API_KEY=...
```

`NOVA_RUNTIME_DIR` must contain both `pipewire-0` and `pulse/native`. The container and host socket must identify the client as the same user. The supplied Compose file is intended for Docker on Linux; Podman rootless users should use the `--userns=keep-id` command below or an equivalent Compose provider configured for matching user namespaces. With SELinux, socket access can still be denied despite correct Unix permissions. Do not relabel the host's live sockets. If necessary, a trusted local operator can opt into `--security-opt label=disable` for that container, understanding that it reduces SELinux isolation.

## Docker Compose

CPU build:

```sh
docker compose up --build nova
```

For the Vulkan Whisper build, choose the host render node and its group, then start only the GPU service:

```sh
export NOVA_RENDER_DEVICE=/dev/dri/renderD128
export NOVA_RENDER_GID="$(stat -c '%g' "$NOVA_RENDER_DEVICE")"
docker compose --profile gpu up --build nova-gpu
```

Only run one service at a time: both use the same loopback port, config and default data directory. The GPU image includes Mesa Vulkan drivers; mapping the render node does not prove that your GPU is supported or accessible. The selected host GPU, driver version, device permissions and container Mesa version must be compatible. NVIDIA or other non-Mesa driver stacks may need a different, matching container runtime setup.

If a configured API key uses a name other than the three shown in `compose.yaml`, add that environment variable through a local Compose override. Do not commit secrets in that override.

## Rootless Podman on Linux

This builds the GPU variant and runs it with the current user's host audio session and render node:

```sh
export NOVA_RUNTIME_DIR="${XDG_RUNTIME_DIR:?A running PipeWire session is required}"
export NOVA_RENDER_DEVICE=/dev/dri/renderD128
podman build --build-arg NOVA_FEATURES=gpu -t localhost/nova-vtuber:gpu -f Dockerfile .
podman run --rm --init --network host --userns keep-id --group-add keep-groups \
  --device "$NOVA_RENDER_DEVICE:$NOVA_RENDER_DEVICE" \
  -e XDG_RUNTIME_DIR="$NOVA_RUNTIME_DIR" \
  -e PULSE_SERVER="unix:$NOVA_RUNTIME_DIR/pulse/native" \
  -e ELEVENLABS_API_KEY -e TYPESAFE_API_KEY -e OPENAI_API_KEY \
  -v "$PWD/config.toml:/app/config.toml:rw" \
  -v "$PWD/models:/app/models:ro" -v "$PWD/container-data:/app/data:rw" \
  -v "$PWD/container-runs:/app/runs:rw" -v "$PWD/assets/avatars:/app/assets/avatars:ro" \
  -v "$NOVA_RUNTIME_DIR/pipewire-0:$NOVA_RUNTIME_DIR/pipewire-0:ro" \
  -v "$NOVA_RUNTIME_DIR/pulse/native:$NOVA_RUNTIME_DIR/pulse/native:ro" \
  localhost/nova-vtuber:gpu
```

`--group-add keep-groups` requires a compatible rootless OCI runtime, such as crun. Use `--build-arg NOVA_FEATURES=cpu` and omit the render-device and group arguments for a CPU build. Add `--env-file .env` only if you have created a private `.env` and want the container to receive its values. Files under `data/`, `runs/`, `models/`, private avatar assets, `.env`, `.git` and `target/` are excluded from the build context.

## Checks and limitations

- `podman run --rm --entrypoint /usr/local/bin/nova-listen localhost/nova-vtuber:gpu --help` checks the executable without models or audio.
- With the same UID and socket mounts as the real run, use an overridden entrypoint to run `pactl info` and `pw-cli info 0`. Seeing the socket file alone does not establish audio access.
- With the same render node and groups as the real run, run `vulkaninfo --summary` in the image and confirm it reports the intended GPU rather than a software renderer. The CPU image does not require a render node.
- Test Whisper, TTS and Mumble against a disposable configuration and a test server before using your actual memory or audio session. Connection and disconnection restart the listener with fixed audio routes; the entrypoint uses `exec` so the application can replace itself without losing the container's supervised process. Both a container start and a Mumble reconnect can take time while models load.

This package targets Linux host networking and the browser console. It does not package a desktop compositor or model server. Discord voice is experimental and has not been verified against a live server; Nova currently connects to one voice service at a time. Mounting host devices, audio sockets and network access intentionally gives the container access to those host resources.
