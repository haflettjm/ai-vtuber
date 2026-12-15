#!/usr/bin/env bash
# Polydancer (CC0). See docs/AVATAR-MODEL.md for provenance.
set -euo pipefail
cd "$(dirname "$0")/.."

url='https://arweave.net/jPOg-G0MPH55ZQmamFhT9f8cHn-hjeAQ0mRO5gWeKMQ'
sha256='9bc28f2f2ab9d20aaa0da6c7b272a3f2363058414362bbfc176713c4585e4244'
out=assets/avatars/default.vrm

verify() {
  printf '%s  %s\n' "$sha256" "$1" | sha256sum --check --status
}

mkdir -p assets/avatars
if [[ -f "$out" ]] && verify "$out"; then
  echo "$out already verified"
  exit 0
fi

tmp=$(mktemp "$out.XXXXXXXX")
trap 'rm -f -- "$tmp"' EXIT
curl --fail --location --proto '=https' --retry 3 --max-time 120 --show-error --silent -o "$tmp" "$url"
verify "$tmp" || { echo 'Avatar SHA-256 mismatch; not installed' >&2; exit 1; }
mv -f -- "$tmp" "$out"
echo "Saved verified avatar to $out"
