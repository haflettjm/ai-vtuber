**Beads workflow** — Follow analysis → discovery → root-cause-proposal → untested → test-analysis → ready-for-review → done. Read `.agents/skills/beads/SKILL.md` before ticket work. Its phase rules supersede generic ticket examples below. Run `bd-phase new "Title"` or `bd-phase start ID` for an existing outcome. Claim the returned child with `bd update CHILD --claim -s CURRENT` using its phase. Run `bd-phase CHILD FROM TO "evidence"` and dispatch the returned successor (discovery-xyz → plan-xyz) until review or a blocker. Give a small agent one scoped action and one check. Require results and review approval before done (closed + done label).

# Project Instructions for AI Agents

This file provides instructions and context for AI coding agents working on this project.

<!-- BEGIN BEADS INTEGRATION v:1 profile:minimal hash:1105d646 -->
## Beads Issue Tracker

This project uses **bd (beads)** for issue tracking. Run `bd prime` to see full workflow context and commands.

### Quick Reference

```bash
bd ready              # Find available work
bd show <id>          # View issue details
bd update <id> --claim -s CURRENT  # Claim work
bd-phase <id> ready-for-review done "approval and evidence"
```

### Rules

- Use `bd` for ALL task tracking — do NOT use TodoWrite, TaskCreate, or markdown TODO lists
- Run `bd prime` for detailed command reference and session close protocol
- Use `bd remember` for persistent knowledge — do NOT use MEMORY.md files

**Architecture in one line:** issues live in a local Dolt DB; sync uses `refs/dolt/data` on your git remote; `.beads/issues.jsonl` is a passive export. See https://github.com/gastownhall/beads/blob/main/docs/core-concepts/sync-concepts.md for details and anti-patterns.

## Agent Context Profiles

The managed Beads block is task-tracking guidance, not permission to override repository, user, or orchestrator instructions.

- **Conservative (default)**: Use `bd` for task tracking. Do not run git commits, git pushes, or Dolt remote sync unless explicitly asked. At handoff, report changed files, validation, and suggested next commands.
- **Minimal**: Keep tool instruction files as pointers to `bd prime`; use the same conservative git policy unless active instructions say otherwise.
- **Team-maintainer**: Only when the repository explicitly opts in, agents may close beads, run quality gates, commit, and push as part of session close. A current "do not commit" or "do not push" instruction still wins.

## Session Completion

This protocol applies when ending a Beads implementation workflow. It is subordinate to explicit user, repository, and orchestrator instructions.

1. **File issues for remaining work** - Create beads for anything that needs follow-up
2. **Run quality gates** (if code changed) - Tests, linters, builds
3. **Update issue status** - Finish reviewed work, update in-progress items
4. **Handle git/sync by active profile**:
   ```bash
   # Conservative/minimal/default: report status and proposed commands; wait for approval.
   git status

   # Team-maintainer opt-in only, unless current instructions forbid it:
   git pull --rebase
   git push
   git status
   ```
5. **Hand off** - Summarize changes, validation, issue status, and any blocked sync/commit/push step

**Critical rules:**
- Explicit user or orchestrator instructions override this Beads block.
- Do not commit or push without clear authority from the active profile or the current user request.
- If a required sync or push is blocked, stop and report the exact command and error.
<!-- END BEADS INTEGRATION -->


## Build & Test

```sh
# Release build (Whisper on the GPU through Vulkan; add --no-default-features for the processor only)
cargo build --release --locked

# Full test suite (serialize with --test-threads=1; see vt-8k9)
cargo test --release --locked -- --test-threads=1

# Fast dev loop (unit tests only, serialized)
cargo test --locked --lib -- --test-threads=1

# Container image with GPU Whisper
podman build --build-arg NOVA_FEATURES=gpu -t TAG .
```

Why `--test-threads=1` (`vt-8k9`): parallel Vulkan Whisper GPU context creation and teardown segfaults inside `libdrm_amdgpu`. `tests/real_audio.rs` also guards GPU tests with a process-local mutex, and `--test-threads=1` prevents parallel teardown across test binaries.

Things that are easy to miss:
- **Studio**: after changing `studio/`, run `npm ci && npm run build` there. The output `src/ui/studio/studio.js` and `studio.css` is compiled into Nova and is committed.
- **3D stage**: `stage/` is git-ignored. `scripts/build-stage.sh` makes it from `theater/`, and needs large files that are not in the repo. Without it `/stage` shows the plain avatar page.
- **Image**: `.dockerignore` is an allow list. A new file under `persona/` that the code includes must be added there, or the image build fails.
- **Config and routes**: a new key belongs in `docs/CONFIG.md`, a new route in `docs/HTTP.md`.

Helper scripts:
- `scripts/start-local-brain.sh [chat|vr|gaming|status|stop]`: runs local `llama-server` (`Qwen4-35B-A3B-Uncensored` Q4_K_M on `127.0.0.1:8080`).
- `scripts/setup-aec.sh [status|load|unload]`: loads PipeWire `module-echo-cancel` (`nova_aec_source` / `nova_aec_sink`).

## Architecture Overview

Nova is a single-process Rust application (`vtuber`) built around an in-process `tokio::sync::broadcast` event bus (`src/events.rs`, capacity 4096). Most parts only publish and read `Event` records:

1. Input (`audio` -> `vad` -> `asr`): 16 kHz capture from the microphone or a call feeds Silero VAD, Smart Turn and laugh detection on the processor, and Whisper on the GPU.
2. Cognition (`src/brain.rs`): collects a turn, drops her own echo, and asks the operator whether the line is for her. The `Speaker` is one streamed model call that answers in two plain lines (a `MOOD:` line, then her words), not JSON. The `Thinker` updates board, mood, facts, opinions, goals and topics in the background. `src/llm/brains.rs` switches between models.
3. Output: `src/voice.rs` streams ElevenLabs speech to `pw-play`. `src/avatar.rs` sends avatar commands, `src/stage.rs` feeds the 3D stage, `src/moves.rs` makes new moves. `src/computer.rs` only does dry runs.
4. Memory (`src/memory.rs`, `src/memory/`): turns, facts, people, diary and more in embedded Turso (`data/memory.db`). `src/eventlog.rs` writes `runs/*.jsonl`.
5. Learning (`src/evolve/`, `src/emotes.rs`): suggests changes to skills and moves. The owner approves them.
6. Pages (`src/ui.rs`, `src/ui/`): console, Studio, avatar, memory and learning, over `axum`.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the details, [docs/CONFIG.md](docs/CONFIG.md) for every setting, [docs/HTTP.md](docs/HTTP.md) for every route, and [docs/README.md](docs/README.md) for the rest.

## Conventions & Patterns

- **Rust only**: keep all application code and tests in Rust (no Python runtime or sidecars).
- **Embedded Turso only**: persist long-term state and vectors in local `data/memory.db` via the `turso` crate.
- **Localhost UI & CSRF guard**: bind the `axum` UI strictly to `127.0.0.1` and require `x-vtuber: 1` on `POST` routes (`/mute`, `/say`).
- **Env-only secrets**: load API keys strictly from environment variables (`ELEVENLABS_API_KEY`, `TYPESAFE_API_KEY`, `XAI_API_KEY`), never in `config.toml` or logs.
- **Git-ignored runtime artifacts**: keep `data/`, `runs/`, `models/`, `target/`, and `*.db` out of git.
- **Issue tracking**: track work with `bd` (beads) rather than markdown TODOs or plan checklists.
- **Punctuation**: never use em dashes (U+2014) or en dashes (U+2013) in docs, comments, or responses.
