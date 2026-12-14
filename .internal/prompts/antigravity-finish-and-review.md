# Prompt for Antigravity: review and finish the AI VTuber

You're taking over a Rust project at `~/git/personal/ai-vtuber`. It's an AI VTuber. It listens to the owner through the mic, thinks, and talks back as a character named Nova. Later it will drive a rigged avatar, speak with an emotive voice, stream, and dance. Do two jobs in order: **first review what exists, then finish the open work.** Stop after the review and show it to me before you build anything.

## Read first

- `CLAUDE.md`, `AGENTS.md`: project rules. Follow them.
- `.internal/specs/`: the designs. `2026-12-12-ai-vtuber-design.md` is the whole system. `2026-12-13-thinker-speaker-design.md` describes the current brain.
- `.internal/plans/2026-12-13-phase1-transcription-harness.md`
- `docs/ARCHITECTURE.md` is out of date. It still describes Python. The code is all Rust now.
- `bd list --status open` and `bd show <id>`: the task tracker (beads). Use `bd` for tracking, not markdown TODOs.

## What's built (all Rust, under `src/`)

- **Hearing:** mic via `pw-record` → Silero VAD (`vad.rs`, with a noise-burst discard) → Whisper large-v3-turbo on the GPU through Vulkan (`asr.rs`) → partial and final transcripts. `session.rs` ties these together.
- **Events:** a tokio broadcast bus (`events.rs`), a JSONL log of every event (`eventlog.rs`), and a state machine (`state.rs`).
- **UI:** axum on 127.0.0.1:8765 with SSE (`ui.rs`, `ui/index.html`), plus mute and typed-input endpoints.
- **Brain** (`brain.rs`):
  - A **speaker** makes one JSON LLM call per turn and returns a script of lines, each with an emotion and sound tags (`script.rs`).
  - A **thinker** runs in the background. It updates a shared "board" (goal, why, plan, notes, bring_up), learned facts, and mood (`persona.rs`, which caps each mood change at 0.1).
  - The thinker can make Nova speak on her own after an idle period.
- **Memory** (`memory.rs`): Turso 0.9 with vector search. Embeddings come from bge-small ONNX (`embed.rs`). Turso was chosen over SQLite on purpose.
- **Persona and skills:** `persona/actor.md` and `skills/*.md` (matched by embedding similarity).
- **LLM backends** (`llm.rs`): an OpenAI-compatible API, the Grok CLI (rejected: too slow and acts like a coding agent), and the Codex CLI (current, works, about 4 s a turn).
- **Programs** (`src/bin/`): `listen` (the full app), `chat` (text-only brain testing), `probe`, `bench`, `replay`.

## Not built yet

- Voice output (Orpheus TTS)
- Echo cancellation, so Nova doesn't hear herself
- The avatar (a browser VRM page driven by the brain)
- Interruptions and end-of-turn judgment (Jev)
- Streaming, and the safety work that streaming needs
- Dancing

## Job 1: Review (stop and report before changing anything)

1. **Back up first.** The source code has **never been committed**: `git ls-files` shows only the beads scaffolding. Before you touch anything, ask me whether to make a first commit of the current tree on a new branch. Do not push.
2. Build and test: `cargo build --release` and `cargo test --release`. The real-audio tests need the GPU and must run one at a time (they hold a mutex already). Report pass/fail counts and timings.
3. Review the code for:
   - Correctness bugs, especially the async timing in `brain.rs` (reply deadline, think coalescing, idle speech) and the VAD/ASR hand-off in `session.rs`.
   - Security. The UI must bind 127.0.0.1 only, and POST endpoints must require the `x-vtuber: 1` header. API keys come only from environment variables. The CLI LLM backends must keep every tool, shell, file, and web access disabled.
   - Spec drift: where the code does something different from the specs.
   - Dead code, and anything left over from the Python plan.
4. Check that the open beads still make sense. vt-9ah.2 mentions Grok, but the backend is now Codex.
5. Write the review to `.internal/reviews/<date>-antigravity-review.md`. Rank findings by severity, and give each one a file:line and a concrete failure scenario. Then stop and show me.

## Job 2: Finish (only after I approve the review)

Work in this order. Spec or plan first, then code. Write tests for each piece. Give me performance numbers (latency in ms) for anything on the conversation path.

1. Fix the review's confirmed bugs.
2. `vt-9ah.5`: rewrite `docs/ARCHITECTURE.md` for the Rust code.
3. `ui/index.html`: update it for the current `reply` and `thought` events. It still references old fields (`reply_pass_s`, `actor_pass_s`, `memory_saved`).
4. `vt-cpj`, `vt-kqz`: tune sentence splitting and noise discard using the `replay` tool on recorded sessions in `runs/`.
5. **Voice output:** Orpheus TTS that speaks the script lines with their emotion and sound tags. Measure time to first audio.
6. **Echo cancellation** so the mic ignores Nova's own voice.
7. `vt-rq3`: interruptions and end-of-turn judgment.
8. **Avatar:** a browser VRM page (free sample model) with expressions and lip sync driven by the bus.

Do not start these without asking me:
- `vt-9ah.6` (intention queue / dynamic timing): I deferred it.
- `vt-l8c` (dancing)
- `vt-j4j` (speaker recognition)
- Anything for streaming

## Rules

- Rust only. Don't add Python.
- Keep TursoDB. Don't switch to SQLite.
- Nova is an AI and knows it. She's learning, has opinions and pushes back, but never invents a human past. No catchphrases or comic-book backstory.
- Mood moves slowly and naturally. Replies are short and spoken: usually one line, one emotion, sound tags rarely.
- Never weaken a security control. Never put keys in code, config, logs, or the DB. `data/` and `runs/` stay git-ignored.
- Don't commit or push unless I say so. Use `bd` to track work and close beads with a reason.
- Stop only processes you started. The GPU (RX 9070 XT, Vulkan) segfaults when several Whisper contexts run at once (vt-8k9), so don't run GPU tests in parallel.
