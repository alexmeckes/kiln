# Windows, macOS and Linux game exports

Desktop export has two runtime paths. The default is the native player: it
links the Rust game factory and shared GPU renderer with OS input, audio, UI and
save adapters on macOS (Metal), Windows (DX12) and Linux (Vulkan). The opt-in
WebView shell (`--backend webgl`, `webgpu` or `auto`; macOS and Windows only)
instead packages the standalone Wasm player in a Rust window using WKWebView or
WebView2. Neither needs an editor or development service to play. Omitting
`--target` still exports for the web.

An omitted `--backend` (or `backend` field over MCP and HTTP) means native on
every packaged target and `webgl` for web exports. Requests that named a backend
are unaffected. A desktop request that relied on the previous WebView default
must now pass `--backend webgl`.

The [native player guide](native-player.md) covers its build, controls, device
bounds and fixture. For shipping native desktop builds on Steam and Steam Deck
using the engine's zero-SDK-dependency platform boundary, see
[Steam and Steam Deck integration](steamworks.md). The WebView route retains the browser player's wider device
surface; native support does not imply all browser capabilities are available.
Choose it explicitly for a game that depends on a browser-only binding or effect.

## Build and launch

Build on the target operating system with the pinned Rust toolchain and its
native linker. macOS needs Xcode Command Line Tools. Windows needs the MSVC C++
build tools and Git Bash for `scripts/build-web.sh`; WebView2 Runtime is required
only by the WebView player. The output uses the host Rust architecture;
cross-compilation and universal macOS binaries
are not offered by this operation.

```sh
cargo build -p engine_cli --locked
./scripts/build-web.sh

# On macOS:
target/debug/engine export --project examples/action-game \
  --scene scenes/hub.scene.json --web web --target macos --backend webgl \
  --app-id com.example.signal-run --app-name "Signal Run" --app-version 1.0.0 \
  --output examples/action-game/exports/macos-1

# On Windows, from Git Bash:
target/debug/engine.exe export --project examples/action-game \
  --scene scenes/hub.scene.json --web web --target windows --backend webgl \
  --app-id com.example.signal-run --app-name "Signal Run" --app-version 1.0.0 \
  --output examples/action-game/exports/windows-1

# On Linux (native only; no WebView route):
target/debug/engine export --project examples/action-game \
  --scene scenes/hub.scene.json --web web --target linux \
  --app-id com.example.signal-run --app-name "Signal Run" --app-version 1.0.0 \
  --output examples/action-game/exports/linux-1
```

