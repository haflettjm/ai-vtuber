#!/usr/bin/env bash
# Downloads local speech/avatar models into ./models (git-ignored).
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p models

if [[ "${1:-}" == "neurosync" ]]; then
  mkdir -p models/neurosync
  BASE="https://huggingface.co/Sky-Kim/com.sky.sentis.neurosync/resolve/main/Models"
  for name in audio_feature_extractor.onnx neurosync.onnx; do
    OUT="models/neurosync/${name}"
    if [[ -f "$OUT" ]]; then
      echo "$OUT already present"
      continue
    fi
    curl -L --fail --progress-bar -o "${OUT}.part" "${BASE}/${name}"
    mv "${OUT}.part" "$OUT"
    echo "saved $OUT"
  done
  exit 0
fi

if [[ ! -f models/silero_vad.onnx ]]; then
  curl -L --fail --progress-bar -o models/silero_vad.onnx \
    "https://github.com/snakers4/silero-vad/raw/master/src/silero_vad/data/silero_vad.onnx"
fi
if [[ ! -f models/smart-turn-v3.2-cpu.onnx ]]; then
  SMART_TURN_REV=f766f81d3cfdf7737ac64aad813d91bbfd56bf93
  SMART_TURN_SHA=2bb026316b14a660486a75b1733cd3fbab8c2fd0314dc9af7be49f8cca967e4f
  curl -L --fail --progress-bar -o models/smart-turn-v3.2-cpu.onnx.part \
    "https://huggingface.co/pipecat-ai/smart-turn-v3/resolve/${SMART_TURN_REV}/smart-turn-v3.2-cpu.onnx"
  echo "${SMART_TURN_SHA}  models/smart-turn-v3.2-cpu.onnx.part" | sha256sum -c -
  mv models/smart-turn-v3.2-cpu.onnx.part models/smart-turn-v3.2-cpu.onnx
fi
if [[ ! -f models/ced-tiny-audio-tagging.onnx ]]; then
  # CED-tiny sound tagger (Apache-2.0): hears laughter and cheering.
  CED_REV=ace276d29dd0bb3f3517b0fa8cf300738c409019
  CED_SHA=3890f227660be71886ff48633d11a731993e0206db8a486781412c28a0873435
  curl -L --fail --progress-bar -o models/ced-tiny-audio-tagging.onnx.part \
    "https://huggingface.co/mispeech/ced-tiny/resolve/${CED_REV}/model.onnx"
  echo "${CED_SHA}  models/ced-tiny-audio-tagging.onnx.part" | sha256sum -c -
  mv models/ced-tiny-audio-tagging.onnx.part models/ced-tiny-audio-tagging.onnx
fi
if [[ ! -f models/ecapa-any-length.onnx ]]; then
  curl -L --fail --progress-bar -o models/ecapa-any-length.onnx.part \
    "https://huggingface.co/kenrunio/transcriber-speaker-onnx/resolve/main/ecapa-any-length.onnx"
  mv models/ecapa-any-length.onnx.part models/ecapa-any-length.onnx
fi
MODEL="${1:-large-v3-turbo-q5_0}"
OUT="models/ggml-${MODEL}.bin"
if [[ -f "$OUT" ]]; then echo "$OUT already present"; exit 0; fi
curl -L --fail --progress-bar -o "$OUT.part" \
  "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-${MODEL}.bin"
mv "$OUT.part" "$OUT"
echo "saved $OUT"
