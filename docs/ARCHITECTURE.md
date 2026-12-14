# AI VTuber (Nova): Architecture

Last updated: 2026-12-14.
Related docs: [PERFORMANCE.md](PERFORMANCE.md), [design specs](../.internal/specs/), [plans](../.internal/plans/), [proposals](../.internal/proposals/), [code review](../.internal/reviews/2026-12-14-antigravity-review.md).

Nova is a single-process Rust application (`vtuber`) for real-time voice conversation on one Linux machine (PipeWire audio, ONNX CPU VAD/embeddings, Vulkan GPU Whisper, embedded Turso vector memory, local or CLI LLM backends, ElevenLabs TTS, permission-tiered computer policy, and OSC/dry-run avatar control).

## 1. Overview

Every component reports what happened as a timestamped `Event` on one in-process broadcast `Bus` (`src/events.rs`). Modules communicate through the bus rather than calling across subsystem boundaries directly.

```
[BUILT]
  Mic (pw-record, 16 kHz s16 -> f32) / File (ffmpeg)
   │
   ▼
  Silero VAD (models/silero_vad.onnx on CPU) + Segmenter (hysteresis, preroll, speaking bar)
   │  VOICE_START, VOICE_END (+ utt-NNN.wav), VOICE_DISCARD, MIC, PERF
   ▼
  Whisper (whisper-rs, Vulkan GPU, large-v3-turbo-q5_0)
   │  PARTIAL_TEXT (0.3s, beam=1), FINAL_TEXT (beam=5), VOICE_DISCARD (short/empty)
   ▼
  ┌────────────────────────── Event Bus (tokio broadcast, 4096) ──────────────────────────┐
  │                                                                                       │
  ├──► EventLog (runs/*.jsonl)                                                            │
  ├──► ConversationState (state.rs)                                                       │
  ├──► UI Server (src/ui.rs: axum on 127.0.0.1:8765, SSE /events + /mute + /say)          │
  │                                                                                       │
  ▼                                                                                       │
  Brain (src/brain.rs)                                                                    │
   ├─ Turn assembly: turn_gap_ms (600 ms) + pending_asr (2 s cap) + TYPED_TEXT            │
   ├─ Echo & barge-in: EchoWindow (>60% LCS overlap -> ECHO_DROPPED) or CancelToken       │
   ├─ Speaker (1 JSON LLM call): persona/actor.md + mood + board + memories + skills      │
   │    └─► Script (lines[{emotion, text}]) ──► REPLY + AvatarCmd::Expression              │
   ├─ Voice (src/voice.rs): 1.8 s filler (SPEECH_FILLER), 10 s timeout recovery           │
   │    └─► ElevenLabsTts (eleven_v4_turbo, FGY2WhTYpPnrIDTdsKH5, alignment) ─► pw-play   │
   │        SPEECH_START, SPEECH_END -> commits spoken_text + interrupted flag to Turso   │
   └─ Thinker (background, coalesced, after exchange + idle_s):                           │
        ├─ Updates Board (self_state), Mood (max_step 0.1), Facts, Opinions, Goals        │
        ├─ Summarizer -> Episodes (every 16 turns)                                        │
        ├─ ActionRunner (Policy tiers 0..4, DryRunComputer) -> action_log, COMPUTER_ACTION│
        └─ AvatarRig (DryRunAvatar / OscAvatar UDP 9000) -> AVATAR_STATE                  │
                                                                                          │
  Memory (src/memory.rs): Turso data/memory.db + bge-small-en-v1.5 (384-dim CPU ONNX)     │

[PLANNED / HELD]
  - Integrated AEC / aec3 fallback (vt-lv0.3; scripts/setup-aec.sh helper exists)
  - Jev turn-taking operator + Smart Turn v3.2 (vt-rq3)
  - UI redesign for Thinker/Speaker events (vt-t6j) + browser VRM avatar page (vt-p82)
  - TikTok LIVE review queue & moderation (vt-wtg)
  - Streaming LLM->TTS clause chunking, local TTS backend (e.g. Qwen3-TTS), Vision/Twitch
  - Held: StimulusQueue wiring / intention queue (vt-9ah.6), speaker ID (vt-j4j), dancing (vt-l8c)
```

## 2. Modules

All library modules are exported from `src/lib.rs`, with six binaries in `src/bin/`.

