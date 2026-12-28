#!/usr/bin/env bash
# Phone bring-up environment (SPK-1). Source it from zsh or bash, from any engine worktree:
#     . scripts/mobile/env.sh
# It exports the Android, iOS and build settings (a value already set in the shell wins for ANDROID_HOME,
# ANDROID_NDK_HOME, JAVA_HOME, WASM_BINDGEN, HL, SIM_UDID, HK_SIM_UDID, AVD and the sccache names), the
# hk_* helpers (defined, never run here), and ENGINE_ANDROID_BUILD_TOOLS / ENGINE_ANDROID_PLATFORM: the
# highest installed build-tools >= 35.0.0 and platform >= android-35 (scripts/mobile/android_sdk.py).
# It installs nothing.
# Optional tools are looked for under $HK_ROOT; unset, under a parent folder holding plan/heavy_lock.py,
# else under the repository root. HL (a lock script that serializes heavy jobs) stays unset without one.
#     scripts/mobile/env.sh --check
# prints one line per prerequisite, `ok: ...` or `missing: ... -- <how to fix it>`, and exits 1 if any is
# missing. Also works as `. scripts/mobile/env.sh --check`.

if [ -n "${BASH_VERSION:-}" ]; then _hk_self="${BASH_SOURCE[0]}"; elif [ -n "${ZSH_VERSION:-}" ]; then _hk_self="${(%):-%x}"; else _hk_self="$0"; fi
_hk_dir="$(cd "$(dirname "$_hk_self")" && pwd)"
_hk_repo="$(cd "$_hk_dir/../.." && pwd)"
# The tool root: $HK_ROOT, else the folder one or two levels above the repository that holds
# plan/heavy_lock.py, else the repository itself.
_hk_root="${HK_ROOT:-}"
if [ -z "$_hk_root" ]; then
  _hk_root="$_hk_repo"
  for _hk_up in ../../.. ../../../..; do
    [ -f "$_hk_dir/$_hk_up/plan/heavy_lock.py" ] && _hk_root="$(cd "$_hk_dir/$_hk_up" && pwd)" && break
  done
fi

export ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
export ANDROID_NDK_HOME="${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/29.0.14206865}"
export JAVA_HOME="${JAVA_HOME:-$HOME/Library/Java/JavaVirtualMachines/jdk-17.0.21+9/Contents/Home}"
export ADB="$ANDROID_HOME/platform-tools/adb"
for _hk_bin in "$ANDROID_HOME/platform-tools" "$HOME/.cargo/bin"; do
  case ":$PATH:" in *":$_hk_bin:"*) ;; *) PATH="$_hk_bin:$PATH" ;; esac
done
export PATH
if [ -z "${WASM_BINDGEN:-}" ]; then
  WASM_BINDGEN="$_hk_root/tools/wasm-bindgen-0.2.129/bin/wasm-bindgen"
  [ -x "$WASM_BINDGEN" ] || WASM_BINDGEN="$_hk_repo/.tools/bin/wasm-bindgen"   # the README's install location
fi
export WASM_BINDGEN
export CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0
[ -z "${HL:-}" ] && [ -f "$_hk_root/plan/heavy_lock.py" ] && HL="$_hk_root/plan/heavy_lock.py"
[ -n "${HL:-}" ] && export HL
export SIM_UDID="${SIM_UDID:-61C164D3-4E15-4F30-B277-E87E5E5BE7FE}"   # the developer's booted iPhone 17 Simulator: never boot, erase or shut down
export HK_SIM_UDID="${HK_SIM_UDID:-C9E101A0-C357-4561-8CC6-54A6AECA01AC}"   # the program's own iPhone 17 Simulator (hk_iphone17): boot it only under its device lock, never erase
export AVD="${AVD:-hk_pixel8}"                                        # the program's own lock-free test AVD (android-36 Pixel 8): start it with -no-window -no-snapshot-save
_hk_ndk_bin="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/darwin-x86_64/bin"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$_hk_ndk_bin/aarch64-linux-android26-clang"
export CC_aarch64_linux_android="$_hk_ndk_bin/aarch64-linux-android26-clang"
export CXX_aarch64_linux_android="$_hk_ndk_bin/aarch64-linux-android26-clang++"
export AR_aarch64_linux_android="$_hk_ndk_bin/llvm-ar"
export IPHONEOS_DEPLOYMENT_TARGET=16.0
export BLENDER=/Applications/Blender.app/Contents/MacOS/Blender
# The build cache, used when sccache is installed. sccache hashes every CARGO_* variable, so shells share
# cache entries only when CARGO_NET_OFFLINE matches too. A tool root outside the repository holds the cache;
# otherwise sccache keeps its own default location.
if [ -x /opt/homebrew/bin/sccache ]; then
  export RUSTC_WRAPPER="${RUSTC_WRAPPER:-/opt/homebrew/bin/sccache}"
  [ "$_hk_root" != "$_hk_repo" ] && export SCCACHE_DIR="${SCCACHE_DIR:-$_hk_root/.sccache}"
  export SCCACHE_CACHE_SIZE="${SCCACHE_CACHE_SIZE:-20G}" CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-true}"
