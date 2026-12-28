# Phone bring-up kit (SPK-1)

Scripts that run the engine's mobile proofs on this Mac's installed toolchain and on physical phones. They
install nothing, never create accounts or sign in, and touch only the dedicated fixture app ids. The
emulator and the Simulator are functional evidence; only physical-device runs can satisfy performance
budgets (device-lab.md v1), and those belong to SPK-6.

## Environment

```sh
. scripts/mobile/env.sh              # exports; works in zsh and bash
scripts/mobile/env.sh --check        # `ok:` / `missing: ... -- fix` per prerequisite; exit 1 if any missing
```

It exports the Android, iOS and build settings, the `hk_*` helpers, and `ENGINE_ANDROID_BUILD_TOOLS` and
`ENGINE_ANDROID_PLATFORM` (the choice below). `--check` covers Xcode, the Android SDK, the Rust targets and crates,
wasm-bindgen and the toolchain around them, not npm, Playwright, Capacitor, xcodegen or Gradle.

Optional tools are looked for under `$HK_ROOT`; unset, under a folder one or two levels above the repository that
holds `plan/heavy_lock.py`, else under the repository root (wasm-bindgen then comes from `.tools/bin`, as the
top-level README installs it). `HL` names a lock script that serializes heavy jobs on a shared machine; it is not part
of this repository. Without one `HL` stays unset, `hk_build` runs the command directly, and you drop the
`python3 "$HL" run ... --` prefix from the commands below. Values already set in the shell win for `ANDROID_HOME`, `ANDROID_NDK_HOME`, `JAVA_HOME`,
`WASM_BINDGEN`, `HL`, `SIM_UDID`, `HK_SIM_UDID`, `AVD` and the sccache names (`RUSTC_WRAPPER`, `SCCACHE_DIR`,
`SCCACHE_CACHE_SIZE`, `CARGO_NET_OFFLINE`, set only when `/opt/homebrew/bin/sccache` exists).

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

The emulator is the program's own `hk_pixel8` AVD (`$AVD`; Android 36, Pixel 8, no lock credential). Start it with
`-no-window -no-snapshot-save` and stop only an emulator you started:

```sh
nohup python3 "$HL" run --label SPK-1 -- "$ANDROID_HOME/emulator/emulator" -avd "$AVD" -no-window -no-audio -no-boot-anim -no-snapshot-save > emulator.log 2>&1 &
SERIAL=$(hk_wait_emulator)           # call again until it prints the serial
python3 "$HL" run --device "$SERIAL" --device-only --label SPK-1 -- \
  python3 scripts/browser/check-mobile-player.py --output OUT --adb "$ADB" --serial "$SERIAL" [--touch-span-s 40] [--app-id ID]
node scripts/verify/check-mobile-replay.mjs OUT web/pkg
"$ADB" -s "$SERIAL" emu kill         # only the one you started
```

`OUT/export` is an `engine export --target android --backend native` of the fixture (`prepare-mobile-fixture.py`).

**Choosing `--touch-span-s`.** The app's input trace holds at most 4,096 frames and counts every focused tick from
launch, through background and resume (EI-115). So `resumed.json` carries the launch overhead plus the span times the
tick rate, not the span times 60. A device ticks at 4 per presented frame up to 60 per second. Measured on `hk_pixel8`
(Oct 27, software-rendered SwiftShader, about 9.5 presented frames per second, about 36 ticks per second): `--touch-span-s 40`
gave 96 frames at `initial.json`, 1,767 at `background.json` and 1,779 at `resumed.json`. A phone ticks at up to 60 per second:
with the 1,412-frame overhead the earlier AVD run recorded (`docs/evidence/mobile-acceptance.json`) about 45 s is the most that fits, so use
40 or less everywhere. A truncated trace fails the run.

On a phone: unlock it, keep USB or Wi-Fi debugging on, Samsung Auto Blocker off. The tap point is the Arena fixture's
first touch control, so another fixture needs its own touch driver. A device whose user is still locked
(`am get-started-user-state 0` prints `RUNNING_LOCKED`, e.g. an AVD under a PIN keyguard) cannot start the app: the
script stops before installing anything and says to unlock it (`BLOCKED`, a developer action).

Crash markers are counted only in `logcat -d -T <device clock read before the install>` (`logcat.txt` holds just this run),
so a crash of an earlier run on a shared emulator never fails this one; the shared buffer is never cleared.

**`report.json` states how the run ended.** `stage` is the last step started (`preflight`, `install`, `initial`, `touched`,
`background`, `resumed`, `saved`, `relaunched`). `blocked` appears only when the device or its connection, not the app,
stopped the run: `developer action` (a locked device) or `adb connection lost` (`devicectl connection lost` for the iPhone
script). A run whose cleanup fails (force-stop, the logcat read, the storage cleanup) has `passed: false` and `error` says why.
The script still exits 1 for every failed or blocked run.

## iPhone (Personal Team, needs U-03)

```sh
python3 scripts/dev/sign-ios-dev.py --list                       # what the developer can choose from
python3 scripts/dev/sign-ios-dev.py --app OUT/export/Game.app --identity SHA1 --profile FILE.mobileprovision \
  --output OUT/signed/Game.app --device UDID
python3 "$HL" run --device UDID --device-only --label SPK-1 -- \
  python3 scripts/verify/check-ios-device.py --output OUT --device UDID [--touch assisted]
```

`OUT/export` is an `--ios-platform device` export. The touch step is `assisted` (you tap the left control
twice; the script waits for it). `--touch xctest --xctestrun FILE` waits for a developer-signed UI-test runner
to press the control; no such runner is in the repository yet. Backgrounding launches Settings through
`devicectl`; if the phone refuses, the script prints one instruction and waits 90 s for you to leave the app
(`automation: assisted` in `report.json`). Personal Team profiles expire after 7 days.

## iOS 27 canary

```sh
python3 "$HL" run --device "$SIM_UDID" --label SPK-1 -- \
  python3 scripts/dev/ios-canary.py --output NEW --simulator "$SIM_UDID" \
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
output. DL-TOUCH stays `not_run` until a lab report supplies `touch_to_tick_p95_ms` (SPK-2/3). A report with
`blocked` (a locked device, a lost `adb` or `devicectl` connection) gives DL-LIFE `blocked`, never `failed`, and no
DL-TOUCH attempt, so a later clean run still reads `passed`. DL-TOUCH is `failed` only when the run failed at or before
the touch step (`stage` `preflight`, `install`, `initial` or `touched`); a failure after it adds no DL-TOUCH attempt.

## Tests

```sh
python3 -m unittest discover -s scripts/mobile -p 'test_mobile.py'          # ids, SDK choice, signing checks, canary logic,
                                                                            # the Android and iPhone flows against fake adb/devicectl
python3 -m unittest discover -s scripts/device-lab/tests -p 'test_acceptance.py'
```