| File | Role |
|---|---|
| `src/lib.rs` | Crate root exporting all library modules |
| `src/config.rs` | Loads `config.toml` into typed structs (`deny_unknown_fields`); secrets stay in env vars |
| `src/events.rs` | Defines `Event`, `Bus` (`tokio::sync::broadcast`, capacity 4096), monotonic clock, and 25 event constants |
| `src/eventlog.rs` | Subscribes to `Bus` and appends JSONL events to `runs/<session>.jsonl`; reads logs back |
| `src/state.rs` | Tracks `user_speaking`, `utterance_id`, `partial_text`, and `finals` from events |
| `src/audio.rs` | Captures 16 kHz mono `f32` frames from `pw-record` (mic) or `ffmpeg` (file); lists mics via `pactl` |
| `src/vad.rs` | Runs `SileroVad` (`ort` ONNX with 64-sample context) and `Segmenter` hysteresis/noise discard |
| `src/asr.rs` | Runs `WhisperEngine` (`whisper-rs`, Vulkan GPU default) on one dedicated worker thread for partials and finals |
| `src/session.rs` | Wires `Source` -> `Segmenter` -> `Transcriber` -> `Bus`, mute control, `Meter`, `Perf`, and WAV recording |
| `src/persona.rs` | Re-reads `persona/actor.md`, embedding-matches `skills/*.md`, and manages `Mood` step clamping and decay |
| `src/script.rs` | Parses Speaker JSON scripts, validates 10 emotions, cleans/maps `<tag>` and `[audio_tag]` markers |
| `src/llm.rs` | Implements `Llm` backends: `OpenAiCompat` (with local Qwen4 `chat_template_kwargs`), `CodexCli`, `GrokCli`, `FakeLlm` |
| `src/embed.rs` | Computes 384-dim L2-normalized `bge-small-en-v1.5` embeddings on CPU via `ort` + `tokenizers` |
| `src/memory.rs` | Embedded Turso store (`turns`, `facts`, `self_state`, `episodes`, `opinions`, `goals`, `action_log`) + cosine search |
| `src/brain.rs` | Orchestrates turn assembly, self-echo drop, barge-in cancel, Speaker + TTS playback, and background Thinker |
| `src/voice.rs` | `TtsEngine` trait, `ElevenLabsTts` timestamped streaming to `pw-play`, std-only base64 decoder, `FakeTts` |
| `src/computer.rs` | Defines permission `Tier` 0..4, `ComputerAction`, deterministic `Policy`, `KillSwitch`, and `DryRunComputer` |
| `src/avatar.rs` | `AvatarCmd`, hand-encoded OSC 1.0 UDP encoder, `DryRunAvatar`, `OscAvatar`, and safety-gated `AvatarRig` |
| `src/harness.rs` | Provides `StimulusQueue` (priority + TTL), `CancelToken`, episode `Summarizer`, and audited `ActionRunner` |
| `src/ui.rs` | Serves `src/ui/index.html` and SSE/control routes on `127.0.0.1` via `axum` |
| `src/bin/listen.rs` | Main live voice + brain + TTS + UI daemon (`listen`) |
| `src/bin/chat.rs` | Terminal text-only brain chat CLI (`chat`) |
| `src/bin/harness.rs` | Offline cognitive/computer/avatar demo, DB inspection (`status`), `avatar-test`, and `voice-test` (`harness`) |
| `src/bin/replay.rs` | Sweeps VAD parameters over a recorded WAV against a long-form Whisper reference (`replay`) |
| `src/bin/bench.rs` | Benchmarks Whisper model files and thread counts on a WAV file (`bench`) |
| `src/bin/probe.rs` | Tests saved utterance WAVs across input gains through Silero and Whisper (`probe`) |

## 3. Event Bus

`Bus::publish` is non-blocking (`tokio::sync::broadcast`, capacity 4096). Subscribers that fall behind receive `RecvError::Lagged` (`Brain::run` resets `user_speaking` and clears `pending_asr`; `Session` resets `nova_speaking`; `eventlog::run` writes a `log_lagged` record). Parts never invoke one another directly across subsystem boundaries: they publish and subscribe to `Event { type, data, t, wall }`.