fi

# Which build-tools and platform package-android.py and the doctor will use (an exported override wins).
_hk_choice="$(python3 "$_hk_dir/android_sdk.py" 2>/dev/null)"
_hk_value="$(printf '%s\n' "$_hk_choice" | sed -n 's/^build_tools=//p')"
[ -n "$_hk_value" ] && export ENGINE_ANDROID_BUILD_TOOLS="${ENGINE_ANDROID_BUILD_TOOLS:-$_hk_value}"
_hk_value="$(printf '%s\n' "$_hk_choice" | sed -n 's/^platform=//p')"
[ -n "$_hk_value" ] && export ENGINE_ANDROID_PLATFORM="${ENGINE_ANDROID_PLATFORM:-$_hk_value}"

# scripts/build-web.sh runs `cargo install` when wasm-bindgen is missing: never call it without this check.
hk_need_bindgen() {
  [ -x "$WASM_BINDGEN" ] && return 0
  echo "BLOCKED: wasm-bindgen 0.2.129 missing at $WASM_BINDGEN"; return 1
}
# Run in an engine worktree before Prettier or Playwright steps. It installs
# the locked npm packages from the local npm cache; the browsers are shared in ~/Library/Caches/ms-playwright.
hk_need_node() {
  [ -d node_modules/playwright ] && return 0
  npm ci --offline --no-audit --no-fund >/dev/null 2>&1 && return 0
  echo "BLOCKED: npm ci --offline failed in $(pwd)"; return 1
}
# hk_need_target aarch64-linux-android (or aarch64-apple-ios / aarch64-apple-ios-sim)
hk_need_target() {
  rustup target list --installed 2>/dev/null | grep -qx "$1" && return 0
  echo "BLOCKED: rustup target $1 not installed"; return 1
}
# hk_disk [GiB]: refuse to start a proof below the floor (default 25 GiB).
hk_disk() {
  avail=$(df -g / | awk 'NR==2 {print $4}')
  [ "$avail" -ge "${1:-25}" ] && return 0
  echo "BLOCKED disk: ${avail} GiB free, need ${1:-25}"; return 1
}
# hk_emulator_serial: print the serial of a booted emulator, or nothing.
hk_emulator_serial() {
  "$ADB" devices | awk '$1 ~ /^emulator-/ && $2 == "device" {print $1; exit}'
}
# hk_wait_emulator: wait up to 220 s for a booted emulator; prints its serial, returns 1 if none yet
# (call again in the next Bash call). Start one first with the command in scripts/mobile/README.md.
hk_wait_emulator() {
  for _ in $(seq 1 22); do
    s=$(hk_emulator_serial)
    if [ -n "$s" ] && [ "$("$ADB" -s "$s" shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" = 1 ]; then
      echo "$s"; return 0
    fi
    sleep 10
  done
  echo "emulator not booted yet" >&2; return 1
}
# hk_build CMD...: run one compile under a build-pool slot of $HL (HK_WAIT_MAX=200 for a foreground call;
# exit 75 means busy, retry), or directly when there is no $HL. Exported in bash so a wrapped `sh -c` chain can call it.
hk_build() {
  if [ -n "${HK_WAIT_MAX:-}" ]; then
    python3 "$HL" run --pool build --wait-max "$HK_WAIT_MAX" --label "${HK_LABEL:-hk_build}" -- "$@"
  else
    python3 "$HL" run --pool build --label "${HK_LABEL:-hk_build}" -- "$@"
  fi
}
if [ -z "${HL:-}" ]; then
  hk_build() {
    echo "hk_build: no heavy lock script (HL unset), running without a lock" >&2
    "$@"
  }
fi
[ -n "${BASH_VERSION:-}" ] && export -f hk_build

_hk_status=
case "${1:-}" in
  --check) python3 "$_hk_dir/env_check.py"; _hk_status=$? ;;
  "") ;;
  *) echo "usage: env.sh [--check]" >&2; _hk_status=2 ;;
esac
unset _hk_self _hk_dir _hk_repo _hk_root _hk_up _hk_bin _hk_ndk_bin _hk_choice _hk_value
if [ -n "$_hk_status" ]; then
  _hk_code=$_hk_status; unset _hk_status
  if [ -n "${BASH_VERSION:-}" ]; then
    [ "${BASH_SOURCE[0]}" != "$0" ] && return "$_hk_code" 2>/dev/null
  elif [ -n "${ZSH_EVAL_CONTEXT:-}" ]; then
    case "$ZSH_EVAL_CONTEXT" in *:file*) return "$_hk_code" ;; esac
  fi
  exit "$_hk_code"
fi
unset _hk_status
