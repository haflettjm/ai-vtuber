# Voice and conversation proposal, 2026-12-14

Status: proposal, nothing built. Supersedes the voice choices in `implementation_plan.md` v1.
Related: `.internal/reviews/2026-12-14-antigravity-review.md`, beads epic `vt-lv0`.

## 1. Context and goals

Nova today: Rust app with PipeWire capture, Silero VAD, Whisper `large-v3-turbo-q5_0` on Vulkan, a Speaker and Thinker brain, Turso vector memory. 40 tests pass (35 unit, 1 embedding, 4 real-audio).

Latency targets agreed with the owner:
- About 2.0 s from end of user speech to first audible reply.
- 5 to 10 s is the worst acceptable case.
- If a reply will take longer than about 1.8 s, Nova says a short "let me think about that" line first, so slow turns (including `codex-cli` at about 4 s) never feel like dead air.

Today a turn takes about 5.5 to 6 s: 700 ms VAD silence, 600 ms turn gap, then about 4 s in the `codex-cli` call.

## 2. Research findings (December 2026 report) and hardware fit

Hardware: RX 9070 XT (16 GB, Vulkan and ROCm), Linux, 62 GB RAM. Games and OBS share the GPU.

### Keep a cascade, skip native speech-to-speech
Open duplex models (Moshi, PersonaPlex, MiniCPM-o 4.5, Sophon-Realtime, NemotronLabs VoiceChat) do not fit Nova:
- Little or no emotion control. Steering Moshi only works reliably for "sad".
- Weak reasoning: the best open duplex model scores 29% on speech reasoning, frontier models 87 to 96%.
- Sophon Live paraphrases an external LLM instead of speaking its words.
- Nothing lets us check text before it airs, which streaming needs.
- Sophon 4B needs about 21 GB, more than this card has.