| Event constant | String | Meaning | Published by | Consumed by |
|---|---|---|---|---|
| `SESSION_START` | `session_start` | Session started (model, device, VAD config) | `Session::run` | `eventlog`, `ui` SSE |
| `SESSION_END` | `session_end` | Session shutting down (utterance count) | `Session::run`, `bin/harness --demo` | `eventlog`, `Session` state task, `Brain::run`, `ui` SSE |
| `VOICE_START` | `voice_start` | VAD entered speech for `utterance_id` | `Session::run` | `ConversationState`, `Brain::run`, `eventlog`, `ui` SSE |
| `VOICE_END` | `voice_end` | VAD ended utterance (duration, stats, WAV path) | `Session::run` | `ConversationState`, `Brain::run`, `eventlog`, `ui` SSE |
| `VOICE_DISCARD` | `voice_discard` | Dropped noise, `< 0.3 s` clip, or empty transcript | `Session::run`, `Transcriber::voice_end` | `ConversationState`, `Brain::run`, `eventlog`, `ui` SSE |
| `PARTIAL_TEXT` | `partial_text` | Changed live Whisper hypothesis during speech | `Transcriber::voice_start` | `ConversationState`, `Brain::run` (echo/barge-in), `eventlog`, `ui` SSE |
| `FINAL_TEXT` | `final_text` | Final Whisper transcript with probabilities and timings | `Transcriber::voice_end` | `ConversationState`, `Brain::run`, `eventlog`, `ui` SSE |
| `ERROR` | `error` | Non-fatal audio/ASR/WAV write error | `Transcriber`, `Session` | `eventlog`, `ui` SSE |
| `PERF` | `perf` | 1 Hz VAD microseconds and audio backlog stats | `Session::run` | `eventlog`, `ui` SSE |
| `MIC` | `mic` | Mic mute state toggled | `Session::run` | `eventlog`, `ui` SSE |
| `TYPED_TEXT` | `typed_text` | Text message from UI or CLI | `ui::say`, `bin/chat`, `bin/harness` | `Brain::run`, `eventlog`, `ui` SSE |
| `USER_TURN` | `user_turn` | Assembled user turn dispatched to Speaker | `Brain::turn` | `eventlog`, `ui` SSE |
| `REPLY` | `reply` | Validated Speaker script, mood, memories, skills, timings | `Brain::publish_reply` | `bin/chat`, `bin/harness`, `eventlog`, `ui` SSE |
| `THOUGHT` | `thought` | Thinker board update, facts, mood, `say_now`, elapsed time | `Brain::think_once` | `bin/chat`, `bin/harness`, `eventlog`, `ui` SSE |
| `LLM_ERROR` | `llm_error` | Speaker, Thinker, skills, or summarizer error | `Brain::error` | `bin/chat`, `eventlog`, `ui` SSE |
| `TURN_CANCEL` | `turn_cancel` | Active turn cancelled (e.g. `barge_in`) | `Brain::cancel_active_turn` | `Session` state task, `Brain::run`, `bin/harness`, `eventlog`, `ui` SSE |
| `SPEECH_START` | `speech_start` | TTS playback starting (`filler`, `lines`) | `Brain::speak_with_voice` | `Session` state task, `eventlog`, `ui` SSE |
| `SPEECH_END` | `speech_end` | TTS finished (`spoken_text`, `interrupted`, `ttfa_ms`, `playback_s`, `turn_id`) | `Brain::speak_voiced` / `speak_with_voice` | `Session` state task, `eventlog`, `ui` SSE |
| `SPEECH_FILLER` | `speech_filler` | Thinking filler spoken before slow Speaker response | `Brain::speak_voiced` | `eventlog`, `ui` SSE |
| `ECHO_DROPPED` | `echo_dropped` | Heard transcript dropped as Nova self-echo | `Brain::run` | `eventlog`, `ui` SSE |
| `EPISODE_SUMMARY` | `episode_summary` | Turn window summarized into `episodes` table | `Summarizer::maybe_summarize` | `bin/harness`, `eventlog`, `ui` SSE |
| `GOAL_UPDATE` | `goal_update` | Durable goal inserted or updated | `Brain::think_once` | `eventlog`, `ui` SSE |
| `OPINION_UPDATE` | `opinion_update` | Topic opinion inserted or updated | `Brain::think_once` | `eventlog`, `ui` SSE |
| `COMPUTER_ACTION` | `computer_action` | Evaluated computer action (allowed or denied) | `ActionRunner::run` | `eventlog`, `ui` SSE |
| `AVATAR_STATE` | `avatar_state` | Applied, denied, or emergency-stop avatar command | `AvatarRig` | `bin/harness`, `eventlog`, `ui` SSE |

## 4. Brain (`src/brain.rs`, `src/persona.rs`, `src/harness.rs`)

### Turn Assembly, Echo Rejection, and Barge-In
- `Brain::run` collects `FINAL_TEXT` segments into `parts` and sets a deadline `turn_gap_ms` (600 ms) in the future. If the user is still speaking (`user_speaking`) or an utterance is awaiting Whisper (`pending_asr`, capped at `PENDING_ASR_CAP` = 2 s so lost events never stall forever), dispatch waits until Whisper finishes or discards (`VOICE_DISCARD`), then merges all parts into one `USER_TURN`. `TYPED_TEXT` cancels any active turn and fires immediately.
- **Self-echo drop**: While TTS is playing (`EchoWindow.active`) and for `ECHO_TAIL` = 3 s after playback ends, `PARTIAL_TEXT` and `FINAL_TEXT` with at least 3 words and LCS word overlap `> 0.60` against the current/last spoken text are dropped with `ECHO_DROPPED` instead of cancelling Nova or entering memory. `Session` also passes `nova_speaking` into `Segmenter` so VAD raises its start threshold to `speaking_start_prob` (0.75) and `speaking_start_frames` (6) during TTS.
- **Barge-in and cancel**: While `is_turn_active()` (`speaking_audio` or `active_turn` present), `PARTIAL_TEXT` or `FINAL_TEXT` matching `is_barge_in` (2+ words, or single words `"wait"`, `"stop"`, `"no"`) calls `cancel_active_turn("barge_in")`, cancelling the per-turn `CancelToken`, publishing `TURN_CANCEL`, and running `AvatarRig::emergency_stop()`. Single-word backchannels (such as `"yeah"`) are ignored without interrupting.

