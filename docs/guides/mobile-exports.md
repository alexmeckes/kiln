# Native mobile exports

The first mobile target is an **Android development APK**, selected with
`kiln export --project . --target android`. It runs the selected Rust
application factory and the shared wgpu renderer through Vulkan. There is no
Wasm, browser, WebView or authoring server in the APK. The [iOS host and export](ios-exports.md)
shares the mobile loop and uses Metal, with separate Simulator/device packages.

## Quick Start: 1-Command Export, Run & Test

Check prerequisites, export a development APK (or signed Gradle AAB), and install/smoke-test
it on a connected Android device or emulator directly from your game project:

```sh
# 1. Verify Android SDK, NDK, Java 17, and pinned Rust arm64-v8a target
kiln doctor --project . --target android

# 2. Export a development APK (use --overwrite to refresh an existing dir)
kiln export --project . --target android --overwrite
# Optional: build a signed Gradle App Bundle (AAB) instead
kiln export --project . --target android --package aab --overwrite

# 3. Run or smoke-test directly on an Android device or emulator
kiln play --project . --target android --list-devices
kiln play --project . --target android --device emulator-5554
kiln play --project . --target android --smoke-test --screenshot test-results/android-smoke.png
```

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
separate from disposable build output. The development route creates no Gradle daemon/cache. Android's NativeActivity loads the Rust
library; the package uses system bars and avoids display cutouts rather than
providing an edge-to-edge UI. Other device configurations still require testing.

```sh
rustup target add aarch64-linux-android
cargo build -p engine_cli --locked

kiln export --project /absolute/game \
  --scene scenes/main.scene.json \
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
The APK is debuggable and uses a development certificate. This development route does
not produce an AAB, manage production signing, publish to Google Play or promise store
acceptance; the [Gradle route](#gradle-route-aab) builds a bundle. Its version code is
fixed at 1 for local development installs.

Both packages use the winit adapter, which handles Android Back itself. Back goes to the
game's UI first (as Escape, with a modal's `back_action`); when nothing consumes it, Back moves the task to the back
and never finishes the activity. After a fault or a panic the report is written and
the process exits, so the next launch starts clean.

`--app-version` becomes the `versionName` and must be three numbers (`0.1.3`, not
`0.1.0-rc3`); a release candidate N is exported as `0.1.N`.

Two optional flags (Android only, on both routes) shape the package:

- `--orientation portrait|landscape` sets `android:screenOrientation` on the activity.
  Without it the activity follows the sensor.
- `--icon DIR` adds a launcher icon from a directory of PNGs. The engine never resizes,
  so each file must already be square and inside its bounds; anything else fails as
  `android_icon` naming the file, before any build starts. Each file is at most 4 MiB.

| Route | File | Requirement |
| --- | --- | --- |
| dev | `icon.png` | PNG, 192 to 1024 px square; becomes `mipmap-xxxhdpi/ic_launcher.png`, a legacy icon that Android 8+ launchers draw inside their mask |
| aab | `foreground.png`, `monochrome.png` | PNG, 432 to 1024 px square; the adaptive icon's layers, written to `mipmap-xxxhdpi/` |
| aab | `background.txt` | one color as `#RRGGBB` and an optional final newline; becomes `@color/ic_launcher_background` |

The activity handles these configuration changes itself, so none of them recreates it
(and restarts the game): `orientation`, `keyboardHidden`, `screenSize`,
`smallestScreenSize`, `screenLayout`, `density`, `uiMode`, `keyboard`, `navigation`,
`touchscreen`, `fontScale`, `locale`, `layoutDirection`, `colorMode`, `mcc`, `mnc`,
`fontWeightAdjustment` and `grammaticalGender`. A wallpaper or theme change can still
recreate the activity.

## Platform bindings (`player/platform.json`)

When the selected game registers `engine.platform_manifest@1`, every Android route (`dev`, `project`,
`aab`) validates the project's `platform.toml` for Android before staging or compiling, and
writes `player/platform.json` into the content (`desktop.json` lists its SHA-256, so the device
verifies it). Without a file the defaults are validated and packaged. A game without the
manifest writes nothing, and refuses a `platform.toml` it cannot read as a manifest. A refusal is
`invalid_platform_bindings` with `{path, target:"android", channel, issues}`, and nothing is
written to the output. A dev APK is always a `lab` build.

