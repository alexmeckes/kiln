# Device lab and on-device profiling (design)

Status: **frozen v1, signed off by the developer on 2026-10-27 (U-04)**. Design, not
implemented (drafted 2026-10-26, frozen 2026-10-26). The engine has never run on
a physical phone: [mobile acceptance](../evidence/mobile-acceptance.json) and
[iOS acceptance](../evidence/ios-acceptance.json) record an emulator and a Simulator only.
[Implementation status](../history/implementation-status.md) stays authoritative. Companion
designs: [mobile hosts](mobile-hosts.md), [release pipeline](release-pipeline.md),
[platform services](platform-services.md) and
[pixel presentation](pixel-presentation.md). A change to a frozen budget, schema
or bound needs a new review and sign-off.

Motivating example: deciding whether a game with a coin pile, a skinned
character, about 150 UI entities and a low-resolution pixel renderer fits a
33 ms frame on a low-end Android phone needs repeatable workloads, per-phase
timings and acceptance records that later builds cannot borrow.

## Evidence rule

Only physical-device runs satisfy performance budgets. Emulator and Simulator runs are functional evidence only. A record names its build identities, device, host, workload and scope with explicit `limitations`, keeps every attempt including failures, and never certifies later builds.

## Device classes

| Class | Tier | Example devices | Role |
| --- | --- | --- | --- |
| `iphone` | A | iPhone 13–15 class (A15–A17 Pro) on the newest iOS | Current OS, UIScene, Metal |
| `iphone_floor` | A, memory floor | iPhone SE 2/3 or iPhone 11 (A13–A15, 3–4 GB) on the oldest iOS the build supports | Memory and battery floor |
| `mid_android` | A | Pixel 7a/8a class | Stock reference; 16 KB page-size developer option; power-rail measurement |
| `low_android` | B | Galaxy A15/A16 class (Mali-G57/G68, 4 GB) | The engine's low-end budget |
| `adreno_android` | B | Snapdragon 4/6-series phone (Adreno 6xx) | GPU driver diversity |
| `floor_android` | below B | Helio G35/G37 (PowerVR GE8320), Unisoc T606 or Mali-G52 phones with ≤ 3 GB RAM and a 64-bit userspace | Common in low-cost retention markets and installable under the Vulkan 1.1 filter; measured to set device exclusions, not to meet tier B budgets. Phones with a 32-bit-only userspace cannot install an arm64-only build and are excluded by ABI |
| Cloud | — | Firebase Test Lab game loops; Play pre-launch reports | Breadth for launch and crashes, not performance |

Where a named model is no longer sold new, the nearest current model with the same GPU family and RAM stands in, and the record names it.

## Budgets per device class

These are the engine's default budgets. A game may only tighten them in its case files; the acceptance writer rejects a looser threshold. For `floor_android` each cell is an **exclusion trigger**: a device that trips any of them is excluded in the store's device catalog rather than optimized for. "Recorded" means measured and kept, never a pass/fail line.

