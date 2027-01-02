# Shipping mobile hosts (design)

Status: **frozen v1 contract**. Drafted 2026-10-26 and
frozen 2026-10-27 by contract review. The ABI header and compatibility
checks exist, and MobileCore (the ABI entry points, lifecycle state machine and
H1-H17 frame stages, with stub modules for later packages) is implemented behind the winit and
UIScene-seed adapters; the Swift and Kotlin shells and the later packages' behavior described
here remain unimplemented. The current Android and iOS hosts are described by
[mobile exports](../guides/mobile-exports.md) and [iOS exports](../guides/ios-exports.md), and
implementation status stays authoritative: no rule
here may be cited as current behavior until its package lands with evidence.
The normative C header is [`hosts/abi/engine_host.h`](../../hosts/abi/engine_host.h);
this guide explains it. Companion designs: [platform services](platform-services.md)
(frozen v1), [release pipeline](release-pipeline.md),
[device lab](device-lab.md) and [pixel presentation](pixel-presentation.md)
(both frozen v1).

Motivating example: a portrait free-to-play game must present rewarded ads,
StoreKit and Play Billing sheets, consent forms and notification prompts over the
engine's surface, keep its saves across app updates, and ship through the stores.
This guide defines hosts that can do that while keeping every engine invariant:
deterministic fixed ticks, native/Wasm replay parity, and device callbacks that
never change simulation state.

Rules carry ids so packages can cite them: **T** threading, **A** ABI, **C**
callbacks, **F** faults, **J** JNI binding, **W** toolchain wrapper, **L**
lifecycle, **H** frame stages, **B** service bridge, **R** registration seam,
**U** touch and back, **E** environment, **D** diagnostics and lab. Each rule
that needs a test names it as `file::function (package that creates it)`.

## Freeze rules

- Frozen means the header (functions, types, enum values, LP64 layouts), the call-validity and callback rules, the threading rules, the lifecycle table and effective-state rule, the frame-stage order and owners, the service routing table, the registration-seam shapes and the wrapper export rule are the contract every MH, REL, PX, LAB and WEB package builds against. A package that finds the contract wrong stops and files a change; it never diverges silently.
- After sign-off every change waits for the developer's approval. Until merges, an approved change edits this version in place. After that, a change to an existing declaration, enum value, layout or call semantics bumps `ENGINE_HOST_ABI`; an addition (a function, an enum value, a flag bit) keeps the version but adds its lines to `hosts/abi/abi_symbols.txt` and `hosts/abi/layout.json` and passes `python3 hosts/abi/check_abi.py`. The shell and the engine library are always built together by export, so no deployed app mixes versions; the version guards stale generated projects during development.
- Tightening a bound, adding a test or clarifying text that changes no behavior needs only the Opus gate.

## Decisions

