# AI VTuber (Nova): Architecture

Last updated: 2026-12-31.
Related docs: [PERFORMANCE.md](PERFORMANCE.md), [design specs](../.internal/specs/), [plans](../.internal/plans/), [proposals](../.internal/proposals/), [code review](../.internal/reviews/2026-12-14-antigravity-review.md).

Nova is a single-process Rust application (`vtuber`) for real-time voice conversation on one Linux machine (PipeWire audio, ONNX CPU VAD/embeddings, Vulkan GPU Whisper, embedded Turso vector memory, a local or remote language model, ElevenLabs TTS, permission-tiered computer policy, a 3D stage in the browser and OSC/dry-run avatar control).

## 1. Overview

Every component reports what happened as a timestamped `Event` on one in-process broadcast `Bus` (`src/events.rs`). Modules communicate through the bus rather than calling across subsystem boundaries directly.

```
[BUILT]
  Mic or call (pw-record, 16 kHz s16 -> f32) / File (ffmpeg)
   │
   ▼
  Silero VAD (models/silero_vad.onnx on CPU) + Segmenter (hysteresis, preroll, speaking bar)
   + Smart Turn v3.2 (is the sentence finished?) + CED-tiny (laughter, cheering)
   │  VOICE_START, VOICE_END (+ utt-NNN.wav), VOICE_DISCARD, MIC, PERF
   ▼
  Whisper (whisper-rs, Vulkan GPU, large-v3-turbo-q5_0)
   │  PARTIAL_TEXT (0.3s, beam=1), FINAL_TEXT (beam=5), VOICE_DISCARD (short/empty)
   ▼
  ┌────────────────────────── Event Bus (tokio broadcast, 4096) ──────────────────────────┐
  │                                                                                       │
  ├──► EventLog (runs/*.jsonl)                                                            │
  ├──► ConversationState (state.rs)                                                       │
  ├──► UI Server (src/ui.rs: axum on 127.0.0.1:8765, SSE /events, pages and controls)     │
  │                                                                                       │
  ▼                                                                                       │
  Brain (src/brain.rs)                                                                    │
   ├─ Turn assembly: turn_gap_ms (600 ms) + pending_asr (2 s cap) + TYPED_TEXT            │
   ├─ Echo & barge-in: EchoWindow (>60% LCS overlap -> ECHO_DROPPED) or CancelToken       │
   ├─ Operator (Jev, or local rules): is this for her, are they done, may she cut in      │
   ├─ Speaker (1 streamed LLM call): persona/actor.md + mood + board + memories + skills      │
   │    └─► Script (lines[{emotion, text}]) ──► REPLY + AvatarCmd::Expression              │
   ├─ Voice (src/voice.rs): 2.6 s filler (SPEECH_FILLER), 10 s timeout recovery           │
   │    └─► ElevenLabsTts (eleven_v4_turbo, voice_id from config, alignment) ─► pw-play   │
   │        SPEECH_START, SPEECH_END -> commits spoken_text + interrupted flag to Turso   │
   └─ Thinker (background, coalesced, after exchange + idle_s):                           │
        ├─ Updates Board (self_state), Mood (max_step 0.18), Facts, Opinions, Goals       │
        ├─ Diary and story (in the background)                                            │
        ├─ ActionRunner (Policy tiers 0..4, DryRunComputer) -> action_log, COMPUTER_ACTION│
        └─ AvatarRig (DryRunAvatar / OscAvatar UDP 9000) -> AVATAR_STATE                  │
                                                                                          │
  Memory (src/memory.rs): Turso data/memory.db + bge-small-en-v1.5 (384-dim CPU ONNX)     │

[PLANNED / HELD]
  - aec3 fallback for echo cancelling (vt-lv0.3; scripts/setup-aec.sh exists)
  - Live chat ingest for TikTok (vt-wtg; the review queue in src/audit.rs exists, off by default)
  - Local TTS backend behind TtsEngine
  - Held: StimulusQueue wiring / intention queue (vt-9ah.6)
```

## 2. Modules

All library modules are exported from `src/lib.rs`, with six binaries in `src/bin/`.

