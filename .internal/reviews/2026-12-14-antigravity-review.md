# Architecture review, 2026-12-14

## What this repo does, and the load assumed

A single-owner, real-time voice conversation harness for an AI VTuber named Nova, on one Linux machine (RX 9070 XT, 16 GB). Mic audio comes in through PipeWire, Silero VAD cuts it into utterances, Whisper on the Vulkan GPU transcribes, and a fast Speaker plus a slow background Thinker (sharing Turso vector memory) write the reply. A local page on 127.0.0.1:8765 shows it all. Assumed load: one speaker, one process, long sessions (hours).

## Build and test baseline

- `cargo build --release --locked`: ok, 66 s (cold dependency build was cached, only the crate compiled).
- `cargo test --release --locked -- --test-threads=1`: 83 s wall including compile. 40 passed, 0 failed, 2 ignored (`tests/calibrate.rs`, manual).
  - unit: 35 passed in 2.41 s
  - `embed_real`: 1 passed in 0.20 s
  - `real_audio` (GPU, serialized): 4 passed in 2.05 s

## Security check

Confirmed safe:
- `src/ui.rs:45` binds 127.0.0.1 only.
- `src/ui.rs:66` and `src/ui.rs:84` reject POSTs without `x-vtuber: 1`.
- `src/llm.rs:80` reads the API key from the environment only. No key-like strings found in the tree.
- `CodexCli` (`src/llm.rs:194-225`) turns off 15 tools, web search, user config and rules, and runs read-only.
- `.gitignore` covers `runs/`, `data/`, `models/`, `target/`.

One gap: finding 5.

## Findings, most important first

1. **Must fix: the turn runs inline and freezes the brain loop** (`src/brain.rs:211-216`, `:231`).
   `self.clone().turn(turn).await` runs inside the `select!`. For the 4 s (up to 60 s with retry) the LLM takes, no events are read. If you speak again 200 ms later, `VOICE_START` and `FINAL_TEXT` wait unread, Nova finishes a stale reply, saves it, and cannot be interrupted. A `Lagged` error on `:231` is also skipped silently, so a lost `VOICE_END` leaves `user_speaking` true forever and blocks every later reply.
   Fix: spawn the turn with a per-turn cancel token; keep draining events; reset `user_speaking` on `Lagged`.

2. **Must fix: no speech lifecycle, so unspoken text is saved and idle fires mid-speech** (`src/brain.rs:400-436`).
   The full reply is written to Turso and `last_activity` is touched the moment the LLM returns, before any audio. With voice on, a 26 s reply trips `idle_s = 25` while she is still talking, and an interruption leaves unspoken sentences in memory with no `interrupted` mark (spec: conversation-layer-design.md:106-108).
   Fix: add `SPEECH_START`, `SPEECH_END`, `TURN_CANCEL`; commit on `SPEECH_END` with the words actually spoken.

3. **Must fix: a slow transcript splits one thought into two turns** (`src/brain.rs:208,239-250`, `src/asr.rs:244-247,260`).
   `VOICE_END` starts a 600 ms countdown. If Whisper takes longer (queued behind a partial), the countdown fires with the first clause only and the second clause becomes a second reply. `voice_end` also returns with no event for clips under 0.3 s or empty text, so nothing says that utterance is finished.
   Fix: publish `VOICE_DISCARD` (reason short or empty) when no final is produced, and hold turn assembly while an utterance is pending (2 s cap).

4. **Must fix: thinker bugs** (`src/brain.rs:443-461,472,481-485,498-508`).
   a) A trigger arriving between `think_again.swap(false)` (`:455`) and `thinking.store(false)` (`:460`) sets `think_again` after the worker has decided to exit, so that reflection is lost.
   b) `:505-507` overwrite plan, notes and bring_up even when the thinker returns empty lists (common on idle runs), erasing the board, despite the comment at `:498`.
   c) `:472` embeds the last three turns in reverse order.
   d) `:484` always says silence lasted `idle_s` (25 s) even after backoff waited 100 to 400 s.

5. **Must fix (security): prompt files are world-readable in /tmp, and CodexCli lacks the no-tools preamble** (`src/llm.rs:143-145,201-216,248-259`).
   `/tmp/ai-vtuber-codex/sys-*.md` holds remembered facts and chat history, created with the default umask. Any local user can read it during a call.
   Fix: use `data/tmp/codex` (git-ignored) with 0700/0600 permissions, and prepend `NO_TOOLS`.

6. **Should fix: aborted partial jobs still run on the GPU** (`src/asr.rs:176-183`).
   `voice_end` aborts the partial task, but a job already in the channel is still transcribed, delaying the final pass by up to ~200 ms.
   Fix: `if job.reply.is_closed() { continue; }` in the worker loop.

7. **Should fix: VAD edge cases** (`src/session.rs:137-149`, `src/vad.rs:50-66,129-170`).
   Muting leaves pre-roll audio and Silero state in place. `frame_samples < 64` underflows at `vad.rs:64`. A 30 s forced split starts the next segment with an empty pre-roll and loses about 100 ms of speech.
   Fix: validate `frame_samples == 512`, add `reset()` on mute, keep the tail across a split.

8. **Should fix: SIGTERM and handle growth** (`src/bin/listen.rs:82-85`, `src/session.rs:113,260`).
   `runs/20261213-181822.jsonl` and `runs/20261213-190417.jsonl` have a `session_start` and no `session_end`, so they were stopped without a clean close. `finals` grows for the whole session, and `write_wav` errors are dropped.
   Fix: also catch SIGTERM, prune finished handles, publish an `ERROR` on write failure.

9. **Should fix: UI drift** (`src/ui/index.html:153,169,173-174`).
   Still reads `reply_pass_s`, `actor_pass_s`, `memory_saved`. Reply timings show a dash, "Just learned" never fills, `thought` events are ignored, and there is no stop button.

10. **Lean: dead code and stale docs** (`src/persona.rs:17`, `src/script.rs:22`, `src/memory.rs:101`, `src/llm.rs:135-182`, `docs/ARCHITECTURE.md`).
   `persona_summary`, `Script.mood` and `set_turn_embedding` have no production callers. `GrokCli` (about 95 lines) was rejected as a backend. `ARCHITECTURE.md` still describes Python and SQLite. `persona_summary` has a test, so check tests before deleting.

## Spec drift

- Conversation-layer spec says SQLite and sqlite-vec, faster-whisper on CPU, a reply pass plus an actor pass. Code uses Turso, whisper.cpp on GPU, one Speaker pass. The thinker-speaker spec supersedes the passes; the others are noted as intentional.
- Spec requires `interrupted` on partial turns and a CancelToken. Neither exists yet.

## Beads

- `vt-9ah.2` still says Grok and the two-pass timings. `vt-t6j` is in progress with an expired lease and no description. `vt-08d` is complete (5 of 5 children) and can close.

Verdict: the hearing path and memory are solid and tested. Fix the turn lifecycle (1 to 4) before adding voice, since TTS depends on it.

Not checked: live microphone behaviour, the Codex CLI itself, GPU memory with Orpheus loaded.