| Metric | `iphone` | `iphone_floor` | `mid_android` | `low_android` | `adreno_android` | `floor_android` (exclude if) |
| --- | --- | --- | --- | --- | --- | --- |
| Frame target (pacer cap) | 60 fps | 60 fps | 60 fps | 30 fps | 30 fps | 30 fps |
| Frame interval p95 / p99, active | ≤ 16.7 / 25 ms | ≤ 16.7 / 25 ms | ≤ 16.7 / 25 ms | ≤ 33.3 / 50 ms | ≤ 33.3 / 50 ms | p95 > 50 ms on the lowest quality profile |
| Stalls after a 10 s warmup | 0 over 100 ms; ≤ 1% over 33.4 ms | 0 over 100 ms; ≤ 1% over 33.4 ms | 0 over 100 ms; ≤ 1% over 33.4 ms | 0 over 100 ms; ≤ 1% over 66.7 ms | 0 over 100 ms; ≤ 1% over 66.7 ms | more than 1 stall over 250 ms per minute |
| Ticks completed | 60 × active s ± 2; 0 overload discards | 60 × active s ± 2; 0 overload discards | 60 × active s ± 2; 0 overload discards | 60 × active s ± 2; 0 overload discards | 60 × active s ± 2; 0 overload discards | any overload discard |
| Simulation per tick p95 (all phases) | ≤ 3.5 ms | ≤ 3.5 ms | ≤ 3.5 ms | ≤ 7 ms | ≤ 7 ms | > 10 ms |
| UI per changed / unchanged frame p95 | ≤ 2 / 0.2 ms | ≤ 2 / 0.2 ms | ≤ 2 / 0.2 ms | ≤ 4 / 0.2 ms | ≤ 4 / 0.2 ms | recorded |
| Render CPU p95 / host overhead p95 | ≤ 3 / 1 ms | ≤ 3 / 1 ms | ≤ 3 / 1 ms | ≤ 6 / 2 ms | ≤ 6 / 2 ms | recorded |
| GPU frame p95 (timestamps where supported) | ≤ 6 ms | ≤ 6 ms | ≤ 6 ms | ≤ 14 ms | ≤ 14 ms | recorded |
| Peak memory | ≤ 350 MB `phys_footprint` | ≤ 300 MB `phys_footprint` | ≤ 350 MB PSS | ≤ 300 MB PSS | ≤ 300 MB PSS | > 300 MB PSS, or any low-memory kill during DL-LIFE |
| Thermal (see soaks below) | never `serious` | never `serious` | never `SEVERE` | never `SEVERE` | never `SEVERE` | `SEVERE` within 10 min on the lowest profile |
| Cold start to interactive, second / first launch | ≤ 3 / 5 s | ≤ 3.5 / 6 s | ≤ 4 / 6 s | ≤ 6 / 10 s | ≤ 6 / 10 s | > 10 / 15 s |
| Touch-to-tick latency p95 | ≤ 100 ms | ≤ 100 ms | ≤ 100 ms | ≤ 100 ms | ≤ 100 ms | > 150 ms |
| Battery, active: drain per 10 min over the 30-min tap soak | ≤ 4% | ≤ 6% | ≤ 4% | ≤ 3% | ≤ 3% | recorded |
| Battery, idle: 30 min open without input | ≤ 1.3× a static-image reference build | ≤ 1.3× | ≤ 1.3× | ≤ 1.3× | ≤ 1.3× | recorded |
| Download size, store-reported for that device | ≤ 150 MB | ≤ 150 MB | ≤ 100 MB | ≤ 100 MB | ≤ 100 MB | ≤ 100 MB (same bundle) |
| Installed size after first launch (app plus unpacked content) | ≤ 300 MB | ≤ 300 MB | ≤ 250 MB | ≤ 250 MB | ≤ 250 MB | ≤ 250 MB (same bundle) |
| WebView hosts: Wasm instantiation | ≤ 1.5 s | ≤ 2 s | ≤ 1.5 s | ≤ 3 s | ≤ 3 s | > 5 s |
| WebView hosts: GPU context losses in a soak | 0 unrecovered; count recorded | 0 unrecovered; count recorded | 0 unrecovered; count recorded | 0 unrecovered; count recorded | 0 unrecovered; count recorded | any unrecovered loss |

Cloud devices have no performance budget: a run passes when every model launches and shows no crash or ANR.

How the rows are measured and why the numbers hold together:

