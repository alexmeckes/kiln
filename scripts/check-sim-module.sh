#!/usr/bin/env bash
# Builds the Wasm simulation module and proves it is the same simulation as the
# natively linked one: identical state_hash() after every tick, equal snapshots,
# and checkpoints that restore across the boundary in both directions.
# Prototype scope and limits: docs/wasm-simulation-module.md.
set -euo pipefail
cd "$(dirname "$0")/.."

# The module is plain wasm32-unknown-unknown with no wasm-bindgen step.
cargo build -p engine_sim_module --target wasm32-unknown-unknown \
  --profile wasm-release --locked -j2

module="${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/wasm-release/engine_sim_module.wasm"
export KILN_SIM_MODULE="$PWD/$module"
case "$module" in /*) export KILN_SIM_MODULE="$module" ;; esac

# Release: the interpreter is far too slow unoptimized to be a useful check.
cargo test -p engine_sim_host --release --locked -j2
cargo test -p engine_sim_host --release --locked -j2 --test parity -- --ignored

if [ "${1:-}" = "--measure" ]; then
  for scene in examples/arena.scene.json examples/physics.scene.json; do
    cargo run -p engine_sim_host --release --locked -j2 \
      --example sim_module_overhead -- "$KILN_SIM_MODULE" "$scene" 600
  done
fi
