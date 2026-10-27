# Device lab and on-device profiling (design)

Status: **design, not implemented** (drafted 2026-10-26). The engine has never
run on a physical phone: [mobile acceptance](mobile-acceptance.json) and
[iOS acceptance](ios-acceptance.json) record an emulator and a Simulator only.
[Implementation status](implementation-status.md) stays authoritative. Companion
designs: [mobile hosts](mobile-hosts.md), [release pipeline](release-pipeline.md)
and [platform services](platform-services.md).

Motivating example: deciding whether a game with a coin pile, a skinned
character, about 150 UI entities and a low-resolution pixel renderer fits a
33 ms frame on a low-end Android phone needs repeatable workloads, per-phase
timings and acceptance records that later builds cannot borrow.

## Evidence rule

Only physical-device runs satisfy performance budgets. Emulator and Simulator runs are functional evidence only. A record names its build identities, device, host, workload and scope with explicit `limitations`, keeps every attempt including failures, and never certifies later builds.

## Device classes and default budgets

| Class | Example devices | Role |
| --- | --- | --- |
| `iphone` (tier A) | iPhone 12–15 class on the newest iOS | Current OS, UIScene, Metal |
| `iphone_floor` | iPhone SE 2/3 or iPhone 11 (A13, 3 GB) | Memory floor |
| `mid_android` (tier A) | Pixel 7a/8a class | Stock reference; 16 KB page-size developer option; power-rail measurement |
| `low_android` (tier B) | Galaxy A15/A16 class (Mali-G57, 4 GB) | The engine's low-end budget |
| `adreno_android` (tier B) | Snapdragon 4/6-series phone (Adreno 6xx) | GPU driver diversity |
| `floor_android` (below tier B) | Helio G35/G37 (PowerVR GE8320), Unisoc T606 or Mali-G52 phones with ≤ 3 GB RAM | Common in low-cost retention markets and installable under the Vulkan 1.1 filter; measured to set device exclusions, not to meet tier B budgets |
| Cloud | Firebase Test Lab game loops; Play pre-launch reports | Breadth for launch and crashes, not performance |

Default budgets (a game may tighten them in its case files):

| Metric | Tier A | Tier B |
| --- | --- | --- |
| Frame interval p95 / p99 (active) | ≤ 16.7 / 25 ms at 60 fps | ≤ 33.3 / 50 ms at a 30 fps cap |
| Stalls after a 10 s warmup | None over 100 ms; ≤ 1% over twice the target | Same |
| Ticks completed | 60 × active seconds ± 2; no overload discards | Same |
| Simulation per tick p95 (all phases) | ≤ 3.5 ms | ≤ 7 ms |
| UI per changed / unchanged frame | ≤ 2 / 0.2 ms | ≤ 4 / 0.2 ms |
| Render CPU p95 / host overhead p95 | ≤ 3 / 1 ms | ≤ 6 / 2 ms |
| GPU frame p95 (timestamps where supported) | ≤ 6 ms | ≤ 14 ms |
| Memory | ≤ 350 MB `phys_footprint` (iOS) / PSS | ≤ 300 MB PSS |
| Thermal over a 20-minute tap soak at about 25 °C | Never `serious` (iOS) / `SEVERE` (Android) | Same |
| Cold start to interactive (second launch / first launch with content unpack) | ≤ 3 / 5 s (iPhone), ≤ 4 / 6 s (mid Android) | ≤ 6 / 10 s |
| Touch-to-tick latency p95 | ≤ 100 ms | ≤ 100 ms |
| 30-minute idle battery | ≤ 1.3× a static-image reference build at equal brightness | Same |

## Lab builds

- A Cargo feature `lab` in the mobile hosts plus a host build flag. Store-channel builds compile it out; shipped binaries have no runtime switch.
- The same input tape with the lab on and off must produce identical checkpoint hashes (a unit test, repeated as a device spot check). Lab data never enters checkpoints.
- Today's development `mobile-report.json` (full state every 30 frames) becomes development-only; the lab report supersedes it for measurement.

## On-device profiler

