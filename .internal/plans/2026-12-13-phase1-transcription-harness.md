## Rust migration mapping

> **Historical notice:** The plan body below describes the initial Python 3.14 / `faster-whisper` prototype and is kept for historical context only. The codebase is now 100% Rust (using `whisper-rs` on Vulkan GPU and `ort` for CPU Silero VAD). See [docs/ARCHITECTURE.md](../../docs/ARCHITECTURE.md) for the current system.

| Original Python plan path | Current Rust path | Notes |
|---|---|---|
| `pyproject.toml` | `Cargo.toml` | Rust crate `vtuber` (edition 2024) |
| `src/vtuber/__init__.py` | `src/lib.rs` | Library module exports |
| `src/vtuber/events.py` | `src/events.rs` | `Event`, `Bus`, and event constants |
| `src/vtuber/eventlog.py` | `src/eventlog.rs` | JSONL writer/reader (`runs/<session>.jsonl`) |
| `src/vtuber/state.py` | `src/state.rs` | `ConversationState` |
| `src/vtuber/config.py` | `src/config.rs` | Loads `config.toml` |
| `src/vtuber/audio/__init__.py`, `src/vtuber/audio/source.py` | `src/audio.rs` | `Source::{Mic, File}`, `list_mics`, `read_file` |
| `src/vtuber/audio/vad.py` | `src/vad.rs`, `src/session.rs` | `SileroVad`, `Segmenter`; session loop in `session.rs` |
| `src/vtuber/asr/__init__.py`, `src/vtuber/asr/transcriber.py` | `src/asr.rs` | `WhisperEngine`, `Transcriber` |
| `src/vtuber/listen.py` (`python -m vtuber.listen`) | `src/bin/listen.rs`, `src/session.rs` | `cargo run --release --locked --bin listen` |
| `tests/test_*.py`, `tests/conftest.py` | `src/*.rs` (`#[cfg(test)]`), `tests/real_audio.rs` | Unit tests inline; espeak + GPU integration in `tests/real_audio.rs` |

---

# Phase 1: Transcription Harness: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use beads-superpowers:executing-plans to implement this plan task-by-task. Each Task becomes a bead (`bd create -t task --parent <epic-id>`). Steps within tasks use checkbox (`- [ ]`) syntax for human readability.

**Goal:** Talk into the mic and see live partial transcripts while talking and a final transcript when done, with every event written to a replayable JSONL log.

**Architecture:** An asyncio `EventBus` carries timestamped events. A mic source (`pw-record` subprocess) yields 32 ms frames; a streaming Silero VAD turns frames into `voice_start` / `voice_end`; a transcriber runs faster-whisper on the current utterance for `partial_text` every ~0.7 s and `final_text` at `voice_end`. A `ConversationState` and a JSONL `EventLog` subscribe to the bus. See `docs/ARCHITECTURE.md`.

**Tech Stack:** Python 3.14, asyncio, numpy, faster-whisper 1.2.1 (CTranslate2, CPU int8), its bundled Silero VAD v6 ONNX via onnxruntime, PipeWire `pw-record`, pytest + pytest-asyncio, espeak-ng (test audio only).

## Global Constraints

- Audio format everywhere inside the app: 16 kHz, mono, float32 in [-1, 1]; frame = 512 samples (32 ms).
- Parts never call each other; they publish/subscribe on the bus.
- Whisper runs on CPU (`device="cpu"`, `compute_type="int8"`) to keep VRAM for Orpheus.
- Slow work (Whisper) runs in a thread executor; the event loop never blocks on it.
- `runs/` and `.venv/` are git-ignored. No secrets in this phase.
- Do not commit unless the user asks (repo CLAUDE.md, conservative profile).

---

### Task 1: Project scaffold, events, event log, state

**Files:**
- Create: `pyproject.toml`, `src/vtuber/__init__.py`, `src/vtuber/events.py`, `src/vtuber/eventlog.py`, `src/vtuber/state.py`
- Modify: `.gitignore` (add `.venv/`, `runs/`, `__pycache__/`, `*.egg-info/`, `.pytest_cache/`)
- Test: `tests/test_events.py`, `tests/test_eventlog.py`, `tests/test_state.py`

**Interfaces (Produces):**
- `Event(type: str, data: dict = {}, t: float = monotonic(), wall: float = time())`, frozen dataclass; `Event.to_json() -> str`, `Event.from_json(s) -> Event`.
- `EventBus.subscribe(types: set[str] | None = None, maxsize=0) -> asyncio.Queue[Event]` (None = all types); `EventBus.publish(e: Event) -> None` (non-blocking, fan-out); `EventBus.close()` puts `None` sentinel in every queue.
- Event types for this phase (constants in `events.py`): `VOICE_START`, `VOICE_END`, `PARTIAL_TEXT` (`data={"text", "utterance_id"}`), `FINAL_TEXT` (`data={"text", "utterance_id", "audio_seconds", "asr_seconds"}`), `SESSION_START`, `SESSION_END`, `ERROR` (`data={"where","message"}`).
- `EventLog(path: Path)`: `async run(queue)` writes one JSON line per event, flushes each line; `EventLog.read(path) -> list[Event]`.
- `ConversationState`: fields `user_speaking: bool`, `utterance_id: int | None`, `partial_text: str`, `finals: list[str]`; `apply(e: Event) -> None`.

