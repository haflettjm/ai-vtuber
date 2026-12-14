# Conversation Layer — Design

Date: 2026-12-13
Status: Approved in brainstorming, pending spec review
Parent design: `2026-12-12-ai-vtuber-design.md` (this is build step 1, revised)
Session bead: vt-9jk

## Goal

Talk to the AI by voice and hear it answer in a natural, emotive voice. Every exchange is
transcribed and stored as long-term memory. Replies are produced as a **performance script**
with emotive tags, written in character by an actor persona, and performed by a local TTS model.
A **Jev operator** makes the fast judgment calls (interruptions, end of turn, whether to respond)
and code acts on them.

## Out of scope for this step

Avatar page, dancing (filed as vt-l8c), Twitch/YouTube/TikTok input, vision, tools, games.
The public-stream output safety filter is also out of scope **because nothing is public yet**;
it is a required gate before any streaming step (parent design, Safety in/out).

## Decisions made

| Decision | Choice | Why |
|---|---|---|
| Text generation | Grok via xAI API (OpenAI-compatible) | User choice; keeps the 16 GB GPU free for TTS |
| TTS | Orpheus 3B (Apache 2.0), GGUF on llama.cpp (Vulkan) + SNAC decoder | Closest open model to ElevenLabs v3 expressiveness; runs on the RX 9070 XT |
| Speech-to-text | faster-whisper on CPU | Keeps VRAM for Orpheus |
| Memory store | SQLite + sqlite-vec, one file | Transcript and vectors together, nothing to run |
| Embeddings | Small local embedding model on CPU | No per-message API cost, works offline |
| Operator | TypeSafe Jev (typed decisions) | User choice; same role as the Factory "Jev Decision Layer" |
| Input | Push-to-talk mic; typed input as fallback | Push-to-talk stops it hearing its own voice; typing for debugging |

## Flow

```
1. User speaks (push-to-talk) ──► faster-whisper ──► user transcript text
2. Retrieve: recent turns + top-k memories from vector DB
3. Reply pass (Grok): transcript + memories ──► reply content (WHAT to say)
4. Actor pass (Grok, system prompt = actor.md) ──► performance script (HOW to say it)
5. Script validator ──► Orpheus streams audio line by line ──► speakers
6. Transcript + script saved to SQLite immediately (episodic log)

Background memory process (never blocks a reply):
   new rows ──► embed ──► sqlite-vec index
   after each session: Grok extracts durable facts ──► facts table (also embedded)

Jev operator (runs alongside 1–5): see "Jev operator"
```

## Performance script format

The actor pass returns JSON, one entry per spoken line:

```json
{"lines": [
  {"emotion": "excited", "text": "No way, you actually did it? <laugh> Okay, tell me everything."},
  {"emotion": "teasing", "text": "...but I bet it took you three tries. <chuckle>"}
]}
```

- `text` may contain only Orpheus's supported tags: `<laugh> <chuckle> <sigh> <cough>
  <sniffle> <groan> <yawn> <gasp>`. The validator removes any other `<...>` tag and logs it.
- `emotion` is a label from a fixed list in config (e.g. neutral, happy, excited, teasing, sad,
  annoyed, surprised, shy). Orpheus has no emotion parameter: emotion is carried by wording,
  punctuation and tags, and the label is stored for the avatar step to drive facial expressions.
- If the JSON is malformed, the validator retries the actor pass once, then falls back to
  speaking the plain reply content with no tags. A reply is never lost.

## Persona

`persona/actor.md` holds the actor's personality, traits, speech style and boundaries. It is the
system prompt of the actor pass. The reply pass gets a short persona summary so content stays in
character. A starter persona ships with the code; the user rewrites it.

## Memory

| Table | Holds |
|---|---|
| `turns` | Every user and AI turn: timestamp, speaker, transcript text, script JSON, session id |
| `facts` | Durable facts extracted after a session ("user's name is…", "hates horror games") with source turn ids |
| `vec_turns`, `vec_facts` | sqlite-vec embeddings for semantic search |
| `self_state` | Mood, running jokes, current goals (JSON, one row) |

Retrieval for each reply: last N turns of the current session + top-k facts and top-k past turns
by vector similarity. Fact extraction merges duplicates rather than appending.

## Jev operator

Jev answers typed questions about the live state; **code decides** using confidence thresholds.

| Question | Jev primitive | Code action |
|---|---|---|
| Is the user interrupting? (user audio while AI is speaking) | Noul | Above threshold: stop audio, drop the rest of the script, mark the turn `interrupted` |
| Has the user finished their turn, or only paused? | Noul | Above threshold: start the reply |
| Respond, stay quiet, or ask a follow-up? | Choice | Route the reply pass mode |

- Thresholds live in config and start conservative.
- **Fallback when Jev is slow (timeout) or unreachable:** barge-in = any voice detected while
  speaking cancels; end of turn = push-to-talk key released; always respond.
- Jev never triggers anything outside this loop.
- The Jev SDK/API surface is confirmed against docs.typesafe.ai in the first plan task.

## Cancellation

One `CancelToken` per AI turn. The operator (or the user's hotkey) cancels it; Grok streaming,
the script queue and Orpheus playback all check it and stop within ~100 ms. Partial turns are
still saved with `interrupted = true` so memory knows what was actually said.

## Components (one module each, separate interfaces)

| Module | Does | Depends on |
|---|---|---|
| `ears` | Push-to-talk capture, VAD, Whisper transcription | mic, faster-whisper |
| `brain` | Reply pass + actor pass against an OpenAI-compatible endpoint | xAI API |
| `script` | Parse + validate performance scripts | — |
| `voice` | Orpheus via llama.cpp server + SNAC decode + streamed playback | llama.cpp server |
| `memory` | Store turns, retrieval, background embed/extract worker | SQLite, sqlite-vec, embedder |
| `operator` | Jev questions + threshold policy + rule fallbacks | TypeSafe API |
| `loop` | Wires the turn together, owns the CancelToken | all of the above |

Models are slots: the LLM endpoint, TTS server and embedder are config values.

## Security

- `XAI_API_KEY` and the TypeSafe key come from environment variables only; never in code,
  config files committed to git, logs, or the database.
- The memory database stays local and is git-ignored.
- No tool calling or computer control exists in this step.

## Testing

- Unit: script validator (good JSON, unknown tags, malformed JSON → retry → fallback),
  memory store/retrieval, operator threshold policy and fallbacks, cancellation.
- Grok and Jev are faked in unit tests.
- Integration: one real turn end to end (typed input → Grok → Orpheus audio file) as a smoke test.
- Acceptance: the user holds the key, talks, hears an emotive in-character reply, interrupts it
  mid-sentence and it stops, and after a restart it remembers a fact from the earlier session.