| # | Decision | Reason |
| --- | --- | --- |
| M1 | One embedder model: MobileCore in `engine_desktop::native::mobile` behind a small C ABI, called by engine-owned Swift (UIScene) and Kotlin shells. winit leaves the `mobile` feature after parity ([migration](#migration)). | iOS 27 requires UIScene; third-party SDKs need real Swift and Kotlin apps (PLAN §4 decision 2). |
| M2 | The header is written by hand and is normative; Rust mirrors it and `hosts/abi/check_abi.py` plus a Rust layout test keep them identical. No cbindgen. | A generated header would make the code the contract and let it drift with every edit; cbindgen is also not installed and installs wait for the developer. |
| M3 | Shells report only OS states (ACTIVE, INACTIVE, BACKGROUND). OBSCURED is derived in Rust from the ads port events ([L2](#effective-state)). | One implementation of the overlay rule; it removes the Android race between `onStop` and `onAdShowedFullScreenContent`, and `ads.surface_cleared` and synthesized-dismiss rules already live in the Rust driver. |
| M4 | Every callback except `wake` fires only inside an engine-thread ABI call. `wake` is the one any-thread callback and only asks for an `engine_host_poll`. | Rust never re-enters the shell; save I/O and journal writes can still finish while no frames run (BACKGROUND, OBSCURED). |
| M5 | Each outbound port message names exactly one service; MobileCore splits `begin_session` and `reconcile` per service. Shell routers are a table lookup. | Routing logic exists once, in Rust (PLAN principle 3). |
| M6 | Device loss: **at most three recoveries in any 60 s window; the fourth loss inside the window is terminal**, on mobile and web alike. Mobile faults (`device_lost`) after saving; the web downgrades once, then shows its fatal screen. | The draft faulted on the third mobile loss while acts on the fourth; rule is the one its acceptance and the WebView section already state, so mobile adopts it. PLAN's row "three-failures fault" is read as "fault on the fourth loss in 60 s". |
| M7 | Clock values come from the shell through the pull callback `read_clock`; the cadence lives in Rust. | Platform clock reads stay native; the embed driver can script them; one implementation of sample cadence. |
| M8 | The toolchain-generated wrapper is the only crate that defines ABI symbols, through one macro. | The selected factory reaches the ABI exactly as today's wrappers pass `Some(game::application)`; no symbol can come from two crates. |

## Why the current hosts change

The current host is one winit `ApplicationHandler` (`crates/engine_desktop/src/native/mobile.rs`) with `android-native-activity` and the UIKit app-delegate backend. It cannot ship a monetized game:

| Gap | Evidence | Design response |
| --- | --- | --- |
| Third-party SDKs cannot be linked | Android APK has `hasCode="false"` and is built with aapt (`scripts/package-android.py`); iOS is a flat cargo-built bundle (`scripts/package-ios.py`) | Engine-owned Gradle/Kotlin and Xcode/Swift shells ([release pipeline](release-pipeline.md)) |
| iOS 27 requires the UIScene life cycle for apps built with the newest SDK | winit 0.30's iOS backend is app-delegate based | Swift `SceneDelegate` shell |
| Launch exits after any gameplay update | `mobile.rs` restores only the exact slot | Restore matrix with durable progress and a recovery screen |
| Saves only on suspend | `mobile.rs` `suspended()` | Autosave plus event saves |
| Touch reaches only UI; no world-anchored UI | `mobile.rs` touch path; no projections passed to the painter | Touch routing to world pointer rays; per-frame anchor projection |
| Blurry UI on 2–3× screens; full-surface upload every frame | Overlay rasterized at logical size and linearly upscaled | Device-scale rasterization, unchanged-frame skip, partial upload |
| 60 fps forever | Redraw every 16 ms | Frame pacer with an activity hint |
| GPU torn down on every system sheet | iOS resign-active runs the full suspension | INACTIVE and OBSCURED states keep the device |
| Lost device or surface is fatal | `crates/engine_render/src/renderer.rs` device-lost fault | Release and re-admit devices around the retained runtime ([L8](#device-loss)) |
| Full state serialized every 30 frames in release | `mobile.rs` report | Development-only report; release breadcrumb ring |
| No portrait lock, edge-to-edge, predictive back or 16 KB checks | Packager manifests | Config-driven shells and static checks |

## Architecture: the embedder model

The engine keeps simulation, rendering, UI, audio, saves and platform-service transport in Rust behind a small versioned C ABI. Thin engine-owned native shells own the OS lifecycle and the vendor SDKs.

```text
+---------------- iOS app (generated Xcode project) -----------------+
| AppDelegate (module launch hooks) -> SceneDelegate                  |
|   EngineViewController (CAMetalLayer, CADisplayLink, touches, insets)|
| EngineServices (Swift package): EngineModule, Registry, ServiceRouter|
| GeneratedModules.swift (export) -> hosts/modules/<id>/ios sources   |
+--------------------------------|------------------------------------+
                                 | Engine Embedding ABI v1 (engine_host.h, module EngineCore)
+------------- Android app (Gradle, Kotlin) -------------------------+
| EngineActivity: SurfaceView, Choreographer, WindowInsets, back,     |
|   audio focus, onTrimMemory, SplashScreen | engine.host.EngineNative|
| engine-services: EngineModule, Registry, ServiceRouter              |
| GeneratedModules.kt (export) -> hosts/modules/<id>/android sources  |
+--------------------------------|------------------------------------+
                                 v  (Android: JNI glue over the same functions, J1-J6)
+------ Rust: engine_desktop::native::mobile (feature "mobile") --------+
| ffi.rs (catch_unwind, status codes, the export macro) -> core.rs      |
|  lifecycle.rs  pacing.rs  touch.rs  world_ui.rs  ui_scale.rs  saves.rs |
|  services.rs  device_loss.rs  quality.rs  share.rs  crash.rs          |
|  diagnostics.rs + lab.rs                                              |
|  devices: SceneRenderer (wgpu Metal/Vulkan), NativeUi, NativeAudio    |
|  PlayerRuntime + SaveStore + engine_platform_host::host::PlatformHost |
+-----------------------------------------------------------------------+
per-game wrapper crate (generated by crates/engine_cli/src/toolchain/{ios,android}.rs, W1-W8)
  engine_desktop::engine_host_exports!(Some(game::application))
  -> staticlib -> EngineCore.xcframework (ios-arm64, ios-arm64-simulator)
  -> cdylib libengine_android.so (JNI_OnLoad registers engine.host.EngineNative)
crates/engine_ios, crates/engine_android: the same macro with None, for the bundled sample
examples/mobile_embed_driver.rs drives the same functions on macOS for tests
```

- Surfaces come from raw handles: `wgpu::SurfaceTargetUnsafe::CoreAnimationLayer` on iOS (no Objective-C in Rust) and an `AndroidNdkWindowHandle` on Android. The shell guarantees each native window outlives its surface ([A8](#entry-points)).
- The service modules depend only on the shell's router and the port JSON, never on the Rust host, so they can also be wrapped as WebView plugins ([WebView host](#webview-host)).
- A desktop **embed driver** (`crates/engine_desktop/examples/mobile_embed_driver.rs`) drives the real ABI functions from a scripted tape of lifecycle, surface (`EH_SURFACE_HEADLESS`), touch, frame times, clock samples, environment, back, memory and service events, produces the standard report, and is compared with Wasm by `scripts/check-mobile-replay.mjs`. It is the builders' inner loop and never mobile-host evidence.

### Threading

- **T1 Engine thread.** Every ABI function except `engine_host_abi_version`, `engine_host_prepare` and `engine_host_last_error` runs on the shell's engine thread: the platform main thread on both OSes in version 1 (iOS main queue, Android main `Looper`). No locks are needed. A dedicated Android render thread would change this rule and needs ABI version 2.
- **T2 Binding.** The first call with a new handle binds it to the calling thread. It also attaches the platform session ([B2](#service-bridge)) and delivers the callbacks `engine_host_prepare` left pending (buffered log lines and a `restore_failed` fault) before doing its own work; shells make that first call `engine_host_poll`. A later call from another thread returns `EH_WRONG_THREAD` and changes nothing; `engine_host_destroy` from another thread logs and leaks rather than race. Test: `crates/engine_desktop/tests/mobile_abi.rs::wrong_thread_rejected`.
- **T3 Prepare.** `engine_host_prepare` may run on any thread (a worker is expected, so launch never blocks the watchdog), with at most one call in flight. It calls no callback except `wake`. The prepared runtime is handed to the engine thread, so MobileCore's prepared state must be `Send` (test `mobile_abi.rs::prepared_state_is_send`). `engine_runtime::install_application` keeps the factory in a thread-local, so MobileCore installs the factory on the prepare thread and again on the engine thread at the binding call, skipping either install when `engine_runtime::has_application()` is already true.
- **T4 Callbacks** run only inside an engine-thread ABI call, on that thread. The exception is `wake` ([C8](#callbacks)), which Rust workers may call from any thread.
- **T5 No re-entry.** An ABI call made from inside a callback returns `EH_BUSY` and changes nothing; the shell re-posts it to the engine thread (`DispatchQueue.main.async`, `Handler.post`). Test: `mobile_abi.rs::reentrant_call_is_busy`.
- **T6 SDK threads.** Modules marshal every SDK callback to the engine thread before handing it to the router. The one exception is 's: GMA Next-Gen requires `MobileAds.initialize` on a background executor, so the Android ads module calls it on `Dispatchers.IO` and posts its completion back to the engine thread before it reports `capabilities{ads}` ([the port](platform-services.md#the-port)).
- **T7 Rust workers** (the save I/O worker and the existing asset loaders) never call the shell except through `wake`.

## Engine Embedding ABI

The header is [`hosts/abi/engine_host.h`](../../hosts/abi/engine_host.h). It imports into Swift as the clang module `EngineCore` (`hosts/abi/module.modulemap`); Android reaches the same functions through JNI ([J1–J6](#jni-binding-android)).

### Header, versions and layout

- **A1 Files.** `hosts/abi/engine_host.h` (normative), `module.modulemap`, `abi_symbols.txt` (the exported symbols), `layout.json` (the LP64 layout the C compiler computes), `check_abi.py` and `tests/` (the C test, an argument-checking stub, a clang-module import and a Swift type-check). `python3 hosts/abi/check_abi.py` compiles the header as strict C11 for the host, arm64 iOS, the iOS Simulator and Android API 26 and as C++17 for the host, runs the C test, compares `layout.json`, and type-checks the Swift import. With `--library PATH` it checks a built `.a` or `.so` (W5).
- **A2 Version.** `ENGINE_HOST_ABI` is `1`. `engine_host_abi_version()` returns the library's version; `EhConfig.abi` and `EhConfig.size` must equal `ENGINE_HOST_ABI` and `sizeof(EhConfig)`, otherwise prepare returns `EH_ABI_MISMATCH`. Test: `mobile_abi.rs::abi_mismatch_rejected`.
- **A3 Layout.** Version 1 is defined for LP64 targets only (arm64 iOS and Android; arm64 and x86_64 macOS for the embed driver). The layouts are pinned by static assertions in `tests/abi_test.c` and recorded in `layout.json`: `EhClockSample` 88 bytes, `EhEnvironment` 16, `EhCallbacks` 64, `EhConfig` 192 (`build` at 24, `data_dir` at 32, `environment` at 112, `callbacks` at 128). MobileCore's `#[repr(C)]` mirror is checked against `layout.json` by `crates/engine_desktop/tests/mobile_abi.rs::layout_matches_header`.
- **A4 Enums and reserved values.** Every enum is 4 bytes and is passed as an unsigned 32-bit integer; Rust declares those parameters and fields as `u32` and validates them, never as Rust enums. An unknown value, a non-zero reserved field or an unknown flag bit in an input returns `EH_ERR`. Shells ignore unknown bits in `host_state` flags and treat an unknown status as `EH_ERR`.
- **A5 Status.** `EH_OK`; `EH_ERR` (invalid argument or not valid in this state; `engine_host_last_error` has the reason); `EH_BUSY` (T5, or a full inbound queue, B4); `EH_FAULTED` (the handle is faulted or in recovery, F1); `EH_ABI_MISMATCH`; `EH_WRONG_THREAD` (T2). Every non-`EH_OK` status means nothing changed.
- **A6 One host.** At most one live handle per process; a second prepare returns `EH_ERR` (`host_exists`). After `engine_host_destroy` a new prepare is allowed (the restart path, F2).

### Entry points

| Function | Valid states (F1) | Contract |
| --- | --- | --- |
| `engine_host_abi_version()` | any, any thread | Returns the library's `ENGINE_HOST_ABI`. |
| `engine_host_prepare(cfg, &host, err, cap)` | no live host; any thread | **A7.** Validates and copies `cfg` (the caller may free it on return). Then, in order: installs the panic hook and the factory (T3); `Lab::open` (D3); verifies the package from `content_dir` or the Android `AAssetManager` (today's `verify_native_package` and APK unpack into `data_dir`); runs the [restore matrix](#restore-matrix-inside-engine_host_prepare); creates `PlatformHost::new` from the journal file (live-ops values first, B2); and, for a `headless_profile` lab request, runs it here (D3). Returns `EH_OK` with the handle, or `EH_ERR`/`EH_ABI_MISMATCH` with a NUL-terminated reason in `err`. A package that fails verification is `EH_ERR`; the shell shows its native fatal screen ("reinstall"). A failed restore is not an error: the handle starts in RECOVERY and the fault is delivered at the binding call (T2). |
| `engine_host_attach_surface(host, kind, handle, w, h, scale)` | PREPARED, RUNNING, RECOVERY | **A8.** `kind` is `EH_SURFACE_CA_METAL_LAYER` (an unretained `CAMetalLayer*` the view keeps alive), `EH_SURFACE_ANDROID_WINDOW` (an `ANativeWindow*` on which the caller holds one reference) or `EH_SURFACE_HEADLESS` (`NULL`, embed driver only). The handle must stay valid until `engine_host_detach_surface` returns. Sizes are physical pixels, 1..=16,384; `scale` is pixels per layout point, 0 < scale ≤ 8. Attaching while attached is `EH_ERR`. |
| `engine_host_resize(host, w, h, scale)` | attached | New drawable size or scale; resets touches and the UI capture like today's resize arm. |
| `engine_host_insets(host, safe[4], gesture[4])` | any but FAULTED | `[left, top, right, bottom]` in surface pixels: the safe area (bars, cutouts, home indicator) and the system-gesture areas. Each value is finite, ≥ 0 and at most the surface dimension. |
| `engine_host_detach_surface(host)` | every state, including FAULTED | Returns after the GPU released the surface ([L5](#transitions)). |
| `engine_host_lifecycle(host, state)` | every state | `EH_ACTIVE`, `EH_INACTIVE` or `EH_BACKGROUND`; `EH_OBSCURED` is `EH_ERR` ([L1](#os-states)). In FAULTED and RECOVERY it is recorded but runs no saves. |
| `engine_host_touch(host, id, phase, x, y)` | RUNNING | [U1](#touch-routing). |
| `engine_host_frame(host, frame_seconds)` | RUNNING | One display-link callback: the [frame stages](#engine_host_frame-stages). `frame_seconds` is the vsync target time on Rust's `Instant` clock (iOS `CACurrentMediaTime()`, which `mach_absolute_time` backs; Android `frameTimeNanos / 1e9`, `CLOCK_MONOTONIC`), finite and non-decreasing (a decrease counts as zero elapsed). Ticks use its deltas. |
| `engine_host_poll(host)` | every state | Non-frame work: drain the inbound queue into the driver and journal ([B5](#service-bridge)), finish save and journal I/O and run the commit barrier, deliver pending callbacks. Never ticks or renders. Shells call it after every `wake` and as the binding call. |
| `engine_host_service_event(host, json, len)` | every state; after a `panic` fault `EH_FAULTED` | [B4](#service-bridge). |
| `engine_host_back(host, &consumed)` | RUNNING | [U4](#back). |
| `engine_host_memory_warning(host, level)` | RUNNING | MobileCore drops rebuildable caches (UI raster cache, idle render targets); never simulation state. While no surface is bound (BACKGROUND, or detached) either level releases the kept GPU and audio devices (L5). |
| `engine_host_environment(host, env)` | any but FAULTED | [E1](#environment). |
| `engine_host_audio(host, event)` | RUNNING | `INTERRUPTED` silences the mixer and pauses the stream; `RESUMED` and `ROUTE_CHANGED` restart the output stream on the current route. An `INTERRUPTED` that arrives while no devices exist (a renderer still opening, [L6](#transitions)) is remembered until `RESUMED`, `ROUTE_CHANGED` or BACKGROUND, and the new stream starts silenced. The shell owns the iOS `AVAudioSession` category and Android audio focus. |
| `engine_host_clock_changed(host)` | RUNNING | The wall clock or time zone changed; MobileCore pulls a sample ([B6](#service-bridge)). |
| `engine_host_recover(host, action, dir)` | FAULTED or RECOVERY | [F4](#handle-states-and-faults). |
| `engine_host_lab_event(host, json, len)` | RUNNING; lab builds only | [D4](#diagnostics). `EH_ERR` (`lab_disabled`) without the `lab` feature. |
| `engine_host_last_error(host, buf, cap)` | any | Copies the handle's last error (truncated, NUL-terminated) and returns its full length; 0 for `NULL` or no error. |
| `engine_host_destroy(host)` | any | **A10.** Unless FAULTED or RECOVERY, performs the transition to BACKGROUND first (saves included) and waits at most 2,000 ms for in-flight writes; then joins workers and frees. Callbacks may fire during destroy. |

- **A9 Call sequence.** Prepare on a worker → on the engine thread: `engine_host_poll` (binding call) → `engine_host_environment` and `engine_host_insets` as they change → `engine_host_attach_surface` when the layer or window exists → `engine_host_lifecycle` on every OS change → `engine_host_frame` on every display-link callback while frames are requested ([C4](#callbacks)) → `engine_host_touch`, `engine_host_service_event`, `engine_host_back` as they happen → `engine_host_poll` after each `wake` → `engine_host_detach_surface` before the window goes away → `engine_host_destroy` at teardown. Test: `crates/engine_desktop/tests/mobile_abi.rs::shell_call_sequence`, the Rust twin of the C test's sequence.
- **A11 Panics.** Every entry point runs inside `catch_unwind`. A panic becomes `EH_FAULTED` plus `fault("panic")` in the same call. Game release profiles therefore need `panic = "unwind"`; export refuses `abort` and never rewrites the profile (W3). Test: `mobile_abi.rs::panic_becomes_fault`.
- **A12 JSON** at the boundary is UTF-8, bounded and parsed with duplicate-key rejection.

### Callbacks

All eight pointers in `EhCallbacks` are required; prepare returns `EH_ERR` if any is `NULL`. `user` is passed back unchanged. Strings and buffers are valid only during the call.

- **C1 `log(user, level, message)`**: `EH_LOG_ERROR` to `EH_LOG_DEBUG`, UTF-8, at most 1,024 bytes (truncated at a character boundary), at most 50 lines per second (excess dropped and counted in one summary line). Lines logged during prepare are buffered (at most 64) and delivered at the binding call.
- **C2 `fault(user, code, message, options)`**: [F2](#handle-states-and-faults). Called once per fault.
- **C3 `host_state(user, flags)`**: the complete flag set, on change only. `EH_STATE_WANTS_BACK` (enable the Android `OnBackPressedCallback`, U4); `EH_STATE_KEEP_SCREEN_ON` (iOS `isIdleTimerDisabled`, Android `FLAG_KEEP_SCREEN_ON`; in version 1 set only while a lab run is active, D3); `EH_STATE_SAVE_IN_FLIGHT` (iOS holds a `beginBackgroundTask` until it clears; set from the moment a save or journal write is queued until it completed); `EH_STATE_PRESENTED` (a frame that follows a tick or an exact restore was presented since the last attach; Android takes its cover off the surface on it). A step of a paused world counts as a tick. Frames before that are drawn under the cover, and ticks start after the first of them.
- **C4 `set_frame_rate(user, min_hz, max_hz, preferred_hz)`**: the [pacer](#frame-pacer)'s request, on change only. All zero means no frames are needed: iOS pauses its `CADisplayLink`, Android stops posting `Choreographer` frame callbacks, until a non-zero call. Otherwise iOS sets `preferredFrameRateRange` and Android calls `Surface.setFrameRate(preferred)` on API 30+ and keeps posting callbacks; MobileCore still decides which callbacks render.
- **C5 `service_request(user, service, json, len)`**: one outbound port message for one service ([B3](#service-bridge)), at most 64 KiB.
- **C6 `read_clock(user, out)`**: fill `EhClockSample` and return true, or return false when no clock is available ([B6](#service-bridge)). It must not call the ABI.
- **C7** No callback may block on another thread's work or call the ABI synchronously (T5).
- **C8 `wake(user)`**: any thread, never blocking: schedule `engine_host_poll` on the engine thread soon. Rust coalesces it: after one `wake`, the next comes only after the next `engine_host_poll` or `engine_host_frame` started.

### Handle states and faults

- **F1 States.** PREPARED (returned by prepare, until the binding call), RUNNING, RECOVERY (the restore matrix found saves it cannot restore), FAULTED (after any fault) and LAB_COMPLETE (a headless lab run finished inside prepare; every call other than `engine_host_last_error` and `engine_host_destroy` returns `EH_OK` and does nothing, whatever its valid states). Calls outside their valid states (the table above) return `EH_FAULTED` in FAULTED and RECOVERY, and `EH_ERR` otherwise. On entering FAULTED or RECOVERY MobileCore calls `set_frame_rate(0, 0, 0)` and renders nothing; the shell shows its native recovery screen and never calls `exit()`.
- **F2 Fault codes** (closed set; `options` are `EhRecovery` bits):

| Code | Cause | Saves | Options |
| --- | --- | --- | --- |
| `panic` | A Rust panic in any entry point (A11) | Never: the runtime is quarantined | `RESTART`, `EXPORT_SAVES` |
| `runtime_error` | A step or system error quarantined the runtime (today's rule that returned system errors quarantine) | Never | `RESTART`, `EXPORT_SAVES` |
| `device_lost` | The fourth GPU loss in 60 s ([L8](#device-loss)) | Exact and progress are written first: the runtime is healthy | `RESTART` |
| `restore_failed` | Restore-matrix step 3: files exist but nothing restores | Autosave disabled | `RESTART` (Retry), `EXPORT_SAVES`, `START_NEW` |

`RESTART` is done by the shell: `engine_host_destroy`, then `engine_host_prepare` with the same configuration. A runtime that faulted is never saved, so a grant it took is redelivered at the next launch ([commit barrier](platform-services.md#commit-barrier)).
- **F3** In FAULTED, `engine_host_service_event` still queues and journals port events (so an ad reward that arrives after a `runtime_error` is not lost) unless the fault was a `panic`, after which it returns `EH_FAULTED`; nothing is delivered to the quarantined world.
- **F4 Recovery actions.** `engine_host_recover(host, EH_RECOVERY_EXPORT_SAVES, dir)` copies every regular file under `data_dir/saves/` (at most 64 files and 64 MiB) into `dir`, an existing empty directory in the app's cache; the shell then offers the files through the share sheet. `engine_host_recover(host, EH_RECOVERY_START_NEW, NULL)` is valid only in RECOVERY: it moves every slot to `saves/backup-N/` (the newest 3 backups are kept), builds a fresh seeded runtime, attaches a new platform session (the journal floor rule J9 applies) and enters RUNNING. It is an explicit player decision, so nothing is overwritten silently. Tests: `crates/engine_desktop/tests/mobile_saves.rs::start_new_keeps_backup` and `::export_saves_bounded`.
- **F5 Presentation faults degrade.** A package resource of kind mesh, texture, audio, material_program or instance_table that passed prepare admission and that a frame then cannot have (referenced at runtime but absent from the package index, unreadable or changed after prepare, failing decode, or refused by the device at upload) is not a fault. MobileCore logs one warning line per resource id per process (`presentation_fault kind=… id=… action=… reason=…`), lists it in the development report, and from then on draws without it. A row that needs it is skipped, a material map falls back to the flat material colour, a UI image paints nothing in its unchanged rect, and a voice on it is silent. An audio clip in the package that is not yet resident when the mixer needs it is silent for that frame and logged once, without being degraded. The simulation never sees it: ticks, input, saves and replay are unchanged. Everything else stays F2 `runtime_error`: any `Engine::step` error (including its presentation phase and every animation-clip error, which are simulation), package integrity and content admission at prepare, a resource set over budget, GPU validation and pipeline errors, and fonts. The desktop window host keeps failing closed.

### Bounds

Every bound is enforced at the boundary with `EH_ERR` (or `EH_BUSY` where stated) and has a rejection case in `mobile_abi.rs` or the owning package's test.

| Bound | Value | Rule |
| --- | --- | --- |
| Config strings | `app_version`, `os_version` ≤ 32 bytes; `device_model` ≤ 64; `locale` ≤ 35 (BCP 47); `modules_json` ≤ 16 KiB and 64 modules | A7, R4 |
| `build` | 1..=2^53 − 1 | A7 |
| Surface | 1..=16,384 px per side; 0 < `scale` ≤ 8 | A8 |
| Touches | 10 concurrent ids (extra ignored) | U1 |
| Port message | 64 KiB each way | B1 |
| Inbound queue | 256 messages, 4 MiB (`EH_BUSY` beyond) | B4 |
| Platform reservation per step | 8 messages, 16 KiB; native UI 23 messages, 40 KiB | B4 |
| Log | 1,024 bytes per line, 50 lines per second, 64 lines buffered during prepare | C1 |
| Clock sample | `utc_offset_min` −840..=840; `boot_id` ≤ 63 bytes | B6 |
| Environment | `text_scale_percent` 50..=400 | E1 |
| Lab event | 4 KiB | D4 |
| Breadcrumb ring | 64 KiB | D2 |
| Export saves | 64 files, 64 MiB; 3 backups kept by START_NEW | F4 |
| Destroy | waits at most 2,000 ms for in-flight writes | A10 |
| Device loss | 3 recoveries per 60,000 ms; the 4th is terminal | L8 |
| Autosave and clock cadence | every 10 s and every 60 s of ACTIVE time | Writes, B6 |

### JNI binding (Android)

Kotlin cannot call C functions directly, so the Android library adds a thin JNI layer over the same functions. It lives in `crates/engine_desktop/src/native/mobile/jni.rs` and is registered by the `JNI_OnLoad` the export macro emits (W1).

- **J1 Class.** `object engine.host.EngineNative` with `@JvmStatic external fun` members, registered through `RegisterNatives` in `JNI_OnLoad` (no `Java_…` symbol names). The template's R8 rules keep `engine.host.**`.
- **J2 Mapping.** One Kotlin function per C function, in the same order, with `Long` handles and `Int` statuses: `abiVersion(): Int`; `prepare(config: EngineConfig, assets: AssetManager, context: Context, callbacks: EngineCallbacks, outHandle: LongArray, error: Array<String?>): Int`; `attachSurface(h, surface: Surface, widthPx: Int, heightPx: Int, scale: Float): Int`; `resize(h, widthPx, heightPx, scale)`; `insets(h, safe: FloatArray, gesture: FloatArray)`; `detachSurface(h)`; `lifecycle(h, state: Int)`; `touch(h, id: Long, phase: Int, x: Float, y: Float)`; `frame(h, frameTimeNanos: Long)` (the glue divides by 1e9); `poll(h)`; `serviceEvent(h, json: ByteArray)`; `back(h, consumed: BooleanArray)`; `memoryWarning(h, level: Int)`; `environment(h, thermal: Int, flags: Int, textScalePercent: Int)`; `audio(h, event: Int)`; `clockChanged(h)`; `recover(h, action: Int, exportDir: String?)`; `labEvent(h, json: ByteArray)`; `lastError(h): String`; `destroy(h)`. `EngineConfig` is a Kotlin data class with the `EhConfig` fields other than `abi`, `size`, the content source and the callbacks (`platform`, `deviceClass`, `flags`, `build: Long`, `dataDir`, `appVersion`, `osVersion`, `deviceModel`, `locale`, `modulesJson`, `labRequest: String?`, `labDir: String?`, `thermal`, `environmentFlags`, `textScalePercent`).
- **J3 Callbacks.** `interface engine.host.EngineCallbacks { log(level: Int, message: String); fault(code: String, message: String, recoveryOptions: Int); hostState(flags: Int); setFrameRate(minHz: Float, maxHz: Float, preferredHz: Float); serviceRequest(service: String, json: ByteArray); readClock(out: LongArray): String?; wake() }`. `readClock` fills `out = [utcMs, monotonicMs, utcOffsetMin]` and returns the boot id (`""` when unknown) or `null` for no clock. The glue holds a global reference to the callbacks object and caches method ids; `wake` from a Rust worker attaches that thread to the VM as a daemon.
- **J4 Context.** The first `prepare` in a process calls `ndk_context::initialize_android_context` with the `JavaVM` and a global reference to the application `Context` (the cpal/AAudio backend needs it). `JNI_OnLoad` cannot do it, because it has no `Context`; the draft's placement is corrected here.
- **J5 Content.** `AAssetManager_fromJava` turns `assets` into the `AAssetManager*` that `EhConfig.android_assets` carries; the glue keeps a global reference to the Java `AssetManager` for the host's lifetime.
- **J6 Windows.** `attachSurface` calls `ANativeWindow_fromSurface` (one reference) and passes it as `EH_SURFACE_ANDROID_WINDOW`; `detachSurface` calls `ANativeWindow_release` after `engine_host_detach_surface` returned. `EngineActivity` calls `detachSurface` inside `surfaceDestroyed`, before returning.
- Test: `hosts/native-android/app/src/androidTest/.../EngineNativeBindingTest` calls every native once against the bundled sample and checks the statuses of A7–A10.

## Toolchain wrapper export rule

- **W1 One macro.** `engine_desktop::engine_host_exports!(FACTORY)` (in `native/mobile/ffi.rs`), where `FACTORY` is an `Option<engine_runtime::ApplicationFactory>` expression, expands to the twenty `#[unsafe(no_mangle)] pub extern "C" fn engine_host_*` definitions of the header, each calling `ffi::*` with `FACTORY`, and on Android also to `JNI_OnLoad` (J1). `engine_desktop` itself defines no `#[no_mangle]` ABI symbol, so a symbol can never come from two crates.
- **W2 Generated wrappers.** iOS: `.engine/ios-player/` with `[lib] name = "engine_host"`, `crate-type = ["staticlib"]` and `src/lib.rs` = `engine_desktop::engine_host_exports!(Some(game::application));`. Android: `.engine/android-player/` with `[lib] name = "engine_android"`, `crate-type = ["cdylib"]` and the same line. The bundled sample crates `crates/engine_ios` and `crates/engine_android` use the same library shapes with `None`.
- **W3 Checks kept.** Export keeps today's factory, dependency-feature, locked-version and release-profile checks (`desktop::native_wrapper_manifest`, `desktop::validate_native_lock`) and refuses a release profile with `panic = "abort"` instead of rewriting it. Android keeps `-Wl,-z,max-page-size=16384` ([release pipeline](release-pipeline.md#android-packaging)). Tests: `crates/engine_cli/src/toolchain/ios.rs::ios_wrapper_exports_abi_through_macro`, `crates/engine_cli/src/toolchain/android.rs::android_wrapper_exports_abi_and_jni_onload`, each with a `panic = "abort"` refusal case.
- **W4 Packaging.** iOS: the staticlib is built for `aarch64-apple-ios` and `aarch64-apple-ios-sim` and combined with `xcodebuild -create-xcframework` into `EngineCore.xcframework`, whose `Headers/` hold `engine_host.h` and `module.modulemap` copied byte for byte from `hosts/abi/` (Swift: `import EngineCore`). Android: `libengine_android.so` goes to `jniLibs/arm64-v8a/`, and the shell template carries `engine.host.EngineNative`. The header's sha256 is recorded in the export manifest.
- **W5 Symbol check.** `python3 hosts/abi/check_abi.py --library PATH` passes on every exported artifact: the defined `engine_host_*` symbols equal `abi_symbols.txt`, plus `JNI_OnLoad` on Android. Export and `engine verify-package` run it.
- **W6 Features.** The wrapper depends on `engine_desktop` with `features = ["mobile"]`; lab-channel builds add `lab` when the toolchain selects lab features. Until feature selection is channel-gated, every mobile build carries the lab hooks inert without a request (D3).
- **W7 One factory.** One factory per binary. The macro passes it to every prepare; MobileCore installs it at most once per thread (T3).
- **W8 Pre-ABI entries.** Legacy `engine_ios_main`, winit `android_main`, and raw `engine_scene_*` entry points are not part of ABI v1; shells use the v1 ABI and raw-layer surface handling lives in `engine_host_attach_surface`.

## Lifecycle

One Rust state machine (`native/mobile/lifecycle.rs`), unit-tested; each shell maps OS events onto it.

### OS states

**L1.** Shells report the OS state with `engine_host_lifecycle`:

| OS state | iOS | Android |
| --- | --- | --- |
| `EH_ACTIVE` | `sceneDidBecomeActive` | `onResume` and `onWindowFocusChanged(true)` |
| `EH_INACTIVE` | `sceneWillResignActive`; `sceneWillEnterForeground` before activation | `onPause`; `onWindowFocusChanged(false)` while resumed (shade, dialog); `onStart` before resume |
| `EH_BACKGROUND` | `sceneDidEnterBackground` | `onStop` |

A newly prepared handle starts with OS state INACTIVE and no surface.

### Effective state

- **L2 Provider overlay.** An overlay is open for one `ads.show` request from the earlier of `ads.presented{id}` and the shell reporting INACTIVE or BACKGROUND while that request is dispatched and unresolved, until the earliest of `ads.dismissed{id}`, `ads.surface_cleared{id}`, `ads.show_failed{id}`, a terminal `result` for it, or the dismissal the driver synthesizes ([missing dismiss](platform-services.md#driver-timing)). At most one is open (`ads.show` allows one pending request).
- **L3 Effective state** = OBSCURED if an overlay is open; otherwise BACKGROUND if the OS state is BACKGROUND; otherwise INACTIVE if the OS state is INACTIVE or no surface is attached; otherwise ACTIVE. Test: `lifecycle::tests::effective_state_table`, every combination of OS state, overlay and surface.
- Other system UI is not an overlay. Requests flagged `modal_system_ui` ([platform services](platform-services.md#requests-simulation--host)) are dispatched only while ACTIVE; a resign-active during one is INACTIVE as always, and a BACKGROUND during one (for example a bank app during Play Billing) is BACKGROUND, with the request still pending.

| State | Ticks | Render | GPU | Audio | Saves | Input | Frame rate (C4) |
| --- | --- | --- | --- | --- | --- | --- | --- |
| ACTIVE | Yes, fixed 60 Hz accumulator | By pacing policy | Admitted | On | Autosave every 10 s of ACTIVE time | Live | Pacer |
| INACTIVE | No; clock frozen | One frame, then stop; none without a surface | **Kept**; if the shell detaches the surface, only the surface is released | Mixer silent | Exact + progress on entry from ACTIVE | Touches cancelled; release barrier | 0 after that frame |
| OBSCURED | No | Stopped | Kept; if the shell detaches the surface, only the surface is released | Mixer paused (the ad module syncs the SDK volume) | On entry from ACTIVE | Cancelled | 0 |
| BACKGROUND | No | None | Surface released; device, resources and idle workers kept until a memory warning (L5) | Mixer cleared, stream paused; released with the device | On entry from ACTIVE, inside an iOS background task (`SAVE_IN_FLIGHT`) | Cancelled | 0 |

### Transitions

- **L4 Leaving ACTIVE** (to any state): cancel touches and arm the release barrier (the existing capture-reset message on the next admitted tick), reset the tick accumulator, write one exact + progress pair ([saves](#writes)), run `PlatformHost::suspend` (force reconcile), set the mixer as the table says. Moves among non-ACTIVE states write nothing more, because no tick ran. A runtime that has neither ticked nor been restored exactly writes no pair and runs no suspend: the slots on disk are newer than it, and its world may not be valid before its first tick.
- **L5 Surfaces.** Entering BACKGROUND releases the wgpu surface, clears the mixer and pauses the audio stream; it keeps the runtime, the renderer with its GPU device and resources, the CPU-side UI state and (on iOS) the retained layer handle, and submits no GPU work. In every state a detached surface releases only the wgpu surface and keeps the device. `engine_host_detach_surface` always returns after the wgpu surface is dropped; a renderer that is still opening ([L6](#transitions)) owns its surface and is dropped whole, then and on BACKGROUND and destroy, and the next admission starts another. A new `ANativeWindow` (Android re-creates the `Surface`) is a detach then an attach; the kept renderer takes the new surface, and is re-created only if the surface needs another format or cannot be configured. A memory warning while no surface is bound releases the renderer, device, audio stream and workers, and the next admission re-creates them. Tests: `crates/engine_desktop/tests/mobile_device_loss.rs::home_round_trip_keeps_the_renderer`, `::memory_warning_without_a_surface_releases_devices`, `::obscured_detach_keeps_device`, `::detach_while_the_renderer_opens`.
- **L6 Entering ACTIVE** admits devices before the first tick (existing rule: re-create what was released, re-own resources, wait until ready), then queues `clock.sample` (B6) and `lifecycle.resumed` facts. A new renderer is not created inside the transition: it opens over the following frame callbacks, one group of pipelines each (H6), so the main thread is never held for the whole creation and input is handled between the slices. The devices exist once it is open; no tick runs before then. Test: `lifecycle::tests::resume_admits_before_tick_then_facts`.
- **L7 Time.** Only ACTIVE time counts for autosave, the clock-sample cadence and watchdog; INACTIVE and OBSCURED time does not ([driver timing](platform-services.md#driver-timing)).
- **L9** Mobile suspension rule: INACTIVE, OBSCURED and BACKGROUND keep the GPU device, freeze time and save; suspension releases the surface in BACKGROUND, and the device only on a memory warning while no surface is bound (L5).

### Device loss

**L8.** A loss is `RenderStatus::Lost` from the renderer ([pixel presentation](pixel-presentation.md)), a surface acquire that still reports lost or outdated after one reconfiguration, or a failed re-admission. On a loss MobileCore drops the renderer and its GPU resources (audio, UI and the runtime are untouched), freezes ticks and re-admits on the next frame from the retained surface handle; the simulation is untouched and replay is unaffected. A device lost while no frame renders (BACKGROUND, or detached) is counted once and re-admitted the same way on the first rendering frame after the return. **At most three recoveries in any 60,000 ms window of host monotonic time; the fourth loss inside the window is terminal**: MobileCore writes exact and progress saves (the runtime is healthy), releases devices and raises `fault("device_lost", RESTART)`. The web host applies the same count and acts on the fourth loss with its one-time WebGPU → WebGL2 downgrade, then its fatal screen ([WebView host](#webview-host)). Validation errors stay fatal on both. Tests: `crates/engine_desktop/tests/mobile_device_loss.rs::three_losses_in_60s_recover`, `::fourth_loss_in_60s_faults_after_saving`, `::window_slides`, `::obscured_detach_keeps_device`, `::loss_in_background_recovers_on_return`.

## Frame loop, pacing and power

### `engine_host_frame` stages

`core.rs` calls these stages in this exact order and nothing else. Each subsystem owns its module file; any new call site or reordering is a contract change to this table. Test: `crates/engine_desktop/tests/mobile_abi.rs::frame_stage_order`, with a probe that records stage calls.

| # | Stage (module) | Runs when | Default / stub behavior |
| --- | --- | --- | --- |
| H1 | `lab.frame_begin(t, elapsed, accumulator)` (`lab.rs` via `diagnostics.rs`) | every frame | inactive without a lab request |
| H2 | `pacing.vsync(t) -> Render \| Skip` (`pacing.rs`) | every frame | always `Render` |
| H3 | `services.pump(world, host_ms)` (`services.rs`) | every frame, every state | queued port events are logged and dropped when no provider is registered |
| H4 | `saves.poll(world)` (`saves.rs`) | every frame | synchronous slot write on leaving ACTIVE |
| H5 | `recover_devices` -> `readmit_renderer` / `create_gpu` (`core.rs`), which creates the renderer within the one callback: `count_loss` (`core.rs`) -> `DeviceLoss::lost` and `pending()` / `readmitted()` (`device_loss.rs`) keep the 60 s window count and the once-per-loss flag; the renderer and `Resources` are re-created on the retained surface, then `ui_scale.invalidate()`; the fourth loss in the window is terminal (L8) | a loss is pending or a failed re-admission is parked; returns before H6 | — |
| H6 | an opening renderer (L6) takes one slice (`poll_opening`) and the callback ends there, loading; the callback that completes it re-owns the resources and ends too. Otherwise resource ownership, poll and readiness (`core.rs`); degraded ids do not block readiness ([F5](#handle-states-and-faults)); until a frame is presented (C3), a callback that follows a waiting one repeats the poll for about 10 ms | devices present or opening | — |
| H7 | tick loop: accumulator capped by `pacing.tick_cap()` (default: 4 ticks) | ACTIVE and admitted | — |
| H7.1 | sample input: `touch.refresh`, `ui.take_input`, `input.sample` (`core.rs`, `touch.rs`) | each tick | standard input sampling |
| H7.2 | `lab.tape_input(tick, sampled)` | each tick | sampled input unchanged |
| H7.3 | `services.before_step(world, &mut input, host_ms)` | each tick | nothing appended |
| H7.4 | trace record when `lab.trace_inputs()` | each tick | standard trace condition |
| H7.5 | `lab.step(&mut runtime, input)` | each tick | `runtime.step(input)` |
| H7.6 | `services.after_step(world, host_ms)` | after a fully validated step | nothing dispatched |
| H7.7 | `saves.after_tick(world)` (immediate save after a durable grant) | after a step | nothing |
| H8 | resource start (`core.rs`) | render | standard resource start |
| H9 | `world_ui.project(renderer, world) -> anchors` (`world_ui.rs`) | render, after the scene camera is set | no anchors |
| H10 | `ui_scale.paint(ui, world, anchors) -> dirty` inside `lab.time(Phase::Ui)` (`ui_scale.rs`) | render | full raster at logical size |
| H11 | overlay upload inside `lab.time(Phase::Upload)` (`ui_scale.rs`) | render | full upload |
| H12 | `quality.apply(renderer, &QualityFrame{interval_ms, render_ms, target_ms})` (`quality.rs`): the time since the previous rendered frame, the previous frame's H13 draw time and `1000 / pacing.preferred_rate()`; a changed frame cap goes to `pacing.set_frame_cap(fps)` (feeds H17) and a changed UI divisor to `ui_scale.set_quality_divisor(d)` (takes effect at the next H10) | render | nothing |
| H13 | draw inside `lab.time(Phase::Render)`; a `Lost` status is counted through `device_loss` (`core.rs` `count_loss`) and re-admitted by the next H5 | render | — |
| H14 | `share.capture(renderer, services)` (`share.rs`) | a `share.image` request is pending | nothing |
| H15 | `lab.frame_end(t, ticks_run)`; development report when `lab.full_report_due(frames)` | every frame | standard report cadence |
| H16 | `saves.autosave_due(active_ms)` | ACTIVE | nothing |
| H17 | `pacing.policy() -> rate` → `set_frame_rate`; `host_state` recompute; pending callbacks | every frame | fixed 60 Hz request |

The other entry points call these hooks: prepare → `crash.install()` (`crash.rs`), `Lab::open`, `saves.restore()`, `lab.run_headless(...)`, `services.new()`; binding call → `services.attach()`; attach and resize → `lab.surface_size(px)`; lifecycle → `lifecycle.transition()`, `lab.lifecycle(event)`, `services.suspend()` / resume facts, `saves.on_exit_active()`, the D2 ring push (`diag.breadcrumbs.push`, `core.rs`); touch → `lab.touch(id, phase, now)`, then `touch.route()` (`touch.rs`); poll → H3, H4 and callbacks; environment → `services.environment()`, `pacing.environment()`, `quality.thermal()`; clock change → `services.clock_changed()`; recover → `saves.recover()`; lab event → `lab.overlay(event)` (D4).

### Frame pacer

A pure Rust `FramePacer` (`crates/engine_runtime/src/frame_pacer.rs`) decides which vsyncs render. Its inputs are device and presentation observations, never simulation authority, and pacing never changes the tick rate.

| State | Rate | Entered when |
| --- | --- | --- |
| Active | 60 fps (capped at 60 on 90/120 Hz panels) | Touch within the last 2 s, UI animation running, activity hint `active`, from launch or a return to an awake effective state until the first presented frame (that frame counts as a touch: the 2 s touch window and the 60 s Deep-idle clock run from it), or a lab run with `pacing: active` ([device lab](device-lab.md)) |
| Idle | 30 fps | Otherwise |
| Deep idle | 20 fps | 60 s without touch, Low Power Mode, or thermal state `EH_THERMAL_SERIOUS` or above; never below 15 |
| Suspended | 0 | Any non-ACTIVE effective state |

- A game influences pacing only through the resource `engine.presentation_activity@1` `{mode: auto|active|idle}` (default `auto`): simulation state read by the host, never written by it (class A in the [pixel presentation register](pixel-presentation.md)).
- The first touch requests the Active rate at once (C4).
- The tick accumulator cap becomes `max(4, ceil(TICK_HZ / preferred) + 2)` ticks so the simulation keeps its configured rate at low frame rates. Overloads are counted in diagnostics.
- iOS uses `CADisplayLink.preferredFrameRateRange`; Android skips Choreographer vsyncs and calls `Surface.setFrameRate` (API 30+); the browser skips `requestAnimationFrame` callbacks.
- Tapes are tick-indexed, so the same input tape yields identical checkpoints with pacing on or off; a test enforces this.

### Host frame budget

- `validate()`, resource-ownership scans and particle/trail extraction run only when ticks advanced or the asset-reference revision changed.
- `report()` runs only with development diagnostics (D1).
- The periodic release validation policy is adopted ([validation policy](validation-policy.md)). MobileCore sets `ValidationPolicy::for_build()` at prepare, after the save restore, on the runtime it keeps (`Periodic { every: 300 }` in release, Full in debug and dev builds), and every engine candidate (restore, pause toggle, edit) inherits it. Development-only override: with `EH_FLAG_DEV_DIAGNOSTICS` set, `ENGINE_VALIDATION_POLICY=full|periodic:N` from the environment wins; without the flag it is ignored. The development report carries `validation_receipt`. Save paths call `PlayerRuntime::validate_full` first (`Saves::on_exit_active`), and every checkpoint, tick carrying platform messages, tick whose `engine.platform@1` request serial, effect serial or desired revision advanced, and world admission runs full validation. `after_step` dispatches only after a fully validated boundary ([device lab](device-lab.md#decision-rules)).
- `engine_core` maintains presentation by dirty rows at each step: a step recomputes only the rows it can have changed, and a presentation error still quarantines the tick that caused it. Hosts read `presentation_ref()` per drawn frame, which rebuilds nothing, and must not cache or rebuild presentation themselves ([device lab](device-lab.md#decision-rules)).

### Quality profile and thermal governor

A presentation-only `QualityProfile` (frame cap, shadow map size or off, outlines, local-light cap, instance-burst scale, UI raster divisor) is device state: never saved, never visible to the simulation, reported in capabilities. A device-class table keyed on GPU family and RAM picks the initial profile; unknown devices start low and are promoted after a 600-frame probe. The governor steps down at `EH_THERMAL_SERIOUS` (iOS `serious`, Android `SEVERE`, [E1](#environment)) or a 10 s p95 over budget, with hysteresis and no step-up within a session. The same table can force the Android GL backend on Vulkan drivers known to be bad. Reaching the step-down trigger already fails the device-lab thermal row; the governor is a safety net, not the budget ([device lab](device-lab.md)).

## Touch, world taps and UI

### Touch routing

- **U1 Input.** `engine_host_touch(id, phase, x_px, y_px)` delivers one touch change in surface pixels (finite; it may lie outside the surface while a finger moves past an edge). `id` is the OS pointer id (`UITouch` identity, Android `pointerId`), stable while the touch lasts; at most 10 concurrent ids, extra touches are ignored. Touches arriving in a non-ACTIVE effective state are dropped, and every lifecycle, resize, modal or pause change cancels the live ones.
- **U2 Routing.** On `Started`, `NativeUi` gets the touch first; it already reports whether it consumed it. An unconsumed touch with no active modal becomes the **world pointer**: button 0 semantics, identical to the browser's touch-to-pointer path. Its ray comes from `renderer.pointer_ray` on the last presented camera through the renderer's `ViewportMapping` ([pixel presentation](pixel-presentation.md)), every tick while held. Ended or cancelled releases it. Only the first world finger drives the pointer in version 1. The pointer resets on lifecycle, viewport, modal and pause changes using the existing capture-reset message and release barrier. Authored `pointer_plane_axis` bindings therefore behave identically on desktop, browser and mobile.

### World-anchored UI

Each frame, `UiWorldAnchor` targets are projected with `renderer.project_world_points` against the presented camera, converted to safe-area UI coordinates and passed to the painter (H9). Projections are observations: never saved, never fed to the simulation.

### Device-scale UI rasterization

- Layout stays in logical points, except grid scenes, which lay out in UI pixels ([stylized pixel UI](../reference/ui-stylized.md#e-integer-ui-pixel-grid)). Layout stays identical across browser, desktop and mobile, so layout parity is unchanged.
- The painter rasterizes at a raster scale chosen by the package setting `ui_raster`, aligned with [pixel presentation](pixel-presentation.md)'s integer divisor from 1 (device pixels) to `k`:
  - `{"mode": "device"}` (default): rasterize at physical pixels and sample 1:1 (divisor 1);
  - `{"mode": "divisor", "divisor": d, "filter": "nearest" | "linear"}`: a fixed integer `d` from 1 to 8, clamped to `[1, k]` when pixel mode is on;
  - `{"mode": "world", "filter": "nearest"}`: `d = k`, UI pixels equal world pixels;
  - `{"mode": "world_half", "filter": "nearest"}`: `d = max(1, floor(k/2))`, UI pixels half the world pixels, which suits pixel-art UI one step finer than the world.
  Without pixel mode, `world` and `world_half` fall back to `device`. The raster is upscaled by `d` with the stated filter.
- Fonts gain an aliased raster mode with integer baseline snapping for pixel fonts; images take a per-image nearest/linear filter.
- A content key over the resolved display list, projections, image revisions and time-dependent widget state skips painting and upload when unchanged. Changed frames upload only the dirty rectangle at the viewport origin.
- Bounds hold within the painter's 8 M pixel limit (a 1290×2796 phone is about 3.6 M; a 2048×2732 tablet about 5.6 M).
- Native offscreen capture takes the same scale so evidence screenshots match devices.
- Layout, text and touch stay in the safe area, but a modal's backdrop also dims the insets. A backdrop is a visible element with a solid background that covers the whole UI viewport with no clip or mask, and draws no image, embedded view, progress fill or border. The painter fills it to the last raster pixel (the safe area is whole points, so the last column or row can be partial) and reports the colour of all backdrops blended in paint order. The overlay pass draws that colour over every surface pixel outside the raster, with the same blending as inside. A frame without a backdrop costs no upload and no extra draw.

### Back

**U4.** On Android, `EngineActivity`'s `OnBackPressedCallback` is enabled exactly while `EH_STATE_WANTS_BACK` is set, which MobileCore sets while `NativeUi` has an active modal, a captured drag or a focused widget. A back press calls `engine_host_back`, which delivers an `Escape` press and release to `NativeUi` (the desktop keyboard path) and reports whether it was consumed. Under an active modal, that Escape pulses the modal's `back_action`, if any, for one fixed tick ([UI focus: Back](../reference/ui-focus.md#shared-routing)). This is the game's only back action in version 1, and the game decides whether to close. When the engine callback is disabled, or nothing consumed the press, the host sends the task to the back with `Activity.moveTaskToBack(true)` and never finishes the activity: the Kotlin shell through a second callback that is always enabled below the engine's, and the winit adapter from its key handler. Because the shell always has a callback registered, Android shows no system back-to-home preview, and the launcher's task-to-back transition plays when the press completes. Why: with no callback, the platform's default can finish the root activity. It does for any root whose task was not started by a `MAIN`/`LAUNCHER` intent, and on API 36 it was also seen finishing a launcher-intent root started from adb. iOS has no back gesture to route.

## Saves across updates

### Slots

- **exact**: the existing scene-namespaced checkpoint slot.
- **progress**: `progress:{game_id}:auto` through the game's registered `ProgressContract` ([durable progress](progress-saves.md)), with a rotating `progress-previous` copy.
- A host-owned `saves/mobile-host.json` records a monotonic `save_generation` per slot and the last exit (`background_saved` or absent, which gives `launch.previous_exit`). It is never part of a checkpoint. The platform journal lives beside it as `saves/platform.journal` ([platform services](platform-services.md#host-journal-rules-shared-driver)).

### Restore matrix (inside `engine_host_prepare`)

1. The exact slot decodes, matches simulation and catalog identity, and its generation is at least the progress generation → exact continuation (today's behavior). Games may set release.toml `restore = "progress_only"` to skip this step; the default is exact continuation when compatible, otherwise progress.
2. Otherwise prepare the current progress, then the previous one, and build a fresh seeded entry with a new run generation. The old exact slot is never overwritten; it moves to `saves/superseded/<build>/` only after a successful progress write (one copy per build).
3. Files exist but nothing restores → **RECOVERY**: autosave disabled, and `fault("restore_failed")` offers Retry (`RESTART`), Export save and Start new ([F2, F4](#handle-states-and-faults)).
4. A progress envelope whose `game_id` belongs to another game (for example a throwaway spike build uploaded under the same permanent app id) → move every slot to `saves/foreign/<game_id>/` and start fresh. This is not a recovery state and shows no recovery screen.
5. Nothing exists → fresh start.

A game without a `ProgressContract` restores exact-only but still reaches the recovery screen instead of exiting.

### Writes

- Triggers: every 10 s of ACTIVE time (configurable), every exit from ACTIVE (L4), a `persistence.flush` request, and immediately after a tick that took a durable grant (H7.7).
- At a tick boundary the engine thread writes the exact envelope's text straight from the live world and captures progress; one I/O worker serializes progress and writes both through the save store's atomic replace (temp file, fsync, rename, directory fsync) and calls `wake` when done (C8). `EH_STATE_SAVE_IN_FLIGHT` is set from the queueing until the completion is processed in `engine_host_poll` or `engine_host_frame`.
- Only **progress** writes drive the platform commit barrier, which is the only path that acknowledges store transactions. When the I/O worker has finished a job's progress writes (each completed or failed), `engine_host_poll` calls `PlatformHost::committed` once for that job, listing each slot written with the view of the bytes now in it: the view from the same capture for `auto`, and for `previous` the view of the copied `auto` bytes, kept from their capture or decoded with `durable_view_of_progress` ([J3](platform-services.md#host-journal-rules-shared-driver)). A job whose `auto` write failed writes no exact slot. After each restore (prepare, RESTART, START_NEW), and before any later job is reported, MobileCore calls `PlatformHost::restorable_slots` with `auto` and `previous`, whichever parse, with views decoded from their own envelopes, whichever restore path the matrix took, the exact path included; slots moved to `saves/foreign/` or `saves/backup-N/` are simply absent from that set ([J5](platform-services.md#host-journal-rules-shared-driver)). The exact slot is never the commit basis, because an update makes it incompatible.
- Backups: on iOS the content cache is excluded from device backup; on Android `dataExtractionRules` and `fullBackupContent` include `files/saves/` and exclude content caches. A restored checkpoint from another build takes the progress path.

## Service bridge

`MobileCore` owns one `engine_platform_host::host::PlatformHost` ([platform services](platform-services.md#host-driver-and-providers)). All exactly-once logic stays in that shared Rust driver; shells and modules only call SDKs, marshal callbacks to the engine thread and forward port JSON.

- **B1 Transport.** Outbound: `service_request(user, service, json, len)`. Inbound: `engine_host_service_event(host, json, len)`. Both carry one `engine.platform.port@1` message ([the port](platform-services.md#the-port)) of at most 64 KiB, on the engine thread. Replay mode never calls `service_request` (I7).
- **B2 Driver placement.** `PlatformHost::new` runs inside prepare (it reads `saves/platform.journal` and its live-ops values first), so no module starts an SDK before the kill switches are known. `PlatformHost::attach` runs in the binding call (T2), which sends `begin_session` to every module; it runs again after any runtime replacement (START_NEW, restart). `before_step` and `after_step` wrap each tick (H7.3, H7.6), `suspend` runs on every exit from ACTIVE (L4), the progress-save path calls `committed` once per job, and the first poll after each restore calls `restorable_slots` ([J5](platform-services.md#host-journal-rules-shared-driver)).
- **B3 Routing.** Each outbound message concerns exactly one service. MobileCore sends a `begin_session` per service with only that service's `services` entry, and splits each `reconcile` into one message per service with only that service's fields. The table is closed for version 1; `services::tests::routing_table_covers_every_kind` checks it against the contract's kinds.

| Port message | Service |
| --- | --- |
| `request` `ads.show` | `ads` |
| `request` `purchases.*`; `refresh` `catalog`, `entitlements`, `unfinished`; `finish` | `purchases` |
| `request` `consent.*`; `refresh` `consent_info` | `consent` |
| `request` `tracking.authorize` | `tracking` |
| `request` `notifications.authorize`; `reconcile.notifications` | `notifications` |
| `request` `remote_config.fetch`; `refresh` `remote_config` | `remote_config` |
| `effect` `analytics.event` and `engine_platform_receipt`; `reconcile.user_properties`; `reconcile.consent_mode` | `analytics` |
| `reconcile.crash_collection` | `crash` |
| `reconcile.ads_preload`, `reconcile.ads_request_configuration` | `ads` |
| `effect` `haptics.play` | `haptics` |
| `request` `share.image` | `share` |
| `request` `review.request` | `review` |
| `effect` `system.open_url` | `open_url` |
| `request` `system.open_store_page` | `store_page` |
| `request` `cloud.*` | `cloud` (every host reports it unsupported in version 1) |
| `request` `persistence.flush` | none: served by MobileCore (saves) |

- **B4 Inbound queue.** At most 256 messages and 4 MiB pending; beyond that `engine_host_service_event` returns `EH_BUSY` and the router re-posts in order. The queue drains into the driver at every `engine_host_frame` and `engine_host_poll`, in every state (H3); delivery into the simulation happens only on ACTIVE ticks, inside the platform reservation (8 messages, 16 KiB, D9). The router preserves the order in which modules sent their events.
- **B5 Journaling while not stepping.** Grants that arrive while no tick runs (a reward during OBSCURED, a Play purchase completed in BACKGROUND) must reach the journal within one `engine_host_poll`, not at the next ACTIVE step, so crash window cw01 stays milliseconds wide. H3 calls the driver's poll-and-journal path (J1, J11) without stepping. MobileCore writes the journal image atomically on the engine thread before the `engine_host_poll` or frame call that journaled it returns (at the end of the driver's `pump` and `after_step`, and when a step fails), besides the three save points; a failed write is retried when a newer image supersedes it and otherwise at most once per 1,000 ms.
- **B6 Clock.** MobileCore pulls `read_clock` at attach, at every entry into ACTIVE, every 60 s of ACTIVE stepping and after `engine_host_clock_changed`, and turns each sample into a `clock.sample` fact with `trust: device` (network time is off in version 1). `boot` is the first 16 bytes of the SHA-256 of `boot_id` as a UUID (version 8, RFC 4122 variant) when `boot_id` is non-empty, otherwise absent. Shells read iOS `mach_continuous_time` with `kern.boottime` as the boot id, Android `SystemClock.elapsedRealtime()` with `/proc/sys/kernel/random/boot_id`, and the platform wall clock and current offset; they call `engine_host_clock_changed` on `significantTimeChangeNotification`, `ACTION_TIME_CHANGED` and `ACTION_TIMEZONE_CHANGED` ([wall clock](platform-services.md#wall-clock-lifecycle-and-time-away)).
- **B7 Host-core kinds.** Clock, lifecycle and environment facts, `persistence.flush` and the `share.image` capture are MobileCore's; no module produces them. MobileCore derives `host.session.launch` itself: `cold` for the first prepare in the process, `previous_exit` from `saves/mobile-host.json`, `from_notification` from a `notifications.opened` port event received before the session attached. It is filled only by a host that knows it before the session attaches. Android does not: it reports every tap, cold or warm, as `notifications.opened`, and games read that fact.
- **B8 Modules and capabilities.** A service that no registered module serves (R4) is reported `unsupported{platform}` and never dispatched. A registered module reports availability through the port's `capabilities{services}` event, and MobileCore feeds those reports to the driver's `capabilities()`.
- **B9 Share images.** For a `share.image` request MobileCore captures the requested camera or UI root at the request boundary (H14, capture), writes the PNG to `data_dir/cache/engine-share/<id>.png` and adds `"image_path"` to that request's params before `service_request`; the share module deletes the file when the sheet closes. The simulation never receives pixels.
- **B10 Mock, echo and replay.** The embed driver and the Simulator/emulator acceptance builds run the shared `MockProvider` in process; an `echo` test module answers every request through the real router for the round-trip check.

## Per-service registration seam

Adding a provider never edits the shared `AppDelegate`, `SceneDelegate`, `EngineActivity`, XcodeGen spec or Gradle files. The iOS and Android shell templates define the registration seam; providers then touch only `hosts/modules/<id>/`.

- **R1 Module.** A module is a `hosts/modules/<id>/` directory in the `engine.module@1` format of [host module fragments](release-pipeline.md#host-module-fragments): `module.toml` plus one fragment and source tree per host. This contract adds one `module.toml` key, `services = ["ads", "consent", "tracking"]`: the service names (`ads`, `consent`, `tracking`, `purchases`, `notifications`, `analytics`, `remote_config`, `crash`, `haptics`, `share`, `review`, `open_url`, `store_page`, `cloud`, `network_time`) the module serves, possibly none. Export refuses a service served by two enabled modules on one host.
- **R2 Generated registry.** Export generates, from the enabled modules' `register` keys in sorted id order: iOS `GeneratedModules.swift` with `let engineModuleTypes: [EngineModule.Type]`, Android `GeneratedModules.kt` with `object GeneratedModules { val factories: List<(EngineModuleContext) -> EngineModule> }`. The templates ship an empty list; the files are never edited by hand.
- **R3 Shapes.** Swift (in the `EngineServices` package) and Kotlin (in `engine-services`) declare the same members:

```swift
public protocol EngineModule: AnyObject {
    static var id: String { get }              // equals module.toml id
    static var version: Int { get }            // equals module.toml version
    static var services: [String] { get }      // equals module.toml services
    init(context: EngineModuleContext)         // at launch; starts no SDK
    func didFinishLaunching(_ options: [UIApplication.LaunchOptionsKey: Any]?) // delegates only
    func receive(service: String, message: Data) // one outbound port message, engine thread
    func osState(_ state: EhLifecycle)         // after the shell reported it to the engine
}
public protocol EngineModuleContext: AnyObject {
    func send(_ message: Data)                 // inbound port event; any thread, delivered in order
    var presenter: UIViewController? { get }   // top-most view controller of the engine scene
    func lab(_ event: Data)                    // lab-only modules (D4)
    func log(_ level: EhLogLevel, _ message: String)
}
public protocol ServiceRouterFactory {
    func makeRouter(table: [String: EngineModule], context: EngineModuleContext) -> ServiceRouter
}
```

  Kotlin: `interface EngineModule { val services: List<String>; fun onCreate(activity: Activity, savedInstanceState: Bundle?); fun onNewIntent(intent: Intent); fun receive(service: String, message: ByteArray); fun osState(state: Int) }` constructed by its factory with `interface EngineModuleContext { fun send(message: ByteArray); val activity: Activity; val application: Application; fun lab(event: ByteArray); fun log(level: Int, message: String) }`, and `interface ServiceRouterFactory { fun makeRouter(table: Map<String, EngineModule>, context: EngineModuleContext): ServiceRouter }`; `id`, `version` and `services` also come from the generated registry. Every hook except `receive` has an empty default.
- **R4 Registry.** The shell core instantiates every generated module at launch (iOS before `application(_:didFinishLaunchingWithOptions:)` returns, so a notifications module can set its delegate there; Android in `EngineActivity.onCreate`), fans out the launch and lifecycle hooks in registry order, and builds `EhConfig.modules_json`: `{"modules":[{"id","version","services"}]}`, at most 64 modules and 16 KiB, unknown fields rejected. Modules start SDKs only on their first `begin_session` (B2), which carries the live-ops decisions.
- **R5 Router.** The shell core passes every `service_request` to `ServiceRouter.deliver(service:message:)`, which hands it to the module registered for that service. Shell templates include a default table router, and `hosts/modules/core.router/` provides the production `ServiceRouter` (in-order marshalling of `send` to the engine thread, `EH_BUSY` re-posting, the echo module) behind the same protocol. A module that conforms to `ServiceRouterFactory` supplies the router; with none, the shell uses the table router.
- **R6 Presentation.** Modules present full-screen UI from `context.presenter` / `context.activity` and never create windows or activities of the shell.
- **R7 Lab modules** (`channels = ["lab"]`, for example `lab.overlay_proxy`) report through `context.lab(...)`, which calls `engine_host_lab_event`.
- Tests: XCTest `RegistrySeamTests.testStubModuleRegistersWithoutSharedEdits` and `RegistrySeamTest.stubModuleRegistersWithoutSharedEdits`: a stub module directory added to a fixture export produces a running module whose `receive` sees a routed message, and the diff of shared shell files is empty.

## Platform services on mobile

Platform messages are delivered on ACTIVE ticks inside the **platform reservation**: while a host channel is registered, the native UI adapter caps at 23 messages and 40 KiB (today 31 and 48 KiB in `native_ui.rs`), the capture reset keeps its slot, and the driver appends at most 8 messages and 16 KiB into whatever capacity remains, deferring the rest. No combination of UI and platform traffic may make `InputState::validate` fail, because a failed step ends the run on mobile. While the game's kernel pause is active, the driver issues neutral delivery steps so platform results are never lost.

Provider specifics (all versions pinned in the module fragments; the SDK calls and callbacks are [SDK bridge](platform-services.md#sdk-bridge)):

- **Ads.** Google Mobile Ads with UMP; ATT on iOS only when the game requests it, after consent. Start the SDK only when `canRequestAds`, after the full request configuration is set; preload one rewarded ad per placement with expiry and backoff; present from `context.presenter` / `context.activity`. The host is OBSCURED while the ad is up ([L2](#effective-state)) and leaves on `ads.dismissed`, `ads.surface_cleared` or the synthesized dismissal. Every request carries the active `ads_policy` (`max_ad_content_rating` and `age_treatment`, applied as the SDK's `ageRestrictedTreatment`; the deprecated child-directed and under-age tags are never set) through the SDK's request configuration, plus the channel's `test_device_ids`. Android uses GMA Next-Gen (the older SDK is deprecated 2027-06-30) and initializes it on a background executor (T6); verify mediation adapter support and 16 KB alignment per adapter. Development and lab-channel builds force the provider's test unit ids and expose its ad inspector. On Android the host reads `Settings.System` `firebase.test.lab`; when it is `true` (Firebase Test Lab and pre-launch devices) the ads service reports `unsupported{test_lab}` and never requests. Interstitial and app-open formats exist behind disabled-by-default configuration.
- **Purchases.** StoreKit 2: localized catalog, `purchase` with an `appAccountToken`, a `Transaction.updates` listener started as soon as the driver exists (the module's first `begin_session`, which the binding call sends right after prepare), `Transaction.unfinished` and `currentEntitlements` delivered at attach, `AppStore.sync()` for restore, Ask to Buy as `pending`. Play Billing 8.3 or later: pending purchases enabled, automatic reconnection, `queryPurchasesAsync` at attach and at every return to ACTIVE, and acknowledge/consume only through the commit barrier (Play's 3-day acknowledgement window is easily met). Deterministic tests use a `.storekit` file with `SKTestSession` and a fake billing provider. Play Billing does no on-device verification, so the Android provider checks each `Purchase` signature against `play_license_key` from `platform.toml` before reporting `verification: store_verified`, and reports `unverified` otherwise. A RevenueCat provider implements the same port as an alternative.
- **Notifications.** The host diffs the game's desired plan against the OS schedule on change and on each exit from ACTIVE. iOS: `UNUserNotificationCenter`, delegate set in the module's `didFinishLaunching`, before scene connection. Android: channels from bindings, `POST_NOTIFICATIONS` on API 33+, one inexact `AlarmManager` alarm for the next entry, the plan in a file outside backup, armed again after boot, app update, clock and time-zone changes (a force-stop silences it until the next launch), never exact alarms, a monochrome small icon. Taps deliver `notifications.opened` (Android through `onCreate` and `onNewIntent`).
- **Haptics, share, review, URLs.** Feedback generators prepared on touch-down / `View.performHapticFeedback`; the share sheet with the host-rendered PNG of B9 (`UIActivityViewController` / `ACTION_SEND` through a `FileProvider`); `AppStore.requestReview(in:)` / the Play In-App Review API; `SFSafariViewController` / Custom Tabs.
- **Analytics, remote config, crashes.** One provider selected in bindings (Firebase Analytics + Remote Config + Crashlytics, or GameAnalytics with platform-native crash reporting). Submission is consent-gated, with the provider's consent-mode defaults set before the SDK starts and crash collection following `crash.consent` ([platform services](platform-services.md#per-service-semantics)). The host emits three analytics events outside any game manifest: `perf_bucket`, `recovery_screen{reason}` and `fatal_screen`. They are declared here so that `engine doctor` checks their names against the provider's reserved names and the game's manifest; they stay within the 25-parameter bound, and the package that first emits `perf_bucket` fixes its parameters. Remote-config documents arrive as recorded snapshots of at most 16 KiB. The engine live-ops keys (minimum build, per-service kill switches) are read from the journal before any SDK starts (B2). A Rust panic hook writes a bounded `last-fault.json` and a breadcrumb before the fault callback ([release pipeline](release-pipeline.md#crash-reporting)).
- **Updates.** `host.update` comes from the live-ops keys; `system.open_store_page` opens the App Store product page or the Play In-App Updates flow.
- **Audio session.** iOS `AVAudioSession` category from config (default `ambient`: respects the mute switch, mixes with other audio), set before audio opens; interruptions call `engine_host_audio`. Android `AudioFocusRequest(USAGE_GAME)`; focus changes call `engine_host_audio`.
- **Capabilities.** Each provider reports availability and a reason (for example no Google Play Services, billing unavailable); the game hides features it cannot use.
- **Mock and replay.** The shared `MockProvider` serves the embed driver and tests; replay mode suppresses all live effects.

## Environment

**E1.** `EhConfig.environment` gives the initial values and `engine_host_environment` each change: `thermal` (`EhThermal`; iOS `ProcessInfo.thermalState` maps one to one, Android `AThermal` maps NONE and LIGHT to NOMINAL, MODERATE to FAIR, SEVERE to SERIOUS, CRITICAL and above to CRITICAL), `flags` (`EH_ENV_LOW_POWER`, `EH_ENV_REDUCE_MOTION`) and `text_scale_percent` (50..=400). MobileCore turns `low_power`, `reduce_motion` and `text_scale_percent` into `host.environment` fact when they change; thermal state never reaches the simulation and drives only the pacer and the quality governor.

## Diagnostics

- **D1** Development builds (`EH_FLAG_DEV_DIAGNOSTICS`) keep today's `mobile-report.json` and its input-frame tape. Store-channel shells pass 0, and release builds write no report; the store build also compiles the report out. With a lab request active, lifecycle changes and memory warnings write no `mobile-report.json`; the lab's single `full-report.json` replaces it. Test: `crates/engine_desktop/tests/mobile_device_loss.rs::release_build_writes_no_report`.
- **D2** Release builds keep a 64 KiB breadcrumb ring that crash reports attach. Every fault also writes `<data_dir>/crash/last-fault.json` (`engine.last-fault@1`, at most 16 KiB, the newest fault only), which a crash module reports at the next session start.
- **D3 Lab.** Lab builds add the frame profiler and lab reports of [device lab](device-lab.md). The shell passes the lab request (Android intent extra `engine.lab`, iOS environment variable `ENGINE_LAB`, both unpadded base64url) as `EhConfig.lab_request` and the lab directory as `EhConfig.lab_dir` (Android `getExternalFilesDir(null)/engine-lab`, iOS `Documents/engine-lab`). They are honored only when MobileCore is compiled with the `lab` feature; until the toolchain selects features per channel, every mobile build carries the hooks inert without a request. A `headless_profile` request runs inside prepare on the caller's thread and leaves the handle LAB_COMPLETE. `EH_STATE_KEEP_SCREEN_ON` is set while a lab run is active, so soaks and idle runs keep the screen on. Store-channel builds compile the lab out.
- **D4 Lab events.** `engine_host_lab_event` carries one lab-only event of at most 4 KiB from a lab module (R7), for example the overlay proxy's show, reward and dismiss records; it becomes `lab.overlay(event)`.
- **D5 The thirteen lab hook sites** in MobileCore:

| Lab hook | MobileCore site |
| --- | --- |
| `Lab::open(&platform)` | `engine_host_prepare`, after package verification (from `lab_request`, `lab_dir`) |
| `lab.run_headless(...)` | `engine_host_prepare`, instead of returning a RUNNING handle |
| `lab.frame_begin(now, elapsed, accumulator)` | H1 |
| `lab.step(&mut runtime, input)` | H7.5 |
| `lab.tape_input(tick, sampled)` | H7.2 |
| `lab.trace_inputs()` | H7.4 |
| `lab.time(Phase::Ui/Upload/Render,...)` | H10, H11, H13 |
| `lab.frame_end(now, ticks_run)` | H15 |
| `lab.touch(id, phase, now)` | `engine_host_touch`, on arrival |
| `lab.lifecycle(event)` | `engine_host_lifecycle` transitions, attach and detach (`surface_restored`, `surface_lost`), faults. `suspended`: BACKGROUND was entered with devices, whether or not the surface was detached first. `resumed`: the first admission after it, and every opening of new devices; a detach and attach that keeps the devices emits neither |
| `lab.full_report_due(frames)` | H15 |
| `lab.full_report_wanted()` | lifecycle transition, memory warning |
| `lab.surface_size(pixels)` | `engine_host_attach_surface` and `engine_host_resize` (MobileCore configures the wgpu surface at the returned size; Android also calls `ANativeWindow_setBuffersGeometry`) |

## Shell templates

Templates live in the engine and are rendered per game by export ([release pipeline](release-pipeline.md)):

- **iOS** (`hosts/native-ios/`): a pinned XcodeGen spec; Swift `AppDelegate` (module launch hooks, R4), `SceneDelegate` and `EngineViewController` (CAMetalLayer, CADisplayLink, touches in pixels, safe-area insets, portrait-only orientations, status bar hidden, home indicator visible with `preferredScreenEdgesDeferringSystemGestures = .bottom`, audio session, thermal/low-power/memory observers, background tasks while `SAVE_IN_FLIGHT`, the recovery screen); the `EngineServices` Swift package (R3–R5); `GeneratedModules.swift`; an XCTest UI target; and `EngineCore.xcframework` (W4). Minimum iOS 16.0; `UIDeviceFamily` `[1]` (iPhone only; DL-IPAD-COMPAT covers iPad compatibility mode).
- **Android** (`hosts/native-android/`): a pinned Gradle wrapper and version catalog; `EngineActivity` (SurfaceView with a synchronous `surfaceDestroyed` handoff, Choreographer pacing, `WindowInsetsCompat` for system bars, cutouts and gestures, edge-to-edge with the status bar hidden and the navigation bar visible, the engine's `OnBackPressedCallback` toggled by `WANTS_BACK` over an always-enabled task-to-back callback, audio focus, `onTrimMemory`, the splash picture as a cover over the surface until `PRESENTED`, the recovery screen); `engine.host.EngineNative` (J1–J6); the `engine-services` module (R3–R5); `GeneratedModules.kt`; and `jniLibs/arm64-v8a/libengine_android.so`. `minSdk 26`, `targetSdk 36`.

The shell templates start by wrapping the legacy winit entry so signed store builds exist before the embedder lands, then switch their entry to the ABI without changing the packaging pipeline (W8).

## WebView host

The same games also ship as the web export inside a WebView wrapper (Capacitor), used as a parallel host, as the fallback if native hosts fail physical-phone gates, and for web releases. It shares `release.toml`, module fragments, icons, versioning, signing, uploads and the device lab with the native shells.

- **Shipping shell.** `engine export --target web --shell ship` writes a player with no development navigation, playtest or debug panels; `viewport-fit=cover` with safe-area insets applied to the DOM UI while the canvas stays full-bleed; first-tap audio unlock and resume after interruptions; an Android back hook; a splash until the first submitted frame; a fatal screen that restarts from the last good save. The canvas backing store is always full device resolution: games with `render_pipeline.pixel` get their integer fit from the renderer ([pixel presentation](pixel-presentation.md#integer-fit)), so web and native show the same internal size and world extent. The pacer's activity hint drives `requestAnimationFrame` skipping.
- **Persistence.** At boot: the exact `resume` slot if its simulation identity matches the build; otherwise the newest valid entry of a three-slot progress ring through `prepare_progress` and `progress_candidate`; otherwise a fresh game. Failing records move to at most two quarantine slots and are never deleted; when both quarantine slots are full, the shell shows the recovery screen (Retry, Export, Start new) instead of quarantining more. Autosave writes the exact slot every 10 s of active play and progress every 60 s, plus both on `visibilitychange → hidden`, `pagehide`, wrapper pause, before platform sheets, on a game "durable moment" hint, and progress immediately after any tick that admitted a platform grant (the commit barrier runs only on progress writes). Saves run only between ticks and never perturb determinism. Storage adapters: IndexedDB, the desktop descriptor, and the wrapper's filesystem (temp file then rename); IndexedDB is not authoritative inside the wrapper.
- **GPU loss.** `engine_render` reports device loss as a recoverable status; validation errors stay fatal. The shell freezes the clock, drops the renderer, swaps in a fresh canvas, re-creates the renderer, re-admits render assets from retained bytes and restores the camera; the simulation is untouched. The count is the native rule (M6, [L8](#device-loss)): at most three recoveries in any 60 s window; the fourth loss inside the window triggers a one-time WebGPU → WebGL2 downgrade, and the next terminal loss shows the fatal screen after an autosave.
- **Wrapper generator.** `engine export --target capacitor --platform ios|android` renders a pinned Capacitor project (exact `package-lock.json`) whose web assets are the shipping export, then applies the same release manifest, fragments, icons, privacy declarations and versions as the native shells. Output is an ordinary Xcode or Gradle project. WKWebView content-process termination is treated as a crash: report, reload, auto-restore.
- **Services.** `web/services-capacitor.js` implements the [platform port](platform-services.md#the-port) over plugins (AdMob with UMP and ATT, the chosen purchase authority, local notifications, haptics, app lifecycle and wall clock, analytics and remote config). Conformance tapes must produce identical simulation hashes through the native bridge, the WebView adapter and the browser mock.

## Invariants preserved

| Rule | How it holds |
| --- | --- |
| Deterministic fixed tick | Host data enters only as recorded input messages; the clock is a fact; pacing changes frame cadence, never the tick rate |
| Device callbacks never change simulation state | SDK callbacks → engine-thread queue → driver journal → next ACTIVE tick; outputs are read by cursor after the tick |
| Native/Wasm parity | Tapes include host messages; `scripts/check-mobile-replay.mjs` compares both hosts unchanged |
| Checkpoint and build identities | Exact restore unchanged; progress uses its explicit contract and preparation hash; a reconstructed run never claims exact continuation; shells, modules and the host driver are not simulation identity |
| Corrupt or incompatible saves are never overwritten | Restore matrix, recovery screen, backups only on explicit choice |
| Suspension rules | BACKGROUND releases the surface and saves, and keeps the device until a memory warning; resume admits devices before ticking; INACTIVE and OBSCURED are documented additions (L9) |
| Both-host checks for shared-loop changes | Every `MobileCore` change runs Simulator and emulator acceptance plus mobile replay before merge |
| Build storage discipline | Gradle and SPM caches are shared dependency caches; per-proof DerivedData and Gradle build directories are removed by `finish_proof` |

## Verification routes

1. The ABI itself: `python3 hosts/abi/check_abi.py` (header, layout, every target, Swift import); `--library` on every exported `.a` and `.so` (W5).
2. Rust unit tests on macOS under `cfg(feature = "mobile")`: the ABI rules in `crates/engine_desktop/tests/mobile_abi.rs` (layout, mismatch, wrong thread, re-entry, panic, call sequence, stage order), lifecycle tables, restore-matrix branches (including corrupt current / valid previous), autosave cadence, pacer and tick cap, touch routing, UI content key, routing table, bridge decoder fuzzing.
3. The desktop embed driver with scripted tapes, compared with Wasm by `scripts/check-mobile-replay.mjs`.
4. Simulator and emulator acceptance through the generated projects: `scripts/check-ios-player.py` (XCTest, StoreKit Test, provider test ads) and `scripts/check-mobile-player.py` (API 36 and 16 KB-page emulator images, fake billing, test ads): UI and world touch, background/resume, kill-relaunch, upgrade rehearsal, inset screenshots, predictive back, the registration-seam tests, exact replay.
5. Physical devices through the [device lab](device-lab.md): cold start, soaks, battery and thermal, 20 background/resume cycles, ads, purchases, notifications, upgrade migration, inset screenshots on notch, Dynamic Island, cutout and gesture-navigation devices, and an iPhone-only build in iPad compatibility mode (DL-IPAD-COMPAT).
6. Required checks per change follow AGENTS.md: target Clippy for `engine_desktop` (mobile feature), `engine_android` (`aarch64-linux-android`) and `engine_ios` (`aarch64-apple-ios` and `-sim`), plus real touch, background/resume, kill-relaunch and save checks on both mobile hosts (`scripts/check-mobile-player.py`, `scripts/check-ios-player.py`) and `scripts/check-mobile-replay.mjs`. Until the shells reach parity, "both hosts" means the winit host for any change to the shared loop, and the embed driver is never a substitute for mobile-host execution evidence.

## Migration

The winit mobile host stays buildable until both shells reach parity on touch, lifecycle, saves and exact replay, including at least one physical device per OS. `native/mobile.rs` is split into MobileCore while the winit entry keeps passing both host checks, and then the iOS and Android shells swap their entries to the ABI (W8). The aapt/NativeActivity packaging and the winit `mobile` path are then removed together with their docs; two hosts are not maintained.

## Resolved questions

The design's open questions are settled for version 1:

1. **Engine thread:** the platform main thread on both OSes (T1); a render thread needs ABI version 2.
2. **GPU across short backgrounding:** no grace timer. Every state keeps the device; a memory warning while no surface is bound releases it (L5).
3. **iPad at launch:** iPhone-only (`UIDeviceFamily [1]`); DL-IPAD-COMPAT covers App Review's compatibility mode.
4. **Minimum OS:** iOS 16.0 and Android API 26 (`minSdk`), `targetSdk 36`. A provider SDK pinned later that needs more is a change to this section.
5. **Screen sleep and bars:** the screen sleeps as the OS decides (`KEEP_SCREEN_ON` only during lab runs); the status bar is hidden on both OSes, the iOS home indicator and the Android navigation bar stay visible.

## Changes in the v1 freeze

- The ABI is complete and frozen in a header written by hand with a C test, layout table, symbol list and Swift import check (`hosts/abi/`). The earlier `EhSurface` struct became two parameters; `engine_host_poll`, `engine_host_environment`, `engine_host_audio`, `engine_host_clock_changed`, `engine_host_recover`, `engine_host_lab_event`, `engine_host_last_error` and `engine_host_abi_version` are new; `EhConfig` gained `size`, the Android asset manager, device, version and locale strings, `modules_json`, the lab request and directory, and the initial environment; the callbacks gained `read_clock` and `wake`, and `service_request` names its service. `EH_LAB` became the `lab` Cargo feature (`device-lab.md` has no runtime switch for it).
- Threading rules are explicit: binding call, `EH_WRONG_THREAD`, `EH_BUSY` re-entry, prepare's `Send` handoff and the per-thread factory install.
- OBSCURED is derived from the ads port events and the OS state (M3), matching the `ads.surface_cleared` rule; the age setting is `age_treatment`; the Android ads initialize exception is stated (T6).
- Device loss: three recoveries per 60 s, terminal on the fourth, on mobile and web (M6).
- The JNI binding (J1–J6) is defined; `ndk_context` is initialized in the first `prepare`, not in `JNI_OnLoad`.
- `ui_raster` uses integer divisor from 1 to `k`, with `world` and `world_half` modes.
- The frame stages and default behaviors are fixed (H1–H17), including the thirteen lab hook sites (D5).
- The registration seam (R1–R7) adds `services` to `module.toml` and generated module registries.
- Back, environment, clock, recovery and share-image transfer rules are new (U4, E1, B6, F4, B9).
- In-place amendments:
  - R3 adds the `ServiceRouterFactory` protocol (Swift) and interface (Kotlin), and R5 lets a module that conforms to it supply the router.
  - H7.1 calls `touch.refresh` before `ui.take_input`, and H9 runs after the scene camera is set.
  - H12 becomes `quality.apply(renderer, &QualityFrame{…})`, feeding `pacing.set_frame_cap` and `ui_scale.set_quality_divisor`.
  - The Writes commit-barrier bullet and B2 specify one `committed` call per save job and `restorable_slots` at the first poll after each restore.
  - B5's journal writes are synchronous on the engine thread, at the end of the call that journaled the grant (no I/O-worker hand-off).
  - The Frame pacer's Active row adds launch and every return to an awake effective state until the first presented frame, and that frame counts as a touch so a wake restarts the 60 s Deep-idle clock; the row also cross-references the lab's `pacing: active` pin.
  - L3, L5, L8, L9 and `engine_host_memory_warning`: a detach in any state and BACKGROUND release only the wgpu surface; the GPU device stays until a memory warning arrives while no surface is bound. Before, each return to the app re-created every pipeline on the main thread. No declaration, layout or enum value changes.