- **CPU phases fit the frame.** At 60 fps one tick runs per frame: 3.5 + 2 + 3 + 1 = 9.5 ms of main-thread CPU against 16.7 ms. At the 30 fps cap two ticks run per frame: 2 × 7 + 4 + 6 + 2 = 26 ms against 33.3 ms. A game that tightens one phase may not loosen another.
- **Soaks.** Frame, stall, tick, memory and thermal rows are judged on `DL-PERF-SOAK-10` (every release candidate and host gate) and thermal again over the whole 30 minutes of the weekly `DL-PERF-SOAK-30`, at 20–26 °C ambient, recorded in the report. Reaching the governor's step-down trigger in [mobile hosts](mobile-hosts.md#quality-profile-and-thermal-governor) (`serious` or `SEVERE`) fails the thermal row; the governor is a safety net, not the budget.
- **Frames and pacing.** Frame rows count presented frames. A display callback the [frame pacer](mobile-hosts.md#frame-pacer) skips writes no frame record and is no interval, but its time and ticks count in `clock.active_s` and `ticks` (`frames.skipped` counts such callbacks after the warm-up). Frame and stall rows are judged only on runs with `pacing: active`, which `mobile-perf.py` soaks send by default. A `pacing: auto` run presents at the Idle and Deep idle rates when untouched: its frame rows are recorded, never judged, and `DL-PERF-IDLE-30` uses it.
- **Memory.** iOS `phys_footprint`; Android total PSS (`dumpsys meminfo`). WebView builds add the WebView content process; where it cannot be read automatically the record says so in `limitations`.
- **Battery.** Unplugged over Wi-Fi debugging at a fixed 50% brightness with auto-brightness off. Android uses the charge counter (µAh); iOS uses the reported battery level over the whole run, and the record states that level's resolution as a limitation.
- **Size.** iOS downloads are larger for the same content because the store-encrypted executable does not compress. The measured engine baseline is about 43.0 MB uncompressed for the Arena fixture's release `aarch64-linux-android` library and 43.0 MB for its `aarch64-apple-ios` binary (`docs/evidence/mobile-acceptance.json`, `docs/evidence/ios-acceptance.json`). The budgets stay well below the stores' 200 MB lines (Play's compressed base-module limit; Apple's cellular-download prompt). All Android classes share one bundle, so the tier B number binds it.

## Lab builds

- A Cargo feature `lab` in the mobile hosts plus a host build flag. Store-channel builds compile it out; shipped binaries have no runtime switch.
- The same input tape with the lab on and off must produce identical checkpoint hashes (a unit test, repeated as a device spot check). Lab data never enters checkpoints.
- Today's development `mobile-report.json` (full state every 30 frames) becomes development-only; the lab report supersedes it for measurement.

## On-device profiler

- A ring of 36,000 frame records of 64 bytes each (10 minutes at 60 fps, 2.3 MB): display-link or present timestamps; ticks run; per-phase CPU time (input, ticks, `world_validation`, `restore_validation`, presentation, systems, UI layout, raster and upload, render extract and encode, submit, acquire, present); GPU timestamps when the adapter supports `TIMESTAMP_QUERY` (requested only in profile builds); pacer state and quality profile. A longer run keeps the newest 36,000 records for export; percentiles and histograms cover every frame of the run.
- Tick phases come from `Engine::step_profiled`, using the same series names as `engine profile` ([performance API](../guides/performance-api.md)).
- 1 Hz samples: thermal (`AThermal_getCurrentThermalStatus` / `ProcessInfo.thermalState`), memory (`/proc/self/status` or PSS / `phys_footprint`), battery level and current through a platform hook.
- Signposts (`os_signpost`, `ATrace`) for Instruments and Perfetto deep dives.
- Export flag `--diagnostics off|report|profile`.

### Headless profile mode

A lab request with `mode: headless_profile` runs an `engine profile` request (scenario format from [performance API](../guides/performance-api.md)) on the phone CPU with no renderer: an uninstrumented reference, warmup and measured executions emitting `tick.total`, `phase.*`, `system.*` and `slow_ticks`. Its final state hash must equal the desktop `engine profile` run of the same request, which is also the first native-ARM determinism check. Percentiles use one nearest-rank implementation shared by the CLI and the lab: it moves out of `crates/engine_cli/src/profile.rs` into `engine_runtime`, next to `step_profiled`, so numbers are comparable. A completed headless run writes a zero-byte `frames.bin` and a `full-report.json` holding its `headless` object (there is no host runtime to report), so `check-lab-report.py` accepts it like any other complete run.

## Lab protocol

**Request** `engine.lab-request@1` (≤ 8 KiB): passed as an intent extra on Android (`am start … --es engine.lab <base64url>`), an environment variable through `xcrun devicectl device process launch` on iOS, or a lab-only plugin in WebView builds. Unknown fields are rejected. Fields:

| Field | Bound |
| --- | --- |
| `run_id` | 1 to 64 characters `[A-Za-z0-9_-]` |
| `mode` | `play`, `soak`, `headless_profile` or `fault` |
| `duration_s` | 1 to 7,200 |
| `report_interval_ms` | 1,000 to 60,000 |
| `trace` | optional `{tape: sha256, path}`: an input tape pushed into `engine-lab/tapes/` before launch, within the existing input-frame bounds (4,096 frames / 2 MiB); the host checks the sha256 before replaying it. Long soaks without a tape keep checkpoint hashes every 600 ticks instead |
| `scenario` | optional `{sha256, path}`: an `engine profile` request file, `headless_profile` only |
| `fault` | optional `{panic_after_s}` or `{abort_after_s}`, 1 to 3,600; lab builds only, rejected otherwise |
| `validation` | optional `"full"` (default) or `{"periodic": N}`, N 1 to 600, `headless_profile` only: the policy of the measured runs ([validation policy](validation-policy.md)); the reference and warm-ups stay Full, and the report's `headless.validation_policy` carries `{policy, full_steps, partial_steps}` of the last measured run |
| `presentation_faults` | optional array of 1 to 5 unique kinds from `mesh`, `texture`, `audio`, `material_program` and `instance_table`; `play` and `soak` only, lab builds only (BETA-E5). The mobile host fails the first resource of each listed kind it loads, on purpose, so the real degrade path runs ([F5](mobile-hosts.md#handle-states-and-faults)). The development report (`full-report.json`, never `report.json`) then holds `presentation_faults`, `presentation_faults_dropped` and `presentation_fault_injection: {requested, applied: [{kind, id}]}`; `scripts/check-presentation-faults.py` drives it on a device |
| `pacing` | optional `"auto"` (default) or `"active"`, `play` and `soak` only. `active` holds the pacer in Active for the whole recording, through the same input as a game's `engine.presentation_activity@1` `active` hint, so the app presents at its Active rate with or without touches; thermal and low power do not lower it, and lifecycle suspension still applies. The report echoes it as `host.pacing`. Tape input never counts as a touch. A lab build from before EN-34 refuses the field (unknown fields are rejected), so an `active` request needs an app built at or after EN-34; `auto` is left out of the request and works with either |

Tapes and scenarios travel as files because an inline 2 MiB tape cannot fit an 8 KiB request. A replayed tape enters the simulation only through the ordinary input lane, exactly like any replay.

**Report** `engine.lab-report@1` (atomic replace, ≤ 4 MiB, at most 1 Hz): build identity (`app_id`, version, build, simulation identity, binary sha256); device (model, OS, GPU adapter from the renderer's capabilities, page size, WebView version); a presented-frame interval histogram with p50/p95/p99/max and stalls over 100 ms, and the count of callbacks the pacer skipped; ticks completed against `60 × active seconds` and overload discards; phase timings including the world-validation share; thermal, memory and battery series (≤ 7,200 samples each); a lifecycle log with monotonic timestamps (≤ 1,024 events); save and restore events (kind, bytes, ms, result; ≤ 1,024); platform request and result ids (≤ 4,096); touch-to-tick latency samples (≤ 4,096, a uniform reservoir beyond that).

**Locations:** Android lab builds write to the app's external files directory (`engine-lab/`) and are pulled with `adb pull`, which does not require a debuggable APK. iOS lab builds write to `Documents/engine-lab/` and are pulled with `devicectl device copy from --domain-type appDataContainer` (development-signed builds only). Test Lab game loops write to the result URI their intent provides.

## Drivers

`scripts/device-lab/lab.py` follows the existing `check-*.py` style: an inventory (`lab/devices.toml`: serial or UDID, class, whether Wi-Fi debugging is allowed, the app-id allowlist), a case catalog (`lab/cases/*.toml`; the engine supplies generic cases in `scripts/device-lab/cases/` and games add their own under their project's `lab/cases/`), an acceptance writer and an evidence layout under `<project>/.engine/evidence/device-lab/<run_id>/`. The inventory is machine-local and git-ignored, because it holds serials and UDIDs; a committed `lab/devices.example.toml` shows its shape. `finally` always calls `scripts/build_storage.py::finish_proof`.

- **Android:** `bundletool install-apks`, `am start` / `force-stop` / `kill`, `input tap|swipe` with surface-origin detection, `dumpsys meminfo|thermalservice|battery|batterystats|diskstats`, `screencap` / `screenrecord`, optional Perfetto (frame timeline, CPU frequency, thermal, `android.power` rails) and `dumpsys SurfaceFlinger --latency` as a present-time cross-check.
- **iOS:** `devicectl device install|process launch|terminate|copy|info` and an XCTest UI driver on device (any installed bundle id, TestFlight builds included); optional `xctrace record` (Time Profiler, Metal System Trace) for release candidates. Each run owns and removes its DerivedData.
- **WebView builds:** on Android, WebView CDP (`adb forward tcp:9222 localabstract:webview_devtools_remote_<pid>` and Playwright `connectOverCDP`) reuses `scripts/performance-player.mjs` metrics; on iOS, an in-page lab reporter, with Safari Web Inspector as the manual fallback.
- **Safety:** drivers only install, clear or uninstall app ids listed in the inventory's allowlist, as `scripts/check-mobile-player.py` and `scripts/check-ios-player.py` already do. They never erase devices or touch other apps.
- **Device lock and queue:** phones and the machine's Xcode/Gradle/emulator capacity are serial resources. `lab.py` takes a per-device lock and a machine-wide heavy-job lock (at most a configured number of concurrent Xcode, Gradle, emulator, Simulator or device jobs), queues requests in order and records wait time in the report. A phone soak holds only its device lock. Nightly release lanes and overnight soaks get separate time windows so they never contend for a phone.
- **Ads safety (hard rule):** no case interacts with ad UI on a build that carries live ad units. `DL-ADS` runs only on lab-channel or test-unit builds; `DL-STORE` and every run on an internal or store build never taps an ad or purchase offer. Each lab report includes the platform request log, and a run fails if it shows any live-unit ad request. Automated or self-generated impressions on live units are invalid traffic.
- **Waiting:** long soaks run as background jobs; agents poll them with waits of at most 270 s.

## Case catalog

Each case has an id, an automation level (`auto`, `assisted`, `manual`) and the hosts it applies to.

Core cases:

- **DL-LAUNCH** — first launch after install (including Android content unpack), cold and warm launch to the first interactive frame.
- **DL-TOUCH** — UI taps, world taps, multi-touch, edge gestures against system gestures, touch-to-tick latency.
- **DL-LIFE** — 20 background/foreground cycles, 5 lock/unlock cycles, Control Center, notification shade, a system sheet, an OS kill and relaunch, a locked rotation attempt, Android split-screen (assisted). Ticks are frozen in background, input is neutral on resume, no device fault.
- **DL-SAVE** — swipe-kill loses at most the autosave interval; 50 kill-during-save loops never corrupt the last good save; upgrade install N → N+1 with a progress migration; downgrade rejected without overwrite; corrupt save quarantined; clock moved forward and backward (capped credit, nothing granted backwards); time-zone change.
- **DL-PERF** — `DL-PERF-SOAK-10`, a 10-minute tap soak with `pacing: active` on every release candidate and host gate; `DL-PERF-SOAK-30`, a 30-minute tap soak with `pacing: active` weekly that also carries the active battery row; `DL-PERF-IDLE-30` (`assisted`, cable unplugged over Wi-Fi debugging), the idle battery row against a static-image reference build, run with `pacing: auto`.
- **DL-HEADLESS** — the game's declared profile scenario on the phone CPU.
- **DL-OVERLAY** — ten shows and dismissals of a lab-only full-screen overlay proxy that stands in for an ad SDK's view controller or activity, each ending in a rewarded-style callback: 0 crashes or faults, the surface renders after every dismiss, and the reward arrives exactly once per show as a recorded host message. Real SDKs are covered by DL-ADS.
- **DL-NET** — airplane mode at launch and mid-session: fully playable, ads and analytics fail quietly; flaky network.
- **DL-SAFEAREA** — screenshots on notch, Dynamic Island, punch-hole and gesture-bar devices.
- **DL-SIZE** — download size per device from the export (`bundletool get-size total` with the device's spec; the Xcode App Thinning Size Report for its variant) and installed size after first launch (`dumpsys diskstats` on Android; `assisted` from the storage settings screen on iOS).
- **DL-16KB** — launch and two minutes of play with a 16 KB page size (`getconf PAGE_SIZE` = 16384).
- **DL-STORE** — install from TestFlight and Play internal; the version shown; an update over the previous store build keeps progress. Never taps ad or purchase offers.
- **DL-IPAD-COMPAT** — an iPhone-only build on an iPad Simulator in compatibility mode: launch, touch, lifecycle and safe area (App Review runs iPhone apps this way).
- **DL-CRASH** — a lab `fault` request appears symbolicated with the panic message in the crash console within 15 minutes; Android ANRs are surfaced.

Service cases (once providers exist): **DL-ADS** (lab or test-unit builds only: consent form in the EEA debug geography, ATT prompt, rewarded test ad load/show/reward/cancel/no-fill/offline, reward granted exactly once as a recorded host message, audio and GPU survive the overlay), **DL-IAP** (`assisted`: a person signs in the sandbox or licence-tester account and confirms each purchase sheet; agents never enter credentials or confirm purchases; sandbox non-consumable and consumable, cancel, pending, voided purchase, interrupted purchase, restore after reinstall, kill before finish), **DL-NOTIF** (permission, fire while killed, tap opens the app and delivers a host message, plan replaced on resume), **DL-HAPTIC** (works and respects the system setting), **DL-AUDIO** (audible output, silent switch, call or alarm interruption).

## Physical-phone spike template

Before committing a game to a host, run a representative workload (a single scene with an orthographic camera, baked static meshes, a configurable number of live physics bodies including zero, particle bursts, a skinned character with ≤ 64 joints, a 40-row virtualized UI collection and touch buttons, a per-tick economy system storing decimal strings) on at least one device of each tier for 10-minute soaks per host. Record cold start, frame and tick series, headless tick cost with the world-validation share, memory, thermal, a lifecycle loop, touch latency and native/Wasm replay of a 4,096-frame device segment, a store-installed build, and DL-OVERLAY. Then apply cheap mitigations (opt-level 3, fewer bodies, half render scale, effects off) and soak again.

**Host-viability thresholds.** A host passes the spike on a class when that class's budgets above hold over `DL-PERF-SOAK-10`, with three differences:

- Headless simulation per tick p95 passes at ≤ 4 ms on tier A and ≤ 8 ms on tier B, not 3.5 and 7 ms, so a host is not rejected for cost that the release validation policy can remove. A result between the budget and this threshold fires that decision rule (below).
- Battery is a soft check: any class draining more than 4% per 10 minutes is flagged, not failed.
- Frame p99, UI, render CPU, host overhead, GPU time and size are recorded, not judged.

WebView hosts are judged on the same rows plus Wasm instantiation, WebGL2 availability and the context-loss count.

| Spike row | Case and metric |
| --- | --- |
| Cold start, second / first launch | DL-LAUNCH `cold_start_s`, `first_launch_s` |
| Frame interval p95 | DL-PERF-SOAK-10 `frame_p95_ms` |
| Stalls | DL-PERF-SOAK-10 `stalls_over_100ms`, `share_over_2x_target` |
| Tick progress | DL-PERF-SOAK-10 `ticks_completed`, `overload_discards` |
| Headless tick p95 and validation share | DL-HEADLESS `tick_p95_ms`, `world_validation_share` |
| Peak memory | DL-PERF-SOAK-10 `memory_peak_mb` |
| Thermal | DL-PERF-SOAK-10 `thermal_max` |
| Lifecycle loop | DL-LIFE `crashes`, `faults`, `background_ticks`, `restore_exact` |
| Touch latency and replay | DL-TOUCH `touch_to_tick_p95_ms`; `parity.passed` on a 4,096-frame segment |
| Store-installed build | DL-STORE `reached_gameplay` |
| Overlay survival | DL-OVERLAY `crashes`, `renders_after_dismiss`, `rewards_per_show` |
| WebView extras | DL-LAUNCH `wasm_instantiate_s`; capabilities `webgl2`; DL-PERF-SOAK-10 `context_losses` |

## Decision rules

Device baselines on the game's own content (its DL-HEADLESS scenario and soaks) feed engine decisions that are otherwise speculative:

- **Release validation policy.** Adopted Nov 9 (PX-18, developer approval; [validation policy](validation-policy.md)). Release builds run `ValidationPolicy::Periodic { every: 300 }` (bounds 1-600); debug and dev builds, Studio, `engine_web`, tests, scenarios, profiles, replays and every tool run Full. Complete-world validation is forced at startup, after restore and on every engine candidate, at every absolute tick that is a multiple of N and on any step call once N - 1 step calls passed without it (paused calls included), on steps carrying host-channel (platform) messages, on any step whose `engine.platform@1` request serial, effect serial or desired revision advanced, before every checkpoint, save (`Engine::validate_full`) or progress capture, and on world admission (world sessions are Full-only). Between those points each step runs component-local checks: the values written that step through Full's own per-value functions and the validators of the resources it borrowed mutably, so a corrupt value still faults at the tick it was written. Limit: a cross-entity or whole-world violation written and repaired between two Full points is not detected under the policy; it never reaches a save, checkpoint, progress capture, platform dispatch or admission. Hosts dispatch platform requests, effects and desired state only after a fully validated boundary, so nothing reaches a store, an ad SDK or the notification scheduler from a state full validation would have quarantined. Until CI runs (U-41), the local proofs replay Periodic-recorded tapes under full validation (the shadow replay) to find masked transient faults. Adoption rests on the dev-profile desktop measurements (validation and restore validation about 88% of the slice tick) and the developer's Nov 9 approval, not on the tier A/B thresholds above, since no device tick number existed: a waiver of this trigger. Incremental dirty-set validation (making Full itself incremental) stays out of scope; earlier experiments regressed ([performance](../history/performance.md)).
- **Presentation rebuild.** Adopted Nov 9 (CONT-5, developer approval with the PR): dirty-row presentation, an `engine_core` contract ([engine contracts](engine-contracts.md#presentation)). Presentation stays a step product: each step recomputes only the rows whose output can have changed (a changed, added or removed component, a spawn, despawn, reparent or recycle, an own or ancestor `Transform` or parent change, a matrix-dirty skin joint or sprite bone, a parent, joint or bone that was despawned or lost its `Transform`, or a presentation modifier's scope) and reuses every other row, which is bit-identical because a row is a pure function of unchanged inputs. A drawn frame reads `presentation_ref()` and rebuilds nothing. The three conditions hold: a presentation error (a non-finite decomposition, a missing joint transform, exclusive sprite geometry, a modifier error) still quarantines the tick that caused it, with the same message as the full build, and the published list stays the last good list; interpolation keeps its per-tick previous/current samples, taken from the world after every tick; and the simulation proofs pass (`cargo test -p engine_core --test scene_projection --test presentation_math`, `node crates/engine_core/examples/verify_motion.mjs`). Debug and dev builds also run the full build after every step and fault on any difference; `Engine::set_presentation_mode(PresentationMode::PerTick)` keeps the full per-tick build as a reference and kill switch. Row computation never moves to the drawn frame, because fault timing must not depend on pacing.
- **Quality defaults and GPU backend.** Device results set the initial quality profile per GPU family and any Vulkan-to-GL override.
- **Device exclusions.** A `floor_android` (or any) device that trips an exclusion trigger above is excluded in the Play device catalog by model, with the record cited.

## Acceptance record

`engine.device-acceptance@1`, stored as `docs/device-lab-acceptance.json` for engine fixtures and under a game's own `docs/` for game builds:

```json
{"format":"engine.device-acceptance@1","date":"…","passed":false,"scope":"…",
 "build":{"app_id":"…","version":"0.1.0","build":137,"host":"native","channel":"lab","simulation_identity":"…",
          "binary_sha256":"…","export_manifest_sha256":"…","engine_commit":"…","game_commit":"…"},
 "lab_host":{"os":"…","xcode":"…","adb":"…","runner":"macos-device-lab"},
 "devices":[{"id":"mid-android-1","class":"mid_android","model":"…","os":"…","gpu":"…","ram_gb":8,"page_size":4096}],
 "cases":[{"id":"DL-PERF-SOAK-10","device":"mid-android-1","status":"passed|failed|flaky|blocked|not_run","automation":"auto",
           "metrics":{"frame_p95_ms":15.9},"thresholds":{"frame_p95_ms":16.7},"evidence":["frames.json","screen.png"],
           "attempts":[{"status":"failed","reason":"adb disconnect"},{"status":"passed"}]}],
 "parity":{"passed":true,"reports":[]},
 "limitations":["CPU-side frame intervals, not display present time"],
 "gate_review":{"reviewer":"…","verdict":"…","date":"…"}}
```

- **Bounds:** ≤ 16 devices, ≤ 512 cases and ≤ 16 attempts per case; evidence paths are relative and stay inside the run directory; each `limitations` entry ≤ 512 characters; unknown fields rejected.
- **Computed, not asserted:** `passed` is true exactly when every required case passed on every required class and `parity.passed` is true. The writer computes it and rejects a record whose stated value differs, or whose thresholds are looser than the defaults.
- **Flake policy:** every attempt is kept; a case that fails then passes is `flaky` and needs three consecutive clean passes before promotion; an infrastructure failure (`blocked`) never counts as a pass.
- **Promotion:** internal → closed/external requires a passing release-candidate record on the `iphone`, `mid_android` and `low_android` classes for the core cases plus every implemented service case; closed → production also needs Test Lab and pre-launch reports without new crash clusters. Test Lab and pre-launch devices never request ads (the host detects them), so their runs cannot generate ad traffic.

## Schema register

Classes as in [pixel presentation](pixel-presentation.md#contract-conventions): **D** device state (never saved or compared), **E** evidence (never read by the simulation), **C** machine or test configuration. No lab schema names an asset or entity; none is game-specific.

| Schema or item | Owner | Bounds | Class | References | Verification route |
| --- | --- | --- | --- | --- | --- |
| `lab` feature, profiler ring, `--diagnostics` flag | `engine_desktop` (`native/mobile/lab.rs`); the WebView lab reporter in `web/`; the export flag in `engine_cli` | ring 36,000 × 64 B; compiled out of store channels | D | none | lab on/off identical checkpoint hashes (unit test and a device spot check); mobile route |
| Shared percentile code | `engine_runtime` (moved from `engine_cli/src/profile.rs`) | nearest-rank, as today | — | none | existing `engine_cli` profiling tests unchanged; one shared test |
| `engine.lab-request@1` | parser `engine_desktop`; writer `scripts/device-lab/lab.py` | table above; ≤ 8 KiB | C (host input; a tape enters only through the input lane) | tape and scenario files by sha256 | parser tests (oversize, unknown field, bad sha256, `fault` on a non-lab build all rejected); Python writer tests |
| `engine.lab-report@1` | writer `engine_desktop`; reader `lab.py` | ≤ 4 MiB, ≤ 1 Hz, series and log limits above | E | build identities | writer tests (atomic replace, limits); report pulls on the Simulator and emulator (functional only) |
| `engine.device-acceptance@1` | `scripts/device-lab` acceptance writer | bounds above | E | build identities; evidence files | Python tests: computed `passed`, flake rule, `blocked` never passes, looser thresholds rejected, forced `adb` disconnect recorded as `blocked` |
| `lab/devices.toml` | `lab.py` | ≤ 32 devices, ≤ 16 allowlisted app ids per device; machine-local, git-ignored | C | none | Python tests: allowlist enforced, unknown class rejected |
| `lab/cases/*.toml` | engine cases in `scripts/device-lab/cases/`; game cases in the game | id `DL-[A-Z0-9-]{1,40}`; automation and hosts enums; duration ≤ 7,200 s; thresholds only tighter than the defaults | C | tapes and scenarios by path | catalog tests |

## Measurement hygiene

Battery and thermal runs are unplugged (Wi-Fi debugging), at a fixed 50% brightness with auto-brightness off, in airplane mode unless the case needs network, at 20–26 °C ambient, which the report records. CPU-side frame intervals are not display present times; release candidates cross-check with Perfetto or `xctrace`. Three phones are a small sample; Test Lab and pre-launch reports add breadth for crashes and launch only.

## Verification of the lab

Python unit tests for the acceptance writer and catalog; the lab on/off hash test; a forced `adb` disconnect recorded as `blocked`, not passed; two concurrent requests for one phone queued, not interleaved; a fixture platform log with a live-unit request fails the run; Simulator and emulator runs proving report pulls (functional only).

## Changes in the v1 freeze

- Budgets now have a number for every device class, including `iphone_floor`, `adreno_android` and exclusion triggers for `floor_android`, and new rows for active battery, download size, installed size and WebView hosts. Thermal is judged on the 10-minute and 30-minute soaks (the draft's 20-minute soak existed nowhere else) at 20–26 °C.
- The `iphone` class is the iPhone 13–15 class; `floor_android` requires a 64-bit userspace.
- Host-viability thresholds for the spike are written down, with their differences from the budgets (headless tick 4 / 8 ms, battery soft at 4% per 10 minutes) and a row-to-case map; DL-OVERLAY and DL-SIZE are new cases; DL-PERF names its three soaks.
- The lab request carries tapes and scenarios as sha256-checked files (an inline 2 MiB tape cannot fit 8 KiB); request, report, acceptance, inventory and case files have bounds and a schema register; `passed` is computed; thresholds may only tighten; the inventory is machine-local.
- The profiler ring is 10 minutes, and percentiles cover the whole run; percentile code moves to `engine_runtime` so the CLI and the lab share it.
