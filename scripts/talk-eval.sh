#!/usr/bin/env bash
# Runs the fixed talk scenes on two versions of Nova with the same model and shows both tables.
#   scripts/talk-eval.sh [commit before, default 526e1d8]
# Settings, all optional except the model: NOVA_EVAL_URL, NOVA_EVAL_MODEL, NOVA_EVAL_KEY_ENV (the NAME of
# the variable that holds the key), NOVA_EVAL_ONE_SYSTEM=1, NOVA_EVAL_ROUNDS, CARGO_TARGET_DIR.
# It uses new temporary memories only, never the ones of the running Nova.
set -euo pipefail
here=$(cd "$(dirname "$0")/.." && pwd)
base=${1:-526e1d8}
: "${NOVA_EVAL_MODEL:?set NOVA_EVAL_MODEL, and NOVA_EVAL_URL for another server than 127.0.0.1:8080}"
work=$(mktemp -d)
trap 'git -C "$here" worktree remove --force "$work/before" 2>/dev/null || true; rm -rf "$work"' EXIT
git -C "$here" worktree add --quiet --detach "$work/before" "$base"
cp -r "$here/tests/talk_eval.rs" "$here/tests/talk_eval" "$work/before/tests/"
[ -e "$work/before/models" ] || ln -s "$here/models" "$work/before/models"
# Each version has its own build folder: in a shared one cargo takes the two checkouts for the same code.
target=${CARGO_TARGET_DIR:-$here/target}
run() { # name, folder, build folder
  (cd "$2" && CARGO_TARGET_DIR=$3 cargo test --locked --no-default-features --test talk_eval -- --ignored --nocapture --exact scenes_on_a_model) > "$work/$1.log" 2>&1 \
    || { tail -40 "$work/$1.log"; exit 1; }
}
echo "before ($base) ..."; run before "$work/before" "$target/talk-eval-before"
echo "after ..."; run after "$here" "$target"
for v in before after; do echo; echo "######## $v"; sed -n '/^-- /,/^test /p' "$work/$v.log" | grep -v '^test '; done
echo; echo "######## before | after"
paste -d '|' <(sed -n '/^== all scenes/,/^test /p' "$work/before.log" | grep -v '^test ') <(sed -n '/^== all scenes/,/^test /p' "$work/after.log" | grep -v '^test ' | cut -c45-)
