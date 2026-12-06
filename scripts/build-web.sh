#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

profile=release
artifact_dir=wasm-release
if [[ "${1:-}" == "--dev" ]]; then
  profile=debug
  artifact_dir=debug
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

if [[ "$profile" == "release" ]]; then
  cargo build --locked -p engine_web --target wasm32-unknown-unknown --features webgl --profile wasm-release
else
  cargo build --locked -p engine_web --target wasm32-unknown-unknown --features webgl
fi
target_dir="${CARGO_TARGET_DIR:-target}"
bindgen_args=(--target web --out-dir web/pkg)
if [[ "$profile" == "release" ]]; then
  bindgen_args+=(--remove-name-section)
fi
"$bindgen" "$target_dir/wasm32-unknown-unknown/$artifact_dir/engine_web.wasm" "${bindgen_args[@]}"
if [[ "$profile" == "release" ]] && command -v wasm-opt >/dev/null 2>&1; then
  if wasm-opt -Os \
    --enable-bulk-memory \
    --enable-nontrapping-float-to-int \
    --enable-sign-ext \
    --enable-mutable-globals \
    --enable-reference-types \
    --enable-multivalue \
    -o web/pkg/engine_web_bg.wasm.opt \
    web/pkg/engine_web_bg.wasm; then
    mv web/pkg/engine_web_bg.wasm.opt web/pkg/engine_web_bg.wasm
  else
    rm -f web/pkg/engine_web_bg.wasm.opt
    echo "Warning: wasm-opt failed; keeping wasm-bindgen output." >&2
  fi
fi
echo "Built web/pkg ($profile, WebGPU + WebGL2). Run: cargo engine serve --project . --port 4180 --web web"
