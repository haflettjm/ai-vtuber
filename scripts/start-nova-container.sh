#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
NAME="nova-vtuber"
IMAGE="${NOVA_IMAGE:-localhost/nova-vtuber:full}"
UI_PORT="${NOVA_UI_PORT:-8766}"
RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/1000}"
ENV_TMP="$ROOT/container-data/.relaunch.env"

cleanup() {
  rm -f "$ENV_TMP"
}
trap cleanup EXIT

# Preserve existing container env vars and forward API keys from host env / bash profile without printing secrets.
python3 - "$NAME" "$ROOT/container-data/runtime.env" "$ROOT/.env" "$ENV_TMP" "$RUNTIME_DIR" <<'PY'
import json, os, subprocess, sys

name, fallback_file, root_env, out_file, runtime_dir = sys.argv[1:6]
skip = {"PATH", "HOME", "HOSTNAME", "NOVA_MUMBLE_PYTHON", "container"}
forwarded_keys = (
    "OPENSCALE_API_KEY",
    "TYPESAFE_API_KEY",
    "JEV_API_KEY",
    "OU_API_KEY",
    "ELEVENLABS_API_KEY",
    "OPENAI_API_KEY",
    "NOVA_LOCAL_LLM_KEY",
)
env_map = {}

proc = subprocess.run(["podman", "inspect", name], capture_output=True, text=True)
if proc.returncode == 0:
    try:
        items = json.loads(proc.stdout)
        for entry in items[0]["Config"].get("Env", []):
            if "=" in entry:
                k, v = entry.split("=", 1)
                if k not in skip and v:
                    env_map[k] = v
    except Exception:
        pass

for path in (fallback_file, root_env):
    if os.path.exists(path):
        with open(path, "r", encoding="utf-8") as fh:
            for line in fh:
                line = line.strip()
                if not line or line.startswith("#") or "=" not in line:
                    continue
                k, v = line.split("=", 1)
                k = k.strip().removeprefix("export ").strip()
                v = v.strip().strip('"').strip("'")
                if k not in skip and v and k not in env_map:
                    env_map[k] = v

# Pull allowlisted API keys from interactive/login bash profile.
bash_env = {}
try:
    bp = subprocess.run(["bash", "-lic", "env -0"], capture_output=True, timeout=5)
    if bp.returncode == 0:
        for chunk in bp.stdout.split(b"\x00"):
            if b"=" in chunk:
                k, v = chunk.decode("utf-8", errors="ignore").split("=", 1)
                if k in forwarded_keys and v.strip():
                    bash_env[k] = v.strip()
except Exception:
    pass

for k in forwarded_keys:
    host_val = os.environ.get(k, "").strip()
    if host_val:
        env_map[k] = host_val
    elif k in bash_env:
        env_map[k] = bash_env[k]

if not env_map.get("OPENSCALE_API_KEY"):
    os_key_file = os.path.expanduser("~/.config/openscale/api-key")
    if os.path.isfile(os_key_file):
        with open(os_key_file, "r", encoding="utf-8") as fh:
            val = fh.read().strip()
            if val:
                env_map["OPENSCALE_API_KEY"] = val

env_map.setdefault("XDG_RUNTIME_DIR", runtime_dir)
env_map.setdefault("PULSE_SERVER", f"unix:{runtime_dir}/pulse/native")

fd = os.open(out_file, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
try:
    payload = "".join(f"{k}={v}\n" for k, v in sorted(env_map.items())).encode("utf-8")
    os.write(fd, payload)
finally:
    os.close(fd)
print(f"prepared {len(env_map)} env keys (openscale_set={'OPENSCALE_API_KEY' in env_map})")
PY

GPU_ARGS=()
if [ -e /dev/dri/renderD128 ]; then
  GPU_ARGS+=(--device /dev/dri/renderD128:/dev/dri/renderD128)
else
  echo "warning: /dev/dri/renderD128 not found; Whisper will fall back to CPU Vulkan" >&2
fi

podman stop "$NAME" >/dev/null 2>&1 || true
podman rm "$NAME" >/dev/null 2>&1 || true

PI_HOST_MOUNTS=()
for ro_dir in \
  "$HOME/git/personal/llm-skills" \
  "$HOME/.claude/skills" \
  "$HOME/git/personal/ponytail/.openclaw/skills" \
  "$HOME/.local/share/ui-kit" \
  "$HOME/.local/share/pi-node"; do
  if [ -d "$ro_dir" ]; then
    PI_HOST_MOUNTS+=(-v "$ro_dir:$ro_dir:ro")
  fi
done

podman run -d \
  --name "$NAME" \
  --restart=unless-stopped \
  --init \
  --network=host \
  --userns=keep-id \
  --group-add=keep-groups \
  "${GPU_ARGS[@]}" \
  --env-file "$ENV_TMP" \
  -e "HOME=$HOME" \
  -e "XDG_CACHE_HOME=/app/data/.cache" \
  -v "$ROOT/assets/avatars:/app/assets/avatars" \
  -v "$ROOT/assets/animations:/app/assets/animations" \
  -v "$HOME/.pi:$HOME/.pi" \
  -v "$HOME/.pi:/tmp/.pi" \
  "${PI_HOST_MOUNTS[@]}" \
  -v "$ROOT/pi-harness:/app/pi-harness" \
  -v "$ROOT/container-data/config.toml:/app/config.toml" \
  -v "$ROOT/models:/app/models" \
  -v "$ROOT/container-runs:/app/runs" \
  -v "$ROOT/stage:/app/stage" \
  -v "$RUNTIME_DIR/pulse/native:$RUNTIME_DIR/pulse/native" \
  -v "$RUNTIME_DIR/pipewire-0:$RUNTIME_DIR/pipewire-0" \
  -v "$ROOT/container-data:/app/data" \
  "$IMAGE" >/dev/null

cleanup

for _ in $(seq 1 40); do
  if python3 -c "import json, urllib.request; d=json.loads(urllib.request.urlopen('http://127.0.0.1:${UI_PORT}/status', timeout=2).read()); assert d.get('ok')" >/dev/null 2>&1; then
    echo "nova-vtuber ready at http://127.0.0.1:${UI_PORT}"
    exit 0
  fi
  sleep 0.5
done

echo "nova-vtuber did not become ready on http://127.0.0.1:${UI_PORT}/status" >&2
podman logs --tail 40 "$NAME" >&2 || true
exit 1
