# TikTok LIVE audit backend (vt-wtg, phase 1)

Date: 2026-12-14. Scope: storage, review state machine, risk ordering, replay, and the HTTP contract. The dashboard UI is built elsewhere. Code: `src/audit.rs` (not yet in `lib.rs`). Design reference: `.internal/proposals/2026-12-14-tiktok-live-review.md`. Related: vt-9ah.4 (skill calibration), vt-9ah.1 (tone), vt-t6j (window).

The module records evidence and holds drafts. It never writes `turns`, `facts`, `opinions`, `goals` or `episodes`, never speaks, never posts, never runs actions. Callers act on `ReleaseOutcome`.

## Data model (turso, via `AuditStore::open(path)`)

- `audit_turns`: one row per turn, keyed by `turn_key`. Columns: turn_key, session, source, trusted, utterance_ids (json), raw_input, audio_ref, assembled_text, skill_candidates (json, each `{name, similarity, cutoff, selected}`), selected_skills, memories, state_snapshot (mood, board, goals), policy (json list of `{action, decision}`; absent means missing), draft_script, validated_script, played_text, status, reason, missing_evidence (json list), latency, model_version, config_version, risk, sampled, created, updated.
- `state_log`: append only `(id, session, wall, turn_key, kind, payload)`. Kinds: status, hold, edit, action_blocked, mood, board, goal, opinion, avatar, drop.
- `operator_labels`: `(id, turn_key, created, expires, transcription, intent, routing, policy, response_quality, expected_skill, expected_output, notes, sampled)`. Separate from evidence. Labels never alter `audit_turns`.

`record_turn` upserts evidence and recomputes `missing_evidence`, but never changes `status`, `reason` or `created` of an existing row. Status moves only through `set_status`.

## IDs

- `turn_key = {session}:t{seq:06}` (`turn_key()`), seq is a per session counter owned by the brain. Same id for the user turn and its reply.
- `utterance_id = {session}:u{seq:06}`. A turn lists every utterance merged into it (`pending_asr` merges slow transcripts), so partial and final ASR link to one turn.
- `session` is `Brain.session`, also used by `turns`. `turns.id` of the saved user/ai rows can go in `state_snapshot.turn_ids` for cross reference.

## Event flow (what feeds the audit today)

| Field | Source today | Status |
| --- | --- | --- |
| source, raw_input | `typed_text` / `final_text` events, `Input` in `Brain::speak` | available |
| trusted | owner mic and `/say` true; viewer chat, gifts false | decided by the ingest point, not carried yet |
| utterance_ids | `voice_start`/`partial_text`/`final_text` carry `uid` (`Event::uid`) | available for mic; chat has none |
| audio_ref | `audio.record_session` only records whole sessions | missing evidence for per utterance audio |
| assembled_text | `Brain::turn(parts)` joins parts | available |
| skill_candidates | `Skills::select` returns only chosen skills above the cutoff | missing: needs a variant returning all scores |
| memories | `facts`, `past` hits in `speak` (distance, not similarity) | available |
| state_snapshot | `mood()`, `board()`, `gather_context` | available |
| policy | `ComputerAction` verdicts from the harness | available when actions exist; must record `Some(vec![])` when none |
| draft_script | `call_speaker` result | available |
| validated_script | script after `parse`/`fallback` (same value today) | available |
| played_text | `speech_start`/`speech_end`, `turn_cancel` with spoken prefix | partial: text spoken before interruption only if voice path reports it |
| latency | `publish_reply` timings | available |
| model/config version | `llm` model name; config hash | missing: not exposed yet |
| drops | `voice_discard`, `echo_dropped`, mute, gift duplicates | available as events; record with status `dropped` and a reason |

Anything not filled is listed in `missing_evidence` by the pure `missing_evidence()` function. Gaps are explicit, never guessed.

## Status machine

`draft -> held | dispatched | dropped`; `held -> dispatched | skipped | expired | dropped`; `dispatched -> played | interrupted | dropped`. `played`, `interrupted`, `skipped`, `expired`, `dropped` are terminal. Enforced by `can_transition` in `set_status`.

