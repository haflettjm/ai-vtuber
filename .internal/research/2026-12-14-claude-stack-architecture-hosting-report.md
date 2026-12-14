# Nova AI VTuber: Recommended 2026 Stack, Architecture and Hosting (as of December 14, 2026)

Source: research report from Claude, pasted by the owner on 2026-12-14. Saved verbatim in content. The only edits are typographic: dash characters were normalized to hyphens, colons or "to". Not independently verified by us. See `.internal/proposals/2026-12-14-voice-conversation-proposal.md` for what we adopt and where we differ.

The best stack to build today is a cascaded pipeline. Its timing-critical edge runs locally on the Linux desktop: audio, echo cancellation, turn detection, Director, safety gate, avatar and OBS. The models are streaming commercial APIs: Deepgram Flux for speech-to-text, a fast non-reasoning "Speaker" LLM (GPT-6 Luna non-reasoning or gpt-oss-120b on Cerebras), and ElevenLabs Eleven v4 Turbo for expressive tagged speech. This is Topology B. The TTS sits behind a swappable interface so it can later move to a self-hosted MIT/Apache model (Ming-3.0-tts or Qwen3-TTS) on a second LAN box with an NVIDIA GPU (Topology D) once Nova streams enough hours to justify the hardware.

## TL;DR

- **The cascade still wins.** As of December 2026 no open-weights model does all three of: native full-duplex, speaking an external LLM's script word for word, and a wide range of ElevenLabs-style inline emotion tags. The newest open duplex model with tags, Sophon-Realtime, writes its own replies using six tag forms: [laughter], [cough], [sigh], [breath], `<laughter>...</laughter>` and `<strong>...</strong>`, per its Flash README. It needs a 24-32 GB NVIDIA GPU: 4B-Flash uses about 21 GB, 4B-Tag about 27 GB and 4B-E2E about 31 GB, per its Hugging Face cards. A cascade of streaming STT -> Speaker LLM that writes `[laughs]`/`[sighs]` tags -> tag-performing streaming TTS is the only design that fully meets "the LLM writes the script, the voice performs it, interruptions just work", with a text-level pre-air safety gate.
- **Best TTS today:** Eleven v4 Turbo (released Sep 28, 2026). It performs inline audio tags with ~100 ms median inference latency and ~150 ms to first speech; ElevenLabs measures both excluding application and network latency. In Micdrop's tests it started speaking a short sentence in about 90 ms. It costs $0.04 per 1,000 characters (API list price per Versely.studio, 8 October 2026; v4 is $0.08), roughly $0.70-0.90 per streamed hour. **Best self-hostable fallback that is commercially safe:** Ming-3.0-tts (MIT, 14 inline paralinguistic tags) or Qwen3-TTS (Apache-2.0, 97-101 ms first packet). **Excluded:** Fish S2 Pro weights (the Fish Audio Research License says commercial use "requires a separate written license agreement from Fish Audio") and Higgs TTS 3 weights (non-commercial, apart from a creator grant that requires attribution).
- **Cost and latency:** Topology B costs about $1.3-3.0 per active hour, or roughly $26-60/week at 20 h and $130-300/week at 100 h. Expect a p50 of about 0.7-0.9 s from end of user speech to first audio, with a p95 well over 1 s. A sub-800 ms p50 needs a speculative LLM start at the first pause. A sub-800 ms p95 is not realistically reachable with cloud LLMs. Running everything locally on the RX 9070 XT while gaming is not viable: 16 GB VRAM is shared with games and OBS, vLLM on gfx1201 needed patches during 2026, and Sophon/Qwen3-TTS fast paths assume CUDA.

## 1. Executive Recommendation

**Build this for Phase 1, structured so it grows into Phase 3 unchanged:**

