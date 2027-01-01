# Performance

Re-run with `cargo run --release --bin bench -- --file <speech.wav> --models a,b --threads 4,8,16`.
CPU-only numbers need `--no-default-features`.

## Whisper, 2026-12-13

Machine: RX 9070 XT (Vulkan, RADV), 32 CPU threads. Clip: 8.74 s of speech. 5 runs after 1 warm-up.
"Speed" is Whisper time ÷ audio length (lower is better; 0.10× = ten times faster than real time).

| Model | Backend | Threads | Median | Speed |
|---|---|---|---|---|
| tiny.en | CPU | 16 | 0.170 s | 0.02× |
| base.en | CPU | 16 | 0.346 s | 0.04× |
| base.en-q5_1 | CPU | 16 | 0.319 s | 0.04× |
| small.en | CPU | 16 | 1.133 s | 0.13× |
| small.en-q8_0 | CPU | 24 | 0.905 s | 0.10× |
| small.en-q5_1 | CPU | 16 | 1.048 s | 0.12× |
| tiny.en | GPU | 4 | 0.033 s | 0.00× |
| base.en | GPU | 4 | 0.045 s | 0.01× |
| small.en | GPU | 4 | 0.086 s | 0.01× |
| small.en-q8_0 | GPU | 4 | 0.084 s | 0.01× |
| **large-v3-turbo-q5_0** | **GPU** | 4 | **0.179 s** | **0.02×** |

**Chosen:** large-v3-turbo-q5_0 on the GPU: the most accurate model, still 5× faster than
small.en on the CPU. More CPU threads stop helping past 16. Quantizing helps little on CPU.

## Latency budget for one transcript

| Step | Time | Tunable |
|---|---|---|
| Silence wait before deciding you stopped | 480 ms in `config.toml` | `vad.end_ms` |
| Whisper final pass (5-9 s of speech) | ~0.2 s | model choice |
| Queue wait (a partial still running) | 0-0.2 s | partial interval |
| VAD per 32 ms frame | see window | -- |

These numbers are only for the transcript. After it, Nova waits up to `brain.turn_gap_ms` in case
someone goes on. Smart Turn and the operator shorten that wait when the sentence was finished.

## Local Qwen4-35B-A3B-Uncensored Q4_K_M, 2026-12-14

Machine: RX 9070 XT (ROCm gfx1201), `llama.cpp` `a1029209`.
Artifact: Q4_K_M GGUF at 36.08 GB (33.6 GiB; about 13.4 GiB is a lookup embedding and real compute weights are about 20 GiB, so MoE experts split between GPU and CPU), plus a 0.90 GB `mmproj`.

Recommended server command (wrapped by `scripts/start-local-brain.sh` with modes `chat`, `vr`, `status`, `stop`):
```sh
HSA_ENABLE_SDMA=1 llama-server -m ~/models/Qwen4-35B-A3B-Uncensored.Q4_K_M.gguf --host 127.0.0.1 --port 8080 -c 16384 -ngl 99 --n-cpu-moe 24 -fa on --jinja
```

Measured numbers:
- `--n-cpu-moe 24`: 13.0 GB VRAM, 32 tok/s generation; Speaker TTFT about 160 ms typical (first request 840 ms), first sentence 510 to 1980 ms, total 1.45 to 3.0 s.
- `--n-cpu-moe 99`: 5.2 GB VRAM, 27 to 28 tok/s generation, TTFT 190 to 1270 ms.
- `llama-bench`: `pp512` 994 t/s, `tg128` 32.0 t/s.
- Thinker (`reasoning_effort = "low"`, 1727 prompt tokens): TTFT 2.5 to 3.1 s, 34 to 37 t/s (tested with a 400-token cap where output was truncated, so board JSON validity at higher caps is unverified; `listen` now gives the Thinker 900 tokens, or 4000 when it reasons).
- Qualitative: banter stayed in character, and refusal probes were answered (the ablation survived Q4_K_M). Run log: `~/models/Qwen4-35B-A3B-Uncensored.Q4_K_M.README.txt`.
