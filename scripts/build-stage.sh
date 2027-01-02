#!/bin/sh
# Build Nova's 3D stage from theater/ into stage/. Run from the repository root.
set -e
cd "$(dirname "$0")/.."
node="podman run --rm --userns keep-id -e HOME=/tmp -e CI=1 -e TAURI_ENV_PLATFORM=linux -e VITE_EMAGE_BASE=/emage -e VITE_EMAGE_BASE_PROD=/emage -e VITE_ORT_WASM_BASE_PROD=/wasm/ -v $PWD/theater:/w -w /w docker.io/library/node:22"
[ -d theater/node_modules ] || $node sh -c 'npx --yes pnpm@10 install --frozen-lockfile'
$node node node_modules/vite/bin/vite.js build
rm -rf stage.new
cp -a theater/dist/client stage.new
cd stage.new
rm -rf vrm/xiaochun_base.vrmbase vrm/addons vrm/motion/raw previews docs og.jpg llms*.txt auth.md sitemap.xml robots.txt chalkboard.html live-bench.html _headers index.html
mkdir -p emage wasm
cp ../theater/runtime/emage/*.onnx emage/
cp ../theater/runtime/wasm/* wasm/
cp ../theater/LICENSE LICENSE-project-xiaochun.txt
cp ../theater/packages/emage-onnx/LICENSE-APACHE-2.0 ../theater/packages/emage-onnx/NOTICE emage/
cd ..
mkdir -p stage
find stage -mindepth 1 -delete
cp -a stage.new/. stage/
rm -rf stage.new
echo "Stage built: $(du -sh stage | cut -f1)"