**Acceptance Criteria:**
- Two subscribers both receive every published event; a typed subscriber receives only its types.
- Events written by `EventLog` and read back are equal to the originals.
- `ConversationState` follows voice_start → partials → voice_end → final_text correctly.

- [ ] Step 1: Write failing tests for bus fan-out/filtering, log round-trip, state transitions.
- [ ] Step 2: Run `.venv/bin/pytest -q` → FAIL (modules missing).
- [ ] Step 3: Implement the three modules.
- [ ] Step 4: Run `.venv/bin/pytest -q` → PASS.

### Task 2: Config and audio sources

**Files:**
- Create: `src/vtuber/config.py`, `config.toml`, `src/vtuber/audio/__init__.py`, `src/vtuber/audio/source.py`
- Test: `tests/test_audio_source.py`, `tests/conftest.py` (espeak-ng fixture writing a 16 kHz WAV)

**Interfaces (Produces):**
- `Config` dataclass loaded by `load_config(path="config.toml")` with sections `audio` (`device: str | None`, `sample_rate=16000`, `frame_samples=512`), `vad` (`start_prob=0.5`, `end_prob=0.35`, `start_frames=3`, `end_ms=700`, `preroll_ms=300`), `asr` (`model="small.en"`, `partial_interval_s=0.7`, `beam_size=1`, `cpu_threads=8`).
- `FileSource(path, frame_samples=512)`: async iterator of `np.ndarray[float32]` frames; resamples to 16 kHz with ffmpeg if needed; `realtime: bool` option sleeps 32 ms per frame.
- `MicSource(device: str | None, frame_samples=512)`: async iterator; runs `pw-record --rate 16000 --channels 1 --format s16 [--target device] -`, converts s16 → float32; `close()` terminates the process.
- `list_mics() -> list[str]` from `pactl list short sources` (non-monitor).

**Acceptance Criteria:**
- `FileSource` on an espeak WAV yields frames of exactly 512 samples (last one zero-padded), float32, total length ≈ file length.
- `MicSource` starts and yields frames on this machine (manual check in Task 5; unit test skips if `pw-record` is missing).

### Task 3: Streaming VAD and utterance segmenter

**Files:**
- Create: `src/vtuber/audio/vad.py`
- Test: `tests/test_vad.py`

**Interfaces (Produces):**
- `SileroStream()`: `prob(frame: np.ndarray) -> float`. Keeps a rolling 8-frame window, runs faster-whisper's `SileroVADModel` (`get_vad_model()`), returns the last chunk's probability.
- `Segmenter(cfg.vad, prob_fn, frame_ms=32)`: `push(frame) -> list[tuple[str, np.ndarray|None]]` returning `("start", None)`, `("end", utterance_audio)`; keeps `preroll_ms` of audio before the start; `current_audio() -> np.ndarray` while speaking.
- `async run_vad(source, bus, segmenter)`: publishes `VOICE_START` / `VOICE_END` (with `utterance_id`, `duration_s`) and hands audio to the transcriber via `segmenter.current_audio()` / the end payload.

**Acceptance Criteria:**
- With a scripted `prob_fn`, start fires only after `start_frames` speech frames, end only after `end_ms` of low probability; brief dips shorter than `end_ms` do not end the utterance.
- On espeak speech padded with 1 s silence on both sides, real Silero produces exactly one start/end pair and the utterance audio covers the speech.

### Task 4: Transcriber (partial + final)

**Files:**
- Create: `src/vtuber/asr/__init__.py`, `src/vtuber/asr/transcriber.py`
- Test: `tests/test_transcriber.py`

**Interfaces (Consumes):** `EventBus`, events from Task 1, `Segmenter.current_audio()` from Task 3.
**Produces:**
- `Transcriber(model, cfg.asr, executor)` where `model` has `transcribe(audio, **kw) -> (segments, info)` (faster-whisper shape; a fake in unit tests).
- `async on_voice_start(utterance_id, audio_getter)`: starts a partial loop every `partial_interval_s`, skipping a tick if the previous partial is still running; publishes `PARTIAL_TEXT` only when the text changed.
- `async on_voice_end(utterance_id, audio)`: cancels the partial loop, transcribes the whole utterance, publishes `FINAL_TEXT` with `audio_seconds` and `asr_seconds`. Empty text → no `FINAL_TEXT`, publishes nothing.
- Errors in the model publish `ERROR` and never crash the loop.

**Acceptance Criteria:**
- With a fake model, partials are published during speech, the final is published once at end, and no partial arrives after the final.
- With real `small.en` on an espeak WAV of "the quick brown fox jumps over the lazy dog", the final text contains "quick brown fox" (case-insensitive).

### Task 5: Listen harness CLI + live check

**Files:**
- Create: `src/vtuber/listen.py` (`python -m vtuber.listen [--device NAME] [--file WAV] [--list-mics]`)
- Test: `tests/test_listen.py` (runs the harness on an espeak WAV with `--file`, asserts a FINAL_TEXT in the log)

**Acceptance Criteria:**
- `python -m vtuber.listen --file x.wav` writes `runs/<timestamp>.jsonl` containing SESSION_START, VOICE_START, ≥0 PARTIAL_TEXT, VOICE_END, FINAL_TEXT, SESSION_END.
- Live: the user talks into their mic and sees partial text updating in place and a final line per utterance; Ctrl+C exits cleanly and the log is complete.
- Latency printed per final: speech end → final text, target under 1.0 s for a 5 s utterance with `small.en`.
