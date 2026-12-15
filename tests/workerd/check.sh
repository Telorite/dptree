#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export CARGO_TARGET_DIR="$scratch/target"

cargo build --locked --release --target wasm32-unknown-unknown
cp config.capnp worker.mjs "$scratch/"
cp "$CARGO_TARGET_DIR/wasm32-unknown-unknown/release/dptree_workerd_probe.wasm" "$scratch/probe.wasm"
npm ci --ignore-scripts --no-audit --no-fund
./node_modules/.bin/workerd test "$scratch/config.capnp"
