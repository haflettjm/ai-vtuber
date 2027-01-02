# Pages and routes

Nova serves her pages and controls with `axum`, from `src/ui.rs` and `src/ui/`. The address is `http://127.0.0.1:8765/`. The port is `[ui] port` in `config.toml`.

## Rules

- **This computer only.** The server listens on `127.0.0.1` and nowhere else. There is no login, so do not forward the port.
- **Every `POST` needs the header `x-vtuber: 1`.** Without it the answer is 403. A page from another site cannot send this header, so it cannot press Nova's buttons.
- **Every route checks the address.** The answer is 403 unless the `Host` is `127.0.0.1`, `localhost` or `[::1]`. A website that points its own name at this computer can therefore neither read nor send anything.
- Bodies are JSON unless the table says otherwise. A refused request usually answers `{"error": "..."}`.
- 503 means that the part is off, for example the brain or the review queue.

```sh
curl -H 'x-vtuber: 1' -H 'content-type: application/json' \
  -d '{"text": "hi"}' http://127.0.0.1:8765/say
```

## Pages

| Method | Route | What it is |
|---|---|---|
| GET | `/` | The console |
| GET | `/console` | The same console |
| GET | `/studio` | Sends you to `/studio/` |
| GET | `/studio/` | Nova Studio, built from `studio/` |
| GET | `/avatar` | The plain avatar page. Options in the address: `transparent=1`, `cam=bust`, `half` or `full`, `hud=0` |
| GET | `/memory` | What she remembers |
| GET | `/learning` | What she would like to change about herself |
| GET | `/stage` | Sends you to the 3D stage, or to `/avatar` when the stage is not built |

Any other `GET` address is looked up in the folder of the built stage. That is where `/theater/` and `/embed/` come from. Without a stage they answer 404.

Files for these pages:

| Method | Route | For |
|---|---|---|
| GET | `/favicon.png`, `/favicon.ico` | Nova browser icons |
| GET | `/studio/studio.js` | Studio |
| GET | `/studio/studio.css` | Studio |
| GET | `/avatar.js` | Avatar page |
| GET | `/avatar/vendor.js` | Avatar page: three.js and the VRM loader |
| GET | `/avatar/motion` | Recorded body motion, as bytes |
| GET | `/memory.js` | Memory page |
| GET | `/learning.js` | Learning page |
| GET | `/history.js` | Saved messages, for the console and Studio |
| GET | `/feed.js` | One live connection shared by all tabs |
| GET | `/perf.js` | Performance view |
| GET | `/thoughts.js` | Thoughts view of the console |
| GET | `/bones.js` | Movement preview |
| GET | `/nav.js` | Links between the pages |
| GET | `/nova.css` | Look of the memory and learning pages |

## Talk

| Method | Route | Purpose and input |
|---|---|---|
| POST | `/say` | Type to her as the owner. `text`, cut at 2000 characters |
| POST | `/chat` | A message from live chat, as a stranger. `text` (500), `author` (64), `platform` (32) |
| POST | `/stream/event` | Normalized TikTok LIVE / Twitch event (`chat`, `gift`, `raid`, `sub`, `follow`, `likes`, `battle_start`, `battle_score`, `battle_powerup`, `battle_challenge`, `battle_end`) |
| GET | `/stream/battle` | Live TikTok PK battle state, clock, scores, powerups and Top 3 MVPs |
| GET | `/pi/status` | Embedded retooled Pi harness status, entry path, Node binary and web search availability |
| POST | `/pi/task` | Run a trusted owner task via the embedded Pi RPC harness (`prompt`, optional `label` and `model`) |
| POST | `/interrupt` | Stop the reply she is giving |
| GET | `/conversation` | Saved turns of all sessions. `before` (an id) and `limit` (50, at most 200) |
| GET | `/situation` | The kind of talk, chosen and worked out |
| POST | `/situation` | Choose it. `mode`: `auto`, `direct`, `voice_call`, `video_call`, `livestream` |
| GET | `/flirtiness` | Saved operator setting for Nova's speaking style. `level` defaults to 50. |
| POST | `/flirtiness` | Save an integer `level` from 0 to 100 for the next reply. Level 0 is friendly, and 50 uses her usual style. |
| GET | `/speakers` | Voices she knows |
| POST | `/speakers/enroll` | Save the voice she just heard. `name`, `role` (`Host` and `owner` when left out) |

## State