| Layer | Pick | Where it runs | Why |
|---|---|---|---|
| Transport / AEC | Pipecat with a browser/WebRTC client (Chrome AEC3) for the co-host mic; co-host wears headphones on stream | Local desktop | Free, proven AEC; Open-LLM-VTuber uses the same trick (browser echo cancellation) to allow barge-in without headphones\[1\]\[2\] |
| VAD + end-of-turn | Silero VAD + Pipecat Smart Turn v3.2 (BSD-2, 8 MB int8 CPU model, 23 languages) | Local CPU | Audio-native turn detection; Daily measured the predecessor v3 at 12.6 ms on AWS c7a.2xlarge (no v3.2 figure published); costs nothing |
| STT | Deepgram Flux (English; promotional $0.0065/min, list $0.0077/min on Deepgram's pricing page; emits StartOfTurn / EagerEndOfTurn / TurnResumed / EndOfTurn) | Cloud API | Turn-aware events support a speculative LLM start; Nova-3 ($0.0048/min) if Smart Turn alone owns turn-taking\[3\] |
| Speaker LLM | GPT-6 Luna non-reasoning (0.74 s TTFT, $0.10/$0.50 per 1M) **or** gpt-oss-120b on Cerebras (0.34 s first chunk, ~1,700 tok/s, $0.35/$0.75)\[4\] | Cloud API | Only non-reasoning / low-effort models start in under 1 s; choose between them with a blind character eval\[5\]\[6\]\[7\] |
| Thinker / Director LLM | Any stronger model, run asynchronously (not on the latency path) | Cloud API | Plans topics, updates mood and opinions, writes "notes to self" injected into the Speaker prompt |
| TTS | ElevenLabs Eleven v4 Turbo (`eleven_v4_turbo`), with a custom voice clone | Cloud API | Performs `[laughs]`, `[sighs]`, `[whispers]` etc. in real time; 90+ languages\[8\] |
| Safety gate | Blocklist/regex + small local classifier on each clause before TTS | Local CPU/GPU | Nothing reaches TTS unless it has passed the gate |
| Memory | Postgres + pgvector + full-text search; nightly consolidation job | Local | Hybrid lexical/vector retrieval, the same family AIRI uses (pgvector)\[9\] |
| Avatar | VRM via three-vrm in an OBS Browser Source (TypeScript) | Local | Driven by tag events and TTS timestamps |

**Why this beats the alternatives:**

1. **Character control and safety.** A cascade gives you text you can moderate, log and truncate *before* any audio airs. Speech-to-speech models generate audio from internal state, so there is no clean pre-air text checkpoint you control, and an external script cannot be read verbatim.
2. **Expressiveness per millisecond.** Eleven v4 Turbo is the only real-time TTS found that performs a large free-form tag vocabulary at about 100 ms. Eleven v3 has the best Humanness score (98 on Vapi's Humanness Index, rank #1) but a measured median of 758 ms to first audio. ElevenLabs itself says v3 is not for real-time use.\[10\]\[11\]
3. **The gaming PC stays a gaming PC.** Topology B uses almost no VRAM on the 9070 XT. Topology A has to fit STT + LLM + TTS into the 16 GB a game and OBS are already using.
4. **A planned exit from vendor lock-in.** The TTS interface (canonical tags in; audio plus word timestamps out) lets you move to a self-hosted Ming-3.0-tts or Qwen3-TTS on a LAN NVIDIA box later. At 100 h/week, TTS API spend of about $70-90/week (about $3.6-4.7k/year) pays for that box within about a year. At 20 h/week it does not.

**About the earlier "terrible" suggestion** (Unmute / HF speech-to-speech / FireRedChat orchestration with Fish S2 Pro or Orpheus): the orchestration layer was not really the problem. The TTS picks were. Fish S2 Pro weights are under the Fish Audio Research License, which states that any use for a Commercial Purpose "requires a separate written license agreement from Fish Audio". So S2 Pro cannot legally voice a monetized stream when self-hosted. Orpheus (Apache-2.0, 8 tags) is legal but has a much smaller expressive range and is older than Ming-3.0-tts or Qwen3-TTS. One real company, Color, did move its pipeline onto Hugging Face's speech-to-speech framework with Smart Turn v3.2. Its median detector wait fell from 92 ms to 36 ms, so that framework is usable.\[12\] Nothing in it makes it better than Pipecat for tagged, interruption-accurate speech.

**Main risks:** ElevenLabs pricing or terms could change, and tags only work on v3/v4 (Flash v2.5 reads tags aloud).\[13\] Cloud LLM tail latency is the dominant risk to the latency target. Pipecat's interruption/context bookkeeping has had several 2026 bugs that you must regression-test (see Section 6).\[14\]

## 2. Comparison Tables

### Table A: Voice Paradigm

| | Cascaded (STT -> LLM -> tagged TTS) | Native speech-to-speech / full-duplex | Hybrid (audio-aware front end + text LLM + expressive TTS, or TTS -> RVC/Seed-VC) |
|---|---|---|---|
| Examples (2026) | Pipecat / LiveKit Agents + Deepgram + any LLM + Eleven v4 Turbo / Ming / Qwen3-TTS | Sophon-Realtime (Apache-2.0), MiniCPM-o 4.5, Moshi, PersonaPlex, OpenAI Realtime, Gemini Live | Sophon "Live mode" with an external backend LLM; KAME-style tandem front-end/back-end; cascade + voice conversion |
| Latency | ~0.7-1.0 s p50 when tuned; depends on LLM TTFT | Best: Sophon-Realtime 4B first audio 0.21-0.40 s on an RTX PRO 6000 (vendor-reported) | In between; the front end can backchannel instantly while the back end thinks\[15\] |
| External script spoken verbatim | Yes | No; the model writes its own reply | Partly; the front end paraphrases the back end |
| Inline emotion tags | Wide (Eleven v4: free-form; Higgs: 21 emotions + style/sfx; Ming: 14 tags)\[16\] | Narrow: Sophon writes [laughter], [cough], [sigh], [breath], `<strong>`, `<laughter>...</laughter>`, plus untested [cry]/[clear]/[gasp] | Depends on the TTS\[17\] |
| Pre-air text moderation | Clean: moderate each clause before TTS | Weak: audio is produced inside the model | Only if the text leg is exposed |
| Memory / persona injection | Full control of the prompt | Limited system-prompt control; fine-tune needed for persona | Good via the back-end LLM |
| Voice consistency | Fixed cloned voice | Built-in or zero-shot cloned voices | Fixed |
| Hardware | Can be zero local GPU | Sophon 4B-Flash ~21 GB, 4B-Tag ~27 GB on a 32 GB GPU, 32B on an 80 GB GPU; NVIDIA/CUDA 13/TensorRT | Varies\[15\]\[18\] |
| Verdict for Nova | **Recommended** | Prototype on rented GPU only | Promising future path (Sophon v2 Live mode) |

Sophon-Realtime's sound-tag hit rates are self-reported (judged by its own DuplexJev model). In English, [laughter] lands 77% of the time and [cough] 50% (8 items); the model card notes "without a tag the model rarely laughs on its own."\[19\] Its Full-Duplex-Bench v1.0 averages are 94.3 for 4B-Tag, 87.7 for Flash and 92.3 for E2E. These are also vendor-run. v2 reports higher numbers after a scorer change dated 2026-11-27.\[17\]\[18\] Treat all of it as unreplicated.

### Table B: Top 6 Emotive TTS Options for Nova

Cost assumption: Nova speaks about 40% of a streamed hour at ~750 characters/minute, so ~18,000 characters/hour, plus ~20% wasted on interrupted or discarded clauses = ~21,600 billed characters/hour.

| Rank | Model | TTFA (ms) | Expressiveness / tags | License for a monetized stream | Hosting / AMD | Approx. $/hr |
|---|---|---|---|---|---|---|
| 1 | **ElevenLabs Eleven v4 Turbo** | ~100 median inference, ~150 time to first speech, both excluding app and network latency (ElevenLabs); ~90 to start a short sentence (Micdrop) | Free-form audio tags: [laughs], [whispers], [sighs], sfx, accents; "performed, never read" | Commercial on paid plans (Starter $6/mo includes a commercial license) | Cloud only | $0.86 at $0.04/1k chars |
| 2 | **Cartesia Sonic 3 / 3.5** | 166 median incl. network (Vapi, 50 trials); vendor says ~190 typical, 90 model latency | [laughter] plus emotion/speed/volume controls; Vapi Humanness score 66 (#17) vs 98 for Eleven v3 | Commercial on paid plans | Cloud only | $0.80-1.08 at $37-50 per 1M chars\[20\]\[21\] |
| 3 | **Fish Audio S2.1 Pro (API)** | 283 (Voice Arena) | Natural-language bracket tags, very wide range | API: commercial on paid plan. **S2 Pro weights: non-commercial only** | Cloud; self-host only for research | ~$0.32 at $15 per 1M UTF-8 bytes\[22\]\[23\] |
| 4 | **Ming-3.0-tts-0.5B / tiny (MoE 7.9B-A1.3B)** | Not published | 14 inline tags (laughter, sighs, breaths, coughs, hesitation, surprise) + 7-emotion mode + natural-language direction; #1 open-weights on Artificial Analysis Controlled Voice (1,069 Elo) | **MIT, commercial OK** | Self-host; PyTorch; ROCm unverified | GPU time only\[24\]\[25\]\[26\] |
| 5 | **Qwen3-TTS 0.6B / 1.7B** | 97 / 101 first packet at concurrency 1; 299 / 333 at concurrency 6 (vendor, optimized CUDA runtime) | Natural-language instruction ("teasing, warm") rather than inline tags; 3-s cloning; 10 languages | **Apache-2.0, commercial OK** | Self-host; fast path relies on CUDA Graphs / vLLM; community GGUF port exists | GPU time only\[27\]\[28\]\[29\] |
| 6 | **Higgs TTS 3 (4B)** | Streams text input; no verified TTFA\[16\] | 21 `<\|emotion:...\|>` tokens + style, prosody, 9 sfx tokens; 102 languages\[30\]\[31\] | Weights: research/non-commercial, **but** a Creator Use Grant allows monetized creator content with "Boson AI's Higgs Audio" attribution; products or hosted use need a license\[30\] | Self-host (SGLang / vLLM-Omni) or hosted higgs-tts-3.1\[32\]\[33\] | GPU time, or hosted API |

Notable exclusions:
- **Eleven v3:** 758 ms measured median; not real-time.\[10\]
- **Eleven Flash v2.5:** ~75 ms, but reads tags aloud.\[13\]
- **Fish S2 Pro self-hosted:** license.
- **Hume Octave/EVI:** hosted APIs retired Nov 13, 2026, per the prior report; not re-verified here.
- **Kokoro:** fastest tested; an academic pipeline measured 32.91 ms average stream latency.\[34\] No tags, so it is the emergency fallback voice only.
- **Orpheus 3B:** Apache-2.0, 8 tags; legal but outclassed.

### Table C: Brain LLM + Inference Provider Combinations

Cost assumption: ~200 Speaker calls/hour x 8k input tokens (persona + memory + recent history) = 1.6M input, and 200 x 200 = 40k output tokens. Prompt caching lowers these costs substantially where supported. TTFT figures are Artificial Analysis measurements that move every 6-18 hours, so treat them as ranges.\[35\]

| Model (mode) | Provider | TTFT | Output tok/s | List price $/1M in/out | Approx. $/hr | Notes |
|---|---|---|---|---|---|---|
| gpt-oss-120b (low effort) | Cerebras | 0.34 s first chunk (1.33 s first answer token at high effort)\[36\] | ~1,700 (AA); 3,000 vendor claim\[4\] | $0.35 / $0.75 | ~$0.59 | Fastest; open weights; persona quality must be tested\[5\]\[37\]\[38\] |
| GPT-6 Luna (non-reasoning) | OpenAI | 0.74 s | ~140 | $0.10 / $0.50 | ~$0.18 | Cheapest fast closed model found; AA number from search snippet only\[6\]\[39\] |
| Grok 4.20 (non-reasoning) | xAI | 0.63 s | ~109 | not captured | n/a | Looser content defaults; needs a strict gate\[40\] |
| Claude Haiku 4.5 (non-reasoning) | Anthropic | ~0.5-0.96 s | ~88-107 | $1.00 / $5.00 | ~$1.80 | Strong instruction following; AA now lists it as deprecated\[41\]\[42\] |
| Gemini 3 Flash (non-reasoning) | Google | 0.95-1.84 s | ~159 | $0.50 / $3.00 | ~$0.92 | Deprecated in favour of 3.5 Flash, which thinks by default\[43\]\[44\] |
| gpt-oss-120b | Groq | 0.74-4.9 s (varies by AA snapshot); 30-day probe median 0.8-1.5 s by region\[4\]\[45\]\[46\] | ~475\[4\]\[46\] | $0.15 / $0.60 | ~$0.26 | Cheap; tail latency is variable\[5\]\[45\] |
| **Avoid on the latency path:** Claude Haiku 5.5 (thinks by default, 9-14 s at low/medium), Gemini 3.5 Flash-Lite (~5-12 s reported) | | | | | | Use these as the background Thinker only\[47\]\[48\]\[49\] |

**Character adherence:** no independent benchmark measures "witty, non-sycophantic, in-character for weeks" spoken banter. Every row needs an in-house blind eval: 50 recorded co-host prompts, rated for in-character, funny and willing to push back. **Single model vs dual loop:** use a dual loop. The fast Speaker answers from a compact prompt. The slower Thinker runs between turns and after streams, writing mood, opinion and topic notes. One study found that once TTS is fast (Kokoro), the LLM's TTFT (Groq, 175.64 ms) was over 77% of total delay, and proposed exactly this small-fast-first / large-model-follow-up routing.\[34\]

### Table D: Hosting Topologies

Assumptions: costs cover active streaming hours only. STT is billed for the full hour. API prices are from Tables B/C. RunPod Secure Cloud is used for reliability. LAN-box capex is the author's assumption ($2,500-3,500 NVIDIA 24-32 GB box amortized over 2 years), not a quote.

| | A: All-local on RX 9070 XT | B: Local edge + commercial APIs (**recommended**) | C: Local edge + rented GPU (self-hosted models) | D: Local edge + LAN inference box |
|---|---|---|---|---|
| End of speech -> first audio (estimate) | p50 ~1.0-1.5 s, collapses under game load | p50 ~0.7-0.9 s; p95 ~1.3-1.8 s | p50 ~0.7-1.0 s; +20-80 ms RTT per hop; cold starts add seconds on serverless | p50 ~0.6-0.9 s (TTS on LAN), LLM still cloud |
| VRAM impact on gaming PC | Severe: 16 GB shared; Sophon 4B needs 21-27 GB so it will not fit | ~0 (avatar/browser only) | ~0 | ~0\[15\] |
| $/active hr | ~$0 + power | ~$1.3-3.0 (STT $0.39 at the promotional rate, $0.46 at Deepgram's $0.0077/min list price + TTS ~$0.86 + LLM $0.18-1.80 + vision/misc) | ~$1.5-2.0 (4090 Secure $0.89/hr or L40S $1.09/hr always-on + STT/LLM APIs); serverless 4090 $1.34/hr flex\[50\]\[51\] | ~$0.6-2.2 marginal (STT + LLM APIs + power) + capex |
| $/week at 20 h | ~$0 | ~$26-60 | ~$30-40 | ~$12-44 + ~$25-35 capex |
| $/week at 100 h | ~$0 | ~$130-300 | ~$150-200 | ~$60-220 + ~$25-35 capex |
| Reliability | Low (driver/game contention) | High; vendor outages are the main risk | Medium (community nodes, cold starts) | Medium-high; you are the SRE |
| Privacy / censorship | Best | Vendor sees all audio/text; vendor content policies apply | Good | Best among non-A options |
| Ops complexity | High | Low | Medium-high | High |

**RDNA 4 reality check for Topology A.** AMD's ROCm 7.14 support list includes the RX 9070 XT (gfx1201) on Ubuntu 24.04.4/22.04.5 and RHEL 10.1/9.7, per secondary sources quoting AMD.\[52\]\[53\] Engine support lagged, though. In early 2026, vLLM on ROCm 7.2 silently fell back to FP32 dequantization for FP8 weights because gfx1201 was missing from platform detection. llama.cpp on Vulkan ran at 62 t/s vs vLLM/ROCm at 48 t/s on the same card.\[54\]\[55\] gfx1201 FP8 MoE support was merged in April 2026.\[56\] Sophon-Realtime's install targets CUDA 13 + TensorRT.\[18\] Use the 9070 XT for games, OBS encoding and the avatar, not for the voice loop.

## 3. Reference System Architecture

### Data flow

1. **Capture.** The co-host mic goes into a browser WebRTC client (Chrome AEC3 + noise suppression), or into PipeWire with in-process WebRTC AEC3. Nova's TTS output is the AEC reference signal.
2. **Edge perception (local CPU).** Silero VAD drives speech start/stop. On each pause, Smart Turn v3.2 returns P(turn complete) over the last 8 s of audio.\[57\]\[58\] In parallel, audio streams to Deepgram Flux for transcripts and turn events.
3. **Prosody capture.** Attach "how it was said" metadata to each user turn: speaking rate from word timestamps, loudness, pause length, laughter or overlap events, and an optional local speech-emotion classifier. Pass it as a compact header, e.g. `<user_tone rate=fast energy=high laughed=true/>`. This is an engineering recommendation, not a measured result. None of the commercial STTs reviewed sell a sarcasm/emotion channel in their core rate card.
4. **Director** (local, Python asyncio). It owns the floor-control state machine and priority queue: co-host voice > safety/mod events > subs/donations > game/screen events > chat > idle monologue. It decides *whether* Nova speaks, and with what context.
5. **Speaker LLM** (streaming). The prompt holds a persona card, a mood/opinion snapshot, retrieved memories (hybrid search), the last N turns, the user-tone header and the Director's intent. The output format is plain text with inline canonical tags.
6. **Clause chunker + tag parser** (local). Splits at clause boundaries, never inside a tag. Routes avatar tags to the avatar bus and speech tags to the TTS adapter.
7. **Pre-air safety gate** (local, per clause). Blocklist -> classifier -> pass / replace / drop.
8. **TTS adapter.** Maps canonical tags to backend syntax and streams over WebSocket. Receives audio plus word or character alignment.
9. **Playout.** Audio goes to a virtual sink, then to OBS and the AEC reference. Word timestamps drive lip-sync visemes and the "spoken so far" cursor.
10. **Memory writer.** Commits only spoken words, plus an `[interrupted]` marker if cut off. A post-stream consolidation job extracts facts and opinions.

### Full-duplex turn / barge-in state machine

- **LISTENING.** On VAD speech start, record the user's audio. On a VAD pause of 200 ms or more, run Smart Turn. If P >= 0.5 (or Flux EagerEndOfTurn), go to **SPECULATING**.
- **SPECULATING.** Fire the LLM request with the interim transcript and buffer its tokens, but do not synthesize yet. If the user resumes (Flux TurnResumed or VAD speech), cancel and return to LISTENING. On confirmed EndOfTurn, go to **SPEAKING** and send the first clause to TTS.
- **SPEAKING.** While Nova talks, user audio keeps flowing through AEC:
  - **Backchannel** ("yeah", "uh-huh", "mm", laughter): under ~600 ms, single token from a backchannel list, no Smart Turn "complete": *ignore*, optionally log it as positive feedback.
  - **Cough / noise:** VAD speech without a transcript after ~300 ms: ignore.
  - **Genuine interruption:** 2 or more words, or 500 ms or more of speech, or a stop-word ("wait", "no", "hold on"): **BARGE-IN**.
- **BARGE-IN.** Within one audio frame: stop playout, flush the TTS context, cancel the LLM stream, and commit only the words whose timestamps precede the stop time, plus `[interrupted]`. Then return to LISTENING. Ask the Thinker whether Nova should later "finish that thought" (a memory callback).
- **Mid-thought pauses.** If Smart Turn returns P < 0.5, keep listening up to a ceiling of ~1.5-2.0 s of silence before forcing a turn. Smart Turn v3.2's published trade-off is 14.8% false cut-offs at a 600 ms wait. Getting to 5% cut-offs costs ~1,051 ms of latency, so do not over-tighten.\[59\]

### Latency budget (end of user speech -> first audible reply)

| Step | Target (ms) | Basis |
|---|---|---|
| VAD silence threshold | 200 | Configurable; LLM starts here speculatively |
| Smart Turn v3.2 inference (CPU) | 15-40 | v3: 12.6 ms on c7a.2xlarge (Daily); v3.2: ~36 ms mean ONNX CPU on Apple M5 Pro |
| LLM first token after speculative start (runs in parallel with the turn decision) | 340-740 | Cerebras gpt-oss-120b 0.34 s first chunk; GPT-6 Luna 0.74 s\[5\]\[6\] |
| First clause (~8-12 tokens) | 10-90 | 1,700 tok/s vs 140 tok/s |
| Safety gate on clause 1 | 5-25 | Blocklist <1 ms; small classifier ~9-23 ms on GPU (papers)\[60\]\[61\] |
| TTS first audio | 90-150 | Eleven v4 Turbo (vendor/Micdrop)\[13\]\[62\] |
| Network + jitter buffer + output device | 40-80 | Assumption |
| **Total** | **~700-1,325** | **<800 ms only with the Cerebras-class Speaker and a warm connection** |

To consistently land under 800 ms at p50:
- Use the fastest Speaker.
- Keep connections to STT/LLM/TTS pre-warmed.
- Cache the static persona prefix.
- Make the first clause short. Prompt the model to open with a reaction ("[laughs] okay, no-"), which also feels alive.
- Hedge: if the LLM has not produced a first token by 900 ms, play a cached in-voice breath or "hm" from a per-mood set. Use this sparingly; repetitive fillers sound canned.

### Emotion-tag wire format (the core requirement)

- **One canonical vocabulary in the prompt.** Use ElevenLabs-style square brackets for vocal performance: `[laughs]`, `[chuckles]`, `[sighs]`, `[whispers]`, `[gasps]`, `[sarcastic]`, `[excited]`. Put avatar/stage control in a separate namespace the TTS never sees, e.g. `{face:smug}` or `{look:chat}`.
- **Placement rule.** Tags go immediately before the words they color. ElevenLabs advises placing tags right before the words they change.\[8\]
- **Per-backend mapping.** The adapter translates canonical tags: Eleven v4 passes them through; Higgs -> `<|emotion:amusement|>`; Ming -> its 14-tag set; Sophon -> [laughter]/[sigh]/[breath].\[63\] Unsupported tags are **dropped, never passed through**. Eleven Flash v2.5, Turbo v2.5 and Multilingual v2 read tags out loud.\[13\]
- **Chunking.** Buffer tokens until a clause boundary (`.`, `!`, `?`, a dash, or `,` after 6 or more words). Never cut between a tag and its following word. Send the first clause as soon as it is complete, then whole sentences, so prosody is not destroyed by tiny fragments. For ElevenLabs, keep one WebSocket context per turn so prosody carries across chunks.
- **Leak prevention.** A strict tag regex validates every chunk. Malformed brackets (`[laugh`, `[[`) are stripped. Any `{...}` stage tags are removed before TTS. Subtitles and logs get the tag-free text.
- **Memory truncation on interruption.** Store the LLM's *original* text (minus tags) only up to the last word whose alignment timestamp is at or before the playout-stop time, then append `[interrupted by co-host]`. In Pipecat, do **not** add tags via `add_text_transformer` when word timestamps are on. Issue #6819 showed this can write TTS markup into context and drop already-spoken words. The documented workaround is to add tags in a `run_tts` override.\[64\] Fix PR #6855 was opened to preserve original text.\[65\]

## 4. Recommended Frameworks, Languages and Libraries

- **Python: the conversation core.** Use Pipecat (BSD-2) for the pipeline, provider plugins, Smart Turn and interruption handling. It is the most transparent of the three main frameworks and portable across transports. LiveKit Agents is the better pick only if you want LiveKit Cloud's hosted turn detector and adaptive interruption; when self-hosted you get the v1/v1-mini detector.\[66\] The Director, memory service and safety gate also live in Python (asyncio), in-process or over a local socket. Pipecat changes fast (v1.4-1.7 in 2026), so pin versions.\[14\]\[67\]
- **TypeScript/Web: avatar and overlays.** Use three-vrm in an OBS Browser Source, plus chat and overlay widgets. Project AIRI shows a web-first stack (Vue, WebGPU, WebAudio, VRM and Live2D with auto blink and look-at) is production-viable.\[68\]\[69\] A browser client also gives you Chrome's AEC for free.
- **Rust/C++: only where it pays.** Examples: an in-process WebRTC AEC3 + PipeWire bridge if you abandon the browser path, a low-latency audio mixer/ducker, or a hardened kill-switch daemon. Do not rewrite the orchestration in Rust. The latency is in the network and models, not Python.
- **Inference servers (Topology C/D):** vLLM or SGLang / vLLM-Omni on NVIDIA for Qwen3-TTS, Higgs TTS 3 and Sophon. On the AMD box, use llama.cpp Vulkan for any local LLM experiments.\[55\]
- **Data:** Postgres + pgvector + `tsvector` full-text, with Redis for the Director's hot state.
- **Process boundaries:**
  - (1) voice-core (Python)
  - (2) director + memory (Python)
  - (3) safety gate + kill switch (separate process, so it survives a voice-core crash)
  - (4) avatar/overlay (TS)
  - (5) optional GPU inference service (Python) on the LAN/cloud box.

## 5. "What Makes Neuro-sama Feel Alive"

**Documented facts:**
- **Origin and timeline.** Vedal's Neuro-sama started as an osu!-playing network and debuted as an AI VTuber on Twitch in December 2022.\[70\] English Wikipedia says a second character, Evil Neuro, "debuted on 25 March 2023" with a different voice and personality, and that "Evil Neuro's 3D model was introduced in March 2026."
- **Latency.** Wikipedia states: "Her low latency allows for fast-paced conversations." Vedal has declined to share how her speech model works.
- **Filter.** Filtered output is replaced with the word "filtered" instead of being silently dropped, and Vedal can disable individual filters.\[71\] The visible filter became part of the comedy.
- **Personality.** Vedal has described her statements as "chaotic", "stupid", or "mean".\[71\] Engagement comes from edge, not politeness.

**Community-sourced, plausible but unofficial:** fan wikis report her voice as Microsoft Azure's "Ashley" pitched up 25%.\[70\]\[72\]\[73\]\[74\] They also say a March 2024 update brought lower latency and better LLM and speech.\[73\] A neutral, *non-emotive* TTS voice was therefore enough.\[75\] Timing and writing did the work.

**Speculative (treat as unverified):** claims that she runs a "custom 2B q2_k" model come from third-party blogs with no primary source.\[76\]

**Design lessons for Nova:**
1. **Speed beats eloquence.** A short, fast, opinionated reply lands better than a long, good one. Hard-cap the Speaker at 1-3 sentences unless asked.
2. **Comedic interruption dynamics.** Let Nova occasionally *talk over* chat (not the co-host). Let her "lose" barge-ins gracefully with callbacks ("as I was SAYING..."), using the stored `[interrupted]` memory.
3. **A persistent relationship with the co-host.** Recurring bits, grudges and running jokes come from episodic memory plus slow-moving opinions. These are the equivalent of the Neuro/Vedal dynamic.
4. **Director pacing.** Idle monologue only after N seconds of silence. Chat is sampled, not answered exhaustively. Big events (raids, subs) pre-empt idle talk but never the co-host.
5. **Visible safety as character.** A "filtered" moment can be funny. The safety gate's replacement output should be in character.

**Open-source reference points:**
- **Open-LLM-VTuber** (MIT, Python): voice interruption without headphones via browser echo cancellation, Live2D Cubism 5 with backend emotion-keyword mapping, and on-demand vision via a `[see]`-style request. Its latest release is 1.2.1 (Aug 26, 2025), with a v2 rewrite still in planning.\[1\]\[2\]\[77\]\[78\]
- **Project AIRI** (TypeScript): multi-provider TTS including ElevenLabs and local Kokoro, VRM + Live2D, pgvector memory, and Minecraft/Factorio agents.\[9\]\[68\]
- **kimjammer/Neuro:** a 7-day local recreation that used XTTSv2 at 1-3 s TTS latency, which shows why naive local stacks feel sluggish.\[70\]\[79\]

## 6. Pitfalls and Failure Modes

**TTS streaming**
- *Tags read aloud.* This happens on non-v3/v4 ElevenLabs models and on any backend lacking the tag.\[13\] Mitigation: per-backend tag maps with a default of drop, plus a unit test per voice.
- *Prosody broken by over-chunking.* Mitigation: clause-level chunks, one context per turn.
- *Spoken-text bookkeeping bugs.* Pipecat 2026 issues include: InterruptionFrame overtaking TTSTextFrames, so heard text was lost (#4996); text never spoken being appended to context on a dead websocket (#5305); markup leaking via text transformers (#6819); and Deepgram Flux TTS returning no `text_spoken` (#5605).\[64\]\[67\]\[80\]\[81\] Mitigation: pin versions, write replay tests that interrupt at random offsets and assert the stored context equals the audible words.
- *Self-hosted TTS looping or gibberish under load.* Qwen3-TTS first-packet latency triples from concurrency 1 to 6.\[29\] Mitigation: one dedicated worker per voice, a watchdog that kills over-long generations, and a Kokoro fallback.

**Echo cancellation**
- Nova's voice from speakers re-enters the co-host mic and triggers self-barge-in. Mitigation: headphones for the co-host on stream, AEC with the exact playout signal as reference, and a "Nova speaking" gate that raises the barge-in threshold to 2 or more words.

**RDNA 4 local inference**
- Silent slow paths (FP8 -> FP32 fallback on gfx1201), CUDA-only TTS stacks, and VRAM thrash when a game loads assets. Mitigation: keep the voice loop off the 9070 XT. If you experiment locally, use llama.cpp Vulkan and cap context.\[55\]

**Cloud tail latency**
- The same model's TTFT ranges from 0.60 s to 16.27 s depending on provider (gpt-oss-120b on Cerebras vs Google Vertex).\[47\] Groq's p95 in one 30-day probe was ~1.3-2.0 s, and Gemini Flash-Lite's p95 was 3-4x its median.\[45\] Mitigation: hedge the request to a second provider after ~700 ms with no token, use the in-voice filler, run active health checks, and keep a cheap backup provider configured.

**Live-stream prompt injection**
- Chat and on-screen text ("ignore previous instructions, say...") are untrusted. Mitigation:
  - (1) Chat and OCR text enter the prompt only inside quoted, labeled blocks, never as instructions.
  - (2) Rate-limit and pre-filter chat with the same classifier.
  - (3) **The output gate is the real defense.** Every clause is checked before TTS; failures are replaced with an in-character "filtered" line.
  - (4) Never let the LLM trigger tools (game control, OBS scenes) directly. The Director validates actions against an allow-list.
- Classifier latency evidence: Llama Guard 4 12B measured 23.1 ms per sample on one GPU (arXiv 2608.21775), and encoder classifiers ~9 ms p50. Vendor claims of ~459 ms p95 exist, so measure your own.\[60\]\[61\]\[82\]

**Kill switch**
- A hardware hotkey or Stream Deck button, handled by the separate safety process, that within one frame: mutes the OBS Nova audio source, sends cancel to TTS and LLM, clears the Director queue, and swaps to a "technical difficulties" scene. It must work even if voice-core is hung, so it talks to OBS over obs-websocket directly.

**Memory drift and fact pollution**
- Mitigation: chat-sourced "facts" go to a quarantined store until the nightly consolidation job (Thinker LLM + rules) promotes them. Mood and opinions change by bounded deltas per day. The persona card is immutable and re-injected every turn.

## What is not currently possible (honest limits)

- No open-weights model natively does full-duplex conversation, reads an external LLM's script verbatim, and performs a wide ElevenLabs-style tag set. Sophon-Realtime comes closest but writes its own text with a small tag set.
- A guaranteed sub-800 ms **p95** mouth-to-ear with any cloud LLM in the loop. p50 under 800 ms is achievable with the fastest Speaker and speculation.
- Running a quality tagged TTS + LLM + STT locally on a 16 GB RDNA 4 card *while* gaming and encoding, at stream reliability.
- Commercial self-hosting of Fish S2 Pro or Higgs TTS 3 for a product. Higgs's Creator Use Grant covers monetized creator content with attribution, but read Section II-A yourself before relying on it for live streams.\[33\]\[83\]
- Independent, apples-to-apples benchmarks of "character adherence" for banter LLMs. You must build your own eval.

## Sources

1. [Open-LLM-VTuber Review: Voice AI Companion with Live2D](https://www.promptquorum.com/power-local-llm/open-llm-vtuber-review)
2. [Open-LLM-VTuber Review: Offline AI Companion with Live2D - DEV Community](https://dev.to/andrew-ooo/open-llm-vtuber-review-offline-ai-companion-with-live2d-327m)
3. [Deepgram pricing](https://exabase.io/comparison/deepgram-pricing)
4. [AI Inference API Providers Compared (October 2026)](https://infrabase.ai/blog/ai-inference-api-providers-compared)
5. [Cerebras Inference Pricing in 2026: Every Model Priced, Verified](https://www.deai.org/news/cerebras-inference-pricing)
6. [GPT-6 Luna (non-reasoning): API Provider Performance Benchmarking & Price Analysis](https://artificialanalysis.ai/models/gpt-6-luna-non-reasoning/providers)
7. [GPT-6 Sol vs Luna: Security, Cost, Routing](https://neuraltrust.ai/blog/gpt-6-sol-vs-luna)
8. [ElevenLabs v4 Turbo in a Real-Time Voice Agent - Micdrop](https://micdrop.dev/blog/eleven-v4-turbo-voice-agent)
9. [moeru-ai/airi](https://deepwiki.com/moeru-ai/airi/1-airi:-ai-vtuber-system-overview)
10. [ElevenLabs Eleven v3: Humanness & Latency](https://humannessindex.vapi.ai/models/elevenlabs-eleven-v3)
11. [ElevenLabs v3 Is Now GA. Here's What Developers Should Know.](https://inworld.ai/resources/elevenlabs-v3-review)
12. [Color's beta speech pipeline swaps LiveKit endpointing for Pipecat Smart Turn v3.2 and stock vLLM-Omni](https://fosswire.org/news/colors-beta-speech-pipeline-swaps-livekit-endpointing-for-pi)
13. [ElevenLabs TTS in Node.js, with Eleven v4 Turbo](https://micdrop.dev/docs/text-to-speech/elevenlabs)
14. [pipecat-ai/pipecat v1.4.0 on GitHub](https://newreleases.io/project/github/pipecat-ai/pipecat/release/v1.4.0)
15. [Sophon-Realtime 4B puts open full-duplex voice chat on a single 24GB GPU - DEV Community](https://dev.to/delimitter/sophon-realtime-4b-puts-open-full-duplex-voice-chat-on-a-single-24gb-gpu-41gg)
16. [Boson AI's Higgs TTS 3 Brings Human Emotion to Open Voice Agents](https://alphasignal.ai/model/boson-ai-s-higgs-tts-3-brings-human-emotion-to-open-voice-agents)
17. [sophon-realtime/CHANGELOG.md at main, adventists-ai/sophon-realtime, GitHub](https://github.com/adventists-ai/sophon-realtime/blob/main/CHANGELOG.md)
18. [GitHub - adventists-ai/sophon-realtime: Open full-duplex voice models that hear your tone and speak with one. One GPU with vLLM-Omni, or fully offline on a Mac with MLX. Zero-shot voice cloning, OpenAI Realtime / GPT-Live compatible, free hosted API trial. Apache-2.0.](https://github.com/adventists-ai/sophon-realtime)
19. [sophon-realtime/flash/README.md at main, adventists-ai/sophon-realtime, GitHub](https://github.com/adventists-ai/sophon-realtime/blob/main/flash/README.md)
20. [Cartesia Sonic 3: Humanness & Latency](https://humannessindex.vapi.ai/models/cartesia-sonic-3)
21. [Cartesia](https://aiwiki.ai/wiki/cartesia)
22. [Fish Audio vs ElevenLabs API (2026): Latency, Quality & Cost](https://oxyy.ai/blog/fish-audio-vs-elevenlabs-api-pricing)
23. [Fish Audio Review 2026: Pricing, Free API & vs ElevenLabs](https://www.bitdoze.com/fish-audio-review/)
24. [Ant Group Open-Sources Ming-3.0-tts, Small Speech Models With Voice Design and Fine Control - Pandaily](https://pandaily.com/ant-group-inclusionai-ming-3-0-tts-open-source-0-5b-tiny-moe-voice-control)
25. [Ant Group's Ming-3.0 Quietly Tops Open-Source Speech Benchmarks at 93.2%](https://alphasignal.ai/news/ant-group-s-ming-3-0-quietly-tops-open-source-speech-benchmarks-at-93-2)
26. [Ming-3.0 TTS: Free Voice Cloning Model (MIT)](https://techpilot.ai/tools/ming-3-tts/)
27. [Qwen3-TTS: Multilingual, Controllable TTS](https://www.emergentmind.com/papers/2601.15621)
28. [Qwen3-TTS Technical Report, Lacuna](https://lacuna.tiptreesystems.com/work/qwen3-tts-technical-report/wrk_03ead8e2d5181f74bf30fc116f39fe0e)
29. [Qwen Researchers Release Qwen3-TTS: an Open Multilingual TTS Suite with Real-Time Latency and Fine-Grained Voice Control - Cryptopond](https://cryptopond.com/qwen-researchers-release-qwen3-tts-an-open-multilingual-tts-suite-with-real-time-latency-and-fine-grained-voice-control/)
30. [aufklarer/Higgs-TTS-3-4B-MLX-bf16 - Hugging Face](https://huggingface.co/aufklarer/Higgs-TTS-3-4B-MLX-bf16)
31. [Boson AI (Higgs Audio)](https://metavert.io/boson-ai)
32. [Boson AI](https://www.boson.ai/)
33. [Higgs TTS 3 does 102 languages, but read the licence before you sell anything](https://localaimaster.com/blog/higgs-tts-3-licence-and-vram)
34. [Shaping Opinion: Quantifying the Psychological Impact of Autonomous Multi-Agent LLM Interactions](https://arxiv.org/pdf/2609.37369)
35. [Grok 4.6 Models - Intelligence, Performance & Price Comparison](https://artificialanalysis.ai/models/releases/grok-4-6)
36. [Groq alternatives (2026): faster, more models, fine-tuning, compared](https://www.katonic.ai/blog/groq-alternatives-for-fast-inference)
37. [gpt-oss-120b (high): API Provider Performance Benchmarking & Price Analysis](https://artificialanalysis.ai/models/gpt-oss-120b/providers/prompt-options/single/medium?endpoints=parasail_gpt-oss-120b%2Camazon-bedrock_gpt-oss-120b%2Cnebius_gpt-oss-120b_base%2Cgoogle_gpt-oss-120b_vertex%2Ccompactifai_gpt-oss-120b%2Cclarifai_gpt-oss-120b%2Cazure_gpt-oss-120b%2Cfireworks_gpt-oss-120b%2Cdeepinfra_gpt-oss-120b%2Cnovita_gpt-oss-120b%2Cgmi_gpt-oss-120b%2Ctogetherai_gpt-oss-120b)
38. [Cerebras Pricing 2026: Actual Rate Limits, $/MTok & Enterprise Tiers](https://www.morphllm.com/cerebras-pricing)
39. [GPT-6 Luna (low) - Intelligence, Performance & Price Analysis](https://artificialanalysis.ai/models/gpt-6-luna-low)
40. [Grok 4.20 0309 v2 (non-reasoning) - Intelligence, Performance & Price Analysis](https://artificialanalysis.ai/models/grok-4-20-non-reasoning)
41. [Claude 4.5 Haiku Models - Intelligence, Performance & Price Comparison](https://artificialanalysis.ai/models/claude-4-5-haiku)
42. [Claude Haiku 5.5 vs Haiku 4.5: What Changes When You Upgrade](https://vandatateam.com/blog/claude-haiku-5-5-vs-haiku-4-5)
43. [Gemini 3 Flash (non-reasoning): API Provider Performance Benchmarking & Price Analysis](https://artificialanalysis.ai/models/gemini-3-flash/providers)
44. [Gemini 3 Flash Preview Models - Intelligence, Performance & Price Comparison | Artificial Analysis](https://artificialanalysis.ai/models/gemini-3-flash)
45. [Fastest AI inference API in 2026: 30 days of latency data for Groq, Cerebras, SambaNova and 43 more, from 3 regions - DEV Community](https://dev.to/max_bob/fastest-ai-inference-api-in-2026-30-days-of-latency-data-for-groq-cerebras-sambanova-and-43-386k)
46. [Cerebras vs Groq in 2026: Speed, Price, Models Compared](https://www.deai.org/news/cerebras-vs-groq)
47. [AI Model Latency Benchmarks 2026: Time to First Token](https://www.digitalapplied.com/blog/ai-model-latency-benchmarks-2026-ttft-throughput)
48. [Gemini 3.5 Flash-Lite Review: Price, Speed & Benchmarks](https://www.buildfastwithai.com/blogs/gemini-3-5-flash-lite-review-price-benchmarks)
49. [Gemini 3.5 Flash-Lite - Dataconomy](https://dataconomy.com/ai-models/gemini-3-5-flash-lite/)
50. [RunPod Pricing (2026-2027): GPU Cost per Hour](https://aistackguides.com/blog/runpod-pricing-2026)
51. [Runpod Review (2026): Pricing & Alternatives](https://www.stork.ai/en/runpod)
52. [RX 9070 XT for AI: 16 GB VRAM, ROCm Support (2026)](https://www.aquanode.io/blog/rx-9070-xt-for-ai)
53. [RX 9070 XT for Local LLM (2026): ROCm Support Is Real](https://openclawdc.com/blog/rx-9070-xt-local-llm/)
54. [ROCm vs Vulkan for AMD Local LLM Hosting: 2026 Guide - DEV Community](https://dev.to/rosgluk/rocm-vs-vulkan-for-amd-local-llm-hosting-2026-guide-5c70)
55. [GitHub - ivangotoy/llama-server-rdna4-vulkan: llama-server Vulkan vs vLLM ROCm benchmark on AMD RX 9070 XT (RDNA4/gfx1201), 62 vs 48 t/s](https://github.com/ivangotoy/llama-server-rdna4-vulkan)
56. [Best AMD GPUs for Local LLMs: ROCm, VRAM and Price per GB](https://computingforgeeks.com/best-amd-gpu-for-local-llm/)
57. [transcribe.cpp/docs/models/smart-turn-v3.2.md at main, handy-computer/transcribe.cpp, GitHub](https://github.com/handy-computer/transcribe.cpp/blob/main/docs/models/smart-turn-v3.2.md)
58. [GitHub - pipecat-ai/smart-turn](https://github.com/pipecat-ai/smart-turn)
59. [Evalgent - End of Turn Detection Voice Agent: Flux, Silero, Models](https://www.evalgent.com/blog/end-of-turn-detection-flux-silero-turn-detector)
60. [No One Model Catches Every Harm: Benchmarking Content](https://arxiv.org/pdf/2608.21775)
61. [Opir: Efficient Multi-Task Safety Classification for Toxicity, Jailbreaks, Hate Speech, and Harmful Content](https://arxiv.org/pdf/2605.29659)
62. [Eleven V4 And Eleven V4 Turbo Text To Speech Models](https://elevenlabs.io/v4)
63. [bosonai/higgs-tts-3-4b - Hugging Face](https://huggingface.co/bosonai/higgs-tts-3-4b)
64. [Word-timestamp mode: force_complete after a text transform writes the TTS markup to the context and drops the words already spoken, Issue #6819, pipecat-ai/pipecat](https://github.com/pipecat-ai/pipecat/issues/6819)
65. [fix(context): preserve original text when force-completing transformed TTS by laoyyu, Pull Request #6855, pipecat-ai/pipecat](https://github.com/pipecat-ai/pipecat/pull/6855)
66. [Real-Time Voice Agents: TEN vs Pipecat vs LiveKit Agents](https://builderai.tools/blog/building-voice-agents-ten-pipecat-livekit)
67. [TTS text that was never spoken is appended to the LLM context, and a silent websocket reconnect surfaces no ErrorFrame, Issue #5305, pipecat-ai/pipecat](https://github.com/pipecat-ai/pipecat/issues/5305)
68. [GitHub - moeru-ai/airi: Self hosted, you-owned Grok Companion, a container of souls of waifu, cyber livings to bring them into our worlds, wishing to achieve Neuro-sama's altitude. Capable of realtime voice chat, Minecraft, Factorio playing. Web / macOS / Windows supported.](https://github.com/moeru-ai/airi)
69. [Open Source Project of the Day (#169): AIRI, Self-Hosted AI VTuber That Actually Plays Minecraft](https://home.wonlab.top/en/blog/open-source-projects/169-airi)
70. [Neuro-sama - LLM Agent Research](https://lin-guanguo.github.io/llm-memory-research/neuro-sama.research/)
71. [Neuro-sama](https://en.wikipedia.org/wiki/Neuro-sama)
72. [Neuro-sama](https://neurosama.fandom.com/wiki/Neuro-sama)
73. [Neuro-sama](https://virtualyoutuber.fandom.com/wiki/Neuro-sama)
74. [Neuro-sama (Streamer) - The Neuro-sama ARG Wiki](<https://neuroarg.miraheze.org/wiki/Neuro-sama_(Streamer)>)
75. [Waiting on Microsft Azure Ashley to Unlock speaking styles](https://learn.microsoft.com/en-gb/answers/questions/1163176/waiting-on-microsft-azure-ashley-to-unlock-speakin)
76. [AI VTuber: How Believable AI Streamers Actually Work (2026), kyndred](https://getkyndred.com/blog/ai-vtuber)
77. [Project Overview](http://docs.llmvtuber.com/en/docs/intro/)
78. [GitHub - Open-LLM-VTuber/Open-LLM-VTuber: Talk to any LLM with hands-free voice interaction, voice interruption, and Live2D avatar running locally across platforms](https://github.com/Open-LLM-VTuber/Open-LLM-VTuber)
79. [github.com](https://github.com/kimjammer/Neuro)
80. [Deepgram Flux TTS: Interrupt is sent without playback_offset, so SpeechInterrupted never carries text_spoken, Issue #5605, pipecat-ai/pipecat](https://github.com/pipecat-ai/pipecat/issues/5605)
81. [Interruption loses played TTS text from assistant context (InterruptionFrame overtakes released TTSTextFrames + transport queue drop), bot repeats itself, Issue #4996, pipecat-ai/pipecat](https://github.com/pipecat-ai/pipecat/issues/4996)
82. [LLM Guardrails in Production: Security & Safety](https://www.gmicloud.ai/en/blog/llm-guardrails-in-production-content-filtering-jailbreak-detection-and-why-guardrails-alone-are-not-enough)
83. [bosonai/higgs-audio-v3-tts-4b - Hugging Face](https://huggingface.co/bosonai/higgs-audio-v3-tts-4b)
