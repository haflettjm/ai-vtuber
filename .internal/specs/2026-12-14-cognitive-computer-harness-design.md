# Cognitive and computer-interaction harness: design

Date: 2026-12-14. Status: approved in chat, building. Beads: epic `vt-2u6` (`vt-2u6.1` memory, `vt-2u6.2` computer, `vt-2u6.3` orchestrator and CLI).
Builds on `2026-12-13-thinker-speaker-design.md`. The speaker/thinker/board shape stays. This adds what sits around it.

## Goal

A harness that gives Nova a stable personality, long-term memory that summarizes itself, mood, durable goals, a priority-aware orchestrator, and a safe way to act on the computer. It must not touch the voice path (`vt-lv0.*`), so it works with typed input today and with voice later.

## Seven pillars

| Pillar | Where | What it does |
|---|---|---|
| Personality | `persona/actor.md`, `persona.rs`, `opinions` table | Fixed character file plus a slow-moving opinion ledger. A new view on a topic moves valence at most 0.15 per update. |
| Memory | `memory.rs` (Turso) | Turns, facts, plus new `episodes`, `opinions`, `goals`, `action_log`. Vector search on all of them. |
| Summarization | `harness::Summarizer` | After N unsummarized turns (and at session end) the thinker LLM writes `{summary, open_threads}`. Stored as an episode with an embedding. |
| Orchestration | `harness::StimulusQueue`, `CancelToken` | Priority queue (Critical, Owner, ToolResult, External, Idle) with TTL so stale banter is dropped, and a cancel token for the active turn. |
| Mood | `persona::Mood` | Unchanged slow mood. New `delivery_hint()` turns valence and energy into a short delivery note for the speaker and later TTS. |
| Goal keeping | `goals` table, board | Board stays the short-term plan. `goals` holds durable goals with status, priority and next step. The thinker may update them. |
| Computer interaction | `computer.rs` | Typed actions, deterministic `Policy`, kill switch, audit log, `DryRunComputer` backend. |

## Pillar 8: VR and avatar control (`src/avatar.rs`, bead `vt-2u6.4`)

One `AvatarCmd` type and one `AvatarBackend` trait drive every avatar. Backends: `dry-run` (default, records commands), `osc` (VRChat OSC 1.0 over UDP to `127.0.0.1:9000` by default). Every applied command also publishes an `avatar_state` event on the bus, so a browser three-vrm or VMC page (`vt-p82`) can follow the same state.

- OSC 1.0 is encoded by hand with `std::net::UdpSocket`: strings and type tags null-padded to 4 bytes, big-endian `i32` and `f32`, booleans as `T` and `F` tags.
- Commands: `Expression` (lookup table from `script::EMOTIONS` to the `/avatar/parameters/Expression` int), `Speaking`, `Gesture`, `Gaze`, `ParamFloat`, `ParamBool`, `Chatbox` (`/chatbox/input`), `Move` (`/input/MoveForward`, `MoveHorizontal`, `LookHorizontal`, values clamped to -1..1), `StopMove`, `TrackerPose` (`/tracking/trackers/{head|1..8}/{position,rotation}`, ready for a future motion model).
- Safety: only expression, speaking, gesture and gaze run automatically from replies. `Move`, `Chatbox`, `Param*` and `TrackerPose` are denied for untrusted stimuli and when the kill switch is tripped. `emergency_stop()` zeroes the locomotion axes and sets speaking false. It runs on `turn_cancel` and on the kill switch.
- Wiring: every `reply` sets the expression from the first line's emotion. The thinker may return an optional `avatar` list. `Brain::cancel_active_turn` calls `emergency_stop()`.
- Out of scope: the motion model (EDGE and others), skeleton retargeting, the three-vrm page itself.

## Module seams

- `memory.rs`: storage only. No LLM calls. Existing methods keep their signatures.
- `computer.rs`: no dependency on `brain` or `llm`. Input is a `ComputerAction`, output is a `PolicyDecision` and an execution result.
- `harness.rs`: composes `Memory`, `Llm`, `Embed`, `Bus`, `Policy`. Holds `Summarizer`, `ActionRunner`, `StimulusQueue`, `CancelToken`.
- `brain.rs`: asks the harness for opinions, episode, goals and delivery hint when building prompts. The thinker may return `opinions`, `goal_updates`, `actions` (all optional, so old outputs still parse).
- `bin/harness.rs`: demo and inspection CLI. `--demo` runs offline with fakes.

## Turso additions

`episodes(id, session, wall, start_turn, end_turn, summary, open_threads, emb)`
`opinions(id, topic UNIQUE, stance, valence, confidence, reason, source_turn, updated, emb)`
`goals(id, title, why, status, priority, next_step, updated)`
`action_log(id, session, wall, kind, tier, target, allowed, reason)`
`turns.interrupted INTEGER DEFAULT 0` added by an idempotent ALTER.

## Computer tiers and policy

| Tier | Actions | Rule |
|---|---|---|
| 0 | `emote` | Allowed. |
| 1 | `clock`, `active_window`, `recall` | Read only. Allowed. |
| 2 | `osc_param`, `obs_scene` | Needs `allow_tier2_bridges` and the target in `allow_targets`. |
| 3 | `key_tap`, `type_text`, `mouse_click` | Needs `allow_tier3_input` and the window in `allow_windows`. Meant for a sandbox. |
| 4 | `open_path`, `shell_note` | Always needs owner approval. Never auto-run. |

Order of checks, first match wins: kill switch, disabled, untrusted input at tier 2 or above, tier rules above. Chat and screen text are untrusted. The LLM proposes, `Policy` decides, and the LLM never calls a backend directly. Defaults: backend `dry-run`, tier 2 and 3 off, empty allowlists. Every decision, allowed or not, goes to `action_log` and the bus (`computer_action`).

## Orchestration rules

- Priority order: Critical (kill, owner commands), Owner (voice or typed), ToolResult, External (chat, game events), Idle (self-initiated speech).
- A stimulus with a TTL that expires before it is popped is dropped, never delivered late.
- Same priority is FIFO.
- `CancelToken` is checked by long steps. `Brain::cancel_active_turn` publishes `turn_cancel` and marks the partial turn interrupted.

## Events added

`turn_cancel`, `speech_filler`, `episode_summary`, `goal_update`, `opinion_update`, `computer_action`.

## Out of scope

Voice output, echo cancellation, avatar, streaming, real input backends (xdotool, ydotool, OBS, OSC), intention queue `vt-9ah.6`, speaker recognition, dancing. Real backends come later behind `ComputerBackend`, and only after the sandbox exists.

## Tests

Unit tests per module with `FakeLlm` and `FakeEmbed`: memory round trips and vector search, slow opinion drift, goal lifecycle, action log, policy truth table (kill, disabled, untrusted, allowlists, tier 4), queue ordering and TTL, cancel wakeups, summarizer output stored once per window, runner audit trail. Existing 40 tests must stay green.
