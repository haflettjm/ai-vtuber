# Thinker + Speaker: Design

Date: 2026-12-14 (updated for `vt-9ah.6`, `vt-9ah.10`, and `InterjectAndResume`)

## Shape

Two agents, one shared brain:

- **Shared brain:** Long-term memory (Turso turns with `interrupted` flag + facts + episodes + opinions + goals), mood, persona, and a **board** (`self_state.board`: `goal`, `why`, `plan[]`, `notes[]`, `bring_up[]`, and ordered `queue[]` of `Intention { what, urgency }`).
- **Speaker** (fast; `[llm] reasoning_effort = "low"` without GBNF `json_object` on local Qwen4): One LLM call per turn with brief internal `<think>` (<20 words) returning the compact 2-line `MOOD:` wire format (or JSON for API/mock backends). It reacts immediately with proportional mood deltas (`0.0` on normal chat, negative on roasts/complaints, positive on hype) and resumes `InterjectAndResume` cut-off tails when the co-host interjects on the same topic.
- **Thinker** (background; `[brain] thinker_effort`): Runs only `AfterExchange` (never periodically during silence). Updates the board, maintains the ordered `queue[]` (`soon`, `lull`, `weave`), saves non-STT-garbled facts, opinions, and mood.
- **Decider (`pop_due_initiative`):** External to the Thinker. Pops cut-off continuations first, or pops `queue[]` items using a context-adaptive wait (faster during `soon` / high-energy fast banter, slower on terse 1-2 word replies or low energy).
