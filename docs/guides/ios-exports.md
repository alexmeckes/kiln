# Native iOS host and export

`kiln export --project . --target ios` builds an arm64 iOS app using the
selected Rust game factory, shared mobile loop and existing wgpu Metal renderer.
The app contains no Wasm, browser, authoring bridge or server. The default is a
Simulator app; `--ios-platform device` produces an **unsigned device app**.

## Quick Start: 1-Command Export, Run & Test

Check prerequisites, export a Simulator (or unsigned device) app, and boot/smoke-test
it on a local Apple Silicon Simulator directly from your game project:

```sh
# 1. Verify Xcode, Simulator runtimes, and pinned Rust iOS target
kiln doctor --project . --target ios

# 2. Export an Apple Silicon Simulator app (use --overwrite to refresh an existing dir)
kiln export --project . --target ios --overwrite
# Optional: cross-compile an unsigned physical-device app instead
kiln export --project . --target ios --ios-platform device --overwrite

# 3. Run or smoke-test directly on an iOS Simulator
kiln play --project . --target ios --list-devices
kiln play --project . --target ios --device "iPhone 16"
kiln play --project . --target ios --smoke-test --screenshot test-results/ios-smoke.png
```

## Build and package

Use macOS with Xcode, its iPhoneOS/iPhoneSimulator SDKs, pinned Rust 1.98.1, and
these target standard libraries:

```sh
rustup target add aarch64-apple-ios-sim aarch64-apple-ios
cargo build -p engine_cli --locked

kiln export --project /absolute/game \
  --scene scenes/main.scene.json \
  --target ios --ios-platform simulator --backend native \
  --app-id com.example.game --app-name "Example Game" \
  --output /absolute/game/exports/ios-simulator-1
```

Output must be new. `Game.app` is ad-hoc signed for an Apple Silicon Simulator.
Install with XcodeBuildMCP or `xcrun simctl install SIMULATOR_UDID PATH/Game.app`,
then launch `com.example.game`. No Xcode project or copied DerivedData cache is
needed to build this Rust app (the verification driver uses a small XCTest project). `resources/` retains the verified source content (bundled as `EngineContent/`);
`export-manifest.json` records executable and app payload hashes, platform,
signing status and factory/build provenance. Simulator and device Mach-O platforms
are checked before publication; they are not interchangeable arm64 binaries.

For a device build, use a separate fresh output and `--ios-platform device`.
Installing that app requires an Apple development/distribution identity, matching
provisioning profile and entitlements. This exporter does not select credentials,
create an archive/IPA, add store artwork/privacy declarations or submit to App
Store Connect. The fixed bundle version is 1 for this initial development route.
An unsigned device build is cross-compilation evidence, not phone execution.

The deployment minimum is iOS 16. Both targets are arm64; Intel Simulator export
is outside this first slice. Independent project wrappers preserve dependency
features, profiles, patches, locked shared versions and simulation/authoring
identities. Their release build must match staged content. Device builds share the
project's `.engine/desktop-target` and desktop build lock; SDK fixtures reuse
`target`. Scene locks are released before compilation, and export leaves the
selected development preview intact.

## Host contract

The first host supports one scene. Rendering, UI, audio, resource workers,
logical input and atomic saves use the same Rust implementations as Android and
native desktop. The [mobile bounds](mobile-exports.md) still apply: no world/page
streaming, gamepads or software-keyboard text-entry widgets. The shared painter
accepts authored-font glyphs, images and themes; touch can activate non-text widgets. A failed device
admission is an error, never a silent fallback game or renderer.

UIKit's resign-active callback clears captured touches, silences audio,
resets elapsed time and writes the current checkpoint. Entering the
background releases the GPU surface and pauses the audio stream; the window,
the runtime and the GPU device stay, unless a memory warning arrives in the
background. Returning puts the device on the window's layer again, or creates
a new one. No simulation runs while suspended and elapsed background time is
not caught up. Game pause remains the registered kernel control, separate
from OS suspension. Touch ownership never jumps between controls while held.

Winit's iOS inner rectangle is the UIKit safe area. The Metal layer covers the
full window, while UI painting and touch coordinates use the observed safe-area
offset. Display scale/size changes clear old capture. Scene rendering never
changes authoritative state. This is not a native accessibility tree.

Saves live in the app's private `Library/Application Support/engine/saves`, keyed
by stable `app_id`. Relaunch restores before device admission. Missing slots start
fresh; corrupt/incompatible saves fail without being replaced. Reinstallation
with preserved data can retain saves; uninstall/erase removes them. The guarantee
is the last completed suspension save; iOS may kill a process without a final
callback. Exact checkpoint compatibility rules still apply.

`Library/Application Support/engine/mobile-report.json` is a bounded replaceable
development diagnostic. It records actual presentation counters, lifecycle/input
observations and up to 4,096 input samples / 2 MiB for exact replay. It is neither
save authority nor a performance benchmark.

## Small fixture verification

The fixture adds two touch controls to the existing Arena scene through guarded
public operations; no new game is authored. Use an already booted Simulator and
Xcode’s XCTest UI driver:

```sh
python3 scripts/prepare-mobile-fixture.py --project test-results/ios-new/fixture
# Export that fixture to test-results/ios-new/export as above, with
# --app-id com.engine.mobilefixture.
python3 scripts/check-ios-player.py --output test-results/ios-new \
  --simulator SIMULATOR_UDID
node scripts/check-mobile-replay.mjs test-results/ios-new web/pkg
```

The verifier resets only `com.engine.mobilefixture`, checks payload integrity,
sends an actual held touch through XCTest, releases it, backgrounds the app, checks
frozen state and neutral input after resume, then terminates/relaunches and compares
the exact saved checkpoint hash. It retains a screenshot, XCTest results and
replayable reports. The small Swift test driver uses a unique temporary DerivedData
directory; `finally` stops the app and test runner, removes that cache, and leaves
the pre-existing Simulator running. It does not test suspension mid-contact. Wasm replay compares
complete checkpoints and snapshots, without stripping platform differences.
Recorded acceptance distinguishes Simulator/device build,
Android regression and physical-phone coverage. Simulator Metal success does not
establish phone performance, thermal behavior, audible audio or every orientation.

The iOS host shares the Android UI raster: see [UI raster](mobile-exports.md#ui-raster-ui_raster).
So are the default limit of 4 worker threads and its override: see
[Worker threads](mobile-exports.md#worker-threads).
