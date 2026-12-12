# AI VTuber / Idol — Architecture Design

Date: 2026-12-12
Status: Draft for review

## Goal

A fully AI-driven creator: a persona with a voice and an avatar who streams live on Twitch,
posts short clips to TikTok, remembers past streams and viewers, sees the screen, and can
operate apps and games. Runs on one Linux machine (Nobara, AMD RX 9070 XT 16 GB, 62 GB RAM).

## Principles

1. **Every model is a swappable slot** behind a small interface: LLM, TTS, STT, VLM. No
   component depends on a specific model or vendor. Local vs cloud is a config choice made
   per build step.
2. **Modules are separate processes** talking over local HTTP/WebSocket, so one can crash or
   be replaced without taking down the stream.
3. **Safety sits between every input and every output.** Nothing reaches TTS or a tool
   without passing policy.
4. **Chat is untrusted input.** It can influence what she says. It can never call a tool.
5. **Disclosure from day one:** AI labels on TikTok and Twitch.

## System overview

```
Twitch chat ─┐                                      ┌─► OBS (browser source) ─► Twitch
Mic (STT) ───┤                                      │        ▲
Screen ──────┼─► [Ingest] ─► [Safety in] ─►         │        │ WebSocket: audio + visemes + emotion
Schedule ────┘   (+Vision)                          │        │
                               [Director] ─► [Brain] ─► [Safety out] ─► [TTS] ─► [Avatar page]
                                   │  ▲          │                                  │
                                   │  └─ [Memory] ┘                                  └─► [Clip recorder]
                                   ▼                                                       │
                              [Policy] ─► [Tools] ─► OBS control / sandboxed apps+games     ▼
                                                                          [Review queue] ─► TikTok
```

## Components

| Module | Responsibility | Initial choice (swappable) |
|---|---|---|
| Ingest | Normalize chat, mic, follows/subs, timers, vision events into one event stream | Twitch EventSub/IRC; STT slot |
| Vision | Screen/game capture; cheap change-detection + periodic captioning; on-demand `look()` | obs-websocket screenshot or PipeWire; VLM slot |
| Director | Chooses next action (reply, react, idle monologue, tool use); priority, cooldowns, rate limits | Python asyncio priority queue |
| Brain | Persona + working context + retrieved memory → reply, emotion tag, optional tool calls | LLM slot (OpenAI-compatible interface) |
| Memory | See Memory section | SQLite + vector index |
| Safety in/out | Input filter, output moderation, banned topics, per-user limits, **kill switch** | Rules + classifier/LLM check |
| Policy | Decides whether a requested tool call is allowed at its tier | Deterministic code, not the LLM |
| Tools | Function-calling surface, permission-tiered | See Tiers |
| TTS | Consistent voice | TTS slot |
| Avatar | Browser page rendering VRM or Live2D; lip-sync from audio, expression from emotion tag | three-vrm page captured by OBS |
| Clip engine | Topic → script → TTS → avatar recording → captions | Headless browser + ffmpeg + STT for captions |
| Review queue | Human approves clips before posting | Folder + small web UI; auto-post off by default |

## Memory (stateful)

| Layer | Holds | Store |
|---|---|---|
| Working | Current conversation and scene | In context |
| Episodic | Timestamped log of chats, streams, games, decisions, tool actions | SQLite |
| Semantic | Distilled facts: about her, viewers, running jokes, games | SQLite + vector index |
| Self-state | Mood, goals, relationships, current storyline | SQLite/JSON, persisted |

A **consolidation job** runs after each stream: summarize episodes, extract facts, merge
duplicates, decay stale items. Every tool action is logged to episodic memory so she can
report what she did and the owner can audit it.

## Vision

Two tiers to keep cost bounded: (1) change-detection plus a captioner every few seconds that
emits "what's happening" events to the Director; (2) an on-demand `look()` tool for a detailed
read. VLM slot may be local or cloud.

## Tool permission tiers

| Tier | Capability | Approval |
|---|---|---|
| 0 | Speak, emote | Automatic |
| 1 | Read-only: look at screen, web search, read memory | Automatic |
| 2 | OBS control: scenes, overlays, alerts | Automatic |
| 3 | App/game control via virtual input | Automatic, **sandbox only** |
| 4 | Real accounts, purchases, posting, anything touching owner files | **Human approval, always** |

## Game and app control

- **Per-game adapters** (game API or mod, e.g. mineflayer for Minecraft): fast and reliable,
  one adapter per game. Use for real-time games.
- **Generic vision-to-input agent** (screenshot → decide → virtual keyboard/mouse): works on
  anything, ~1 s+ latency. Use for turn-based/slow games and general apps.
- Tier 3 runs in a **separate session, container or VM** with its own scoped credentials, so
  it cannot reach the owner's files, logged-in accounts or keys.

## Resource constraint

The game, LLM, VLM, TTS and OBS encode share 16 GB VRAM and will not all fit locally at
useful quality. Because every model is a slot, the placement (cloud, second machine, or small
local models) is decided per step and can change without redesign.

## Security and abuse notes

- Prompt-injection from chat or from on-screen content (vision) is expected; tool calls pass
  Policy, which does not trust model output alone.
- Secrets for the sandbox are scoped and separate from the owner's.
- Kill switch stops speech, tools and streaming output immediately.
- TikTok official posting API requires an app audit before public posts; until then,
  unaudited apps can only create private drafts, so v1 posting is manual from the review queue.

## Build order (each step gets its own plan)

1. Brain, stateful memory, voice — tested in a terminal.
2. Avatar and lip-sync in OBS.
3. Live Twitch loop with safety, kill switch, Policy.
4. Vision.
5. Tools, then one game adapter in the sandbox.
6. Clip engine and review queue.
7. Optional automation (scheduled topics, auto-post).

## Open decisions (deferred to the step that needs them)

- Persona: name, personality, voice style (step 1).
- Avatar format and model source: VRM vs Live2D (step 2).
- Model placement for LLM/VLM/TTS/STT: cloud vs local vs second machine (per step).
- First game to build an adapter for (step 5).
