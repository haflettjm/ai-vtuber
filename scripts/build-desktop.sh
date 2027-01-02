#!/bin/sh
# Build the desktop app from theater/src-tauri into desktop-app/. Run from the repository root.
# Nothing is installed on the computer: the compiler and the libraries live in a container image.
set -e
cd "$(dirname "$0")/.."
. /etc/os-release
image=localhost/nova-desktop-build:$VERSION_ID
podman image exists "$image" || podman build --build-arg "FEDORA=$VERSION_ID" -t "$image" -f theater/src-tauri/Containerfile theater/src-tauri
run="podman run --rm --security-opt label=disable -v $PWD/theater/src-tauri:/w -v nova-desktop-cargo:/root/.cargo/registry -w /w $image"
[ "$1" = check ] && { $run cargo test --locked; exit; }
$run cargo build --release --locked
rm -rf desktop-app
mkdir desktop-app
cp theater/src-tauri/target/release/project-nova-desktop desktop-app/project-nova
cp theater/src-tauri/target/release/nova-studio-desktop desktop-app/nova-studio
cp theater/src-tauri/icons/icon.png theater/LICENSE desktop-app/
cat > desktop-app/project-nova.desktop <<ENTRY
[Desktop Entry]
Type=Application
Name=Project Nova
Comment=Nova on your desktop
Exec="$PWD/desktop-app/project-nova"
Icon=$PWD/desktop-app/icon.png
Categories=AudioVideo;
Terminal=false
ENTRY
cat > desktop-app/nova-studio.desktop <<ENTRY
[Desktop Entry]
Type=Application
Name=Nova Studio
Comment=Nova Studio desktop app
Exec="$PWD/desktop-app/nova-studio"
Icon=$PWD/desktop-app/icon.png
Categories=AudioVideo;
Terminal=false
ENTRY
echo "Built: $PWD/desktop-app/project-nova and $PWD/desktop-app/nova-studio"
