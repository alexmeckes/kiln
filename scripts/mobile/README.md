# Phone bring-up kit (SPK-1)

Scripts that run the engine's mobile proofs on this Mac's installed toolchain and on physical phones. They
install nothing, never create accounts or sign in, and touch only the dedicated fixture app ids. The
emulator and the Simulator are functional evidence; only physical-device runs can satisfy performance
budgets (device-lab.md v1), and those belong to SPK-6.

## Environment

```sh
. scripts/mobile/env.sh              # exports; works in zsh and bash
scripts/mobile/env.sh --check        # `ok:` / `missing: ... -- I-n: command` per prerequisite; exit 1 if any missing
```

Same names and values as `plan/runner-env.sh`, plus `ENGINE_ANDROID_BUILD_TOOLS` and `ENGINE_ANDROID_PLATFORM`
(the choice below). `--check` covers the installs I-1, I-2, I-3 and I-5 and the toolchain around them; I-4 (npm, Playwright),
I-6 (Capacitor) and I-7 (xcodegen, Gradle) belong to the packages that need them. Values already set in the shell win for `ANDROID_HOME`, `ANDROID_NDK_HOME`, `JAVA_HOME`,
`WASM_BINDGEN`, `HL`, `SIM_UDID` and `AVD`.

**Android build-tools rule** (`android_sdk.py`, `package-android.py` and the doctor in
`crates/engine_cli/src/doctor/prerequisites.rs` agree): `ENGINE_ANDROID_BUILD_TOOLS` if set, else the highest
installed `build-tools/<v>` with `v >= 35.0.0` holding `aapt`, `zipalign` and `apksigner`; platform:
`ENGINE_ANDROID_PLATFORM` if set, else the highest `platforms/android-<n>` with `n >= 35` holding `android.jar`.
Here that is `36.1.0` and `android-36`. The manifest keeps `targetSdkVersion=35`, `minSdkVersion=26`. The doctor
reports the choice as the observations `android_build_tools` and `android_platform`.

## Fixture ids

`fixture-ids.json` allows `com.engine.mobilefixture` and `com.engine.w64spike`. If the Personal Team cannot
register one, create the git-ignored `fixture-ids.local.json`:

```json
{"format": "engine.fixture-ids@1", "allowed": [], "replaces": {"com.engine.mobilefixture": "<prefix>.mobilefixture"}}
```

Scripts then use the replacement and accept exactly the replacement ids. Import `fixture_ids.allowed_ids()` and
`fixture_ids.resolve(app_id)`; both refuse everything else.

## Android (emulator or phone)

```sh
python3 "$HL" run --device "$SERIAL" --device-only --label SPK-1 -- \
  python3 scripts/check-mobile-player.py --output OUT --adb "$ADB" --serial "$SERIAL" [--touch-span-s 60] [--app-id ID]
node scripts/check-mobile-replay.mjs OUT web/pkg
```

`OUT/export` is an `engine export --target android --backend native` of the fixture (`prepare-mobile-fixture.py`).
`--touch-span-s 60` leaves `background.json` with a trace of about 3,600 input frames (the bound is 4,096; a
truncated trace fails). On a phone: unlock it, keep USB or Wi-Fi debugging on, Samsung Auto Blocker off. The tap
point is the Arena fixture's first touch control, so another fixture needs its own touch driver. A device whose user
is still locked (`am get-started-user-state 0` prints `RUNNING_LOCKED`, e.g. the AVD under a PIN keyguard) cannot
start the app: the script stops before installing anything and says to unlock it (`BLOCKED`, a developer action).

## iPhone (Personal Team, needs U-03)

```sh
python3 scripts/sign-ios-dev.py --list                       # what the developer can choose from
python3 scripts/sign-ios-dev.py --app OUT/export/Game.app --identity SHA1 --profile FILE.mobileprovision \
  --output OUT/signed/Game.app --device UDID
python3 "$HL" run --device UDID --device-only --label SPK-1 -- \
  python3 scripts/check-ios-device.py --output OUT --device UDID [--touch assisted]
```

`OUT/export` is an `--ios-platform device` export. The touch step is `assisted` (you tap the left control
twice; the script waits for it). `--touch xctest --xctestrun FILE` waits for a developer-signed UI-test runner
to press the control; no such runner is in the repository yet. Backgrounding launches Settings through
`devicectl`; if the phone refuses, the script prints one instruction and waits 90 s for you to leave the app
(`automation: assisted` in `report.json`). Personal Team profiles expire after 7 days.

## iOS 27 canary

```sh
python3 "$HL" run --device "$SIM_UDID" --label SPK-1 -- \
  python3 scripts/ios-canary.py --output NEW --simulator "$SIM_UDID" \
  [--developer-dir /path/to/Xcode-26.x/Contents/Developer] [--device UDID --identity SHA1 --profile FILE]
```

The Xcode that `xcode-select -p` selects (27.1 here) always runs first; each `--developer-dir` adds another
Xcode (a directory that resolves to one already listed is run once).

Output: `NEW/canary.json`, and per Xcode `NEW/xcode-<version>/simulator/` (exactly what
`check-ios-player.py` and `check-mobile-replay.mjs NEW/xcode-27.1/simulator web/pkg` read) and
`.../device/`. `winit_fails` on Xcode 27.1 fires CONT-6. Blocked installs are recorded in `canary.json` as
`BLOCKED I-n` errors and give `inconclusive`.

On Xcode 27.1 with the iOS 27 Simulator the winit host is killed at launch: UIKit logs "Application failed to launch:
UIScene life cycle is required for apps built with this SDK" and traps (EXC_BREAKPOINT in
`_UIApplicationEvaluateRuntimeIssueForNoSceneLifecycleAdoption`) before the app writes `mobile-report.json`, so the
XCTest driver only times out. The canary reads that line from the app's process log (`simulator-log.txt`; the process is
the exported `CFBundleExecutable`, `engine-ios`, not `Game`) and sets the run's `uiscene_launch_failure` and the file's
`"cause": "uiscene_required"`. Exit status is 0 for `winit_ok` and for `winit_fails` with a cause (a conclusive
answer; read `outcome`), 1 for `inconclusive` and for a failed check with no cause. A failed canary writes no
`background.json`, so run `check-mobile-replay.mjs` on it only when `outcome` is `winit_ok`.

## Acceptance records

`scripts/device-lab/acceptance.py` (see its docstring): `new`, `add-device`, `add-case`, `attach-parity`,
`validate`, `from-check`. `from-check OUT --dry-run` shows the DL-LIFE and DL-TOUCH cases a check output would
give and validates them; with `--record FILE --device ID` it writes them and refuses emulator and Simulator
output. DL-TOUCH stays `not_run` until a lab report supplies `touch_to_tick_p95_ms` (SPK-2/3).

## Tests

```sh
python3 -m unittest discover -s scripts/mobile -p 'test_mobile.py'          # ids, SDK choice, signing checks, canary logic,
                                                                            # the Android and iPhone flows against fake adb/devicectl
python3 -m unittest discover -s scripts/device-lab/tests -p 'test_acceptance.py'
```