| Method | Route | Purpose and input |
|---|---|---|
| GET | `/events` | Live stream (SSE) of every event, plus a `meter` event ten times a second |
| GET | `/status` | Whether brain and voice are ready |
| GET | `/perf` | Load of processor, memory and graphics card |
| GET | `/telemetry` | Rolling 5m and session p50/p95/p99 histograms, bus counters, gauges, machine stats and recent traces |
| GET | `/telemetry/traces/{trace_id}` | Full span list for one turn or Pi harness trace |
| GET | `/thoughts?after=ID` | Her steps and model calls newer than `after`, oldest first. Model calls come without their long texts |
| GET | `/thoughts/{id}` | One of them in full: what was sent to the model, its reasoning and its answer |
| GET | `/usage` | Tokens, sound and cost per model. `day_start`: the reader's midnight, in Unix seconds |

## Mutes, voice and model

| Method | Route | Purpose and input |
|---|---|---|
| POST | `/mute` | The local microphone. `muted` |
| GET | `/mutes` | All saved mutes |
| POST | `/mutes` | Set one. `route`: `local_input`, `local_output`, `mumble_input`, `mumble_output`, `discord_input`, `discord_output` or `deafened`; and `muted` |
| GET | `/voices` | The voices and the one in use |
| POST | `/voice` | Change it. `voice`: a name from the list or a voice id. This writes `config.toml` |
| POST | `/voice/sample` | Hear a voice from the list. `voice`. Answers with sound and never plays in a call |
| GET | `/brains` | The language models to choose from, active `speaker`/`thinker`/`vision` keys, active efforts, and per-model `efforts` |
| POST | `/brain` | Switch model and/or thinking effort. `brain`: a key from the list; optional `role` (`speaker`, `thinker`, `vision`) and `effort` (`off`, `low`, `medium`, `high`). 502 when a newly selected server does not answer or lacks the model; 400 on invalid effort |

## Calls

| Method | Route | Purpose and input |
|---|---|---|
| GET | `/integrations/mumble` | State of the call, people and camera |
| POST | `/integrations/mumble` | Join. `settings` (`host`, `port`, `username`, `channel`, `ca_file`, `insecure`) and `password`, which is never saved |
| POST | `/integrations/mumble/disconnect` | Leave |
| POST | `/integrations/mumble/video` | Her camera. `on`. 409 outside a call |
| POST | `/avatar/picture` | Used by the browser that draws her camera: one video frame as bytes |
| GET | `/integrations/discord` | State of the call |
| POST | `/integrations/discord` | Join. `settings` (`guild_id`, `channel_id`) and `token`, which is never saved |
| POST | `/integrations/discord/disconnect` | Leave |

## Eyes, ears and turns at sound

The stage page uses these.

| Method | Route | Purpose and input |
|---|---|---|
| GET | `/senses` | What she can do now, and `why_blind` when she cannot see pictures |
| POST | `/look` | Show her 1 to 4 pictures. `pictures` (JPEG, PNG or WebP as data URLs, 4 MB each) and `text` |
| POST | `/hear` | Write down a recording: 16 kHz mono 16-bit samples as bytes. 409 while her own microphone is live |
| POST | `/read-out` | Her voice reads a line that is not hers. `text` (600). 409 in a call |
| POST | `/floor` | A page asks to make sound. `page` (a name) and `hold`. It lasts 20 seconds unless it asks again. 409 while she speaks |

## Avatar and stage

| Method | Route | Purpose and input |
|---|---|---|
| GET | `/avatar/model.vrm` | The avatar in use, or the catalog model selected by the optional `id` query |
| GET | `/avatar/catalog` | All avatars and their outfits |
| POST | `/avatar/select` | Change avatar. `id` |
| POST | `/avatar/options` | Change the outfit. `values`, `osc` and `expected_active_id`. 409 when the avatar changed meanwhile |
| GET | `/avatar/assets/{avatar_id}/textures/{file}` | An outfit texture |
| GET | `/avatar/tuning` | Strength of her motion |
| POST | `/avatar/tuning` | Set it until the next restart. `spring_stiffness`, `talk_amplitude`, `gesture_amplitude`, `idle_sway` |
| GET | `/avatar/telemetry` | The last 180 frame timings |
| POST | `/avatar/telemetry` | An open avatar page reports its timings |
| GET | `/avatar/stage` | The look of the stage |
| POST | `/avatar/stage` | `set` changes the look (`scene`, `time`, `shot`, `light`, `wind`, `gaze`, `turn`) and is saved. `do` plays something once (`gesture`, `expression`, `clip`, `move`) |
| GET | `/avatar/voice` | SSE feed for sound, moves and stage settings. Each connection starts with the saved stage settings (`t: "stage"`, `snapshot: true`) |
| GET | `/avatar/animations` | The clips |
| GET | `/avatar/animations/{name}` | One clip |
| GET | `/avatar/desktop` | Desktop companion status (`running`, `mode`, `pid`, `binary_ready`, `display`) |
| POST | `/avatar/desktop` | Spawn or close the desktop companion window (`on`: optional bool, defaults to toggle) |