| Transition | Trigger |
| --- | --- |
| draft to held | `ReviewQueue::push_draft` while the hold flag is on (system) |
| draft to dispatched | brain sends to speech when not holding (system) |
| held to dispatched | operator release, after freshness and policy recheck |
| held to skipped | operator skip |
| held to expired | release attempted after `freshness_ttl_s` (age from `created`); never spoken |
| any non terminal to dropped | brain drops it (mute, offline, duplicate, barge in before dispatch) |
| dispatched to played | brain confirms `speech_end` |
| dispatched to interrupted | operator interrupt or barge in (`cancel_active_turn`) |

Hold pauses outbound speech only. Mic mute and interrupt are separate controls. Nothing times out into a send.

## HTTP routes (JSON, to be added in `ui.rs`)

All POST: header `x-vtuber: 1` (same guard as `/mute`), bind 127.0.0.1 only, else 403. Errors: `{"error": "..."}` with 400/404/409.

- `GET /audit/turns?status=&source=&limit=50` returns `{"turns": [TurnRecord]}`, newest first.
- `GET /audit/turns/{key}` returns `{"turn": TurnRecord, "labels": [OperatorLabel], "log": [{"kind", "payload"}]}`; 404 if unknown.
- `GET /audit/queue` returns `{"backlog", "oldest_wait_s", "holding", "items": [{"turn_key","source","risk","age_s","text"}]}` ordered by risk then age.
- `POST /audit/hold` body `{"on": true}` returns `{"holding": true}`.
- `POST /audit/release/{key}` body `{"action": "approve_once"}` or `{"action": {"edit": "text"}}` returns `{"outcome": "released|skipped|expired|not_releasable", "reason"?, "script"?, "blocked_actions"?}`. Policy rechecked; blocked actions are reported, never executed.
- `POST /audit/skip/{key}` returns `{"outcome": "skipped"}` (409 if not held).
- `POST /audit/label/{key}` body is an `OperatorLabel` without id, plus `retain_days` (sets `expires`) returns `{"id": n}`.
- `POST /interrupt` empty body returns `{"interrupted": bool}`; calls `Brain::cancel_active_turn("operator")`. Does not touch mute or hold.

## Integration points for the next step

- `lib.rs`: add `pub mod audit;`.
- `brain.rs`: `Brain::new`/`with_*` gain `Option<Arc<ReviewQueue>>`; `turn()` assigns `turn_key` and collects utterance ids; `speak()` records candidates (needs `Skills::select` variant with scores, in `persona.rs`), memories, snapshot; after `call_speaker` and in `speak_voiced`, call `push_draft` and if `Held` stop (do not call `publish_reply` or `voice.say`); a release task consumes `ReleaseOutcome::Released` and speaks it; `publish_reply` marks `dispatched`; `speak_with_voice`/`speech_end` marks `played`; `cancel_active_turn` marks `interrupted`; the drop paths in `run` (`ECHO_DROPPED`, mute, discard) record `dropped`.
- `ui.rs`: new handlers above next to `set_mute`/`say`; reuse the `x-vtuber` check; `AppState` gains the queue and a brain handle.
- `memory.rs`: no change required. Use `AuditStore::open` on `memory.db` path or a separate `audit.db`; a periodic `prune_expired_labels(now)` call belongs in `main`.

## Privacy and retention

- Labels carry `expires`; `prune_expired_labels` deletes only labels. Evidence rows persist until an explicit export or delete tool (later).
- Corrections live in `operator_labels` and `validated_script`; `raw_input` and `draft_script` are never overwritten.
- Store no API keys, tokens, headers or private dashboard data. The audit routes are not mounted on any stream output path (capture the avatar only).
- Similarities are scores, not probabilities; do not show them as percentages. No hidden model reasoning is stored (`thought` events are excluded).
- Labels never feed training or live memory automatically.

## Replay

`replay_compare(cases, old, new, route)` is pure. It reports per class precision and recall, confusion matrix, false triggers, missed turns, interruption rate, mean human rating, and `all` / `flagged` / `sampled` groups. Trust `sampled` for unbiased rates; `flagged` is biased by design. `default_seed_cases()` covers work vs game boss, sarcasm, duplicate gifts, viewer injection, muted, offline, stale and interrupted cases. The caller supplies the router (the real `Skills::select` later).

## Out of scope

HTTP handler code, the dashboard UI, per utterance audio capture, a latency metric in replay (cases carry no timings yet), exporting labels to files, automatic calibration of the cutoff (vt-9ah.4), the prototype risk weights being tuned on real streams.