The file has the shape the browser host reads: the `Bindings` fields plus `profile` (always
`release`, the player is a release build) and `channel`, and no other key. It is narrowed to the
build: Android product ids and `purchase_option_id` only; per placement, the one Android unit
that `profile` and `channel` select, so a `lab` file holds no live id; this channel's test
devices only; no `att` or `app_store_id`. `play_license_key` (Play's public key) ships here and
nowhere else. The mobile host does not read the file yet.

`${PLATFORM_ATT_USAGE}` and `${PLATFORM_ATT_MARKDOWN_USAGE}` in a module fragment resolve from
`att.usage` and `att.markdown_usage` (falling back to the plain text); see
[module fragments](../../hosts/modules/README.md).

## Gradle route (AAB)

`--package aab` (Android only) renders the pinned Gradle project of
[`hosts/native-android`](../../hosts/native-android/README.md) around a Kotlin `engine.host.EngineActivity`
that drives MobileCore through the [Engine Embedding ABI](../architecture/mobile-hosts.md#jni-binding-android) over a thin
JNI layer, and builds a signed bundle (`--package dev` keeps the `NativeActivity` and winit entry):

```sh
kiln export --project /absolute/game \
  --scene scenes/main.scene.json \
  --target android --backend native --package aab --channel lab \
  --app-id com.example.game --app-name "Example Game" \
  --build-number 1 --output /absolute/game/exports/android-aab
```

`--package dev` is the default and keeps the development APK above. `--channel`
selects the build type; `--package aab` serves all four, `--package project` serves `lab` and
`internal`:

| Channel | Output | Signing |
| --- | --- | --- |
| `lab` | `game.aab` and `game.apk`, a universal APK of the same bundle | Debuggable (`--no-debuggable` renders the same build with `debuggable false`; Test Lab and release-like runs pull reports from external files, not with `run-as`), signed with `.engine/android-debug.keystore` like the development APK. `package_kind` is `android_apk` (export manifest version 2), and `scripts/check-mobile-player.py`, `check-world-tap.py` and the device-lab acceptance reader accept it beside the version 1 `android_player`. |
| `internal`, `panel`, `store` | `game.aab` only (`package_kind` `android_bundle`; the AGP output is `app/build/outputs/bundle/<channel>/app-<channel>.aab`) | Not debuggable. `panel` and `store` are copies of `internal` under their own build type and signing config; Play App Signing binds the first upload key, so only the developer's key may sign a `store` bundle that is uploaded. The upload key comes from `ENGINE_ANDROID_UPLOAD_KEYSTORE`, `ENGINE_ANDROID_UPLOAD_STORE_PASSWORD`, `ENGINE_ANDROID_UPLOAD_KEY_ALIAS` and `ENGINE_ANDROID_UPLOAD_KEY_PASSWORD`; a missing name fails with `signing_unavailable` before any build starts and the message names the variable, never a value. |

Mobile libraries carry the `lab` Cargo feature of `engine_desktop` (the device lab and the D1
development report) exactly on `--package dev` and on `--channel lab`; `internal`, `panel` and `store`
compile both out, whatever `EH_FLAG_DEV_DIAGNOSTICS` says. `--package project` follows its
`--channel`, so the one library serves both rendered variants. The export manifest records the
choice as `toolchain.features` (and `debuggable`).

The engine never generates an upload key. Play App Signing binds the first key
uploaded, so keep the developer's key out of test runs. `--build-number` is the
`versionCode` (1 to 2,100,000,000, default 1) and `--app-version` the `versionName`;
the build number is refused with `--package dev`.

The output holds `game.aab`, `game.apk` (lab), `project/` (the rendered project with
content and library but no build directories), `symbols/libengine_android.so` (the
unstripped library) and an `export-manifest.json` that adds `packaging: "gradle"`,
`channel`, `bundle`, `template` (id and SHA-256 of the unrendered template), `modules`,
`version`, `toolchain` (AGP, Gradle, NDK, build-tools, JDK) and the signing
certificate's SHA-256. No secret value reaches a file, argument, log or manifest.

Prerequisites beyond the development route: JDK 17 at `JAVA_HOME`, build-tools 36.1.0 and
platform `android-36`, and a warm `~/.gradle` cache. The template's Gradle wrapper is committed;
run `engine android-gradle-warmup` once per pin change to fill the cache (one online lab build of
the rendered template; the `internal` channel needs nothing more, because the template sets
`lint { checkReleaseBuilds false }` and so never runs the lintVital tasks that would fetch
`lint-gradle`; `./gradlew help` in `hosts/native-android` does not, because its build scripts are
templates). Gradle runs `--offline` and SDK components are never auto-downloaded
(`android.builder.sdkDownload=false`). Set `ENGINE_BUNDLETOOL` (or put `bundletool` on `PATH`) for
`verify-package`. Run the export inside the caller's build slot: Gradle is one of its processes.

The manifest targets API 36 (`minSdk` 26) with `android:appCategory="game"`, a Vulkan 1.1
`uses-feature` and `hasCode="true"`. Orientation is the `--orientation` flag and is unset
by default; locking it also adds the large-screen compatibility property. `--icon DIR`
writes an adaptive icon (foreground, monochrome and background color, see the table
above) under `res/` and adds `android:icon`. Native
libraries and assets are stored uncompressed, and every Android build links with
`-Wl,-z,max-page-size=16384` so the libraries are 16 KB aligned (the development
route included).

Edge-to-edge is enforced at target 36, so the window spans the screen. `EngineActivity`
hides the status bar (transient on a swipe), keeps the navigation bar and reports, on every
insets change, the union of the system bars and the display cutout as the safe area and the
system gestures as the gesture area, in surface pixels (`engine_host_insets`); MobileCore
reduces the UI rectangle by them (`content_rect`) and the GPU surface stays full-bleed. The
activity is `singleTask` and never recreated (`configChanges`), so there is one engine host
per process. The shell builds the registered host modules in `onCreate` before the engine is
prepared; `GeneratedModules.kt` is the only file a module changes ([registration
seam](mobile-hosts.md#per-service-registration-seam)). The lab channel sets
`<meta-data engine.dev_diagnostics>` (`EH_FLAG_DEV_DIAGNOSTICS`, `mobile-report.json`); the
internal channel does not. `check-mobile-player.py` and the device-lab scripts start the
activity `scripts/mobile/launcher.py` resolves from the installed app, so one script drives the
template build and the development APK.

Export refuses a release profile with `panic = "abort"` (`android_panic_abort`), because a Rust
panic must reach the shell as the ABI's `panic` fault. It checks that the built library defines
exactly the ABI symbols plus `JNI_OnLoad` (`abi_symbols`) and records
`abi: {version, header_sha256}` in the manifest; `verify-package` repeats the symbol check on
`symbols/libengine_android.so`. The retained `project/` also holds `lab.keystore` (the
development key, lab only) so `./gradlew --offline :engine-services:testDebugUnitTest` and
`:app:connectedLabAndroidTest` run from it.

```sh
kiln verify-package --package /absolute/game/exports/android-aab --expect-channel lab
```

`engine verify-package` runs static checks and prints `{"passed", "checks": [...]}`; it
exits 1 when any check fails. For Android it compares the package identity (package,
version, SDK levels, debuggable only on lab, empty permission allowlist, game
category) with the manifest, requires every `LOAD` segment of every native library in
the AAB and APK to be aligned to at least `0x4000`, native libraries and assets of
the APK to be stored, the APK and AAB signatures to verify and payload hashes to
match. Lab reads the identity from the universal APK with `aapt2`. Internal has no
APK, so it reads the identity with `bundletool dump manifest` and needs a runnable
bundletool: set `ENGINE_BUNDLETOOL` to its jar or executable (or put `bundletool` on
`PATH`); without one the identity check fails. When bundletool is found, `bundletool
validate` also runs on either channel. These checks do not establish that a device
runs the package.

### `release/release.toml` and host modules

A game may keep `release/release.toml` (`engine.release@1`; schema in `engine schema`). When it exists, a template package takes `app.id`, `app.name`, `app.marketing_version` and `app.orientation` from it, and a `--app-id`, `--app-name`, `--app-version` or `--orientation` flag that disagrees fails `release_identity_conflict`. `[android]` may raise `min_sdk` and must otherwise match the `versions.toml` pins (`target_sdk`, `category = "game"`, `abis = ["arm64-v8a"]`); anything else fails `release_unsupported`. `[channels]` needs an entry for the export channel, and `[modules] enabled` lists the host modules merged into the package, one list for every channel. A lab-only module such as `lab.overlay_proxy` therefore belongs in a lab-only `release.toml`. `release/history.json` (`engine.release-history@1`) freezes `app.id` once a build was submitted, and `release_frozen_field` fails before any process starts. Without `release.toml` the export behaves as before: flags, template defaults and no modules.

On `internal`, `store` and `panel` a `release.toml` game also needs `release/declared-disclosures.json` (`engine.declared-disclosures@1`): `disclosure_file_missing` without it and `disclosure_undeclared` when an enabled module collects a data type or purpose it does not declare. The export writes `THIRD_PARTY_NOTICES`, `disclosures.json` and the declared file beside the package, and `engine verify-package` re-checks their hashes. [`hosts/modules/README.md`](../../hosts/modules/README.md) describes the module format.

For local reminders, enable `["core.router", "notifications.local"]` in `[modules]`, declare the channels in the manifest and name them in `[notifications.channels]` of `platform.toml`. The module adds the `POST_NOTIFICATIONS` and `RECEIVE_BOOT_COMPLETED` permissions. Modules are merged into template packages only, so reminders do not exist in the development APK.

Android packaging reads the rest of `release.toml`:

- `[art].android_adaptive` is the file form of `--icon DIR` (both fail `release_identity_conflict`); its
  `monochrome` is optional and without it the icon has no monochrome layer. `[art].splash` sets the
  starting theme's `windowSplashScreenBackground` (a `values/engine_splash.xml` colour) and, with
  `image`, its animated icon (`drawable-xxxhdpi/engine_splash.png`, a square PNG of 432 to 1152 px). A
  master that is not a square PNG of the right size fails `android_icon` or `android_splash` naming the
  `art.*` key. At the app's first draw the system splash gives way to a cover over the surface with the
  same colour and picture in the same place, which stays until the game's first frame after a tick or an
  exact restore. The app draws the cover itself, so it shows the picture also where the system shows the
  colour only (a start from a notification). Without `image` the cover is the colour alone (black without
  `[art].splash`), so the launcher icon of the system splash disappears at that hand-over. `[art].icon` is validated only; the Play listing icon is the developer's Console upload.
- `[android].backup {include, exclude}` renders `android:allowBackup="true"` and rewrites both backup
  rule files: one `<include>` or `<exclude>` per directory under `files/`
  (`[A-Za-z0-9_-]+`, else `release_invalid`).
- `[channels] restore` fills `--restore`; a disagreeing flag fails `release_identity_conflict`.
- `[channels].<name>.lab` must be true exactly on `lab` (`lab_channel_mismatch`) and
  `.signing` must be `development` on `lab` and `upload` or `store` elsewhere (`release_invalid`).

`engine verify-package` adds `lab_feature`, `signing_kind`, `symbols_full`, `billing_major` and
`size_budget` (bundletool `get-size`; the largest download must be at most 100,000,000 bytes) to a
version 2 Android package.

### Predictive back, 16 KB checks and the project route

The template manifest opts into predictive back. The shell's engine `OnBackPressedCallback` is enabled only
while the engine wants back (`EH_STATE_WANTS_BACK`, for example an active modal): it logs
`engine back consumed=<bool>`. Any other Back, and one the engine did not consume, sends the task to the back
(`moveTaskToBack(true)`, logged `engine back home moved=<bool>`) and keeps the activity; the system
back-to-home preview does not play.
`python3 scripts/check-android-back.py --output NEW_DIR --adb ABS_ADB --serial SERIAL --app com.engine.mobilefixture [--expect-consumed | --relaunch]`
presses Back on the installed fixture and checks the result (`--expect-consumed` with the `--modal` fixture
of `prepare-mobile-fixture.py`; without it the app must reach BACKGROUND with the same activity record kept
(not finishing) and no CLOSE transition, and `--relaunch` checks that the same activity resumes in the same process).

`python3 scripts/check-16kb.py --apk FILE | --aab FILE | --so FILE [--json]` checks that every native
library has `PT_LOAD` `p_align` of at least 16,384 and, in an APK, is stored and starts at a multiple of
16,384. `engine verify-package` runs it. The dynamic check is `check-mobile-player.py` on a 16 KB-page image
(`--expect-page-size 16384`).

`--package project` (Android, `--channel lab|internal`) writes `OUTPUT/project/` and stops before Gradle,
so CI and provider tests can run `./gradlew --offline :app:bundleLab` or `:app:connectedLabAndroidTest`
in it; see the [export manifest](../architecture/release-pipeline.md#export-manifest-version-2).

## Lifecycle, saves and admission

Focus loss clears all device capture and silences the mixer. Suspension releases
the GPU surface and pauses audio before returning control to Android, and the
current checkpoint is written to app-private atomic SaveStore storage. The GPU
device and its resources stay, unless the system reports memory pressure; resume
puts them on the new surface, or creates new ones. The fixed clock does not
catch up for time spent suspended. Game pause remains the existing registered
kernel control; changing it also clears captured fingers.

A new process restores an existing quick slot before admitting devices. Missing
slots start fresh. A slot that exists but does not restore (corrupt, incompatible or
unreadable) is left untouched and enters recovery; the development APK takes the
host's `START_NEW` itself, moves the slot records to `files/saves/backup-N/` (the
newest 3 backups are kept), starts a fresh game and logs
`engine-mobile: restore_failed (...)` to logcat. The slots are also written every
10 s of active time (serialization and the disk write run on a save worker thread), so Android killing the process without a final callback loses at
most that much play; a failed autosave is logged and retried at the next interval.
[Saves across updates](#saves-across-updates) covers the full restore order.
Uninstalling or clearing app data removes saves. No I/O job or device state enters
a checkpoint. Verified immutable content is staged into a hash-named private
cache; old host-owned content caches are retired separately from saves.

Development APKs retain a replaceable `files/mobile-report.json` diagnostic with
presentation counters, device observations, the initial checkpoint, and up to
4,096 input frames / 2 MiB of input history. Truncation is explicit; gameplay does
not depend on the report. It is local diagnostic data, not a telemetry endpoint.
CPU content verification and eventual device admission are distinct; an exported
APK is not evidence that a target device can run all its content.

Bad content does not stop a shipped game. A mesh, texture, audio clip, material
program or instance table that passed prepare and then cannot be loaded (it changed
on disk, fails decode, is absent from the package index, or this GPU refuses it) is
logged once as `presentation_fault kind=… id=… action=… reason=…`, listed in the
development report as `presentation_faults`, and left out of the frame: a row that
needs it is skipped, a material falls back to its flat colour, a UI image paints
nothing and a sound is silent. Ticks, input and saves are unchanged. Content that
fails prepare, any simulation error, fonts and GPU validation errors still show the
recovery screen, and `check-mobile-player.py` fails a clean run that lists any
presentation fault. `scripts/check-presentation-faults.py` injects faults on a device
(`engine.lab-request@1` field `presentation_faults`).

## Saves across updates

MobileCore implements the restore matrix and writes of
[mobile-hosts.md](../architecture/mobile-hosts.md#saves-across-updates). At prepare it continues
the exact checkpoint when it restores, its generation in `files/saves/mobile-host.json` is at
least the progress generation, and the package's restore policy is `exact`; otherwise a game
with a [progress contract](../architecture/progress-saves.md) restores its `auto` progress slot, then
`previous`, as a fresh entry (migrations run first). Slot records that nothing restores enter
recovery (above); progress records of another `game_id` only move to
`files/saves/foreign/<game_id>/` and the game starts fresh. A progress restore moves the old
exact slot to `files/saves/superseded/<its build>/` (the newest 3 kept) with the new run's
first progress write. A game without a progress contract restores its exact checkpoint
whatever the generations and policy say, or enters recovery. When the exact or a progress slot
restores, top-level slot records the store cannot read (corrupt, of the wrong identity or with an
unrecognised name) move to `files/saves/superseded/unknown/`, because one of them fails every
later write. The development report's `saves` key names the path taken
(`exact`, `progress`, `previous`, `foreign`, `fresh`, `recovery` or `start_new`), and the host
logs `engine-mobile: restore_path=<path>`.

`engine export --target android --restore progress_only` (or `exact`, the default) sets the
policy in the packaged `desktop.json`; the option is refused for other targets. It is the
source of the policy; a release manifest's `[channels] restore` fills it. The autosave cadence is a
fixed 10 s of active time until then.

Each trigger (10 s of active time, every exit from active, a `persistence.flush` request)
captures the progress envelope, its platform commit basis and the exact save at one tick
boundary; the save worker writes `previous`, `auto`, the exact slot and `mobile-host.json` in
that order and wakes the shell. `EH_STATE_SAVE_IN_FLIGHT` holds from the queueing until the
completion is processed. A job is reported to the platform host only after its exact slot, or
a `mobile-host.json` that marks the old exact slot older, is on disk.

On the template route (`--package aab`) the Kotlin fault screen offers Retry, Export save and
Start new by the fault's recovery options (view tags and content descriptions
`engine.recovery.retry`, `engine.recovery.export`, `engine.recovery.start_new`). Export save
copies every file under `files/saves/` (at most 64 files and 64 MiB) into a new
`cache/engine-export/<millis>/` and shares them through the app's `FileProvider`
(`${applicationId}.engine.files`) in a chooser. Start new moves the slots to
`files/saves/backup-N/` and runs a fresh game. The development APK keeps taking Start new
itself.

The template manifest names `engine_backup_rules.xml` (`fullBackupContent`) and
`engine_data_extraction_rules.xml` (`dataExtractionRules`); both include only
`files/saves/` for cloud backup and device transfer, so content caches and exports never
travel. `android:allowBackup` is `false` unless `release.toml` declares `[android].backup`;
with it false, the rules govern device transfer on Android 12 and later.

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
mobile acceptance record for the exact measured scope.

For changes to this host, run focused desktop input/UI/storage tests, export and
wrapper tests, desktop native/shell Clippy, Android-target Clippy and this device
check. Shared desktop changes also require the native desktop acceptance route. The
recorded Android fixture passes, including exact Wasm replay. After unlocking the
Mac, the shared desktop regression also passed: Metal presented frames, audio
callbacks produced nonzero samples, disk saves survived relaunch, and all 26
captured states matched Wasm. The earlier locked-session failure is retained in
the acceptance record. This check does not establish physical Android performance
or the separate native world/page-streaming and packaged-export acceptance routes.

## UI raster (`ui_raster`)

The mobile hosts paint the UI at the device scale, not at logical size stretched to the
surface ([device-scale UI rasterization](../architecture/mobile-hosts.md#device-scale-ui-rasterization)).
The package's `desktop.json` takes an optional `ui_raster` object (absent means
`{"mode":"device"}`, and packages without it keep today's bytes): `mode` is `device`,
`divisor` (with `divisor` 1..8 and `filter` `nearest` or `linear`), `world` or
`world_half`, plus `aliased_fonts` (at most 16 families, as `UiTextReport.font` reports
them) and `nearest_images` (at most 256 texture hashes). Until a release manifest table
carries it, no export command sets it; the CLI writes the default. The hosts read the
pixel receipt `k` only after a drawn frame while it is stale, never per frame, and an
`engine.ui_grid@1` scene always rasterizes at its own pixels and draws them ×`d` nearest.
Its safe area is taken in physical pixels, not whole points: 1080 px is 270 columns at
`d` = 4 on every density.
The development report's `ui` key counts `rasters`, `uploads`, `skipped`, `upload_bytes`,
`last_dirty`, `divisor` and `raster_scale`; an idle UI adds none to `rasters` or
`uploads`.

## Worker threads

Kiln runs parallel work on one process-wide pool. On Android and iOS it uses at most 4
threads by default, counting the calling thread, and fewer on a device with fewer cores.
Desktop builds use one thread per core, up to 32. Rapier's solver keeps its own threads for
3D and for 2D physics, each as many as the pool's count, so the limit covers them too; the
thread that steps physics sleeps while they run.

A game chooses another limit at the top of its application factory. The mobile hosts call
the factory before they read the package or decode an asset, so the pool has not started:

```rust
pub fn application() -> Result<EngineBuilder, String> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    engine_model::parallel::set_worker_limit(std::num::NonZeroUsize::new(2).unwrap())?;
    // ...
}
```

A limit of 1 runs all pool work on the calling thread. Once the pool has started, a
different limit is an error and the running one stays. Without the `cfg` the limit applies on
desktop too. A scripted project has no Rust factory and uses the default.

The limit changes cost, never results: simulation is bit-identical at any worker count, and
the count is not part of checkpoints, hashes or build identity. Editing the call is still a
change to the game's source, which makes a new build.

The default is a cautious choice, not a measured one. **Battery use and heat have not been
measured on a phone**, with this limit or without it. Profile on your target devices;
`EngineBuilder::set_parallel_systems(false)` is the other setting to compare.
