#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

profile=release
profile_flag=--release
if [[ "${1:-}" == "--dev" ]]; then
  profile=debug
  profile_flag=
elif [[ $# -gt 0 ]]; then
  echo "Usage: scripts/build-web.sh [--dev]" >&2
  exit 2
fi

executable_suffix=
case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*) executable_suffix=.exe ;;
esac
bindgen="${WASM_BINDGEN:-$PWD/.tools/bin/wasm-bindgen$executable_suffix}"
if [[ ! -x "$bindgen" ]]; then
  echo "Installing the workspace's pinned wasm-bindgen CLI (local .tools directory)."
  cargo install wasm-bindgen-cli --version 0.2.129 --locked --root .tools
fi
if [[ "$("$bindgen" --version)" != "wasm-bindgen 0.2.129" ]]; then
  echo "Expected wasm-bindgen 0.2.129; set WASM_BINDGEN to the matching executable." >&2
  exit 1
fi

if [[ -n "$profile_flag" ]]; then
  cargo build --locked -p engine_web --target wasm32-unknown-unknown --features webgl "$profile_flag"
else
  cargo build --locked -p engine_web --target wasm32-unknown-unknown --features webgl
fi
"$bindgen" "target/wasm32-unknown-unknown/$profile/engine_web.wasm" --target web --out-dir web/pkg
echo "Built web/pkg ($profile, WebGPU + WebGL2). Run: cargo engine serve --project . --port 4180 --web web"
