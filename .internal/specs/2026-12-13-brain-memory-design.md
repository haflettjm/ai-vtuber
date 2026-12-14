# Brain, Memory, Skills, Personality, Mood — Design

Date: 2026-12-13 · Status: approved in chat (Turso instead of SQLite) · Parent: `2026-12-13-conversation-layer-design.md`

## Goal

When the user finishes a turn, the AI replies in character with an emotion-tagged performance
script, using automatically retrieved memories, relevant skills, its personality file and its
current mood. Every turn is stored; lasting facts are extracted in the background.

## Flow

```
final_text / typed text ─► Turn assembler (waits turn_gap_ms; merges pieces if you keep talking)
   ─► embed turn (local bge-small, CPU)
   ─► Context: persona/actor.md · mood · top-k facts · top-k past turns · matching skills · recent turns
   ─► Reply pass (LLM): what to say
   ─► Actor pass (LLM, persona + mood as system prompt): JSON script + mood change
   ─► Validate script ─► REPLY event (window) ─► save both turns
   ─► background: embed AI turn, extract facts (merge near-duplicates), save mood
```

## Decisions

| Area | Choice |
|---|---|
| LLM | OpenAI-compatible chat API; default xAI Grok (`https://api.x.ai/v1`). Model name in config; startup checks `/v1/models` and warns if missing. Key from env var named in config (`XAI_API_KEY`). |
| Store | Turso (embedded, `turso` crate), one file `data/memory.db`. Vectors via `vector32()` and `vector_distance_cos()` (exact search; fine at personal scale). |
| Embeddings | bge-small-en-v1.5 ONNX (384-dim) via `ort` + `tokenizers`, CLS pooling, normalized. |
| Skills | `skills/*.md` with front matter `name`, `description`, `always`. Description embedded at load; per turn, top `max_skills` above `min_similarity`, plus all `always` skills. Instructions only (no tools). |
| Personality | `persona/actor.md`, re-read each turn so edits apply immediately. |
| Mood | valence −1..1, energy 0..1, label, reason. Actor pass returns deltas (clamped ±0.3); mood decays toward baseline with `half_life_s`. Persisted in `self_state`. |
| Typed input | Window text box → same path as speech (handy for testing without talking). |
| Safety | Keys only from env. Window POST endpoints require `x-vtuber` header (blocks cross-site). Memory DB git-ignored. Public-stream output filter still required before streaming. |

## Events

`user_turn {text, parts}` · `reply {lines, mood, memories, skills, timings}` · `memory_saved {facts}` · `llm_error`.

## Performance numbers logged per turn

embed_ms, retrieve_ms, reply_pass_s (+tokens), actor_pass_s (+tokens), total_s from turn end to script.

## Out of scope

TTS (phase 4), Jev turn-taking/interruptions (phase 2), tool-running skills, stream chat.
