# Native mobile exports

The first mobile target is an **Android development APK**, selected with
`engine export --target android --backend native`. It runs the selected Rust
application factory and the shared wgpu renderer through Vulkan. There is no
Wasm, browser, WebView or authoring server in the APK. The [iOS host and export](ios-exports.md)
shares the mobile loop and uses Metal, with separate Simulator/device packages.

## Scope and prerequisites

The initial Android host supports one scene, arm64-v8a, Android API 26 or later
and a Vulkan 1.1 device. It shares native desktop's embedded-font UI, bounded
audio mixer, verified resource workers and checkpoint storage. Up to ten touch
contacts can independently capture authored button/hold/stick controls. A finger
owns its original control until release/cancellation; it never slides onto a new
control. The shared UI painter also supports images, themes, authored-font
glyphs and touch activation of toggle/slider/select/list widgets. Physical
keyboard, mouse, gamepad, software-keyboard text entry, world transitions and
terrain/tile page streaming are outside this initial Android scope. Text-entry
widgets are explicitly rejected until a software-keyboard adapter exists. Desktop device bounds still apply to audio and rendering.

Build on macOS or Linux with Rust 1.98.1, its `aarch64-linux-android` target,
Android SDK platform 35, build-tools 35.0.0, NDK 29.0.14206865, Python 3 and Java
17. Set `ANDROID_HOME`, `ANDROID_NDK_HOME` and `JAVA_HOME` to those installations.
The NDK is a persistent SDK installation (about 3.1 GiB in the recorded setup),
separate from disposable build output. No Gradle daemon/cache is created. Android's NativeActivity loads the Rust
library; the package uses system bars and avoids display cutouts rather than
providing an edge-to-edge UI. Other device configurations still require testing.

```sh
rustup target add aarch64-linux-android
cargo build -p engine_cli --locked
./scripts/build-web.sh

target/debug/engine export --project /absolute/game \
  --scene scenes/main.scene.json --web /absolute/engine/web \
  --target android --backend native \
  --app-id com.example.game --app-name "Example Game" \
  --output /absolute/game/exports/android-1

adb install -r /absolute/game/exports/android-1/game.apk
```

Use a fresh output directory. The common exporter admits the game's content and
matching release application before the cross-build; scene locks are released
before compilation. Independent projects retain their game dependencies, feature
union, release profile and locked shared versions. Android Cargo artifacts use
that project's `.engine/desktop-target`; bundled SDK fixtures reuse SDK `target`.
An Android-incompatible game dependency fails the build; no fallback game is used.
Runtime catalog verification rejects an APK/content factory mismatch.

The output contains `game.apk`, the verified content under `resources/`, and an
`export-manifest.json` with library/APK hashes and build provenance. `app_id` must
use lowercase Java package segments (no hyphens). The local development signing
key is kept at `.engine/android-debug.keystore` so repeated exports can update the
same installed app. Keep both app ID and key stable to retain saves across updates.
The APK is debuggable and uses a development certificate. This operation does not
produce an AAB, manage production signing, publish to Google Play or promise store
acceptance. Version code is currently fixed at 1 for local development installs.

## Lifecycle, saves and admission

Focus loss clears all device capture and silences the mixer. Suspension drops GPU
surfaces/audio and joins resource workers before returning control to Android,
then writes the current checkpoint to app-private atomic SaveStore storage.
Resume creates and admits fresh devices around the retained runtime. The fixed
clock does not catch up for time spent suspended. Game pause remains the existing
registered kernel control; changing it also clears captured fingers.

A new process restores an existing quick slot before admitting devices. Missing
slots start fresh; corrupt or incompatible slots fail without being overwritten.
Android can kill a process without a final callback: the guarantee covers the
last successfully written suspension save, not unsaved changes after that point.
Uninstalling or clearing app data removes saves. No I/O job or device state enters
a checkpoint. Verified immutable content is staged into a hash-named private
cache; old host-owned content caches are retired separately from saves.

Development APKs retain a replaceable `files/mobile-report.json` diagnostic with
presentation counters, device observations, the initial checkpoint, and up to
4,096 input frames / 2 MiB of input history. Truncation is explicit; gameplay does
not depend on the report. It is local diagnostic data, not a telemetry endpoint.
CPU content verification and eventual device admission are distinct; an exported
APK is not evidence that a target device can run all its content.

## Repeatable fixture check

Reuse the existing Arena scene with two touch controls; no new game is created:

```sh
python3 scripts/prepare-mobile-fixture.py --project test-results/mobile-new/fixture
# Export that fixture to test-results/mobile-new/export with app ID
# com.engine.mobilefixture and --target android --backend native.
python3 scripts/check-mobile-player.py --output test-results/mobile-new \
  --adb /absolute/android/platform-tools/adb --serial YOUR_DEVICE_SERIAL
node scripts/check-mobile-replay.mjs test-results/mobile-new web/pkg
```

The device check installs and clears **only** the dedicated fixture app, sends
Android touch events, checks frames/actions, backgrounds/resumes the activity,
and force-stops/relaunches it to compare the restored checkpoint hash. It saves a
screenshot, bounded diagnostics and logs. The replay compares complete Android
checkpoints and snapshots with the current Wasm application. Keep the SDK native
and Wasm builds current. Emulator success establishes neither phone GPU speed,
battery/thermal behavior nor audible speaker output. See the
[mobile acceptance record](mobile-acceptance.json) for the exact measured scope.

For changes to this host, run focused desktop input/UI/storage tests, export and
wrapper tests, desktop native/shell Clippy, Android-target Clippy and this device
check. Shared desktop changes also require the native desktop acceptance route. The
recorded Android fixture passes, including exact Wasm replay. After unlocking the
Mac, the shared desktop regression also passed: Metal presented frames, audio
callbacks produced nonzero samples, disk saves survived relaunch, and all 26
captured states matched Wasm. The earlier locked-session failure is retained in
the acceptance record. This check does not establish physical Android performance
or the separate native world/page-streaming and packaged-export acceptance routes.
