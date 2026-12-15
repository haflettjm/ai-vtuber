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
