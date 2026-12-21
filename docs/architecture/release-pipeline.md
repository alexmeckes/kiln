# Release pipeline (design)

Status: **design; the Android part of the release manifest, the module merger,
notices, disclosures and the history freeze are implemented** (REL-4, 2026-11-10;
iOS fragments follow in January). The development packagers remain: a debug-signed APK assembled by
`scripts/package-android.py` and an unsigned or ad-hoc iOS bundle from
`scripts/package-ios.py` ([mobile exports](../guides/mobile-exports.md),
[iOS exports](../guides/ios-exports.md)). [Implementation status](../history/implementation-status.md)
stays authoritative. Companion designs: [mobile hosts](mobile-hosts.md),
[platform services](platform-services.md) and [device lab](device-lab.md).

Motivating example: one game must reach TestFlight and Play internal testing
nightly, pass store policy checks (target API, 16 KB pages, privacy manifests,
required-reason APIs) and carry platform SDKs, without a hand-maintained Xcode
or Gradle project per game.

## Principle: one pipeline, several host generators

Export generates **standard host projects** (Gradle for Android, Xcode for iOS) from engine templates: `native` around the Rust library, or `capacitor` around the web shipping export. Signing, versioning, verification, upload, symbols, store metadata and the device lab operate on those projects and their outputs and never branch on how a project was produced.

- The engine owns templates, merge rules, the release tool, lab drivers, schemas and checks.
- The game owns `release/release.toml`, `platform.toml`, art masters, store text, product and ad ids, game-specific lab cases and acceptance records. No game name appears in engine code.
- Builds are reproducible from pinned inputs: Gradle wrapper `distributionSha256Sum`, exact AGP and Kotlin versions, SPM `Package.resolved`, an exact Capacitor `package-lock.json` and a pinned XcodeGen. `export-manifest.json` records the hash of every template, fragment, tool version and binary.
- Export keeps its existing rules: fresh output only, release identity rechecked after compilation, scene locks released before compilation.
- Credentials never enter repositories, evidence or logs; they come from environment variables, a keychain or CI environment secrets, and the release tool redacts them.

```text
game project (engine.toml, game crate, release/release.toml, platform.toml, art/, store/, lab/)
  │ engine build --profile release                                        (existing)
  ▼
engine export --target android|ios|capacitor --package aab|apk|archive|ipa|project --channel lab|internal|store
  │ 1 content admission + release factory build                          (existing)
  │ 2 host generator: native-android | native-ios | capacitor
  │ 3 module fragment merge (ads, purchases, notifications, analytics, crash, …)
  │ 4 icons, splash and launch screen from art masters
  │ 5 Gradle bundle / xcodebuild archive and export
  │ 6 static verification (badging, ELF alignment, plist/entitlements, privacy scan, licenses)
  │ 7 THIRD_PARTY_NOTICES from cargo metadata, Gradle and SPM dependencies and asset provenance
  ▼ export-manifest.json v2 + host project + AAB/APK/IPA/xcarchive + symbols + notices
engine-release plan | build | verify | upload | promote | symbols | status
  ▼ Play internal/closed/production · TestFlight internal/external · App Store
device lab: lab-channel builds on phones, store-channel smoke → acceptance record → gate → promote
```

The current Python packagers remain the fast `--package dev` route until the templates reach parity on both hosts, then they are retired with their docs.

## Release manifest (`engine.release@1`)

Game-owned `release/release.toml`, validated by export and published by `engine schema`:

```toml
format = "engine.release@1"
[app]
id = "com.example.game"           # PERMANENT: store identity and save-store key
name = "Example"
marketing_version = "0.1.0"       # three numeric parts
orientation = "portrait"
[ios]
device_family = ["iphone"]         # iPad can be added later, never removed
minimum_os = "16.0"
required_device_capabilities = ["arm64", "metal"]   # frozen at first App Store release
encryption_exempt = true
[android]
min_sdk = 26
target_sdk = 36
category = "game"                  # android:appCategory; large-screen orientation exemption
abis = ["arm64-v8a"]
backup = { include = ["saves"], exclude = ["content"] }
[art]
icon = "art/store/icon-1024.png"   # no alpha, sRGB
android_adaptive = { foreground = "art/store/icon-fg.png", background = "#21140c", monochrome = "art/store/icon-mono.png" }
splash = { background = "#120c18", image = "art/store/splash.png" }
[modules]
enabled = ["ads.admob", "iap.storekit_billing", "notifications.local", "haptics", "analytics.firebase", "crash.crashlytics"]
[channels]
lab = { signing = "development", lab = true }
internal = { signing = "store", lab = false }
store = { signing = "store", lab = false }
# restore = "exact_then_progress"   # default; "progress_only" skips exact continuation
```