### Speaker vs. Thinker and the Shared Board
- **Speaker** (`Brain::speak` / `call_speaker`): A single JSON LLM call using `[llm]` settings (`reasoning_effort`). Every turn, it re-reads `persona/actor.md` from disk (`load_persona`), loads decayed `Mood` + `delivery_hint()`, reads `Board` (`goal`, `why`, `plan`, `notes`), embeds the user query with `bge-small`, retrieves up to `k_facts` (6) facts, `k_past_turns` (4) past-session turns, up to 4 `opinions` (all filtered by `max_memory_distance` = 0.5), the latest `episode` for the session, up to 5 `active_goals`, matching `skills/*.md`, and `recent_turns` (12) of the current session. It writes a `Script` directly (retrying once on invalid JSON, falling back to `script::fallback` on plain text) and never changes mood.
- **Thinker** (`Brain::think` / `think_once`): Runs in the background using `[brain].thinker_effort` (`medium`) and `max_tokens.max(1500)`, coalescing concurrent `AfterExchange` triggers via `ThinkState`. It reads up to 16 recent turns, embeds the last 3 turns to search up to 10 facts and opinions, and asks the Thinker LLM for JSON `Thought` updates:
  - **Board** (`self_state["board"]`): `goal`, `why`, `plan` (max 3), `notes` (max 4), `bring_up` (max 3). On `Idle` triggers, empty `plan`/`notes`/`bring_up` arrays keep the existing board intact.
  - **Mood** (`self_state["mood"]`): `valence` (-1..1), `energy` (0..1), `label`, `reason`. Decays exponentially toward `[mood]` baseline with `half_life_s` (900 s; resets `label` when decay factor `k < 0.25`). Thinker changes are clamped per run to `+-max_step` (0.1). `Mood::delivery_hint()` maps quadrants to `"upbeat and quick"`, `"warm and relaxed"`, `"sharp and brisk"`, or `"low-key and dry"`.
  - **Opinions**: Upserted into `opinions` by `topic`, clamping valence shift on existing topics to `+-0.15` per update, emitting `OPINION_UPDATE`.
  - **Goals**: Durable goals upserted into `goals` by `title`, emitting `GOAL_UPDATE`.
  - **Episodes & Summarizer**: `Summarizer::maybe_summarize(false)` runs at the end of `think_once`; once `summarize_every_turns` (16) unsummarized turns accumulate past `self_state["last_summarized_turn"]`, it summarizes them via the Thinker LLM into `{summary, open_threads}`, embeds the summary, stores it in `episodes`, and emits `EPISODE_SUMMARY`.
  - **Skills**: `Skills::refresh` watches `skills/*.md` modification times and embeds each skill's `description` and pipe-separated `examples`. `Skills::select` includes all `always: true` skills (`skills/00-conversation.md`) plus up to `max_skills` (2) matching skills with cosine similarity `>= min_skill_similarity` (0.72).
  - **Proactive idle speech**: When `proactive = true`, at least one non-interrupted exchange has occurred, `awaiting_user` is false, `proactive_cooldown_s` (90 s) has elapsed, and silence exceeds `idle_s * idle_backoff` (25 s, doubling up to 16x on silent `Idle` thoughts), the Thinker evaluates `say_now`. If non-empty and still quiet, the Speaker speaks `Input::Initiative(say_now)` and sets `awaiting_user = true` until the user speaks again.

### Filler, Speaker Timeout, and Memory Commit
- In voiced mode (`Brain::speak_voiced`), if the turn is not proactive, the input has more than 2 whitespace-separated words, and `filler_cooldown_s` (25.0 s) has elapsed, a timer at `filler_after_ms` (1800 ms) triggers one rotating line from 4 built-in `FILLERS`, emits `SPEECH_FILLER`, and speaks it before the main reply.
- If `call_speaker` exceeds `speaker_timeout_s` (10 s), Nova speaks `TIMEOUT_RECOVERY` (`"Sorry, lost my train of thought for a second. Say that again?"`) and returns without saving an AI turn.
- The user turn is written to `turns` before calling the Speaker. In voiced mode, the AI turn is written **after** `speak_with_voice` completes, storing only `outcome.spoken_text` (truncated on interruption), the full `script` JSON, the embedding of `spoken_text`, and `interrupted = outcome.interrupted`. Unvoiced mode commits `interrupted = true` if cancelled mid-generation/embedding.

## 5. Memory (`src/memory.rs`, `src/embed.rs`)

**Event log vs. long-term memory**: `runs/<timestamp>.jsonl` (and optional `session.wav` / `utt-NNN.wav`) is a per-session raw event and timing log for debugging and VAD replay (`bin/replay`). `data/memory.db` is an embedded Turso database (`turso` crate) holding persistent cross-session state and 384-dim `bge-small-en-v1.5` embeddings (`vector32` / `vector_distance_cos`).

| Turso table | Columns | Written by |
|---|---|---|
| `turns` | `id, session, wall, speaker, text, script, emb, interrupted` | `Brain::speak` (user turn, unvoiced AI turn), `Brain::speak_voiced` (spoken AI turn + `interrupted`) |
| `facts` | `id, wall, updated, text, source_turn, emb` | `Brain::think_once` via `upsert_fact` (replaces nearest fact if cosine distance `<= fact_merge_distance`) |
| `episodes` | `id, session, wall, start_turn, end_turn, summary, open_threads, emb` | `Summarizer::maybe_summarize` (called from `Brain::think_once`) |
| `opinions` | `id, topic UNIQUE, stance, valence, confidence, reason, source_turn, updated, emb` | `Brain::think_once` via `upsert_opinion` (`+-0.15` valence step clamp) |
| `goals` | `id, title, why, status, priority, next_step, updated` | `Brain::think_once` via `upsert_goal` (and `set_goal_status`) |
| `action_log` | `id, session, wall, kind, tier, target, allowed, reason` | `ActionRunner::run` (every evaluated `ComputerAction`, allowed or denied) |
| `self_state` | `key PRIMARY KEY, value` | `Brain::think_once` (`"board"`, `"mood"`), `Summarizer` (`"last_summarized_turn"`) |

