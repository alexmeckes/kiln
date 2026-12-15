#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

profile=release
artifact_dir=wasm-release
mode=full
for arg in "$@"; do
  case "$arg" in
    --dev)
      profile=debug
      artifact_dir=debug
      ;;
    --2d)
      mode=2d
      ;;
    --2d-webgpu)
      mode=2d-webgpu
      ;;
    *)
      echo "Usage: scripts/build-web.sh [--dev] [--2d | --2d-webgpu]" >&2
      exit 2
      ;;
  esac
done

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

cargo_args=(build --locked -p engine_web --target wasm32-unknown-unknown)
case "$mode" in
  full)
    cargo_args+=(--features webgl)
    mode_label="WebGPU + WebGL2"
    ;;
  2d)
    cargo_args+=(--no-default-features --features physics2d,webgpu,webgl)
    mode_label="2D-only, WebGPU + WebGL2"
    ;;
  2d-webgpu)
    cargo_args+=(--no-default-features --features physics2d,webgpu)
    mode_label="2D-only, WebGPU-only"
    ;;
esac
if [[ "$profile" == "release" ]]; then
  cargo_args+=(--profile wasm-release)
fi
cargo "${cargo_args[@]}"
target_dir="${CARGO_TARGET_DIR:-target}"
bindgen_args=(--target web --out-dir web/pkg)
if [[ "$profile" == "release" ]]; then
  bindgen_args+=(--remove-name-section)
fi
"$bindgen" "$target_dir/wasm32-unknown-unknown/$artifact_dir/engine_web.wasm" "${bindgen_args[@]}"
if [[ "$profile" == "release" ]] && command -v wasm-opt >/dev/null 2>&1; then
  if wasm-opt -Oz \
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
echo "Built web/pkg ($profile, $mode_label). Run: cargo engine serve --project . --port 4180 --web web"