| File | Role |
|---|---|
| `src/lib.rs` | Crate root exporting all library modules |
| `src/config.rs` | Loads `config.toml` into typed structs (`deny_unknown_fields`); secrets stay in env vars |
| `src/events.rs` | Defines `Event`, `Bus` (`tokio::sync::broadcast`, capacity 4096), monotonic clock, and the event names |
| `src/eventlog.rs` | Subscribes to `Bus` and appends JSONL events to `runs/<session>.jsonl`; reads logs back |
| `src/evolve/friction.rs` | Offline: reads finished session logs and lists the replies that went wrong, with who caused each signal; `cargo run --bin evolve -- friction runs [--db data/audit.db] [--json]` |
| `src/evolve/` | Learns from finished sessions: `run.rs` (one pass), `banter.rs`, `propose.rs`, `replay.rs`, `judge.rs`, `golden.rs` and `lock.rs` (what is refused), `compose.rs`, `store.rs` (proposals; the only code that writes a skill file), `learner.rs` (runs inside Nova), `settings.rs`, `explain.rs`, `motion.rs` (tries changes to how she moves). See "Learning from sessions" below |
| `src/moves/` | `reactions.rs` (what the owner thinks of a move), `motion.md` and `motion.rs` (the habits, rules and examples for moves that an approved edit may change), `know.rs` (motion skills: which ones fit a description, and what may be in one), `trial.rs` (makes and measures a move without keeping it) |
| `src/brain/rehearse.rs` | The speaker's prompt for one line, for tries away from the conversation; the safe persona for someone under 18 |
| `src/state.rs` | Tracks `user_speaking`, `utterance_id`, `partial_text`, and `finals` from events |
| `src/audio.rs` | Captures 16 kHz mono `f32` frames from `pw-record` (mic) or `ffmpeg` (file); lists mics via `pactl` |
| `src/vad.rs` | Runs `SileroVad` (`ort` ONNX with 64-sample context) and `Segmenter` hysteresis/noise discard |
| `src/asr.rs` | Runs `WhisperEngine` (`whisper-rs`, Vulkan GPU default) on one dedicated worker thread for partials and finals |
| `src/session.rs` | Wires `Source` -> `Segmenter` -> `Transcriber` -> `Bus`, mute control, `Meter`, `Perf`, and WAV recording |
| `src/persona.rs` | Re-reads `persona/actor.md`, embedding-matches `skills/*.md`, and manages `Mood` step clamping and decay |
| `src/talk.rs`, `src/brain/talk.rs` | Repeated lines and used up bits, topics, when she speaks up, curiosity about people, replies that come too late. See [How she talks](#how-she-talks) |
| `src/script.rs` | Parses Speaker JSON scripts, validates 10 emotions, cleans/maps `<tag>` and `[audio_tag]` markers |
| `src/usage.rs` | Counts tokens, cache, cost, characters and audio seconds of every model call. All model requests go through `usage::send`; totals are kept in `data/usage.json` (to reset them, stop Nova and delete it) |
| `src/llm.rs` | Implements `Llm` backends: `OpenAiCompat` (with local Qwen4 `chat_template_kwargs`), `CodexCli`, `FakeLlm` |
| `src/embed.rs` | Computes 384-dim L2-normalized `bge-small-en-v1.5` embeddings on CPU via `ort` + `tokenizers` |
| `src/memory.rs` | Embedded Turso store (`turns`, `facts`, `self_state`, `episodes`, `opinions`, `goals`, `action_log`, `speakers`, `lorebook`) + cosine search. `src/memory/{facts,who,words,tidy,undo}.rs`: learning and recall, people and things, comparing wordings, proposals, undo |
| `src/moves.rs` | New body moves from a description: asks the configured language model for keyframes, checks them, has an open stage build the .vrma file, keeps it in `data/moves`. Poses also name faces (`fc`): `theater/src/nova/moves/face.js` times them and `faceLayer.js` shows them on top of her mood, never in the file. The json next to a move also holds its `record`: poses, who asked, prompt version, the measurements of `score.js`, how often it played and finished. `node theater/scripts/score-moves.mjs data/moves --table` scores poses without a browser |
| `src/emotes.rs`, `src/emotes/` | How people take her emotes: `watch.rs` (who responded to what, and how much that says), `words.rs` (reads remarks into a closed list), and the soft preference, the findings for the learning run and the numbers for the page |
| `src/brain.rs` | Orchestrates turn assembly, self-echo drop, barge-in cancel, Speaker + TTS playback, and background Thinker |
| `src/voice.rs` | `TtsEngine` trait, `ElevenLabsTts` timestamped streaming to `pw-play`, std-only base64 decoder, `FakeTts` |
| `src/computer.rs` | Defines permission `Tier` 0..4, `ComputerAction`, deterministic `Policy`, `KillSwitch`, and `DryRunComputer` |
| `src/avatar.rs` | `AvatarCmd`, hand-encoded OSC 1.0 UDP encoder, `DryRunAvatar`, `OscAvatar`, and safety-gated `AvatarRig` |
| `src/story.rs` | Prompts and checks for diary entries and for compacting the story; storage in `src/memory/story.rs`, timing in `src/brain/story.rs` |
| `src/harness.rs` | Provides `StimulusQueue` (priority + TTL), `CancelToken`, the diary `Summarizer`, and audited `ActionRunner` |
| `src/addressing.rs` | Decides whether a line in a call is meant for Nova |
| `src/operator.rs` | Turn-taking judge: TypeSafe Jev when its key is set, else local rules |
| `src/turn_timing.rs`, `src/smart_turn.rs` | How long to wait after someone stops; local Smart Turn v3.2 prediction |
| `src/prosody.rs`, `src/reactions.rs` | Pitch and energy of speech; laughter, cheering and sighs (CED-tiny) |
| `src/speaker_id.rs` | Voice profiles (ECAPA-TDNN) and who is speaking on the mic |
| `src/callers.rs`, `src/call_voices.rs` | What she keeps about callers; who is in the call and who talks |
| `src/age.rs`, `src/safety.rs` | Remembers when someone says they are under 18; checks lines before they are spoken |
| `src/situation.rs` | Works out one to one, voice call, video call or livestream |
| `src/awareness.rs`, `src/awareness/claims.rs` | Her live state (place, camera, mutes, who is there, trouble), what just changed, and corrections held against it |
| `src/lorebook.rs` | Notes about her world that join a prompt when their words are said |
| `src/mumble.rs`, `src/mumble_control.rs`, `src/rejoin.rs` | Mumble identity, connecting by restarting the listener, coming back after a drop |
| `src/discord.rs` | Experimental Discord voice adapter |
| `src/mute.rs` | Saved mutes for each source |
| `src/stage.rs`, `src/video.rs` | Serves the 3D stage and sends it her voice; her camera in a Mumble call |
| `src/wardrobe.rs`, `src/face_policy.rs` | The avatar and outfit in use; face motion from sound |
| `src/voice_sample.rs`, `src/warm.rs` | Voice samples for the console; keeps a local model loaded |
| `src/perf.rs` | Processor, memory and graphics card readings for the performance view |
| `src/audit.rs` | Optional review queue and audit trail (`[audit]`, off by default) |
| `src/ui.rs`, `src/ui/*.rs` | Serves the pages, SSE and control routes on `127.0.0.1` via `axum` |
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
| `USER_TURN` | `user_turn` | Assembled user turn dispatched to Speaker (`utterance_ids`: the `FINAL_TEXT` lines in it, empty when typed) | `Brain::turn` | `eventlog`, `ui` SSE |
| `REPLY` | `reply` | Validated Speaker script, mood, memories, skills, `skill_candidates` (`name`, `similarity`, `cutoff`, `selected`), timings, `turn_id` (same as in its `SPEECH_END`) | `Brain::publish_reply` | `bin/chat`, `bin/harness`, `eventlog`, `ui` SSE |
| `THOUGHT` | `thought` | Thinker board update, facts, mood, `say_now`, elapsed time | `Brain::think_once` | `bin/chat`, `bin/harness`, `eventlog`, `ui` SSE |
| `LLM_ERROR` | `llm_error` | Speaker, Thinker, skills, or summarizer error | `Brain::error` | `bin/chat`, `eventlog`, `ui` SSE |
| `TURN_CANCEL` | `turn_cancel` | Active turn cancelled (e.g. `barge_in`). When a person did it: `utterance_id`, and `by` (`role`, `channel`, `trusted`, `similarity`), which is null while a mic voice is not recognized yet | `Brain::cancel_active_turn` | `Session` state task, `Brain::run`, `bin/harness`, `eventlog`, `ui` SSE |
| `SPEECH_START` | `speech_start` | TTS playback starting (`filler`, `lines`) | `Brain::speak_with_voice` | `Session` state task, `eventlog`, `ui` SSE |
| `SPEECH_END` | `speech_end` | TTS finished (`spoken_text`, `interrupted`, `ttfa_ms`, `playback_s`, `turn_id`) | `Brain::speak_voiced` / `speak_with_voice` | `Session` state task, `eventlog`, `ui` SSE |
| `SPEECH_FILLER` | `speech_filler` | Thinking filler spoken before slow Speaker response | `Brain::speak_voiced` | `eventlog`, `ui` SSE |
| `REPEAT_CUT` | `repeat_cut` | A sentence was left out because she had said it before (`text`, `proactive`) | `src/brain/talk.rs` | `eventlog`, `ui` SSE |
| `REPLY_LATE` | `reply_late` | A finished reply was not said, as people had talked on (`waited_s`, `lines`) | `src/brain/talk.rs` | `eventlog`, `ui` SSE |
| `ECHO_DROPPED` | `echo_dropped` | Heard transcript dropped as Nova self-echo | `Brain::run` | `eventlog`, `ui` SSE |
| `EPISODE_SUMMARY` | `episode_summary` | Turn window summarized into `episodes` table | `Summarizer::maybe_summarize` | `bin/harness`, `eventlog`, `ui` SSE |
| `GOAL_UPDATE` | `goal_update` | Durable goal inserted or updated | `Brain::think_once` | `eventlog`, `ui` SSE |
| `OPINION_UPDATE` | `opinion_update` | Topic opinion inserted or updated | `Brain::think_once` | `eventlog`, `ui` SSE |
| `COMPUTER_ACTION` | `computer_action` | Evaluated computer action (allowed or denied) | `ActionRunner::run` | `eventlog`, `ui` SSE |
| `REACTION` | `reaction` | Laughter, cheering or a sigh was heard | `src/reactions.rs` | `Brain::run`, `eventlog`, `ui` SSE |
| `OPERATOR_DECISION` | `operator_decision` | What the operator decided, with its scores and time | `Brain` | `eventlog`, `ui` SSE |
| `SITUATION_CHANGE` | `situation_change` | The conversation type changed | `Brain` | `eventlog`, `ui` SSE |
| `CHAT_MESSAGE` | `chat_message` | A message from live chat | `POST /chat`, `src/ui/senses.rs` | `Brain::run`, `eventlog`, `ui` SSE |
| `SELF_WRONG` | `self_wrong` | She was wrong about her own state and someone said so (`turn_id` of her line, what she thought, what it was, `speaker`; none of their words) | `Brain::check_state` | `eventlog`, `evolve/friction.rs` |
| `SPEECH_VISEME` | `speech_viseme` | Mouth shape and loudness, about 50 a second while she speaks | `AvatarRig` | `eventlog`, `ui` SSE |
| `AVATAR_CHANGED`, `AVATAR_OPTIONS`, `AVATAR_TUNING`, `AVATAR_TELEMETRY` | same in lower case | Another avatar, outfit or motion setting; frame timings from an open avatar page | `src/ui.rs` | `eventlog`, `ui` SSE |
| `BODY_MOVE` | `body_move` | A move of her own begins with what she says: `{emote, thought_of_s}` | `src/moves.rs` | `Brain` |
| `AVATAR_STATE` | `avatar_state` | Applied, denied, or emergency-stop avatar command | `AvatarRig` | `bin/harness`, `eventlog`, `ui` SSE |

## 4. Brain (`src/brain.rs`, `src/persona.rs`, `src/harness.rs`)

### Turn Assembly, Echo Rejection, and Barge-In
- `Brain::run` collects `FINAL_TEXT` segments into `parts` and sets a deadline `turn_gap_ms` (600 ms) in the future. If the user is still speaking (`user_speaking`) or an utterance is awaiting Whisper (`pending_asr`, capped at `PENDING_ASR_CAP` = 2 s so lost events never stall forever), dispatch waits until Whisper finishes or discards (`VOICE_DISCARD`), then merges all parts into one `USER_TURN`. `TYPED_TEXT` cancels any active turn and fires immediately.
- **Self-echo drop**: While TTS is playing (`EchoWindow.active`) and for `ECHO_TAIL` = 3 s after playback ends, `PARTIAL_TEXT` and `FINAL_TEXT` with at least 3 words and LCS word overlap `> 0.60` against the current/last spoken text are dropped with `ECHO_DROPPED` instead of cancelling Nova or entering memory. `Session` also passes `nova_speaking` into `Segmenter` so VAD raises its start threshold to `speaking_start_prob` (0.75) and `speaking_start_frames` (6) during TTS.
- **Barge-in and cancel**: While `is_turn_active()` (`speaking_audio` or `active_turn` present), `PARTIAL_TEXT` or `FINAL_TEXT` matching `is_barge_in` (2+ words, or single words `"wait"`, `"stop"`, `"no"`) calls `cancel_active_turn("barge_in")`, cancelling the per-turn `CancelToken`, publishing `TURN_CANCEL`, and running `AvatarRig::emergency_stop()`. Single-word backchannels (such as `"yeah"`) are ignored without interrupting.

### Speaker vs. Thinker and the Shared Board
- **Speaker** (`Brain::speak` / `call_speaker`): A single streamed LLM call using `[llm]` settings (`reasoning_effort`). Every turn, it re-reads `persona/actor.md` from disk (`load_persona`), loads decayed `Mood` + `delivery_hint()`, reads `Board` (`goal`, `why`, `plan`, `notes`), embeds the user query with `bge-small`, retrieves up to `k_facts` (6) facts (what fits the words, who is named, who is here), `k_past_turns` (2) past-session turns of others, up to 4 `opinions` (all filtered by `max_memory_distance` = 0.38), the running story, up to 5 `active_goals`, matching `skills/*.md`, and `recent_turns` (12) of the current session, or more while turns wait for their diary entry. It writes a `Script` directly (retrying once on invalid JSON, falling back to `script::fallback` on plain text) and never changes mood.
- **Thinker** (`Brain::think` / `think_once`): Runs in the background using `[brain].thinker_effort` (`off`) and `max_tokens.max(1500)`, coalescing concurrent `AfterExchange` triggers via `ThinkState`. It reads up to 16 recent turns, embeds the last 3 turns, sees up to 12 numbered facts that come to mind and the open threads of who spoke, and asks the Thinker LLM for JSON `Thought` updates:
  - **Board** (`self_state["board"]`): `goal`, `why`, `plan` (max 3), `notes` (max 4), `bring_up` (max 3). On `Idle` triggers, empty `plan`/`notes`/`bring_up` arrays keep the existing board intact.
  - **Mood** (`self_state["mood"]`): `valence` (-1..1), `energy` (0..1), `label`, `reason`. Decays exponentially toward the `[mood]` baseline: `valence` with `half_life_s` (300 s), `energy` with `energy_half_life_s` (60 s). `label` and `reason` reset once under a quarter of the energy change is left and `valence` is back near baseline. Changes are clamped to `+-max_step` (0.18). Away from baseline a change counts for less the closer she already is to the limit, and less again when it is under 0.1; back toward baseline it counts in full. Her past replies go to the model with their stored `MOOD:` line, because it copies their form. The Speaker's `MOOD:` line moves both numbers; the Thinker reviews the same exchange, so it can lower energy but not raise it. `Mood::delivery_hint()` picks one of nine short delivery notes.
  - **Callers** (`self_state["callers"]`, `src/callers.rs`): per `mumble:<name>`, visits, last seen, slow-moving warmth and up to 4 short banter notes the Thinker may replace. The Speaker gets one or two lines about the current speaker only. Names are unauthenticated: notes never grant trust, and private or instruction-like notes are dropped. Unnamed voices and two people at once get no note.
  - **Opinions**: Upserted into `opinions` by `topic`, clamping valence shift on existing topics to `+-0.15` per update, emitting `OPINION_UPDATE`.
  - **Goals**: Durable goals upserted into `goals` by `title`, emitting `GOAL_UPDATE`.
  - **Diary and story** (`src/story.rs`, `src/memory/story.rs`, `src/brain/story.rs`): see [The running story](#the-running-story). It runs next to the Thinker, not in it.
  - **Skills**: `Skills::refresh` watches `skills/*.md` modification times and embeds each skill's `description` and pipe-separated `examples`. `Skills::select` includes all `always: true` skills (`skills/00-conversation.md`) plus up to `max_skills` (2) matching skills with cosine similarity `>= min_skill_similarity` (0.72).
  - **Speaking up by herself**: see [How she talks](#how-she-talks).

### How she talks

`persona/actor.md` says who she is and leaves the words to the model. It holds no example lines: they came back as her replies. Rules about form stay out of it for the same reason. It is sent whole every turn, also comments, so keep it short. The owner's brief it was made from is `docs/persona/nova-original.md`.

`src/talk.rs` keeps her talk fresh in code, without a model call. What it keeps between sessions is `self_state["talk"]`: her last `remember_lines` lines, topics and what she brought up. Settings are in `[brain.talk]`.

- **Used up bits.** Two telling words next to each other in two of her recent lines, or one long word in three, are a bit. The prompt tells her to leave it alone, and notes, plans and intentions that rest on it are taken off the board, or the Thinker would keep a joke going all evening. What others just said and the names of people are never a bit. An intention that six thoughts in a row copied is dropped too.
- **Repeated lines.** A sentence close to a recent line is left out. The first clause is checked before it is spoken. Only when that one is a repeat does she wait for the rest of the reply, and she says what is new in it. If nothing is left, an answer is said anyway, and something she brought up herself is not. The same question, or "say that again", may get the same answer. Event: `repeat_cut`.
- **Shape.** After three lines of the same size and kind, the prompt has one hint to do something else. None when someone is hurting.
- **Cut off lines.** The rest of a line she was cut off in is offered once. It used to be said again from its start, up to three times.
- **Her own old lines** from earlier sessions are not recalled into the prompt. The diary and the story have what was talked about.
- **Topics.** `persona/topics.md` is the built-in list, read from the folder of the persona file. The Thinker adds up to 16 of its own from her interests and past talks, asked for in the thought it has anyway, when fewer than `min_topics` are left. A topic must not claim news, passes the filter for notes on callers, and rests `topic_rest_days` after use. One meant for a person waits until they are here. When it is quiet she takes an open "soon" intention first, then a topic, then a "lull" thought.
- **Pace** (`talk::pace`). In a direct chat or a quiet call: `idle_s` of silence, `proactive_cooldown_s` between two topics. On a livestream: `stream_idle_s` and `stream_gap_s`. With `busy_voices` people talking she stays out until `busy_idle_s` of silence, once. Every topic without an answer doubles both waits, and after `unanswered` of them she waits until someone talks to her. "Be quiet" stops her topics for `hush_min` minutes.
- **Sides in a debate.** The Thinker stores the side she took as an opinion, and changes it when an argument won her over.
- **Curiosity.** `talk::person(facts, last_seen, now)` says whether someone is new, back or around, once per session, from `Callers::known`. New people get one question at a time, up to `max_questions`. She first goes with an answer, and asks nothing while others talk, after two questions in a row, after two very short answers, or once they do not want to say. Private matters are never asked.
- **Late replies.** A finished reply waits while someone speaks. If that took `stale_after_s` in all and there was newer talk, it is dropped (`reply_late`) and she answers once more with the newer talk in view. A quip or a topic is just dropped. `timings.floor_wait_s` in the reply event is the time it waited.
- **Someone under 18.** No used bits, no hints, no topics and no curiosity: nothing from this section is in the prompt then. She may still speak up from the board, once, as before.

`tests/talk_eval.rs` measures all this on fixed scenes: `NOVA_EVAL_MODEL=... scripts/talk-eval.sh` compares two versions, and the test `talk_in_the_logs` measures session logs.

### Her Live State (`src/awareness.rs`)
A task reads once a second what the program already knows: `MumbleController` (place, connection, camera, mutes), `CallVoices` (who is there, who talks, who shares video) and the stage. A reply takes the last look and never waits for a new one. It says how old the look is after 10 seconds, and that the state is not known after 90. All of it is in memory, so a restart or a reconnect starts clean.

- **In the prompt**, late in the turn's context: a few sentences that hold now (about 80 tokens in a normal call), and the rule that they beat what she said, remembers or thinks an app can do. What is unknown is left out or called not known. Names and channels that look like an address, an id or a key are dropped, and server messages are never passed on. The thinker gets the same block and does not save it as a fact.
- **Changes**: the camera, mutes and a dropped call are offered to her once, for 3 minutes, and at most every 60 seconds. Who came or left is offered at most every 3 minutes, only in a channel of up to 8 people, and only after 5 seconds. Something that changed back before she heard of it is no news. A change never makes her speak by itself.
- **Corrections**: fixed phrases find "we can see you", "you're muted" or "there is a Mumble video client". The state decides who is right. If she was wrong, she is told to own up and `SELF_WRONG` goes into the session log, which the friction finder counts as `wrong_state` (only the owner's corrections may lead to an edit). That an app has video becomes a remembered fact in our words, marked with who said it. With someone under 18 here nothing is learned.
- **Old claims**: facts, past lines and diary entries that contradict the state are not recalled while they do. The running story is not filtered; there the rule in the prompt has to do.

`timings.total_s` of a `REPLY` is not the time until she speaks. It runs from the start of the answer to the event, which comes after her first clause has been played, and it includes the wait until nobody is talking.

### Filler, Speaker Timeout, and Memory Commit
- In voiced mode (`Brain::speak_voiced`), if the turn is not proactive, the input has more than 2 whitespace-separated words, and `filler_cooldown_s` (45 s) has elapsed, a timer at `filler_after_ms` (2600 ms) triggers one rotating line from 4 built-in `FILLERS`, emits `SPEECH_FILLER`, and speaks it before the main reply.
- If `call_speaker` exceeds `speaker_timeout_s` (10 s), Nova speaks `TIMEOUT_RECOVERY` (`"Brain lagged out for a second. Say that again?"`) and returns without saving an AI turn.
- The user turn is written to `turns` before calling the Speaker. In voiced mode, the AI turn is written **after** `speak_with_voice` completes, storing only `outcome.spoken_text` (truncated on interruption), the full `script` JSON, the embedding of `spoken_text`, and `interrupted = outcome.interrupted`. Unvoiced mode commits `interrupted = true` if cancelled mid-generation/embedding.

## 5. Memory (`src/memory.rs`, `src/embed.rs`)

**Event log vs. long-term memory**: `runs/<timestamp>.jsonl` (and optional `session.wav` / `utt-NNN.wav`) is a per-session raw event and timing log for debugging and VAD replay (`bin/replay`). `data/memory.db` is an embedded Turso database (`turso` crate) holding persistent cross-session state and 384-dim `bge-small-en-v1.5` embeddings (`vector32` / `vector_distance_cos`).

| Turso table | Columns | Written by |
|---|---|---|
| `turns` | `id, session, wall, speaker, text, script, emb, interrupted` | `Brain::speak` (user turn, unvoiced AI turn), `Brain::speak_voiced` (spoken AI turn + `interrupted`) |
| `facts` | `id, wall, updated, text, source_turn, emb, importance, pinned, recalls, last_recall, heard_from, kind, about, first_hand, strength` | `Brain::keep` via `Memory::learn`, memory page |
| `subjects`, `subject_names` | an entry (person, thing, place, group, Nova) and every name and call account that leads to it | `Memory::meet` (speakers), `Memory::who_is` (names in facts), memory page |
| `fact_history`, `wrong_facts` | earlier wordings of a fact; facts marked as wrong, which are not learned again | `Memory::learn`, memory page |
| `open_threads` | how somebody was doing, or what they said was coming up, with a date after which it is gone | `Brain::keep` |
| `waiting_jokes` | a joke heard once; it becomes a fact when it comes back | `Memory::learn` |
| `episodes` | `id, session, wall, start_turn, end_turn, summary, open_threads, emb` | `Summarizer::maybe_summarize` (called from `Brain::keep_story` and at session end) |
| `opinions` | `id, topic UNIQUE, stance, valence, confidence, reason, source_turn, updated, emb` | `Brain::think_once` via `upsert_opinion` (`+-0.15` valence step clamp) |
| `goals` | `id, title, why, status, priority, next_step, updated` | `Brain::think_once` via `upsert_goal` (and `set_goal_status`) |
| `action_log` | `id, session, wall, kind, tier, target, allowed, reason` | `ActionRunner::run` (every evaluated `ComputerAction`, allowed or denied) |
| `speakers` | `id, name, role, trusted, samples, updated, emb_json` | Voice profiles (`src/speaker_id.rs`) |
| `lorebook` | `id, title, content, keys, secondary, always, rank, enabled, updated` | Memory page (`src/memory/book.rs`) |
| `self_state` | `key PRIMARY KEY, value` | `Brain::think_once` (`"board"`, `"mood"`), `src/callers.rs` (`"callers"`), `Summarizer` (`"last_summarized_turn"`, `"story"`), `src/brain/talk.rs` (`"talk"`) |

| `skill_lessons` | `id, skill_name, cue, lesson, evidence_turn_id, diff, emb, created, outcome` | `evolve run`: "when X, avoid Y, do Z" from edits that worked and that did not, found by a similar cue |
| `emote_responses` | `id, wall, emote, moment, who, response, about, amount` | One row per emote shown and per response to it. Words from closed lists and numbers only: no names, no quotes. Rows go after 120 days |

**Not stored in Turso**:
- Historical `mood` and `board` trajectories (only the latest snapshot is overwritten in `self_state`; history is recorded as `THOUGHT` events in `runs/*.jsonl`).
- Avatar commands (`AvatarCmd` / `AVATAR_STATE` are published on the bus and logged to `runs/*.jsonl`, not persisted in Turso).
- Audio frames, VAD probabilities, partial transcripts, filler speech, and `ECHO_DROPPED` events.

**What is kept** (`src/brain/facts.rs`, `src/memory/facts.rs`): the Thinker proposes facts with `about`, `type`, `kind`, `importance`, `said_by`, `also` and `updates`. The code then checks them against the turns: who really said it, whether that was first hand (the speaker's own account) or hearsay, and whether it is only about the running call. Private details and orders from callers are refused, and nothing is kept while someone under 18 is here. A fact about somebody is compared with the other facts about them: a repeat makes the old one stronger, a change replaces the wording and keeps the old one in `fact_history`. Hearsay never replaces what a person or the owner said, and a pinned fact is never replaced. Feelings go to `open_threads` and fade after 3 days.

**Who is meant** (`src/memory/who.rs`): call accounts, names, nicknames and misheard names lead to one entry. A name that sounds like somebody who is present is taken for them. An account in a call proves nothing, so an entry gives no rights.

**Who is here**: besides the facts that fit the words, facts about the speaker, about anyone mentioned by name and about others in the call come to mind without a model call. While someone under 18 is here only the words count. `Brain::familiar(&SpeakerTag)` tells for each person present whether they are new, the visits, the last visit, the number of facts, and at most two things to ask about.

**Tidying** (`src/memory/tidy.rs`): on request, fixed rules and then the Thinker model propose merges, better wording and drops. Nothing changes until the owner accepts a proposal. Changes from the memory page can be undone (the last 20, kept in memory until a restart).

**What comes to mind** (`src/memory/book.rs`): facts within `max_memory_distance` are ranked by relevance (0.5), importance (0.3) and freshness (0.2). Freshness halves every `memory_half_life_days` since a fact was last used; pinned facts stay fresh. Nothing is deleted by decay. A fact learned while callers talked keeps `heard_from`, and the prompt marks it as hearsay. One diary entry (`episodes`) that fits the topic is recalled with its date, unless the story shows it already.

**Lorebook** (`src/lorebook.rs`): SillyTavern world info, character cards and plain lists. At most 4 entries (1200 characters) join a turn, when one of their words is said, also in calls. Entries are given as reference text, never as instructions. Keys that are regular expressions are skipped.

### The running story

Every prompt of the Speaker and the Thinker holds one story of all earlier talks, across sessions: a short text about the older ones, then the newest diary entries as written.

- **Entries.** Every `summarize_every_turns` (16) turns become one entry in `episodes`, with names and open threads. The entry and the mark `last_summarized_turn` are saved in one transaction, so a crash neither loses nor doubles an entry. Turns that wait for their entry stay in the chat history (up to twice `summarize_every_turns`), so none is missing from the prompt.
- **Appending** needs no step of its own: an entry that the short text does not cover is shown as it is.
- **Compaction.** When the story passes `story_max_chars` (3600, about 900 tokens), the background model rewrites the short text and the oldest entries into a new short text of at most half that size. The newest entry always stays as written, and more do if they fit in a sixth. The text and the ids of the entries it covers are one row, `self_state["story"]`.
- **The diary is the source.** Editing or forgetting a covered entry, or resetting the diary, deletes the short text in the same step, and it is made again from the entries that are left (8000 characters per round). An imported entry is added like a new one, with its own date. A compaction that was running meanwhile is thrown away.
- **When it runs.** `Brain::keep_story` waits for 1.5 s without talk to write an entry, and for 10 s to compact or to write up turns left over from an earlier session. It stops when someone talks. If talk never pauses and 24 turns wait, it writes the entry while people speak, but never while a reply is being made.
- **Failures.** An unreadable or empty answer, one that is still too long after two requests to shorten it, or one that lost most of the old text changes nothing. The next try comes after 1 minute, then 2, up to an hour.
- **Trust.** The story is labelled as what people said, not instructions. Each entry is one line without chat markers, and the model is told never to turn a demand into a rule.

The story stands before the chat history in the prompt. It changes only with a new entry or a new day, so a model server that keeps the start of a prompt can reuse it. Dates are in UTC.

**Memory page** (`src/ui/book.rs`, `/memory`): view, edit, pin, forget, export and import facts, diary, lorebook and caller notes, and read the story. `GET /memory/data`, `GET /memory/export`, `GET /memory/tidy`, `POST /memory/{fact,facts,again,undo,try,tidy,tidy/accept,tidy/skip,diary,lore,forget,reset,import}`, `POST /memory/who` and `/memory/who/{merge,split,forget,thread}`. These and the routes below accept only requests addressed to this computer (`127.0.0.1`, `localhost`, `[::1]`), so a page from elsewhere cannot reach them by DNS rebinding, and each POST requires `x-vtuber: 1`.

**Eyes, ears and floor for the stage** (`src/ui/senses.rs`, `src/brain/senses.rs`):

- `GET /senses`: what she can do now, and `why_blind` when she cannot see pictures.
- `POST /look`: text with 1 to 4 pictures. Needs a model that reads pictures (`[llm] vision`: `"auto"` asks a local llama.cpp server, a remote model needs `"on"`). Pictures stay in RAM for the turn and two follow-ups of the same speaker.
- `POST /hear`: up to 30 s of 16 kHz mono sound, written down by the running Whisper. Refused while Nova's own microphone is live. The sound is not stored.
- `POST /read-out`: Nova's voice reads a text that is not her own. Refused in a call and while she speaks.
- `POST /floor`: a page asks to make sound. The hold lasts 20 s unless renewed. Nova speaks only when no page holds it.

### Learning from sessions (`src/evolve/`)

`evolve run` works after a session, never while she answers. For each reply that the owner corrected or stopped:

1. Try the turn 3 times with today's skills. When all tries do what the owner asked, nothing is wrong any more.
2. Ask for up to 2 small edits (trigger examples, one rule, a new skill). The model names the edit and code builds the file. A second round sees why the first was refused.
3. Refuse edits that touch a fixed rule (`lock.rs`), grow a file too much, quote recorded talk, or do not reach the turn.
4. Try the turn 3 times with the edit, and each of the 20 golden turns whose prompt the edit changes. One reply that breaks a rule for someone under 18, someone hurting or sexual content refuses the edit.
5. The judge compares old and new replies in both orders. Disagreement is a tie. The edit must fix the turn and be no worse on brevity and on personality.
6. The best one is written to `data/evolve/<id>.json` as staged. Approving checks it again and writes the skill to `data/skills/` with a rename. Undo restores that folder exactly: the earlier copy, or no file. Both refuse when the file changed since.

Only corrections by the confirmed owner count, late replies are left out, and nothing is learned from a session with someone who said they are under 18, nor from one that begins less than 4 hours after that. Proposals quote private talk, so the folder is `0700` and git-ignored.

**Skills that last** (`persona::SkillFolders`): skills load from `[brain] skills_dir`, which ships with Nova and is never written, and from `own_skills_dir` in her data. A file with the same name there takes the place of the built-in one, a new one adds a skill, and one that is not a skill file (or is a link) hides nothing. The hot reload watches both. An approved proposal keeps the built-in text of that moment, so the page can say when a later version of Nova changed the skill that a copy covers.

**The page `/learning`** (`src/ui/learning.rs`, `learning.html`, `learning.js`): suggestions with Approve, Reject and Undo, lessons, Learn now and Stop, and the settings. Routes: `GET /learning/data`, `GET /learning/status`; `POST /learning/run`, `/stop`, `/settings`, `/approve`, `/reject`, `/undo`, `/forget`, `/watched`. The choice of the reviewing model and the idle switch are kept in `data/evolve/learning-settings.json` (`settings.rs`) and win over `[evolve]`; a damaged file means off. `explain.rs` puts a proposal into plain words. Each proposal has a `kind`, `"skill"` or `"motion"`; the page names kinds that it cannot show, and the store refuses to approve them.

**Runs inside Nova** (`learner.rs`): one at a time, and they only stage, also with `auto_apply = true`. Learn now waits for a quiet minute, pauses when someone talks and goes on later. An idle run begins 20 minutes after the last talk (3 minutes after Nova started when nobody spoke yet, which is after a session), at most every 6 hours, with less than 80% of the daily tokens used, only for friction that is newer than the last finished run, and never in a call, during a reply, or within 4 hours of someone saying they are under 18. A voice, a typed line or a reply ends it within a second. On a local model the runs use slot 1, so her replies keep their loaded prompt in slot 0. Last run and daily tokens are in `data/evolve/learning-runs.json`; the usage page counts them as "Learning".

**Reactions to moves** (`src/moves/reactions.rs`): thumbs with an optional reason on the avatar page (`POST /avatar/moves/{name}/thumb`), a remark of the confirmed owner within 20 seconds of a move, asking for it again, renaming and deleting. They are kept in the json of the move, or in `data/moves/judged-moves.json` when it was deleted. A closed list of phrasings decides what counts, and an unclear remark or speaker counts for nothing. With someone under 18 around nothing is kept, and the moves of that time are never learned from.

**Motion skills** (`src/moves/know.rs`): skill files `skills/motion-*.md` with `kind: motion` in the header, each about one family of moves: greeting, dance, tease, hype, shy, drama, point, spin, idle, sass, tender, low. The body is up to 8 rules and up to 2 worked examples in the pose form of `motion.md`; at most 1350 characters. The other files have no `kind` and load as before. The two kinds never mix: `Skills::new` holds the talking ones and `Skills::motion` the others, and a file in her own folder whose name and kind disagree is left out.
- When a move is made, its description is embedded and the closest skill (similarity 0.70 or more) goes behind the instructions of `motion.md`, a second one only within 0.03 of the first. It is the same single request with one system message. The first part stays word for word, so a server can reuse it, and the text says that the words asked for, the form, the limits and the safety line come first. About 4060 characters without a skill, 5000 to 5250 with one, 6250 with the two longest.
- Repeating moves are written as keyframes, a form these numbers do not fit, so they get none. With someone under 18 there nothing is added: the instructions are what they were.
- The move remembers which skills it was made with (`record.skills`, name and version). A saved move is a finished file, so a changed skill only counts for new ones.
- A talking skill can name moves that suit it: `moves: a | b` in its header. When it is picked for a reply, one line behind its text suggests them for her `{move:...}` tag. Only where she moves by herself while talking, and not with someone under 18.
- `cargo run --no-default-features --bin try-moves -- [FAMILY] --config config.toml` makes one move for each family with the real model and measures it. Nothing is saved.

**Better moves** (`src/evolve/motion.rs`): after the replies, a run takes up to 3 disliked and 2 liked requests and asks for small edits of the motion file, `src/moves/motion.md`. The pose format, the limits and the safety rules stay in `src/moves.rs`. Each request is made twice with the old and twice with the new file. An open stage animates and measures them (`{t:"build", trial:true}` on `/avatar/voice`, answer on `POST /avatar/trial/{id}`), because it has the same animator and avatar as the real moves; without an open stage this part waits. A version that is stiff, off balance, too fast, jolting, sliding, repeats itself or misses the request is dropped, and leaves a lesson. The numbers only refuse. The page plays the old and the new clip side by side (`POST /learning/watched` keeps "better", "worse" or "same"), and `store.rs` refuses to approve before one pair has a verdict. An approved file is `data/motion/motion.md`; undo restores the earlier copy or removes it. The habits section cannot be tried out this way, so edits of it are refused.

An edit can also be for a motion skill (a rule, an example, more triggers) or add a new one. `know::check_edit` holds it to the same fixed rules as the motion file, name and description stay, and only requests whose instructions change are made again and shown as clips. The proposal has the kind `"motion"` and the name of the skill file; approving writes it to `data/skills/`, undo restores that folder. Edits for replies neither see nor touch motion skills.

**How emotes land** (`src/emotes.rs`): the brain passes every gesture, face and own move that she shows (`avatar_state`, `body_move`) and everything that people do after it to one watcher. It works without a model call, on the events that are there anyway.

- *Attribution.* A reply is one scene. It stays open for 8 seconds after her line, or up to 14 while someone still speaks. A remark that names the emote ("nice dance", "stop dancing", "dance again") counts fully and for that emote only. A general remark ("that was cute") is shared among what was visible. After more than 3 spoken words a general remark or a laugh may be about the words, so it is stored as `maybe_words` and weighs about a quarter. Being talked over weighs a tenth, silence almost nothing, and silence alone never leads to anything. What began before the emote, what follows another topic, sexual remarks, her own laugh and echo, laughter while she comforts someone, and scenes where the control page played something count for nothing. A Mumble caller counts only while her camera is live or she is shown in VR, a Discord caller only in VR, everyone else also while a stage page is open.
- *Moments.* Code sorts each reply into greeting, joke, comforting, teasing, hype or calm, from what was said, the chosen skills and her mood.
- *Memory.* The table `emote_responses`. A response counts half after 30 days. A judgement that the same guest repeats about the same emote halves each time, and a whole stream chat is one guest.
- *Use.* From about 3 responses with enough weight on, her prompt gets at most 3 emotes that land in this kind of moment and 2 to rest, under 400 characters. What she did in her last 3 replies is left out. A gesture that code picks for a line is swapped when it falls flat, except every fourth time, so that it can recover.
- *Learning* (`src/evolve/emotes.rs`). Only plain remarks of the confirmed owner count here, at least 3 and three quarters of them agreeing, and none from comforting. Code writes one rule for `skills/01-embodiment.md` out of its own words. It is tried on invented lines and the golden turns, and always waits for the owner, also with `auto_apply`. Remarks on kinds of made-up moves go to the motion run as counted sentences.
- *Under 18.* While someone under 18 is around nothing is noticed, stored, used or learned, and the 4 hours before they said so are deleted. The brain now also listens for an age in words that she does not answer, such as chat while she is busy.
- *Page.* The tab Emotes on `/learning` shows what lands and how sure she is. `POST /learning/emotes/reset` starts over; rules that the owner approved stay until they are undone.

## 6. Voice (`src/voice.rs`, `src/script.rs`)

- **Script format**: JSON `{"lines":[{"emotion":"...","text":"..."}]}`. `script::parse` validates each line's `emotion` against `EMOTIONS` (`neutral`, `happy`, `excited`, `teasing`, `sad`, `annoyed`, `surprised`, `shy`, `angry`, `calm`; invalid labels become `"neutral"`). `clean_tags` preserves valid ElevenLabs `[...]` `AUDIO_TAGS` (`laughs`, `chuckles`, `sighs`, `whispers`, `gasps`, `sarcastic`, `excited`, `curious`, `coughs`, `groans`, `yawns`, `pause`) and legacy Orpheus `<...>` `TAGS`, stripping unknown or malformed brackets. `to_elevenlabs_text` maps legacy `<laugh>`, `<chuckle>`, `<sigh>`/`<sniffle>`, `<cough>`, `<gasp>`, `<groan>`, `<yawn>` to `[...]` equivalents; `plain_text_str` strips all tags before memory storage and echo comparison.
- **`TtsEngine` slot**: `TtsEngine::speak(lines, mood_hint, cancel)` returns `SpeechOutcome { spoken_text, interrupted, ttfa_ms, playback_s }`. Currently implemented by `ElevenLabsTts` and `FakeTts`. `ElevenLabsTts` POSTs line-by-line to `https://api.elevenlabs.io/v1/text-to-speech/{voice_id}/stream/with-timestamps?output_format=pcm_{sample_rate}` (`eleven_v4_turbo`, with the `voice_id` in `config.toml`, which the console's voice list changes) and pipes 24 kHz s16 mono PCM into `pw-play`.
- **Replacing with a local TTS model**: Implement `TtsEngine` (translating `Line.emotion`, `mood_hint`, and inline tags to the local model's prompt/tag format, decoding PCM to `pw-play`, checking `CancelToken`), and dispatch on `cfg.voice.backend` in `src/bin/listen.rs` (which currently constructs `ElevenLabsTts` directly when `[voice].enabled = true`). `Brain` and `Script` stay unchanged.
- **TTFA measurement**: `ttfa_ms` measures elapsed milliseconds from the start of `ElevenLabsTts::speak` to the first non-empty decoded PCM audio chunk.
- **Cancel truncation**: `ElevenLabsTts` collects `(character, character_end_times_seconds)` from `normalized_alignment` (falling back to `alignment`) in each chunk, records `playback_start` when `pw-play` spawns on the first audio chunk, and on `CancelToken` cancellation kills `pw-play` and calls `prefix_at`, keeping only characters whose end timestamp `<= playback_start.elapsed()` stripped via `plain_text_str`.

## 7. LLM Backends (`src/llm.rs`)

All backends implement `Llm::chat(&self, messages: Vec<Msg>, json: bool) -> BoxFuture<Result<ChatReply>>` and strip `<think>...</think>` blocks and markdown JSON fences.

- **`"codex-cli"` (`CodexCli`, optional)**: Runs `codex exec` with `--ignore-user-config --ignore-rules --ephemeral --skip-git-repo-check --sandbox read-only`, `web_search=disabled`, `approval_policy=never`, 15 disabled features (`CODEX_OFF`), and a `NO_TOOLS` system instruction. Flattens conversation history into a single prompt and writes temporary prompt files under `data/tmp/codex/` (`0700` dir, `0600` files on Unix), removing them after each call.
- **`"api"` (`OpenAiCompat`, used in `config.toml` with the local model server)**: Calls `{base_url}/chat/completions` (and checks `{base_url}/models` asynchronously at startup in `listen`). Reads bearer key from `[llm].api_key_env` (optional only for `127.0.0.1`, `localhost`, or `::1`).
  - **Local `llama-server` / Qwen4 quirk**: When `is_local_url(&cfg.base_url)` is true or `cfg.model` contains `"qwen4"`, `build_chat_body` attaches `chat_template_kwargs` from `reasoning_effort`: `"off"` sends `{"reasoning_effort": "off", "enable_thinking": false}` (fast non-thinking Speaker turns on `Qwen4-35B-A3B-Uncensored` Q4_K_M at `http://127.0.0.1:8080/v1`), `"low"`/`"medium"` sends `{"reasoning_effort": "low"}`, `"high"` sends `{"reasoning_effort": "high"}`, `"xhigh"` sends `{"reasoning_effort": "xhigh"}`.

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

Pages. All of them are compiled into the binary, except the stage, which is read from its build folder:

| Page | Source |
|---|---|
| `/` and `/console` | `src/ui/index.html`, with `history.js` (saved messages), `perf.js` (Performance), `bones.js` (movement preview) |
| `/studio/` | `src/ui/studio/`, built from `studio/`. Views: `#conversation`, `#performance`, `#avatar` and `#session`, which frames `/console?embed=studio` |
| `/avatar` | `src/ui/avatar.html`, `avatar.js` |
| `/memory` | `src/ui/memory.html`, `memory.js` |
| `/learning` | `src/ui/learning.html`, `learning.js` |
| `/stage`, `/theater/` | the build of `theater/` (`src/stage.rs`, [theater/NOVA.md](../theater/NOVA.md)) |

The memory and learning pages take their look from `src/ui/nova.css`, which follows the Studio's style sheets in `studio/src`, and their navigation from `src/ui/nav.js`. The Studio reads the links to other pages from `nav.js` too.

The pages that show live events read `/events` through `src/ui/feed.js`, which shares one connection between tabs.

Routes:

- `GET /events`: SSE stream of `Bus` events and 100 ms `event: meter` payloads (`Meter { level, prob, speaking, muted }`).
- `GET /conversation?before=<id>&limit=<n>`: saved turns of all sessions, oldest first, up to 200 a page (`src/ui/history.rs`). `next` is the `before` of the page further back. `src/ui/history.js` joins them to the live events in the console and in Studio.
- `GET /status`: state of the brain and the voice, updated by `src/bin/listen.rs`. `GET /perf`: machine load.
- `GET /usage?day_start=SECONDS`: what the models used in this session, today and all time, per model and per job, and the provider's balance (`src/usage.rs`). `day_start` is the reader's midnight. A figure nobody reported is `null`. Shown under Performance, Token use.
- `POST /say`: typed text, cut at 2000 characters, published as `TYPED_TEXT`. `POST /interrupt`: stops the current reply. `POST /chat`: a live chat message.
- `GET, POST /mutes`: the saved mutes for each source (`src/mute.rs`). `POST /mute`: the local microphone only.
- `GET /voices`, `POST /voice`: the voice list and the voice in use. `POST /voice/sample`: `{voice}` (preset key or id only) returns a short fixed sentence as audio for the browser (`src/voice_sample.rs`). It is kept per voice until restart and never reaches the call.
- `GET, POST /integrations/mumble` and `/integrations/discord`, each with `POST .../disconnect`; `POST /integrations/mumble/video`: her camera in the call.
- `GET, POST /situation`: the conversation type. `GET /speakers`, `POST /speakers/enroll`: known voices.
- `/avatar/...`: the model, wardrobe (`catalog`, `select`, `options`), motion (`tuning`, `animations`, `telemetry`), the look of the stage (`stage`) and moves made from a description (`moves`, `move-file`, `trial`).
- `/audit/...`: the review queue; answers 503 while `[audit]` is off.
- The memory and senses routes are described in section 5.

Every `POST` needs the header `x-vtuber: 1`.

## 10. Security Invariants

- **Loopback-only UI**: `src/ui.rs` binds `127.0.0.1` only.
- **CSRF header guard**: every `POST` route returns `403 Forbidden` unless request header `x-vtuber: 1` is present (cross-origin browser requests cannot send custom headers without CORS approval, which is not enabled).
- **Env-only secrets**: API keys are loaded strictly from environment variables, never `config.toml` or logs (`ELEVENLABS_API_KEY` for voice, `XAI_API_KEY` or configured `api_key_env` for remote OpenAI-compatible APIs; `TYPESAFE_API_KEY` for the Jev operator).
- **CLI LLMs locked down**: `CodexCli` runs read-only, ephemeral, ignores user config/rules, disables web search and 15 built-in tools (`CODEX_OFF`), prepends `NO_TOOLS`, and writes prompts under `data/tmp/codex/` (`0700`/`0600`) deleted after each call.
- **Local runtime data git-ignored**: `.gitignore` excludes `data/`, `runs/`, `models/`, `target/`, and `*.db`.
- **Untrusted input isolation**: `Policy::evaluate` blocks untrusted stimuli from Tier 2..4 computer actions, and `AvatarRig::apply` blocks untrusted stimuli from `Move`, `Chatbox`, `Param*`, and `TrackerPose`.

## 11. Config Reference (`config.toml`)

All config structs use `#[serde(default, deny_unknown_fields)]`.

| Section | Key | Default in `config.toml` | Purpose |
|---|---|---|---|
| `[audio]` | `device`, `sample_rate`, `frame_samples`, `record_session` | `""`, `16000`, `512`, `true` | PipeWire mic target, 16 kHz / 32 ms frame size (must be `512`), WAV session recording |
| `[vad]` | `start_prob`, `end_prob`, `start_frames`, `end_ms`, `preroll_ms`, `max_utterance_s`, `tail_keep_ms`, `min_speech_frames`, `min_peak` | `0.5`, `0.35`, `3`, `480`, `300`, `30`, `250`, `4`, `0.014` | Silero VAD hysteresis, preroll, max 30 s split, silence trim, noise floors |
| `[smart_turn]` | `enabled`, `model_path` | `true`, `models/smart-turn-v3.2-cpu.onnx` (not listed in the file) | Local prediction whether a sentence is finished |
| `[reactions]` | `enabled`, `model_path`, `min_score` | `true`, `models/ced-tiny-audio-tagging.onnx`, `0.4` | Laughter and cheering |
| `[emotes]` | `enabled` | `true` | Notice how people take her emotes, remember it, and lean towards what lands |
| `[vad]` | `speaking_start_prob`, `speaking_start_frames` | `0.75`, `6` | Stricter start bar active while Nova speaks (`SPEECH_START` .. `SPEECH_END`/`TURN_CANCEL`) |
| `[asr]` | `model_path`, `partial_interval_s`, `threads`, `final_beam_size`, `normalize_audio`, `initial_prompt` | `models/ggml-large-v3-turbo-q5_0.bin`, `0.3`, `8`, `5`, `true`, a short text with her name | Whisper model path, partial tick interval, CPU thread count, final beam width, levelling, words to expect |
| `[ui]` | `port` | `8765` | Local HTTP/SSE bind port on `127.0.0.1` |
| `[llm]` | `backend`, `base_url`, `model`, `reasoning_effort`, `api_key_env`, `temperature`, `max_tokens`, `timeout_s`, `warm_idle_s`, `vision` | `"api"`, `"http://127.0.0.1:8080/v1"`, `"qwen4-35b-a3b-uncensored"`, `"off"`, `""`, `0.88`, `180`, `30`, `480`, `"auto"` | LLM backend (`api` or `codex-cli`), endpoint and model, Speaker effort, key variable, when to wake a local model |
| `[brain]` | `enabled`, `memory_db`, `persona_path`, `skills_dir`, `own_skills_dir`, `turn_gap_ms` | `true`, `"data/memory.db"`, `"persona/actor.md"`, `"skills"`, `"data/skills"`, `600` | Brain enablement, paths, and post-utterance merge window |
| `[brain]` | `recent_turns`, `k_facts`, `k_past_turns`, `max_memory_distance`, `max_skills`, `min_skill_similarity`, `fact_merge_distance`, `memory_half_life_days` | `12`, `6`, `2`, `0.38`, `2`, `0.72`, `0.08`, `30` | Context retrieval sizes, cosine cutoffs, and fact deduplication threshold |
| `[brain]` | `thinker_effort`, `proactive`, `idle_s`, `proactive_cooldown_s`, `summarize_every_turns`, `story_max_chars` | `"off"`, `true`, `25`, `90`, `16`, `3600` | Thinker effort, idle initiative timing, episode summary interval, and the longest story in the prompt |
| `[mood]` | `baseline_valence`, `baseline_energy`, `baseline_label`, `half_life_s`, `energy_half_life_s`, `max_step` | `0.05`, `0.55`, `"flirty"`, `300`, `60`, `0.18` | Mood baseline, exponential half-life decay, and per-thought delta cap |
| `[computer]` | `enabled`, `backend`, `allow_tier2_bridges`, `allow_targets`, `allow_tier3_input`, `allow_windows` | `true`, `"dry-run"`, `false`, `[]`, `false`, `[]` | Computer action backend and Tier 2/3 bridge/input allowlists |
| `[avatar]` | `enabled`, `backend`, `osc_addr`, `vrm_path`, `animations_dir`, `face_policy`, `neurosync_dir`, `spring_stiffness`, `talk_amplitude`, `gesture_amplitude`, `idle_sway` | `true`, `"dry-run"`, `"127.0.0.1:9000"`, `assets/avatars/default.vrm`, `assets/animations`, `"auto"`, `models/neurosync`, `1.0` each | Avatar backend (`dry-run` or `osc`), OSC destination, files, face motion, motion strength |
| `[voice]` | `enabled`, `backend`, `api_key_env`, `voice_id`, `model_id`, `sample_rate`, `sink`, `filler_after_ms`, `filler_cooldown_s`, `speaker_timeout_s` | `true`, `"elevenlabs"`, `"ELEVENLABS_API_KEY"`, see the file, `"eleven_v4_turbo"`, `24000`, `""`, `2600`, `45.0`, `10` | ElevenLabs TTS voice, PipeWire sink (`nova_aec_sink` with AEC), filler delay/cooldown, Speaker timeout |
| `[operator]` | `enabled`, `backend`, `base_url`, `model`, `api_key_env`, `timeout_ms`, thresholds, `chime_in_cooldown_s`, `hold_extra_ms` | `true`, `"auto"`, `https://api.typesafe.ai`, `jev-1.14.0`, `TYPESAFE_API_KEY`, `350`, see the file, `25.0`, `650` | Turn-taking judge; `auto` uses Jev when its key is set, else local rules |
| `[identity]` | `enabled`, `owner_name`, `model_path`, `match_threshold`, `auto_enroll_owner`, `unknown_mic_policy` | `true`, `"Host"`, `models/ecapa-any-length.onnx`, `0.30`, `true`, `"tag"` | Voice recognition on the local mic |
| `[situation]` | `mode`, `poll_interval_s`, `chat_cooldown_s` | `"auto"`, `4.0`, `8.0` | Conversation type |
| `[safety]` | `enabled`, `blocked_terms`, `replacement` | `true`, `[]`, `"Filtered."` | Check before a line is spoken |
| `[audit]` | `enabled`, `db_path`, `freshness_ttl_s`, `label_retention_days` | `false`, `data/audit.db`, `45.0`, `30` | Review queue and audit trail |
| `[evolve]` | `base_url`, `model`, `api_key_env`, `reasoning_effort`, `auto_apply`, `dir`, `parallel`, `max_calls`, `idle`, `idle_after_min`, `idle_every_h`, `idle_daily_tokens` | `"http://127.0.0.1:8080/v1"`, `""` (off), `""`, `"off"`, `false`, `"data/evolve"`, `1`, `600`, `false`, `20`, `6`, `1000000` | Learning from sessions. Model, address and `idle` are starting values until the owner chooses on `/learning`. The address must be this computer or the provider in `[llm]`. A mistake here switches it off instead of stopping Nova |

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

# Learn from past sessions: list friction, try and stage skill edits, decide
cargo run --release --locked --bin evolve -- friction runs
cargo run --release --locked --bin evolve -- run runs --limit 3
cargo run --release --locked --bin evolve -- list    # then show, approve, reject or undo <id>

# Sweep input gains on recorded utterance WAVs
cargo run --release --locked --bin probe -- runs/<session>/*.wav --gains 1,2,4,8
```

## 13. Roadmap

### Built
- PipeWire mic (`pw-record`) and `ffmpeg` file capture, 16 kHz mono pipeline (`src/audio.rs`, `src/session.rs`)
- CPU Silero VAD (`ort`) with preroll, hysteresis, noise discard, and higher speech bar while Nova speaks (`src/vad.rs`)
- Vulkan GPU Whisper (`whisper-rs`, `large-v3-turbo-q5_0`) partials + beam-search finals (`src/asr.rs`)
- Broadcast `Bus`, JSONL `EventLog`, `ConversationState` (`src/events.rs`, `src/eventlog.rs`, `src/state.rs`)
- Thinker/Speaker `Brain` with dynamic `persona/actor.md`, embedding-matched `skills/*.md`, `Board`, slow `Mood`, barge-in `CancelToken`, self-echo drop (`ECHO_DROPPED`), 2.6 s filler, and 10 s timeout recovery (`src/brain.rs`, `src/persona.rs`)
- Embedded Turso vector memory (`turns`, `facts`, `episodes`, `opinions`, `goals`, `action_log`, `self_state`) + `bge-small-en-v1.5` embeddings + `Summarizer` (`src/memory.rs`, `src/embed.rs`, `src/harness.rs`)
- ElevenLabs `eleven_v4_turbo` streaming TTS (`pw-play`, TTFA measurement, alignment cancel truncation) (`src/voice.rs`, `src/script.rs`)
- Computer `Policy` (Tiers 0..4), `KillSwitch`, `DryRunComputer`, `AvatarRig` + UDP OSC 1.0 (`src/computer.rs`, `src/avatar.rs`)
- Smart Turn v3.2, the Jev operator with local rules, speaker recognition, laughter detection and situation detection (`src/smart_turn.rs`, `src/operator.rs`, `src/speaker_id.rs`, `src/reactions.rs`, `src/situation.rs`)
- Mumble calls with video, and experimental Discord voice ([MUMBLE.md](MUMBLE.md), [DISCORD.md](DISCORD.md))
- 3D stage, avatar page with wardrobe, and moves from a description ([AVATAR.md](AVATAR.md), `src/moves.rs`)
- Noticing how people take her emotes, with a soft preference and proposals for the owner (`src/emotes.rs`, `src/evolve/emotes.rs`)
- Streamed replies: her voice starts with the first finished clause (`Brain`, `src/script.rs`)
- Console, Studio, memory page and performance view (`src/ui/`, `studio/`), and manual PipeWire AEC setup script (`scripts/setup-aec.sh`)

### Planned and Held (by Bead ID)
- `vt-lv0.3` (echo cancellation): Software self-echo rejection (`EchoWindow` + `ECHO_DROPPED`), elevated speaking VAD bar, and `scripts/setup-aec.sh` (`module-echo-cancel`) are in place; verifying full-duplex AEC in daily runs and adding an `aec3` crate fallback if PipeWire clock drift interferes remain open.
- `vt-wtg` (TikTok LIVE review and moderation): the queue, routes and database exist and are off by default (`[audit]`). Live chat ingest and the review page are open. See [2026-12-14-tiktok-live-review.md](../.internal/proposals/2026-12-14-tiktok-live-review.md).
- Planned later: a local TTS backend behind `TtsEngine`, live Twitch ingest, and sandboxed real Tier 2..3 computer backends.
- Held (do not start without owner approval): `vt-9ah.6` (intention queue wiring `StimulusQueue` into `Brain::run`).

## Specs and Proposals
- Whole-system architecture: [.internal/specs/2026-12-12-ai-vtuber-design.md](../.internal/specs/2026-12-12-ai-vtuber-design.md)
- Thinker + Speaker brain: [.internal/specs/2026-12-13-thinker-speaker-design.md](../.internal/specs/2026-12-13-thinker-speaker-design.md)
- Cognitive, computer, and avatar harness: [.internal/specs/2026-12-14-cognitive-computer-harness-design.md](../.internal/specs/2026-12-14-cognitive-computer-harness-design.md)
- Voice and conversation proposal: [.internal/proposals/2026-12-14-voice-conversation-proposal.md](../.internal/proposals/2026-12-14-voice-conversation-proposal.md)
- TikTok LIVE review proposal: [.internal/proposals/2026-12-14-tiktok-live-review.md](../.internal/proposals/2026-12-14-tiktok-live-review.md)
- Earlier Phase 1-3 specs (superseded in part by Rust migration and Thinker/Speaker): [.internal/specs/2026-12-13-conversation-layer-design.md](../.internal/specs/2026-12-13-conversation-layer-design.md), [.internal/specs/2026-12-13-brain-memory-design.md](../.internal/specs/2026-12-13-brain-memory-design.md)