For Bow Room, `set` also accepts `bow_night` from `0` (day) to `1` (night). The `bow_key`, `bow_fill`, and `bow_practical` light levels range from `0` (off) to `2` (double), with a default of `1`.

Moves made from a description. A stage page has to be open to finish one.

| Method | Route | Purpose and input |
|---|---|---|
| GET | `/avatar/moves` | Her own moves and the one being made |
| POST | `/avatar/moves` | Make one. `about`, `seconds` (may be left out), `loop`. Answers 202 |
| POST | `/avatar/moves/cancel` | Stop making it |
| POST | `/avatar/moves/{name}/rename` | `name` |
| POST | `/avatar/moves/{name}/delete` | Delete it |
| POST | `/avatar/moves/{name}/thumb` | `good`: true, false, or null to take it back; `reason` may be left out |
| POST | `/avatar/moves/{name}/played` | A stage reports that it was shown. `finished` |
| POST | `/avatar/move-file/{id}` | A stage sends the finished file, up to 4 MB |
| POST | `/avatar/trial/{id}` | The same for a file that is only measured |

## Memory

| Method | Route | Purpose and input |
|---|---|---|
| GET | `/memory/data` | Everything the page shows |
| GET | `/memory/export` | Facts, diary, lorebook and people as a file |
| POST | `/memory/import` | Bring in such a file, a SillyTavern world or a list. Up to 5 MB |
| POST | `/memory/fact` | Add or change a fact. `id` (left out for a new one), `text`, `importance`, `pinned`, `kind`, `about`, `new_name`, `new_kind` |
| POST | `/memory/facts` | Change several. `ids`, `do` (`forget`, `wrong`, `pin`, `unpin`, `importance`, `kind`, `about`) and `value` |
| POST | `/memory/again` | Allow a fact again that was marked as wrong. `id` |
| POST | `/memory/try` | See what would come to mind. `text`, `who` |
| POST | `/memory/who` | Add or change a person or thing. `id`, `name`, `kind`, `names` |
| POST | `/memory/who/merge` | Two entries are the same. `into`, `from` |
| POST | `/memory/who/split` | One entry is two. `id`, `name`, `names`, `accounts`, `facts` |
| POST | `/memory/who/forget` | Forget someone. `id`, and `sure`: `"forget"` |
| POST | `/memory/who/thread` | Drop something she meant to ask about. `who`, `id` |
| POST | `/memory/diary` | Edit a diary entry. `id`, `summary` |
| POST | `/memory/lore` | Add or change a lorebook entry. `id`, `title`, `content`, `keys`, `secondary`, `always`, `rank`, `enabled` |
| POST | `/memory/forget` | Forget one thing. `shelf` and `id` or `key` |
| POST | `/memory/reset` | Empty a shelf. `shelf` (`facts`, `diary`, `lore`, `talks`, `opinions`) and `sure`: `"forget"` |
| POST | `/memory/undo` | Take back the last change |
| GET | `/memory/tidy` | Suggestions for cleaning up |
| POST | `/memory/tidy` | Look for them |
| POST | `/memory/tidy/accept` | `ids` |
| POST | `/memory/tidy/skip` | `ids` |

## Learning

| Method | Route | Purpose and input |
|---|---|---|
| GET | `/learning/data` | Suggestions, lessons, emotes and settings |
| GET | `/learning/status` | What a run is doing |
| POST | `/learning/run` | Learn now |
| POST | `/learning/stop` | Stop |
| POST | `/learning/settings` | `reviewer` (`off`, `service`, `local`), `address`, `model`, `idle` |
| POST | `/learning/approve` | `id` of a suggestion |
| POST | `/learning/reject` | `id` |
| POST | `/learning/undo` | `id` |
| POST | `/learning/watched` | Which clip of a pair is better. `id`, `pair`, `verdict` (`better`, `worse`, `same`) |
| POST | `/learning/forget` | `id` of a lesson |
| POST | `/learning/emotes/reset` | Forget how people took her emotes |

## Review queue

For looking at replies before they are said. All of it answers 503 while `[audit] enabled` is off.

| Method | Route | Purpose and input |
|---|---|---|
| GET | `/audit/turns` | Recorded turns. `status`, `source`, `limit` (50, at most 500) |
| GET | `/audit/turns/{key}` | One turn |
| GET | `/audit/queue` | Replies that wait |
| POST | `/audit/hold` | Hold all replies, or stop doing so. `hold` |
| POST | `/audit/release/{key}` | `action`: `approve_once`, `skip` or `edit`, with `edited_text` |
| POST | `/audit/skip/{key}` | Do not say it |
| POST | `/audit/label/{key}` | Notes on a turn: `transcription`, `intent`, `routing`, `policy`, `response_quality`, `expected_skill`, `expected_output`, `notes`, `sampled`, `retain_days` |
