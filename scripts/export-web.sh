#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
./scripts/build-web.sh
cargo build -p engine_cli --locked
target/debug/engine export --project . --scene "${1:-examples/physics.scene.json}" --web web --output "${2:-dist}"