### Stay in Rust, do not move to Python Pipecat
- Smart Turn v3.2 is a small int8 ONNX model (BSD-2, about 13 ms on CPU, 92.6% accuracy on its own test set). It loads with `ort`, which the project already uses.
- Spoken-word truncation on interruption fits in our own voice and brain code.
- Pipecat has an open bug (#6819) where tag rewriting drops already-spoken words from context.

### TTS options
| Model | Fit | Notes |
|---|---|---|
| Qwen3-TTS 0.6B or 1.7B (Apache-2.0) | Proposed local primary | About 97 to 101 ms first packet (vendor report, CUDA). Emotion via a per-sentence natural-language `instruct`, not inline tags. GGUF and Vulkan ports exist, ROCm supported in vLLM. About 2 to 8 GB. |
| Higgs TTS 3 (4.65B) | Cloud fallback | 21 emotion tokens plus laughter and whisper. Research licence with a Creator Use Grant: free monetized content with credit to Boson AI. Not for embedding in a product or API. Hosted API about $14 to 15 per 1M characters. |
| Fish Audio Drama 3 (35B MoE) | Cloud only | Community licence, commercial use under $500k revenue. Too big for 16 GB. |
| Ming-3.0-tts 0.5B (MIT) | Secondary | 14 inline tags, but pins CUDA wheels and its hard-emotion accuracy is 31 to 37% (vendor). |
| Orpheus 3B (Apache-2.0) | Fallback | Only 8 sound tags, no emotion states, known streaming frame skips. |
| Chatterbox Turbo | Skip | Retired August 2026. |

All latency numbers above are vendor numbers. Run a spike on this card before committing (section 6).

Licence note: the Higgs and Fish terms were read from secondary summaries. Read the licence text before shipping anything.

## 3. Latency budget and the thinking-filler design

Proposed fast path (end of speech to first audio):

| Step | Time |
|---|---|
| Silero VAD pause (250 ms) plus Smart Turn v3.2 | about 260 ms |
| Whisper `large-v3-turbo-q5_0` on Vulkan | about 180 ms (measured) |
| Memory search plus embedding | about 6 ms (measured) |
| Speaker LLM, first full sentence | 400 to 650 ms (direct streaming API, estimate) |
| TTS, first sentence to first audio | 200 to 350 ms (estimate) |
| Total | about 1.05 to 1.45 s |

Whole sentences go to TTS, not fragments, so prosody stays natural.

Thinking-filler rules:
1. Speaker answers within 1.8 s: speak it, no filler.
2. Still running at 1.8 s: play one pre-rendered filler clip, then the real reply right behind it.
3. Fillers: 6 to 8 varied lines rendered in Nova's TTS voice at startup, rotated, with a cooldown so slow turns in a row do not repeat them.
4. No filler for 1 to 2 word inputs ("hey", "yeah", "okay").
5. If the user speaks during the filler or the reply, a cancel token stops audio (target under 50 ms) and aborts the Speaker call. Only the words actually spoken are saved to memory, with `interrupted = 1`.
6. Hard cap of 8 to 10 s on the Speaker call. On timeout she says a short recovery line instead of hanging (today a failed call can block 60 s).

## 4. Hosting options (all are config choices)

| Option | Local VRAM | Reply time | Cost |
|---|---|---|---|
| A (everyday): local ears and local Qwen3-TTS, cloud streaming Speaker API | about 5 GB, 11 GB free for games, OBS, avatar | about 1.2 s | pennies per hour |
| B (no API cost): local 8B to 14B Speaker in ROCm `llama-server`, or `codex-cli` plus filler | 11 to 13 GB local model, or about 5 GB with `codex-cli` | about 1.4 s local model, about 4 s with `codex-cli` bridged by the filler | none |
| C (heavy gaming): local VAD, Smart Turn, Whisper only, cloud LLM and cloud TTS | under 1 GB | about 1.2 s | highest per hour |

Background Thinker can stay on `codex-cli` in all options.

## 5. Full-duplex plumbing

- Endpointing, two tiers:
  - Tier 1: Silero VAD at 250 ms plus Smart Turn v3.2 on CPU.
  - Tier 2: TypeSafe Jev (`POST /v1/systemone`, pinned `jev-1.14.0`, 350 ms deadline, key from env) only for ambiguous pauses and for "backchannel or taking the floor" while Nova speaks (duck, decide, cancel or resume).
  - With no `TYPESAFE_API_KEY`, or on timeout, fall back to Tier 1 plus sustained-speech barge-in.
- Echo cancellation: PipeWire `libpipewire-module-echo-cancel` virtual sink and source via `scripts/setup-aec.sh`, a higher VAD bar while Nova speaks, and a text check that drops heard words that repeat her current line. If PipeWire clock drift causes trouble, try the Rust `aec3` crate with exact playback frames.
- Prerequisites from the review (`vt-lv0.1`): non-blocking `Brain::run`, `SPEECH_START`, `SPEECH_END`, `TURN_CANCEL`, pending-ASR tracking, thinker fixes, `0700` scratch dir for the CLI backend, clean SIGTERM shutdown.

## 6. Order of work and open decisions

1. Optional backup branch `backup/pre-phase4` and local commit (no push). Needs owner approval.
2. `vt-lv0.1`: turn lifecycle, cancel token, filler hook, 10 s cap.
3. TTS spike on the RX 9070 XT: Qwen3-TTS time to first audio, emotion `instruct` quality, and VRAM next to Whisper. Compare with Orpheus only if it fails.
4. `vt-lv0.2`: `src/voice.rs` behind a `TtsEngine` trait, with a cloud adapter slot.
5. Smart Turn v3.2 in Rust, PipeWire AEC (`vt-lv0.3`), then the Jev operator (`vt-rq3`).
6. Direct streaming Speaker API (`vt-9ah.2`), so the fast path really is under 2 s.

Open questions for the owner:
- Which hosting option (A, B or C) for everyday use?
- Which cloud LLM and key to use for the Speaker?
- Is the backup commit approved?

Not verified: Qwen3-TTS and Smart Turn numbers on this machine, `Qwen3-TTS.cpp` build on RDNA 4, licence text for Higgs and Fish, any native duplex model fitting 16 GB.

## 7. Addendum: Claude research report (Topology B)

Full report saved at `.internal/research/2026-12-14-claude-stack-architecture-hosting-report.md`. Its numbers are unverified by us.

### What it sharpens
- **Topology B as the Phase 1 default.** Local edge (audio, echo cancellation, turn detection, safety gate, avatar, OBS) plus streaming cloud APIs. It keeps the RX 9070 XT free for games and OBS. Claimed cost about $1.3 to 3.0 per active hour, p50 about 0.7 to 0.9 s, p95 over 1 s. A sub-800 ms p95 is not realistic with a cloud LLM.
- **TTS lead pick: ElevenLabs Eleven v4 Turbo (`eleven_v4_turbo`).** Inline tags like `[laughs]`, `[sighs]`, `[whispers]`; about 90 to 150 ms to first audio (vendor, excludes network); about $0.86 per hour; commercial licence on paid plans; word timestamps for exact interruption truncation. Traps: Flash v2.5 and other older models read the tags aloud, and v3 takes about 758 ms. Only use v4 Turbo.
- **Self-hosted exit path behind the same `TtsEngine` slot:** Qwen3-TTS (Apache-2.0) or Ming-3.0-tts (MIT, 14 inline tags), with Kokoro (about 33 ms, no tags) as the emergency fallback.
- **Speaker LLM, non-reasoning only:** gpt-oss-120b low effort on Cerebras (0.34 s first chunk, about $0.59 per hour), GPT-6 Luna non-reasoning (0.74 s, about $0.18 per hour), Grok 4.20 non-reasoning (0.63 s). Reasoning-by-default models (Haiku 5.5 at 9 to 14 s, Gemini 3.5 Flash-Lite at 5 to 12 s) belong on the background Thinker, as does `codex-cli`. The report says no benchmark measures character quality, so run our own blind eval on about 50 recorded prompts.
- **STT:** keep local Whisper on Vulkan (already measured about 180 ms, tiny VRAM). Deepgram Flux (about $0.39 to 0.46 per hour, EagerEndOfTurn and TurnResumed events) is an option for heavy-gaming sessions.
- **Tag wire format:** the LLM writes `[vocal tags]` for the voice and a separate `{face:smug}` namespace for the avatar that TTS never sees. Chunk at clause boundaries, never inside a tag. Each TTS adapter maps tags to its own syntax and drops tags it does not support. Logs and subtitles get tag-free text.
- **Speculative start:** begin the Speaker call at the first pause when Smart Turn says the turn is probably done, and cancel it if speech resumes. Hedge with the filler clip (our 1.8 s rule) and a second LLM provider after about 700 ms with no token.
- **Barge-in rules:** backchannels ("yeah", "mm") and coughs are ignored while Nova speaks. A real interruption is 2 or more words, 500 ms or more of speech, or a stop word ("wait", "hold on"). On barge-in, stop audio, cancel the LLM, and store only the words whose timestamps precede the stop, plus an `[interrupted]` marker.
- **Safety, ready for streaming:** check each clause before TTS, replace blocked text with an in-character "filtered" line (as Neuro-sama does), and keep a kill switch in a separate process that talks to OBS directly.

### Where we deliberately differ
- **Keep the Rust core and Turso, not Python Pipecat plus Postgres and Redis.** The report itself lists four 2026 Pipecat bugs where interrupted turns lose or corrupt spoken text (#4996, #5305, #5605, #6819), and a Postgres and Redis stack is a lot of ops for one streamer. We already have a tested event bus, replay harness, vector search under 1 ms, and `ort` for Smart Turn.
- **Keep Whisper local** instead of defaulting to Deepgram.
- Adopt Pipecat ideas, not Pipecat code: truncate memory to spoken words, clause chunker, tag mapping.

### New open questions
- Eleven v4 Turbo (cloud, best tags, recurring cost, vendor lock-in) versus Qwen3-TTS local (free, unproven on RDNA 4). Suggest building the `TtsEngine` slot with both and measuring.
- Which Speaker LLM and key.
- Echo cancellation: headphones on stream plus PipeWire echo cancel, or the browser route (Chrome echo cancellation) the report suggests.

## 8. Settled prototype stack and deferred "maybe" items (owner decisions, 2026-12-14)

### Settled
- **Brain:** local `~/models/Qwen4-35B-A3B-Uncensored`, quantized to 4-bit (`Q4_K_M` GGUF), served by an updated ROCm `~/llama.cpp` on `127.0.0.1:8080`. Plan for 16 GB: `HSA_ENABLE_SDMA=1`, `--moe-cache-mib 2048`, partial MoE offload (`-ncmoe`) so attention, shared layers and hot experts stay on the GPU and cold experts sit in RAM. Speaker sends `reasoning_effort: "off"` (target about 2 s). Thinker sends `reasoning_effort: "low"` in the background. The 1.8 s in-voice filler and the 10 s cap still apply.
  - Needs: `~/llama.cpp` updated (the checkout is clean on master but predates `qwen4_moe` support), then convert and quantize (estimated 12 to 20 minutes), or download a pre-built Q4_K_M. Quantizing the edited routed experts to 4 bits may weaken the uncensoring (the model card says this is unmeasured), so test about 10 edgy Nova lines right after.
  - The existing `llama-server.service` binds `0.0.0.0`; use `127.0.0.1` for Nova.
- **Voice (prototype):** ElevenLabs `eleven_v4_turbo` over WebSocket (`/v1/text-to-speech/{voice_id}/stream-input`), key from `ELEVENLABS_API_KEY` (currently unset). It performs inline `[...]` Audio Tags (`[laughs]`, `[chuckles]`, `[sighs]`, `[whispers]`, `[sarcastic]`, `[pause]`) and returns `normalizedAlignment` character timestamps for exact interruption truncation and later lip sync. Tags go right before the words they change; `...` is a soft pause and CAPS stress a word; v3 and v4 ignore SSML. Older models read tags aloud.
- **Local voice later:** the owner wants a self-hosted tagged voice eventually. It plugs in behind the `TtsEngine` trait with a tag translator, so Brain and conversation code do not change. `Line.emotion` stays for the avatar.
- Inline tags stay in `Line.text` on purpose: they mark the exact word where a laugh or sigh happens, and `plain_text` strips them before memory.

### Maybe (look closer later)
- **`https://github.com/native-bond-lab/Jev-Interaction` (Apache-2.0).** Candidate reference for `vt-rq3` and the deferred `vt-9ah.6`. Not committed to. Notes from our read of its code:
  - Four moments (user has the turn, quiet, both talking, agent talking), one action per moment.
  - Overlap while the agent talks is split into reaction, backtalk, question and stop, with a rule that swearing or arguing is not a real "stop".
  - Each key question is asked in both option orders in one request and the answers averaged, to cancel order bias.
  - Wait threshold decays as silence grows, blended across paces (normal, patient, narrate, eager).
  - Quiet handling asks cheap questions (did the last line leave them a move, did they ask for a moment) instead of a fixed timer.
  - Jev never hears audio, so it pairs with our local Silero and Smart Turn "sound" signals.
  - It is Python and alpha. Likely port the questions and thresholds into Rust, not the runtime.