- The `lab` channel always carries the ads provider's test units ([platform services](platform-services.md#manifest-and-bindings)); export refuses real unit ids for it. Every upload of every channel uses the permanent `app.id`, which is also the save identity; a throwaway build uploaded under it must use a different `game_id` so the restore matrix sets its saves aside ([mobile hosts](mobile-hosts.md#restore-matrix-inside-engine_host_prepare)).

- `release/history.json`, appended by the release tool for each store-submitted build, **freezes** `app.id`, `required_device_capabilities` and removals from `device_family`. Changing a frozen field fails before compilation (stores do not allow an update to add a required capability).
- Secrets are rejected by key-name heuristics (`key`, `token`, `password`, `p8`, `keystore`).
- Service bindings (product ids, ad unit ids, usage strings, channel names) live in `platform.toml` ([platform services](platform-services.md#manifest-and-bindings)); module fragments reference them by placeholder.

## Host module fragments

Each platform service ships an engine module at `hosts/modules/<id>/`. The common part is `module.toml` (`format = "engine.module@1"`, `id`, `version`, `hosts`, `channels`, `services`, `[disclosures]`, `[licenses]`); each host's part lives in its own file, `android/fragment.toml` or `ios/fragment.toml`, so the Android and iOS providers of one module never edit the same file. [`hosts/modules/README.md`](../../hosts/modules/README.md) documents the layout and every key; this document no longer repeats it. The Android half is implemented; iOS joins in January.

Each mediation adapter is its own module (for example `ads.admob.applovin`) carrying its own SDK coordinates, `[disclosures]`, SKAdNetwork ids, `app-ads.txt` line and privacy-manifest expectation, so enabling an adapter changes the generated declarations and the verify step catches an undeclared one.

Merge rules:

- Modules apply in sorted id order. Identical duplicates collapse; a conflicting value for one plist key, manifest attribute or dependency coordinate is an error naming both modules.
- `${VAR}` placeholders resolve only from `platform.toml`, `release.toml` module tables or non-secret environment. An unresolved placeholder is an error.
- The merge is deterministic (same inputs give byte-identical output); each fragment's sha256 enters the export manifest.

## Export manifest version 2

Existing keys stay (`format_version`, `package_kind`, `app_id`, `build`, `content`, `acceptance`), and so do the keys the check scripts and `verify-package` read (`target`, `runtime`, `bundle`, `bundle_sha256`, `apk`, `sha256`, `certificate_sha256`, `min_sdk`, `target_sdk`, `packaging`). The Android template route writes version 2 as follows (`--package dev` stays version 1):

```json
{"format_version":2,"package_kind":"android_apk|android_bundle","host":"native",
 "channel":"lab|panel|internal|store","version":{"marketing":"0.1.0","build":137},
 "signing":{"kind":"development|upload","certificate_sha256":"…"},
 "template":{"id":"native-android@0","sha256":"…"},"abi":{"version":1,"header_sha256":"…"},"abis":["arm64-v8a"],
 "modules":[{"id":"lab.overlay_proxy","version":1,"sha256":"…","files":{"module.toml":"…"}}],"merged_sha256":"…",
 "android":{"permissions":[]},
 "debuggable":false,
 "toolchain":{"agp":"…","gradle":"…","ndk":"…","build_tools":"…","jdk":"…","features":["mobile"]},
 "symbols":[{"kind":"elf","path":"symbols/libengine_android.so"}],
 "notices":{"path":"THIRD_PARTY_NOTICES","sha256":"…"},"disclosures_sha256":"…",
 "static_checks":{"passed":true,"checks":[{"id":"licence","passed":true,"detail":"…"}]},"acceptance":"not_run"}
```

`package_kind` is `android_apk` on `lab` (the bundle plus its universal APK) and `android_bundle` on `internal`, `panel` and `store`. `debuggable` (REL-5) is whether the packaged application is `android:debuggable`: true on `lab`, false on `lab` exported with `--no-debuggable` and on every other channel. `toolchain.features` lists the `engine_desktop` features of the native library (`["mobile","lab"]` on `lab`, `["mobile"]` elsewhere); an older manifest has neither key and verifies as before. The device check scripts accept both `android_apk` and the version 1 `android_player`. `abis` lists the packaged ABIs; `abi` stays the Engine Embedding ABI object. iOS keys (`ios_archive`, `ios_ipa`, `ios_app`, `profile_uuid`, `dsym` symbols) arrive with the iOS fragments.

`package_kind` is `android_project` for `--package project` (MH-04b): `OUTPUT/project/` (the rendered Gradle project for both variants, `lab.keystore` for the lab signing config, `app/src/main/jniLibs/arm64-v8a/libengine_android.so` and the content as `app/src/main/assets`), `OUTPUT/resources/`, `symbols/`, and the manifest keys `project: "project"`, `variants: ["lab","internal"]` and `library` (the `.so` path); there is no `bundle`, `apk` or `certificate_sha256`. The project builds with `./gradlew --offline :app:bundleLab` (the internal variant additionally needs the upload key variables). `verify-package` checks the library hash, `abi_symbols`, `check-16kb.py --so`, the notices and disclosures hashes, and the project's application id, version, `enableOnBackInvokedCallback` and diagnostics placeholder. For the AAB and the APK it runs `scripts/check-16kb.py` (every `PT_LOAD` `p_align` at least 0x4000; APK library entries stored and 16 KB aligned) and reads `enableOnBackInvokedCallback` (true) and the `engine.dev_diagnostics` meta-data (true only on `lab`) from the manifest.

The build number is never part of simulation or checkpoint identity; updates carry progress through `ProgressContract` migrations.

## Android packaging

- **Template** `hosts/native-android/`: Gradle project with pinned AGP and Gradle (Kotlin arrives with the `EngineActivity` swap). Version 0 is Java only: an `Application` subclass around today's `NativeActivity` with `hasCode=true` and the winit entry, so the Java side and inset reporting exist immediately; the [mobile hosts](mobile-hosts.md) shell then replaces the activity with `EngineActivity` and the JNI ABI. The Rust cdylib ships in `jniLibs/arm64-v8a/`; verified content ships as uncompressed assets.
- **Variants per channel:** `lab` (development-signed, debuggable by default so the check scripts can `run-as` it, or non-debuggable with `--no-debuggable` (REL-5); `lab` feature on, reports to external app storage pullable by `adb pull`; the Firebase Test Lab `TEST_LOOP` filter is LAB-5's) and `internal`/`panel`/`store` (upload-key signed, lab compiled out: the native library is built without the `engine_desktop` `lab` feature, so no lab request is honoured and the D1 report is never written).
- **Outputs:** `bundleRelease` produces the AAB; `bundletool build-apks --mode=universal` produces the lab APK from the same bundle.
- **Native libraries** are stored uncompressed and 16 KB page-aligned; the Rust link adds `-Wl,-z,max-page-size=16384` explicitly.
- **Manifest:** `targetSdk 36`, `minSdk 26`, `appCategory="game"`, configured orientation, the large-screen compatibility property while API 37 allows it, `uses-feature` Vulkan 1.1, merged permissions compared against the merged module permissions (REL-4).
- **Edge-to-edge (API 36):** the current opt-out is ignored at target 36, so the activity passes `WindowInsets` (system bars ∪ display cutout) to the Rust platform adapter even in version 0.
- **Versioning:** `versionCode` from the release tool's planned build number; `versionName` from `marketing_version`.
- **Signing:** Play App Signing is mandatory with an AAB; the developer generates the upload key (RSA ≥ 2048) and keeps an offline backup. The tool never generates release keys.
- **Icons and splash:** adaptive and monochrome icons from art masters; the Android 12+ SplashScreen theme, dismissed after the first presented frame.
- **Symbols:** keep the unstripped `.so`; `ndk.debugSymbolLevel=FULL`; the mobile release profile uses `debug = "line-tables-only"`, `strip = "none"` and packed split debuginfo, and Gradle strips the shipped library.
- **Static checks** (`engine verify-package`): the licence and disclosure checks below; `bundletool validate`; `aapt2 dump badging` (package, versionCode, SDK levels, permissions, category, orientation, not debuggable); `llvm-readelf -lW` on **every** `.so` including third-party SDKs (every `LOAD` segment aligned ≥ 0x4000); uncompressed native storage; signature verification; Play Billing major version ≥ 8 when a purchase module is present; size budget.

## iOS packaging

- **Template** `hosts/native-ios/`: a pinned XcodeGen spec rendered per game (module fragments add SPM packages, frameworks, plist keys and entitlements). The Rust wrapper becomes a `staticlib` packaged as `EngineCore.xcframework` (device and Simulator slices). Version 0 calls today's winit entry through `engine_ios_main()`; the [mobile hosts](mobile-hosts.md) shell replaces it with a Swift `SceneDelegate`, which iOS 27 requires for apps built with the newest SDK. Until then, archives for physical iOS 27 devices are built with the previous Xcode release.
- **Content** ships as `EngineContent/` at the path the host expects; the reserved bundle name `Resources` stays avoided.
- **Info.plist** is generated and verified against `release.toml`: orientations, `UIDeviceFamily`, `ITSAppUsesNonExemptEncryption`, scene manifest, launch screen, frozen `UIRequiredDeviceCapabilities`, and fragment keys (`GADApplicationIdentifier`, merged `SKAdNetworkItems`, `NSUserTrackingUsageDescription`, `NSUserTrackingMarkdownUsageDescription`).
- **Privacy manifest and scanner:** `engine-release privacy-scan` reads imported symbols of the final executable and embedded frameworks (`xcrun dyld_info -imports` / `nm -u`) and maps them against a versioned table of Apple's required-reason APIs (`crates/engine_release/data/required-reason-apis.json`, with source URL and date). Expected engine categories include file timestamps (Rust `std::fs::metadata`, reason C617.1) and system boot time (`mach_absolute_time`). The scan fails on any undeclared category and on any SDK framework missing its own manifest. Tracking and collected-data declarations come from module disclosures.
- **Entitlements:** none beyond defaults at launch (StoreKit and local notifications need none); Game Center or iCloud only from modules; `get-task-allow` only in lab builds.
- **Signing and export:** `xcodebuild archive` → `-exportArchive` with a generated `ExportOptions.plist` (`debugging` for lab builds with registered devices; `app-store-connect` with upload destination for internal and store channels), automatic signing through an App Store Connect API key.
- **Symbols and checks:** dSYM UUID matches the executable; Mach-O platform is iOS (the existing `vtool` check); entitlements and embedded profile type match the channel; plist matches `release.toml`; the privacy scan passes; Xcode is a release build at or above the store's current upload floor.
- **One-way doors:** the minimum OS, required device capabilities, device family and app id must be final before the first submission.

## The `engine-release` tool

A new crate `crates/engine_release` (binary `engine-release`, excluded from default members) carries pinned HTTP and JWT dependencies (ES256 for App Store Connect, RS256 for the Play service account), keeping them out of `engine_cli`.

| Command | Behavior |
| --- | --- |
| `plan --project GAME --channel internal` | Checks toolchains (Xcode release build, AGP, target SDK, NDK) and secrets **by name only**; picks `next_build = max(Play latest versionCode, App Store Connect latest build, release/history.json) + 1` |
| `build` | Runs `engine export` for both platforms with the planned number |
| `verify` | Runs the static checks above |
| `upload --store play --track internal` | Play Publishing API: `edits.insert → bundles.upload → tracks.update → edits.commit`. A new app's first bundle is uploaded by the developer in the Play Console, which also enrols Play App Signing; the API serves every later upload |
| `upload --store appstore` | `xcodebuild -exportArchive` with the upload destination, then polls build processing until valid |
| `promote` | Internal → closed or TestFlight external (with release notes); later, production staged rollout |
| `halt` / `resume --store play\|appstore` | Play: track release status `halted` / `inProgress`; App Store Connect: phased release `PAUSED` / `ACTIVE`. Writes a receipt like every call |
| `symbols` | Uploads dSYMs and ELF symbols to the crash provider |
| `verify` (disclosures) | Fails when the build's merged module disclosures exceed `release/declared-disclosures.json`, a game-owned file the developer updates after editing Data safety and App Privacy in the consoles; `upload` refuses on the same mismatch |
| `status` | Reports what is live on each track |

Retries follow the engine's uncertain-outcome discipline: a retry reuses the same build number and bytes; "already exists with the same sha" is success; "exists with a different sha" is an error and is never silently bumped. Every call writes a secret-free receipt under `.engine/evidence/release/<build>/`.

## CI lanes

| Lane | Runner | Trigger | Steps | Secrets |
| --- | --- | --- | --- | --- |
| `pr` (game repo) | Hosted Linux | Pull request | Game crate fmt/clippy/tests, `cargo deny check licenses` against the allowlist, `engine test`, simulator regressions, web ship export smoke, unsigned lab AAB with static checks | None |
| `nightly` | Self-hosted macOS (`macos-device-lab`) | Nightly and pushes to `main` (debounced) | `engine-release plan/build/verify/upload` to Play internal and TestFlight internal, `symbols`, lab-channel build, device-lab smoke suite | Release environment (main only) |
| `rc` | Self-hosted | Manual dispatch with a version | Full device-lab suites, Test Lab matrix, store-metadata check, release-candidate acceptance record, gate review, `promote` | Release environment with a required human reviewer |
| `engine` (engine repo) | Hosted Linux and macOS | Pull request / push | Template golden tests, fragment-merge tests, privacy-scan fixtures, `cargo deny check licenses` (copyleft crates fail for mobile targets), fixture AAB, unsigned iOS archive with static checks | None |

- "Green" means the newest `main` commit has a store-processed build on **both** internal tracks and a passing lab smoke record within 24 h; a red nightly opens an issue automatically.
- The self-hosted runner attaches only to a **private** game repository, never to a public engine repository, because forks could run code on it. Reusable workflows live in the engine repository and are pinned by SHA from the game repository; the game pins the engine commit.
- Cargo registry, Gradle and SPM caches are cached; Cargo targets are never shared across games. Every job records disk usage at start and end.
- The self-hosted runner shares phones with the device lab: nightly lanes and overnight soaks take the lab's device lock and run in separate time windows ([device lab](device-lab.md#drivers)).

## Crash reporting

- A Rust panic hook writes a bounded `last-fault.json` (message, location, backtrace, build, tick) atomically, hands the panic to the crash SDK as a breadcrumb or non-fatal, then lets the abort proceed. Release keeps `panic = "unwind"` because `crates/engine_core/src/jobs.rs` relies on `catch_unwind`.
- A runtime fault is reported as a non-fatal `engine_fault` before the recovery screen appears; the next launch uploads any pending `last-fault.json` linked to the crash.
- Providers are modules (`crash.crashlytics` by default; Sentry as an alternative where web and desktop coverage matter more). The release tool uploads symbols. In WebView builds, Wasm traps and JS errors become non-fatals.
- Crash coverage is claimed only after a symbolicated Rust frame with the panic message has been observed in the provider console from a lab fault request ([device lab](device-lab.md)).

## Store programs and compliance

- **Play closed testing.** Personal developer accounts created after 2023-11-13 need at least 12 continuously opted-in testers on a closed track for 14 days before applying for production access; internal testing does not count, and a drop below 12 restarts the clock. Organization accounts are exempt.
- **TestFlight.** Internal testers get builds without review; external groups need Beta App Review per marketing version.
- **Compliance kit** (generated from module disclosures, reviewed by a human): App Privacy answers, a Play Data safety CSV, ads and Advertising ID declarations, target audience, IARC and Apple age-rating answer sheets, export compliance, ATT purpose string, EU trader checklist, a privacy-policy draft, `app-ads.txt`, review notes and the purchase-restore requirement.
- **Release checklist** (store-console setup recorded by hand for every release; REL-10 owns the record; the items come from [platform services](platform-services.md)):
  - one Play purchase option per product, with no discount offers;
  - no promoted App Store purchases, Streamlined Purchasing stays on, and no win-back offers or contingent pricing;
  - AdMob is linked to Firebase;
  - which ATT path the build uses: the game's own prompt, or UMP's IDFA explainer message inside the consent flow.
- **Compliance kit** is regenerated whenever `[modules].enabled` changes, and Data safety / App Privacy must match every build on a testing track, not only production.
- **Listing assets:** icon pipeline reuse (including the Play 512×512 hi-res icon); store screenshots from scripted scenarios captured on devices through the lab at exact store sizes (or offscreen where the look matches); a 1024×500 feature-graphic composer; per-product in-app purchase review screenshots from shop scenarios; a metadata tree `store/metadata/<locale>/{title,subtitle,short,full,keywords,promotional}.txt`; optional upload through the store APIs. Final art and screenshot choice stay human.

## Licences and notices

- Export generates `THIRD_PARTY_NOTICES` from `cargo metadata --offline --locked --filter-platform aarch64-linux-android` of the build's own route (the independent project's `.engine/android-player/Cargo.toml`, otherwise the SDK workspace from `engine_android`), walking normal and build edges. First party is a path package outside `crates/vendor`. Each third-party crate gets its licence files, or the standard text kept in `crates/engine_cli/data/licenses/` once per SPDX id (nineteen registry crates ship none, and nothing is downloaded). It then lists the template's AndroidX and Kotlin runtime (`android-template-runtime.txt`), module `[licenses]` files, and later SPM `Package.resolved` and font and audio licences from asset provenance. It sits at the export root and in the app's `assets/`, and its sha256 is recorded in the export manifest. Games show it from a credits screen. No cargo-about is installed or needed.
- The allowlist lives in `export/notices.rs` and, identically, in `deny.toml` (a unit test keeps them equal): MIT, Apache-2.0 (also with the LLVM exception), BSD-2-Clause, BSD-3-Clause, ISC, Zlib, 0BSD, Unlicense, Unicode-3.0, BSL-1.0 and CC0-1.0, plus MPL-2.0 for the five symphonia crates only. `OR` passes on any allowed branch, `AND` needs every branch, and the legacy `/` means `OR`. A GPL, LGPL or AGPL crate with no allowed alternative fails `licence_denied` for mobile targets, because the iOS staticlib and Android cdylib link statically; a third-party crate with no licence fails `licence_missing`. The check runs after the Rust build and before Gradle. `cargo deny` itself runs in the `engine` and `pr` lanes once REL-8 installs it.

## SDK and store deadlines

`hosts/sdk-deadlines.toml` (`engine.sdk-deadlines@1`) lists each pinned SDK and store floor with its minimum version, effective date and source URL (for example Play Billing Library majors, the Play target-API step, the App Store upload Xcode floor, the Google Mobile Ads SDK sunset dates). `engine doctor --target` embeds and evaluates this file offline in `crates/engine_cli/src/doctor/deadlines.rs`: it warns (`sdk_deadline_approaching`) within 90 days before an unsatisfied deadline that affects the project and fails (`sdk_deadline_expired`) after it. A recurring lookup keeps the file current; template bumps are scheduled before the deadline, not after.

## Build storage

Gradle home, SPM checkouts, Xcode DerivedData and archives join [build storage](../guides/build-storage.md). Gradle and SPM caches are shared dependency caches like the Cargo registry. Each proof owns and deletes its DerivedData and Gradle build directories through `scripts/build_storage.py::finish_proof`. Archives and dSYMs are retained only for store-submitted builds and the last 10 builds. The 12 GiB free-space preflight still applies.

## Verification routes

| Change | Required proof |
| --- | --- |
| Templates, fragments, export packaging | Golden-file and unit tests (`cargo test -p engine_cli --lib export`); fixture export for both packages; `engine verify-package`; lab smoke on at least one Android phone and one iPhone; an upload dry run, plus a real internal upload when release-lane code changed |
| Release tool | Unit tests against recorded API fixtures (no network); retry and conflict tests; secret-redaction tests; disclosure-mismatch refusal; one real upload per store with a receipt (the Play upload is the app's second bundle or later) |
| Privacy scanner | Synthetic Mach-O import fixtures; a real TestFlight upload with no ITMS-91053 or privacy warnings |
| WebView wrapper | Generator golden tests; fake-backend conformance hash equality; lab core and service suites on the wrapped build |

## Open questions

1. Is the engine repository public? That decides where a self-hosted runner may attach and how GitHub Actions is billed.
2. Crash provider default: Crashlytics (shares a Firebase project with analytics and remote config) or Sentry.
3. One purchase authority across native and WebView hosts: direct StoreKit 2 / Play Billing or RevenueCat on both.
4. Mobile release opt-level `"s"` (current) or `3`, decided from device tick-cost and size measurements.