The native default suits a project within the native device bounds. Existing
browser games may contain unsupported bindings or effects; the macOS and Windows
commands above select their WebView route explicitly. Delivered native packages
contain no browser host or Wasm. See [native export
details](native-player.md#build-and-export).

### Native export without the web build

A native desktop package contains no browser runtime, so native exports
(`--target macos`, `windows`, or `linux` with the default native backend) skip
the Wasm and `wasm-bindgen` build **by default**: an independent project
compiles the same private release worker and player as `engine play`, without
Wasm, `wasm-bindgen`, or a publication under `.engine/builds`; bundled and
scripted projects stage content directly in the exporting process without
reading `--web`. The result reports which route ran:

```json
{ "web_build": { "status": "skipped", "reason": "native_backend_default" } }
```

`reason` is `native_backend_default` (default for native desktop), `requested`
(`--native-only`, retained for backwards compatibility),
`wasm_bindgen_unavailable`, or `web_build_missing`. Such a package's manifest
records `application_build.kind: "native_export"` with the profile, source hash
and identities it was admitted against, and no `build_id`, because nothing was
published. Pass `--include-web` (`include_web: true`) on native desktop exports
to opt back into the paired native+Wasm publication route and retain
`application_build.build_id` for cross-runtime replay evidence. Both
`--native-only` and `--include-web` are refused for web, mobile, and WebView
requests before any build.

To scaffold a pure-native desktop Rust project with no `app_web/` member and
zero Wasm dependencies (`wasm-bindgen`, `web-sys`, `engine_web`), run:

```sh
kiln new my-desktop-game --template 3d-action --native-only
```

The output directory must not exist. An independent project is compiled for
release automatically; exporting preserves its selected development preview.
Final native executables are written under the project's private
`.engine/desktop-target` directory (or SDK `target` for bundled/scripted
projects), while intermediate crates (`wgpu`, `engine_render`, `engine_desktop`,
`tao`, `cpal`, `gilrs`) share an SDK-scoped build cache at
`<sdk>/.engine-cache/build-desktop` (falling back to the OS cache directory) so
repeated exports and `kiln play` across multiple games reuse ~99% of compiled
dependencies. Set `ENGINE_ISOLATED_BUILD_DIR=1` to keep intermediates strictly
inside `.engine/desktop-target`. On Linux hosts, `mold` or `lld` is selected
automatically unless custom linker flags or `ENGINE_DISABLE_FAST_LINKER=1` are
set. Build inputs, host target triple and executable hash are recorded
separately from the game's application identity. Scene locks are released before
shell compilation.

### Fast native dev linking (`engine_dylib` and optional Cranelift)

For sub-second native dev iteration on Rust games:

- **Dynamic library facade (`crates/engine_dylib`)**: the workspace provides an
  opt-in `engine_dylib` crate (`crate-type = ["dylib"]`, `default-features =
  false`, forwarding `physics3d`, `physics2d`, and `text-shaping`) that
  re-exports `engine_core`, `engine_model`, `engine_features`, and
  `engine_runtime`. Development builds can link dynamically against
  `engine_dylib` (`ENGINE_DYNAMIC_LINKING`) while release and Wasm exports
  remain statically linked.
- **Optional Cranelift dev codegen (`ENGINE_CODEGEN_BACKEND=cranelift`)**: when
  using a nightly Rust toolchain that ships `rustc_codegen_cranelift`, setting
  `ENGINE_CODEGEN_BACKEND=cranelift` enables Cranelift for dev native/desktop
  compiles (`-Z codegen-backend --config
  profile.dev.codegen-backend="cranelift"`). It is ignored automatically on
  toolchains without the Cranelift component and never affects release builds,
  Wasm builds, or build identities.

Open `Signal Run.app` on macOS. On Windows, run `engine-game.exe` beside its
`desktop.json` and `player/` directory. Keep the entire Windows folder together.
Both layouts find resources relative to the executable and can be moved.
`export-manifest.json` records the relative launch path, executable, payload
hashes, game build, shell build, runtime requirement and signing status.

The WebView runtime targets are macOS 13 or newer and Windows 10 or newer with
WebView2 Runtime. `--backend webgl` selects WebGL2; `--backend webgpu` or `auto` is
available when the system WebView supports it; selecting it does not promise
support on older operating systems. `--width` and `--height` set the initial
window size (default 1280 by 720). The native backend requires a supported OS GPU
and audio output device; it does not use WebView rendering.

## Agent and Studio operations

`engine project --project ROOT` exposes `capabilities.export_targets`: the host,
available targets, unavailable-target reasons, runtime requirements and required
desktop identity. Choosing an unavailable target returns
`export_target_unavailable` before compilation. Missing or invalid metadata
returns `invalid_export_options`.

CLI, MCP `engine_export`, and HTTP `/api/export` call the same project operation.
For MCP/HTTP the added fields are flat, alongside `path` and `output`:

```json
{
  "path": "scenes/hub.scene.json",
  "output": "exports/macos-1",
  "target": "macos",
  "app_name": "Signal Run",
  "app_id": "com.example.signal-run",
  "app_version": "1.0.0",
  "backend": "webgl"
}
```

MCP/HTTP output paths remain confined to the project. Studio's Export dialog
offers the same targets, marks unavailable choices, and displays the resulting
launch path. Omitting `target` preserves the web-export contract.

`app_id` is an explicit, stable lowercase reverse-DNS name. Keep it unchanged
across releases. Display names use 1–80 portable ASCII characters; versions use
three nonnegative numeric components. These constraints are shared between
export validation and native package startup.

## Saves and runtime boundaries

Desktop Save/Load uses native files scoped to the current user and `app_id`:

- macOS: `~/Library/Application Support/APP_ID/saves/`
- Windows: `%LOCALAPPDATA%/APP_ID/saves/`
- Linux: `${XDG_DATA_HOME:-~/.local/share}/APP_ID/saves/`

Save filenames are hashes of the logical slot identity. Writes are atomic and
serialized across app processes. The store permits 64 slots, each containing at
most 8 MiB of save JSON, with an additional 9 MiB encoded request/record bound.
Listings contain bounded metadata. The game's Rust candidate validation still
decides whether a save can be restored. Exact checkpoints keep their same-build
rules. Separate [durable progress](../architecture/progress-saves.md) slots hold at most 1 MiB,
require an observed revision for replacement, and use the game's explicit
versioned contract to prepare migration before a fresh runtime is admitted.

Each WebView launch serves a verified, immutable player payload from a fresh
loopback port and random capability path. Saves therefore do not depend on the port or
the location of the app. The WebView adapter exposes only bounded save operations;
there is no general filesystem, process or project-authoring bridge. Navigation,
new windows, downloads and WebView permission requests are restricted. Audio
retains the player's explicit user-gesture unlock. Native Rust launches read the
same verified content directly without a local server; F5 saves, F9 loads paused
and Escape toggles pause after releasing UI focus. Their device adapter bounds
and quick-save contract are described in the [native guide](native-player.md).

Packages admit at most 4,096 payload files, 128 MiB per file and 256 MiB of player
content; the player executable has its own per-profile bound
([native guide](native-player.md)). All admitted files are read and hashed before opening the window. The
WebView host retains payloads in memory; the native host retains documents and
rereads verified asset bytes through bounded worker pools as needed. The launch
check detects corruption; it is not a publisher signature, since someone able to
replace the package can also replace its manifest. Complete worlds, all referenced assets and bounded `CREDITS.md`
attribution are inherited from ordinary web export.

## Packaged performance on macOS

Use the real WKWebView check on an unlocked, interactive Mac after building the
current CLI and release Wasm. These measurements describe the WebView player,
not the native Rust backend:

```sh
python3 scripts/check-desktop-performance.py --output test-results/desktop-performance-new
```

It authors a small generic stress scene through public operations: 128 animated
sprites, 32 falling rigid bodies plus a floor, two particle emitters and a camera.
There is no game project or new gameplay. Before timing, the check compares the
complete native and packaged-Wasm state after 240 ticks, with save/load at tick
120 and exact continuation. Comparison runs check both packages against that
same native result. It then launches three fresh native processes, warms 60
rendered frames and measures at least 180 frames
per run. It rejects hidden measurement windows, runtime/device faults, missing
render submissions and invalid samples. Keep the fixture visible and avoid other
builds during the measurements.

Reports retain frame p50/p95, simulation phases, render-submission CPU spans,
navigation-to-first-submission startup marks and Wasm linear-memory capacity.
These are instrumented local measurements, not GPU duration, physical display
latency, whole-process memory or cold-cache startup. The falling bodies can settle
during warmup; this is not a sustained collision benchmark. World travel, skinned
characters, audio and Windows require separate workloads.

For a before/after comparison, retain the baseline cache explicitly, then reuse
that same fixture with the changed runtime:

```sh
python3 scripts/check-desktop-performance.py --output test-results/desktop-before --keep-build-cache
# Make the change, then rebuild the native CLI and release Wasm.
python3 scripts/check-desktop-performance.py --output test-results/desktop-after \
  --fixture-project test-results/desktop-before/project \
  --baseline test-results/desktop-before/package
```

The comparison alternates package order, requires identical scene content and
matching observed backend/canvas/user agent, and rejects a regression over 10%
in either the median CPU p50 or p95 across runs. Use
`--max-regression-percent NUMBER` to set an investigation-specific tolerance.
This relative check is not an absolute frame-budget guarantee. Keep baseline
reports with their packages; neither proves a later build.

Every output directory must be new. The proof removes its owned desktop compiler
cache in `finally` unless `--keep-build-cache` is explicit; reports, saves, scenes
and packages remain. `--fixture-project` accepts only a matching fixture from this
check, never an ordinary `engine.toml` project. Native save/relaunch and integrity
acceptance below remains a separate check.

## Native rendering performance: dirty-rect UI uploads and high-refresh visual interpolation

The native desktop player separates fixed-rate simulation ticks (`60 Hz`) from
display presentation and avoids full-surface UI texture churn on high-resolution
monitors (`1440p` / `4K`):

- **Dirty-rect UI canvas rasterization & sub-texture uploads**:
  - `NativeUi` tracks changed, added, removed, and focus-toggled UI nodes
    between frames. Unchanged frames skip rasterization and GPU uploads
    completely (`0` bytes uploaded).
  - When only part of the HUD changes (such as a score counter or health bar),
    `NativeUi` clears and re-rasterizes only the coalesced dirty sub-rectangle(s)
    clipped in exact z-order, and `DesktopUiUpload` aligns sub-rectangle widths
    to `wgpu::COPY_BYTES_PER_ROW_ALIGNMENT` (`256` bytes / `64` RGBA8 pixels)
    while preserving exact row height, uploading only the dirty sub-rectangle(s)
    via `queue.write_texture` (`Origin3d { x, y, z: 0 }`) instead of re-uploading
    full `8–32 MiB` surfaces. Opposite-corner partial updates upload as disjoint
    sub-rectangles (up to `4`) rather than falling back to a full-screen upload.
  - Native `--report` output exposes `window.ui_upload_telemetry`
    (`bytes_uploaded`, `dirty_rects_uploaded`, `skipped_frames`, `full_uploads`).
- **Decoupled render-tick visual interpolation (`120–240 Hz`)**:
  - Between fixed `60 Hz` simulation ticks, `DesktopVisualInterpolator` captures
    previous-tick and current-tick presentation transforms and camera poses
    strictly on the presentation side (never mutating simulation `World` or
    affecting `state_hash()` / checkpoints).
  - For interactive unpaused windows, the host computes
    `alpha = (accumulator / fixed_dt).clamp(0.0, 1.0)`, linearly interpolates
    positions and scales (`lerp`), spherically interpolates rotations
    (shortest-arc quaternion `slerp`), and interpolates camera poses.
  - Entities snap cleanly to their current-tick pose on spawn, teleport or
    displacement discontinuity beyond the threshold, hierarchy/parent changes,
    scene load/hot-reload, or chunk-page swaps.
  - **Deterministic capture lock (`alpha = 1.0`)**: pass `--fixed-step-only`
    (or run `--script` / `--offscreen` captures) to lock presentation strictly
    to `alpha = 1.0`, keeping headless, smoke, and screenshot captures 100%
    deterministic.

## Live scene hot-reload (development)

During local desktop iteration, opt into live scene hot-reload on the native
player via `engine play --project ROOT --hot-reload` (which forwards
`--hot-reload <SCENE_PATH>` to the native desktop player):

- **Auto-poll & manual `F6`**: watches the authored scene file for changes and
  also supports immediate manual reload via `F6`.
- **Atomic candidate admission**: on each reload, the player builds a fresh
  candidate `Simulation::new(candidate_scene, seed)` matching the package's
  seed and validation policy, runs `NativeUi::validate`, `NativeInput::validate`,
  and content/resource checks, and swaps `PlayerRuntime::Scene` (snapping
  `PresentationHistory`) **only** if every check passes. In a game with a
  `ProgressContract` the candidate enters with the last saved or restored record, as a
  relaunch would, and a record that cannot be prepared fails the reload; see
  [durable progress](native-player.md#durable-progress).
- **Safe rollback & recovery**: invalid JSON or schema/validator errors leave
  the running simulation 100% untouched, increment `reloads_failed`, surface a
  bounded error in the window title bar and F3 diagnostics HUD
  (`HOTRELOAD OK:<ok> ERR:<err>`), and recover automatically on the next valid
  save.
- **Mode restrictions**: `--hot-reload` is development-only for single-scene
  native windows; it is rejected with `--target web`, `--coop-join`, and
  `--offscreen`.

## Linux native Vulkan target & package verification

`--target linux --backend native` packages a portable AppDir / tar-friendly
directory bundle containing the native Vulkan binary, `desktop.json`,
`export-manifest.json`, and content-addressed `player/` assets. Like macOS and
Windows desktop targets, cross-compiling on another host OS fails cleanly with
`export_target_unavailable` before compilation.

- `engine doctor --target linux --project ROOT` inspects Linux Vulkan host
  prerequisites and target readiness alongside macOS and Windows.
- `engine verify-package --package DIR` validates desktop bundles on all three
  platforms (`crates/engine_cli/src/verify_package/desktop.rs`), including ELF
  binary magic (`\x7fELF`), executable layout, payload digests, and Steam /
  dev-marker hygiene checks for Linux bundles.

## Verification and distribution

```sh
cargo test -p engine_desktop --locked
cargo clippy -p engine_desktop --features shell --all-targets --locked -- -D warnings
node scripts/check-desktop-storage.mjs
# Optional networking regression with installed Playwright Chromium and WebKit:
node scripts/check-desktop-storage-browser.mjs test-results/desktop-network
python3 scripts/check-desktop-export.py --output test-results/desktop-local
```

The WebView acceptance script builds through the public export operation, moves
the package, verifies its payload, launches the real native WebView, saves, exits,
relaunches, loads and compares the complete state. It also rejects output
collisions and a deliberately corrupted copy. `--project ROOT --scene SCENE`
checks an independent game. Reports and process logs stay in the fresh output
directory. `--verify-only` skips the native window and explicitly limits the
evidence to packaging. Native smoke needs an interactive desktop.

For the Rust/wgpu backend, use `python3 scripts/check-native-player.py --output
NEW_DIRECTORY` and the native-feature checks in [its verification
guide](native-player.md#verification). These checks exercise different device
paths; a WebView pass does not establish native Rust player acceptance.

The WebView application supports `--verify` for bounded JSON startup diagnostics
without opening a window. `--smoke-report PATH --smoke-phase ready|save|restore|performance` is an
opt-in acceptance mode using existing player controls and observations;
`--data-dir PATH` isolates acceptance saves. It is not exposed in normal play.
The acceptance record records a successful
October 8, 2026 native macOS arm64 run through the public-export arena fixture.
The real WKWebView rendered with Apple GPU/WebGL, advanced gameplay, saved, exited,
and loaded in a new process on a different loopback port. Complete snapshots and
saved JSON matched exactly. Receipt coverage, relocation, output collision and
corruption checks also passed. Reports are retained under
`test-results/desktop-progress-macos-20261008-1/`. Earlier locked-Mac failures remain
in the record as history.

This run does not establish physical native input, audible output, or a complete
production campaign; the audio context remained gesture-locked. Native Windows
WebView behavior remains unverified. The desktop workflow defines independent
macOS and Windows jobs, but its recorded run was blocked before execution by
account billing limits. Windows cross-target Rust checking on macOS establishes
compilation only.

Exports are unsigned application bundles/portable folders. This milestone does
not produce DMG/MSI installers, install WebView2, sign with a publisher identity,
notarize, auto-update or submit to stores. Use Apple's
[Developer ID distribution process](https://developer.apple.com/developer-id/)
for downloaded Mac releases; Windows distribution must account for
[WebView2 deployment](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution).
Those release steps need the publisher's credentials and policy.

See `crates/engine_desktop` for runtime/package/storage contracts,
`crates/engine_cli/src/export.rs` for packaging, and
`crates/engine_cli/src/toolchain/desktop.rs` for shell build identity.