- A ring of 36,000 frame records of 64 bytes each: display-link or present timestamps; ticks run; per-phase CPU time (input, ticks, `world_validation`, `restore_validation`, presentation, systems, UI layout, raster and upload, render extract and encode, submit, acquire, present); GPU timestamps when the adapter supports `TIMESTAMP_QUERY` (requested only in profile builds); pacer state and quality profile.
- Tick phases come from `Engine::step_profiled`, using the same series names as `engine profile` ([performance API](performance-api.md)).
- 1 Hz samples: thermal (`AThermal_getCurrentThermalStatus` / `ProcessInfo.thermalState`), memory (`/proc/self/status` or PSS / `phys_footprint`), battery level and current through a platform hook.
- Signposts (`os_signpost`, `ATrace`) for Instruments and Perfetto deep dives.
- Export flag `--diagnostics off|report|profile`.

### Headless profile mode

A lab request with `mode: headless_profile` runs an `engine profile` request (scenario format from [performance API](performance-api.md)) on the phone CPU with no renderer: an uninstrumented reference, warmup and measured executions emitting `tick.total`, `phase.*`, `system.*` and `slow_ticks`. Its final state hash must equal the desktop `engine profile` run of the same request, which is also the first native-ARM determinism check. Statistics code is shared with the CLI so numbers are comparable.

## Lab protocol

**Request** `engine.lab-request@1` (≤ 8 KiB): passed as an intent extra on Android (`am start … --es engine.lab <base64url>`), an environment variable through `xcrun devicectl device process launch` on iOS, or a lab-only plugin in WebView builds. Fields: `run_id`, `mode` (`play`, `soak`, `headless_profile`, `fault`), `duration_s`, `report_interval_ms` (≥ 1000), `trace.inputs` within the existing input-frame bounds (4,096 frames / 2 MiB; long soaks keep checkpoint hashes every 600 ticks instead), an optional profile `scenario`, and an optional `fault` (`panic_after_s`, `abort_after_s`; lab builds only).