**Not stored in Turso**:
- Historical `mood` and `board` trajectories (only the latest snapshot is overwritten in `self_state`; history is recorded as `THOUGHT` events in `runs/*.jsonl`).
- Avatar commands (`AvatarCmd` / `AVATAR_STATE` are published on the bus and logged to `runs/*.jsonl`, not persisted in Turso).
- Audio frames, VAD probabilities, partial transcripts, filler speech, and `ECHO_DROPPED` events.

## 6. Voice (`src/voice.rs`, `src/script.rs`)

- **Script format**: JSON `{"lines":[{"emotion":"...","text":"..."}]}`. `script::parse` validates each line's `emotion` against `EMOTIONS` (`neutral`, `happy`, `excited`, `teasing`, `sad`, `annoyed`, `surprised`, `shy`, `angry`, `calm`; invalid labels become `"neutral"`). `clean_tags` preserves valid ElevenLabs `[...]` `AUDIO_TAGS` (`laughs`, `chuckles`, `sighs`, `whispers`, `gasps`, `sarcastic`, `excited`, `curious`, `coughs`, `groans`, `yawns`, `pause`) and legacy Orpheus `<...>` `TAGS`, stripping unknown or malformed brackets. `to_elevenlabs_text` maps legacy `<laugh>`, `<chuckle>`, `<sigh>`/`<sniffle>`, `<cough>`, `<gasp>`, `<groan>`, `<yawn>` to `[...]` equivalents; `plain_text_str` strips all tags before memory storage and echo comparison.
- **`TtsEngine` slot**: `TtsEngine::speak(lines, mood_hint, cancel)` returns `SpeechOutcome { spoken_text, interrupted, ttfa_ms, playback_s }`. Currently implemented by `ElevenLabsTts` and `FakeTts`. `ElevenLabsTts` POSTs line-by-line to `https://api.elevenlabs.io/v1/text-to-speech/{voice_id}/stream/with-timestamps?output_format=pcm_{sample_rate}` (`eleven_v4_turbo`, voice ID `FGY2WhTYpPnrIDTdsKH5`, configured for the Laura voice) and pipes 24 kHz s16 mono PCM into `pw-play`.
- **Replacing with a local TTS model**: Implement `TtsEngine` (translating `Line.emotion`, `mood_hint`, and inline tags to the local model's prompt/tag format, decoding PCM to `pw-play`, checking `CancelToken`), and dispatch on `cfg.voice.backend` in `src/bin/listen.rs` (which currently constructs `ElevenLabsTts` directly when `[voice].enabled = true`). `Brain` and `Script` stay unchanged.
- **TTFA measurement**: `ttfa_ms` measures elapsed milliseconds from the start of `ElevenLabsTts::speak` to the first non-empty decoded PCM audio chunk.
- **Cancel truncation**: `ElevenLabsTts` collects `(character, character_end_times_seconds)` from `normalized_alignment` (falling back to `alignment`) in each chunk, records `playback_start` when `pw-play` spawns on the first audio chunk, and on `CancelToken` cancellation kills `pw-play` and calls `prefix_at`, keeping only characters whose end timestamp `<= playback_start.elapsed()` stripped via `plain_text_str`.

## 7. LLM Backends (`src/llm.rs`)

All backends implement `Llm::chat(&self, messages: Vec<Msg>, json: bool) -> BoxFuture<Result<ChatReply>>` and strip `<think>...</think>` blocks and markdown JSON fences.

- **`"codex-cli"` (`CodexCli`, current default in `config.toml`)**: Runs `codex exec` with `--ignore-user-config --ignore-rules --ephemeral --skip-git-repo-check --sandbox read-only`, `web_search=disabled`, `approval_policy=never`, 15 disabled features (`CODEX_OFF`), and a `NO_TOOLS` system instruction. Flattens conversation history into a single prompt and writes temporary prompt files under `data/tmp/codex/` (`0700` dir, `0600` files on Unix), removing them after each call.
- **`"api"` (`OpenAiCompat`)**: Calls `{base_url}/chat/completions` (and checks `{base_url}/models` asynchronously at startup in `listen`). Reads bearer key from `[llm].api_key_env` (optional only for `127.0.0.1`, `localhost`, or `::1`).
  - **Local `llama-server` / Qwen4 quirk**: When `is_local_url(&cfg.base_url)` is true or `cfg.model` contains `"qwen4"`, `build_chat_body` attaches `chat_template_kwargs` from `reasoning_effort`: `"off"` sends `{"reasoning_effort": "off", "enable_thinking": false}` (fast non-thinking Speaker turns on `Qwen4-35B-A3B-Uncensored` Q4_K_M at `http://127.0.0.1:8080/v1`), `"low"`/`"medium"` sends `{"reasoning_effort": "low"}`, `"high"` sends `{"reasoning_effort": "high"}`, `"xhigh"` sends `{"reasoning_effort": "xhigh"}`.
- **`"grok-cli"` (`GrokCli`, rejected, still in code)**: Runs `grok -p` with tools/web/memory/subagents disabled and agent narration stripped (`extract_json` / `last_paragraph`). Left in `src/llm.rs` and `from_config`, but rejected in practice because it behaves like a coding agent and adds latency.

## 8. Computer and Avatar (`src/computer.rs`, `src/harness.rs`, `src/avatar.rs`)

### Computer Policy and Tiers
| Tier | Operations (`ComputerAction`) | Default rule in `Policy::evaluate` |
|---|---|---|
| 0 | `emote` | Allowed unless kill switch is tripped |
| 1 | `clock`, `active_window`, `recall` | Read-only; allowed when `[computer].enabled = true` and not killed |
| 2 | `osc_param`, `obs_scene` | Requires trusted stimulus, `allow_tier2_bridges = true`, and target in `allow_targets` |
| 3 | `key_tap`, `type_text`, `mouse_click` | Requires trusted stimulus, `allow_tier3_input = true`, and window in `allow_windows` |
| 4 | `open_path`, `shell_note` | Always returns `NeedsApproval` (requires trusted stimulus; never auto-executed) |

`Policy::evaluate` checks in order: `KillSwitch` -> `enabled` (for tier > 0) -> `!stimulus_trusted` (denies tier >= 2) -> tier allowlists/approval. Thinker-originated `thought.actions` are always evaluated with `trusted = false`. `ActionRunner` uses `DryRunComputer` (the only `ComputerBackend` implemented today) and writes every decision to Turso `action_log` and `COMPUTER_ACTION`.

### Avatar Rig (`src/avatar.rs`)
- `AvatarCmd` supports `Expression`, `Speaking`, `Gesture`, `Gaze`, `ParamFloat`, `ParamBool`, `Chatbox`, `Move`, `StopMove`, and `TrackerPose` (`head` or slots `1..8`).
- `OscAvatar` encodes OSC 1.0 packets (4-byte NUL-padded strings, big-endian `i32`/`f32`, `T`/`F` bools) over UDP to `[avatar].osc_addr` (`127.0.0.1:9000`). `DryRunAvatar` (default) records commands and packets in memory.
- `AvatarRig::apply` blocks all commands when disabled or when `KillSwitch` is tripped, and blocks privileged commands (`Move`, `Chatbox`, `ParamFloat`, `ParamBool`, `TrackerPose`) when `trusted = false` (such as Thinker `thought.avatar`). Replies set `Expression` and `Speaking` with `trusted = true`.
- `AvatarRig::emergency_stop()` sends `Move { 0, 0, 0 }` and `Speaking { on: false }` even when the kill switch is tripped; `Brain::cancel_active_turn` and external `TURN_CANCEL` events invoke it automatically. Every command publishes `AVATAR_STATE`.

## 9. UI (`src/ui.rs`)

`src/ui.rs` runs an `axum` server bound strictly to `127.0.0.1:{port}` (`8765`) and launches Chromium `--app` mode (falling back to `xdg-open`).

- `GET /`: serves embedded `src/ui/index.html`.
- `GET /events`: SSE stream multiplexing `Bus` events and 100 ms `event: meter` payloads (`Meter { level, prob, speaking, muted }`).
- `GET /status`: JSON health/brain/voice summary updated by `src/bin/listen.rs`.
- `POST /mute`: sets `Session.muted`; requires `x-vtuber: 1`.
- `POST /say`: trims typed text (max 2000 chars) and publishes `TYPED_TEXT`; requires `x-vtuber: 1`.

Note: `src/ui/index.html` is being redesigned separately (`vt-t6j`) and still reads legacy fields (`reply_pass_s`, `actor_pass_s`, `memory_saved`).

## 10. Security Invariants

- **Loopback-only UI**: `src/ui.rs` binds `127.0.0.1` only.
- **CSRF header guard**: `POST /mute` and `POST /say` return `403 Forbidden` unless request header `x-vtuber: 1` is present (cross-origin browser requests cannot send custom headers without CORS approval, which is not enabled).
- **Env-only secrets**: API keys are loaded strictly from environment variables, never `config.toml` or logs (`ELEVENLABS_API_KEY` for voice, `XAI_API_KEY` or configured `api_key_env` for remote OpenAI-compatible APIs; `TYPESAFE_API_KEY` is reserved for the planned Jev operator).
- **CLI LLMs locked down**: `CodexCli` runs read-only, ephemeral, ignores user config/rules, disables web search and 15 built-in tools (`CODEX_OFF`), prepends `NO_TOOLS`, and writes prompts under `data/tmp/codex/` (`0700`/`0600`) deleted after each call. `GrokCli` also disables tools/web/memory/subagents and enables sandboxing.
- **Local runtime data git-ignored**: `.gitignore` excludes `data/`, `runs/`, `models/`, `target/`, and `*.db`.
- **Untrusted input isolation**: `Policy::evaluate` blocks untrusted stimuli from Tier 2..4 computer actions, and `AvatarRig::apply` blocks untrusted stimuli from `Move`, `Chatbox`, `Param*`, and `TrackerPose`.

## 11. Config Reference (`config.toml`)

All config structs use `#[serde(default, deny_unknown_fields)]`.

| Section | Key | Default in `config.toml` | Purpose |
|---|---|---|---|
| `[audio]` | `device`, `sample_rate`, `frame_samples`, `record_session` | `""`, `16000`, `512`, `true` | PipeWire mic target, 16 kHz / 32 ms frame size (must be `512`), WAV session recording |
| `[vad]` | `start_prob`, `end_prob`, `start_frames`, `end_ms`, `preroll_ms`, `max_utterance_s`, `tail_keep_ms`, `min_speech_frames` | `0.5`, `0.35`, `3`, `700`, `300`, `30`, `250`, `4` | Silero VAD hysteresis, preroll, max 30 s split, silence trim, noise-burst floor |
| `[vad]` | `speaking_start_prob`, `speaking_start_frames` | `0.75`, `6` | Stricter start bar active while Nova speaks (`SPEECH_START` .. `SPEECH_END`/`TURN_CANCEL`) |
| `[asr]` | `model_path`, `partial_interval_s`, `threads`, `final_beam_size` | `models/ggml-large-v3-turbo-q5_0.bin`, `0.3`, `8`, `5` | Whisper model path, partial tick interval, CPU thread count, final beam width |
| `[ui]` | `port` | `8765` | Local HTTP/SSE bind port on `127.0.0.1` |
| `[llm]` | `backend`, `base_url`, `model`, `reasoning_effort`, `api_key_env`, `temperature`, `max_tokens`, `timeout_s` | `"codex-cli"`, `"https://api.x.ai/v1"`, `"gpt-6.3-astra"`, `"low"`, `"XAI_API_KEY"`, `0.8`, `600`, `30` | Active LLM backend (`codex-cli`, `api`, `grok-cli`), Speaker effort, API endpoint & env key |
| `[brain]` | `enabled`, `memory_db`, `persona_path`, `skills_dir`, `turn_gap_ms` | `true`, `"data/memory.db"`, `"persona/actor.md"`, `"skills"`, `600` | Brain enablement, paths, and post-utterance merge window |
| `[brain]` | `recent_turns`, `k_facts`, `k_past_turns`, `max_memory_distance`, `max_skills`, `min_skill_similarity`, `fact_merge_distance` | `12`, `6`, `4`, `0.5`, `2`, `0.72`, `0.08` | Context retrieval sizes, cosine cutoffs, and fact deduplication threshold |
| `[brain]` | `thinker_effort`, `proactive`, `idle_s`, `proactive_cooldown_s`, `summarize_every_turns` | `"medium"`, `true`, `25`, `90`, `16` | Thinker effort, idle initiative timing, and episode summary interval |
| `[mood]` | `baseline_valence`, `baseline_energy`, `baseline_label`, `half_life_s`, `max_step` | `0.3`, `0.55`, `"cheerful"`, `900`, `0.1` | Mood baseline, exponential half-life decay, and per-thought delta cap |
| `[computer]` | `enabled`, `backend`, `allow_tier2_bridges`, `allow_targets`, `allow_tier3_input`, `allow_windows` | `true`, `"dry-run"`, `false`, `[]`, `false`, `[]` | Computer action backend and Tier 2/3 bridge/input allowlists |
| `[avatar]` | `enabled`, `backend`, `osc_addr` | `true`, `"dry-run"`, `"127.0.0.1:9000"` | Avatar backend (`dry-run` or `osc`) and VRChat OSC UDP destination |
| `[voice]` | `enabled`, `backend`, `api_key_env`, `voice_id`, `model_id`, `sample_rate`, `sink`, `filler_after_ms`, `filler_cooldown_s`, `speaker_timeout_s` | `true`, `"elevenlabs"`, `"ELEVENLABS_API_KEY"`, `"FGY2WhTYpPnrIDTdsKH5"`, `"eleven_v4_turbo"`, `24000`, `""`, `1800`, `25.0`, `10` | ElevenLabs TTS voice, PipeWire sink (`nova_aec_sink` with AEC), filler delay/cooldown, Speaker timeout |

## 12. Build, Test, and Binaries

### Build and Test
```sh
# Release build (Vulkan GPU Whisper enabled via Cargo default feature `gpu`; pass `--no-default-features` for CPU only)
cargo build --release --locked

# Full test suite (MUST serialize with --test-threads=1; see vt-8k9)
cargo test --release --locked -- --test-threads=1
```
Why `--test-threads=1` is required (`vt-8k9`): creating and tearing down multiple Vulkan Whisper GPU contexts on parallel threads segfaults inside the AMD driver (`libdrm_amdgpu`). `tests/real_audio.rs` also guards its GPU tests with a process-local mutex, and running with `--test-threads=1` avoids parallel driver teardown across test binaries.

### Binaries
```sh
# Live voice + brain + ElevenLabs TTS + local UI window
cargo run --release --locked --bin listen -- --no-window

# Terminal text-only chat against the brain (with idle check)
cargo run --release --locked --bin chat -- --idle "hi" "what are you building?"

# Cognitive, computer policy, and avatar offline demo (also supports `status`, `avatar-test`, `voice-test`)
cargo run --release --locked --bin harness -- --demo

# Tune VAD thresholds on a recorded session WAV
cargo run --release --locked --bin replay -- runs/<session>/session.wav --end-ms 500,700,1000 --end-prob 0.2,0.35

# Benchmark Whisper models and thread counts
cargo run --release --locked --bin bench -- --file speech.wav --models tiny.en,small.en --threads 4,8

# Sweep input gains on recorded utterance WAVs
cargo run --release --locked --bin probe -- runs/<session>/*.wav --gains 1,2,4,8
```

## 13. Roadmap

### Built
- PipeWire mic (`pw-record`) and `ffmpeg` file capture, 16 kHz mono pipeline (`src/audio.rs`, `src/session.rs`)
- CPU Silero VAD (`ort`) with preroll, hysteresis, noise discard, and higher speech bar while Nova speaks (`src/vad.rs`)
- Vulkan GPU Whisper (`whisper-rs`, `large-v3-turbo-q5_0`) partials + beam-search finals (`src/asr.rs`)
- Broadcast `Bus`, JSONL `EventLog`, `ConversationState` (`src/events.rs`, `src/eventlog.rs`, `src/state.rs`)
- Thinker/Speaker `Brain` with dynamic `persona/actor.md`, embedding-matched `skills/*.md`, `Board`, slow `Mood`, barge-in `CancelToken`, self-echo drop (`ECHO_DROPPED`), 1.8 s filler, and 10 s timeout recovery (`src/brain.rs`, `src/persona.rs`)
- Embedded Turso vector memory (`turns`, `facts`, `episodes`, `opinions`, `goals`, `action_log`, `self_state`) + `bge-small-en-v1.5` embeddings + `Summarizer` (`src/memory.rs`, `src/embed.rs`, `src/harness.rs`)
- ElevenLabs `eleven_v4_turbo` streaming TTS (`pw-play`, TTFA measurement, alignment cancel truncation) (`src/voice.rs`, `src/script.rs`)
- Computer `Policy` (Tiers 0..4), `KillSwitch`, `DryRunComputer`, `AvatarRig` + UDP OSC 1.0 (`src/computer.rs`, `src/avatar.rs`)
- Local `127.0.0.1` `axum` SSE server (`src/ui.rs`) and manual PipeWire AEC setup script (`scripts/setup-aec.sh`)

### Planned and Held (by Bead ID)
- `vt-lv0.3` (echo cancellation): Software self-echo rejection (`EchoWindow` + `ECHO_DROPPED`), elevated speaking VAD bar, and `scripts/setup-aec.sh` (`module-echo-cancel`) are in place; verifying full-duplex AEC in daily runs and adding an `aec3` crate fallback if PipeWire clock drift interferes remain open.
- `vt-rq3` (Jev operator + Smart Turn v3.2): Add local Smart Turn v3.2 (`ort` ONNX) plus TypeSafe Jev (`TYPESAFE_API_KEY`) for semantic endpointing and backchannel vs. interruption classification.
- `vt-t6j` and `vt-p82` (UI update & VRM avatar page): Update `src/ui/index.html` for current `reply`/`thought`/`speech_*`/`avatar_state` events and stop controls (`vt-t6j`), and build the Three-VRM browser avatar page driven by `AVATAR_STATE` (`vt-p82`).
- `vt-wtg` (TikTok LIVE review dashboard & moderation): Implement production live-stream review queue, approval gating, and replay evaluation per [2026-12-14-tiktok-live-review.md](../.internal/proposals/2026-12-14-tiktok-live-review.md).
- Planned later: Streaming LLM-to-TTS clause chunking and local TTS backend (such as Qwen3-TTS behind `TtsEngine`), live Twitch ingest + public output filter, vision (`look()`), and sandboxed real Tier 2..3 computer backends.
- Held (do not start without owner approval): `vt-9ah.6` (intention queue wiring `StimulusQueue` into `Brain::run`), `vt-j4j` (speaker recognition), and `vt-l8c` (dancing / motion generation feeding `AvatarCmd::TrackerPose`).

## Specs and Proposals
- Whole-system architecture: [.internal/specs/2026-12-12-ai-vtuber-design.md](../.internal/specs/2026-12-12-ai-vtuber-design.md)
- Thinker + Speaker brain: [.internal/specs/2026-12-13-thinker-speaker-design.md](../.internal/specs/2026-12-13-thinker-speaker-design.md)
- Cognitive, computer, and avatar harness: [.internal/specs/2026-12-14-cognitive-computer-harness-design.md](../.internal/specs/2026-12-14-cognitive-computer-harness-design.md)
- Voice and conversation proposal: [.internal/proposals/2026-12-14-voice-conversation-proposal.md](../.internal/proposals/2026-12-14-voice-conversation-proposal.md)
- TikTok LIVE review proposal: [.internal/proposals/2026-12-14-tiktok-live-review.md](../.internal/proposals/2026-12-14-tiktok-live-review.md)
- Earlier Phase 1-3 specs (superseded in part by Rust migration and Thinker/Speaker): [.internal/specs/2026-12-13-conversation-layer-design.md](../.internal/specs/2026-12-13-conversation-layer-design.md), [.internal/specs/2026-12-13-brain-memory-design.md](../.internal/specs/2026-12-13-brain-memory-design.md)