**Report** `engine.lab-report@1` (atomic replace, ≤ 4 MiB, at most 1 Hz): build identity (`app_id`, version, build, simulation identity, binary sha256); device (model, OS, GPU adapter from the renderer's capabilities, page size, WebView version); a frame-interval histogram with p50/p95/p99/max and stalls over 100 ms; ticks completed against `60 × active seconds` and overload discards; phase timings including the world-validation share; thermal and memory series; a lifecycle log with monotonic timestamps; save and restore events (kind, bytes, ms, result); platform request and result ids; touch-to-tick latency samples.

**Locations:** Android lab builds write to the app's external files directory (`engine-lab/`) and are pulled with `adb pull`, which does not require a debuggable APK. iOS lab builds write to `Documents/engine-lab/` and are pulled with `devicectl device copy from --domain-type appDataContainer` (development-signed builds only). Test Lab game loops write to the result URI their intent provides.

## Drivers

`scripts/device-lab/lab.py` follows the existing `check-*.py` style: an inventory (`lab/devices.toml`: serial or UDID, class, whether Wi-Fi debugging is allowed), a case catalog (`lab/cases/*.toml`; the engine supplies generic cases and games add their own), an acceptance writer and an evidence layout under `<project>/.engine/evidence/device-lab/<run_id>/`. `finally` always calls `scripts/build_storage.py::finish_proof`.

- **Android:** `bundletool install-apks`, `am start` / `force-stop` / `kill`, `input tap|swipe` with surface-origin detection, `dumpsys meminfo|thermalservice|battery|batterystats`, `screencap` / `screenrecord`, optional Perfetto (frame timeline, CPU frequency, thermal, `android.power` rails) and `dumpsys SurfaceFlinger --latency` as a present-time cross-check.
- **iOS:** `devicectl device install|process launch|terminate|copy|info` and an XCTest UI driver on device (any installed bundle id, TestFlight builds included); optional `xctrace record` (Time Profiler, Metal System Trace) for release candidates. Each run owns and removes its DerivedData.
- **WebView builds:** on Android, WebView CDP (`adb forward tcp:9222 localabstract:webview_devtools_remote_<pid>` and Playwright `connectOverCDP`) reuses `scripts/performance-player.mjs` metrics; on iOS, an in-page lab reporter, with Safari Web Inspector as the manual fallback.
- **Safety:** drivers only install, clear or uninstall app ids listed in the inventory's allowlist, as `scripts/check-mobile-player.py` and `scripts/check-ios-player.py` already do. They never erase devices or touch other apps.
- **Device lock and queue:** phones and the machine's Xcode/Gradle/emulator capacity are serial resources. `lab.py` takes a per-device lock and a machine-wide heavy-job lock (at most a configured number of concurrent Xcode, Gradle, emulator, Simulator or device jobs), queues requests in order and records wait time in the report. Nightly release lanes and overnight soaks get separate time windows so they never contend for a phone.
- **Ads safety (hard rule):** no case interacts with ad UI on a build that carries live ad units. `DL-ADS` runs only on lab-channel or test-unit builds; `DL-STORE` and every run on an internal or store build never taps an ad or purchase offer. Each lab report includes the platform request log, and a run fails if it shows any live-unit ad request. Automated or self-generated impressions on live units are invalid traffic.
- **Waiting:** long soaks run as background jobs; agents poll them with waits of at most 270 s.

## Case catalog

Each case has an id, an automation level (`auto`, `assisted`, `manual`) and the hosts it applies to.

Core cases:

- **DL-LAUNCH** — first launch after install (including Android content unpack), cold and warm launch to the first interactive frame.
- **DL-TOUCH** — UI taps, world taps, multi-touch, edge gestures against system gestures, touch-to-tick latency.
- **DL-LIFE** — 20 background/foreground cycles, 5 lock/unlock cycles, Control Center, notification shade, a system sheet, an OS kill and relaunch, a locked rotation attempt, Android split-screen (assisted). Ticks are frozen in background, input is neutral on resume, no device fault.
- **DL-SAVE** — swipe-kill loses at most the autosave interval; 50 kill-during-save loops never corrupt the last good save; upgrade install N → N+1 with a progress migration; downgrade rejected without overwrite; corrupt save quarantined; clock moved forward and backward (capped credit, nothing granted backwards); time-zone change.
- **DL-PERF** — a 10-minute soak on every release candidate and a 30-minute soak weekly against the budgets; battery is an `assisted` case over Wi-Fi debugging with the cable unplugged.
- **DL-HEADLESS** — the game's declared profile scenario on the phone CPU.
- **DL-NET** — airplane mode at launch and mid-session: fully playable, ads and analytics fail quietly; flaky network.
- **DL-SAFEAREA** — screenshots on notch, Dynamic Island, punch-hole and gesture-bar devices.
- **DL-16KB** — launch and two minutes of play with a 16 KB page size (`getconf PAGE_SIZE` = 16384).
- **DL-STORE** — install from TestFlight and Play internal; the version shown; an update over the previous store build keeps progress. Never taps ad or purchase offers.
- **DL-IPAD-COMPAT** — an iPhone-only build on an iPad Simulator in compatibility mode: launch, touch, lifecycle and safe area (App Review runs iPhone apps this way).
- **DL-CRASH** — a lab `fault` request appears symbolicated with the panic message in the crash console within 15 minutes; Android ANRs are surfaced.

Service cases (once providers exist): **DL-ADS** (lab or test-unit builds only: consent form in the EEA debug geography, ATT prompt, rewarded test ad load/show/reward/cancel/no-fill/offline, reward granted exactly once as a recorded host message, audio and GPU survive the overlay), **DL-IAP** (`assisted`: a person signs in the sandbox or licence-tester account and confirms each purchase sheet; agents never enter credentials or confirm purchases; sandbox non-consumable and consumable, cancel, pending, voided purchase, interrupted purchase, restore after reinstall, kill before finish), **DL-NOTIF** (permission, fire while killed, tap opens the app and delivers a host message, plan replaced on resume), **DL-HAPTIC** (works and respects the system setting), **DL-AUDIO** (audible output, silent switch, call or alarm interruption).

## Physical-phone spike template

Before committing a game to a host, run a representative workload (a single scene with an orthographic camera, baked static meshes, a configurable number of live physics bodies including zero, particle bursts, a skinned character with ≤ 64 joints, a 40-row virtualized UI collection and touch buttons, a per-tick economy system storing decimal strings) on at least one device of each tier for 10-minute soaks per host. Record cold start, frame and tick series, headless tick cost with the world-validation share, memory, thermal, a lifecycle loop, touch latency and native/Wasm replay of a 4,096-frame device segment, a store-installed build, and survival of ten full-screen system overlays with exactly one reward. Then apply cheap mitigations (opt-level 3, fewer bodies, half render scale, effects off) and soak again.

## Decision rules

Device baselines feed engine decisions that are otherwise speculative:

- **Release validation policy.** Adopt a release-only periodic complete-world validation policy (a kernel contract change requiring its own review) if any of these holds: tier A validation plus restore p95 > 1.0 ms per tick, tier A tick p95 > 3.5 ms, or tier B tick p95 > 7 ms. Full validation stays the default for development, tests, scenarios, profiles, replays and Studio, and is forced at startup, after restore, every N ticks, before every checkpoint, save or progress capture, on ticks carrying platform messages, on any tick whose `engine.platform@1` request serial, effect serial or desired revision advanced, and on world admission. Hosts dispatch platform requests, effects and desired state only after a fully validated boundary, so nothing reaches a store, an ad SDK or the notification scheduler from a state full validation would have quarantined. A shadow replay of recorded release tapes under full validation in CI proves no fault was masked. Incremental dirty-set validation stays out of scope; earlier experiments regressed ([performance](performance.md)).
- **Presentation rebuild.** If presentation is at least 10% of a tick, propose an on-demand presentation policy. It is an `engine_core` contract change, not a host frame-diet option: `step_inner` builds presentation every step, a presentation error (for example a matrix decomposition failure) quarantines that tick, and `engine_web` samples presentation after every tick for interpolation. The proposal must keep decomposition validity inside world validation at the same tick, keep the per-tick previous/current samples interpolation needs, and pass the simulation proofs (`cargo test -p engine_core --test scene_projection --test presentation_math`, `node crates/engine_core/examples/verify_motion.mjs`) with its own review, like the validation policy.
- **Quality defaults and GPU backend.** Device results set the initial quality profile per GPU family and any Vulkan-to-GL override.

## Acceptance record

`engine.device-acceptance@1`, stored as `docs/device-lab-acceptance.json` for engine fixtures and under a game's own `docs/` for game builds:

```json
{"format":"engine.device-acceptance@1","date":"…","passed":false,"scope":"…",
 "build":{"app_id":"…","version":"0.1.0","build":137,"host":"native","channel":"lab","simulation_identity":"…",
          "binary_sha256":"…","export_manifest_sha256":"…","engine_commit":"…","game_commit":"…"},
 "lab_host":{"os":"…","xcode":"…","adb":"…","runner":"macos-device-lab"},
 "devices":[{"id":"mid-android-1","class":"mid_android","model":"…","os":"…","gpu":"…","ram_gb":8,"page_size":4096}],
 "cases":[{"id":"DL-PERF-SOAK-10","device":"mid-android-1","status":"passed|failed|blocked|not_run","automation":"auto",
           "metrics":{"frame_p95_ms":15.9},"thresholds":{"frame_p95_ms":16.7},"evidence":["frames.json","screen.png"],
           "attempts":[{"status":"failed","reason":"adb disconnect"},{"status":"passed"}]}],
 "parity":{"passed":true,"reports":[]},
 "limitations":["CPU-side frame intervals, not display present time"],
 "gate_review":{"reviewer":"…","verdict":"…","date":"…"}}
```

- **Flake policy:** every attempt is kept; a case that fails then passes is `flaky` and needs three consecutive clean passes before promotion; an infrastructure failure (`blocked`) never counts as a pass.
- **Promotion:** internal → closed/external requires a passing release-candidate record on the `iphone`, `mid_android` and `low_android` classes for the core cases plus every implemented service case; closed → production also needs Test Lab and pre-launch reports without new crash clusters. Test Lab and pre-launch devices never request ads (the host detects them), so their runs cannot generate ad traffic.

## Measurement hygiene

Battery and thermal runs are unplugged (Wi-Fi debugging), at fixed brightness with auto-brightness off, in airplane mode unless the case needs network, at about 25 °C. CPU-side frame intervals are not display present times; release candidates cross-check with Perfetto or `xctrace`. Three phones are a small sample; Test Lab and pre-launch reports add breadth for crashes and launch only.

## Verification of the lab

Python unit tests for the acceptance writer and catalog; the lab on/off hash test; a forced `adb` disconnect recorded as `blocked`, not passed; Simulator and emulator runs proving report pulls (functional only).
