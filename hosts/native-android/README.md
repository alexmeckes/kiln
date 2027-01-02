# Android host template (`native-android@0`)

A pinned Gradle project that `engine export --target android --package aab` renders per game
(see [mobile exports](../../docs/guides/mobile-exports.md#gradle-route-aab) and the
[release pipeline](../../docs/architecture/release-pipeline.md#android-packaging)). The shell is Kotlin: an
`EngineActivity` that drives MobileCore through the [Engine Embedding ABI](../../docs/architecture/mobile-hosts.md)
over the JNI layer of `crates/engine_desktop/src/native/mobile/jni.rs`. Files ending in `.tmpl` have
`{{name}}` placeholders replaced and `{{#if name}}` blocks kept or dropped; everything else is
copied as is. `README.md` and `versions.toml` are not copied into the project.

| File | Role |
| --- | --- |
| `versions.toml` | Pins: Gradle, AGP, compile/target/min SDK, build-tools, NDK, JDK, Kotlin, `androidx.activity`, `androidx.core`, `core-splashscreen`, JUnit and the AndroidX test runner. Recorded in `export-manifest.json`. |
| `settings.gradle`, `build.gradle.tmpl`, `gradle.properties` | Root project: modules `:app` and `:engine-services`, the Kotlin plugin, AndroidX on. |
| `app/build.gradle.tmpl` | `lab` (debuggable, development key, `testBuildType`) and one release build type named after the channel (`internal`, `panel` or `store`; upload key from `ENGINE_ANDROID_UPLOAD_*`), uncompressed native libraries and assets, the `engine-services` dependency. |
| `app/proguard-rules.pro` | R8 keeps `engine.host.**` (J1) and `engine.services.**`. |
| `app/src/main/AndroidManifest.xml.tmpl` | `hasCode="true"`, the exported `singleTask` launcher `engine.host.EngineActivity`, the starting theme, `engine.dev_diagnostics` from the channel. |
| `app/src/main/kotlin/engine/host/` | `EngineActivity` (surface, splash cover, frames, insets, back, lifecycle), `EngineHost` (the only caller of `EngineNative`), `EngineNative` (J1/J2), `EngineCallbacks` (J3), `EngineConfig`, `HostClock` (B6), `HostObservers` (environment, clock changes, audio focus), `FaultView`. |
| `app/src/main/kotlin/engine/host/GeneratedModules.kt.tmpl` | Generated from the enabled modules' `register` keys (sorted ids); empty without modules. Never edited by hand. |
| `app/src/androidTest/kotlin/engine/host/EngineNativeBindingTest.kt` | Calls every native once against the bundled sample and checks the statuses of A7-A10 (`connectedLabAndroidTest`). |
| `engine-services/` | The registration seam: `EngineModule`, `EngineModuleContext`, `Registry`, `ServiceRouter`/`TableRouter`, `RouterQueue` (the inbound FIFO: send order, `EH_BUSY` retried after a poll); JVM tests `RegistrySeamTest`, `RouterQueueTest`, `RouterFactorySeamTest`. |
| `app/src/main/res/values/styles.xml.tmpl`, `values-v28/` and `values-v30/` | `Theme.Engine.Starting` (splash, `postSplashScreenTheme`; the colour and image come from `[art].splash`) and `Theme.Engine`; the cutout mode is `shortEdges` from API 28 and `always` from API 30. |
| `app/src/main/res/drawable/engine_cover.xml.tmpl` | The splash colour and picture as `EngineActivity` draws them over the surface, from its first draw until `EH_STATE_PRESENTED`. |

The export adds `app/src/main/assets/` (verified content), `app/src/main/jniLibs/arm64-v8a/libengine_android.so`,
a `lab.keystore` copy for the lab channel and, after the build, removes the `build/` and `.gradle/` directories.

## Gradle wrapper (developer approval I-7)

The wrapper is committed: `gradlew`, `gradlew.bat`, `gradle/wrapper/gradle-wrapper.jar` and
`gradle/wrapper/gradle-wrapper.properties`, which pins Gradle 8.13 (`-bin`) with its published
`distributionSha256Sum` (from `https://services.gradle.org/distributions/gradle-8.13-bin.zip.sha256`).
They were generated offline by `gradle wrapper` from a local Gradle:

```sh
cd hosts/native-android
gradle --offline --no-daemon wrapper --gradle-version 8.13 --distribution-type bin \
  --gradle-distribution-sha256-sum "$SUM"   # the published checksum
rm -rf .gradle
```

The jar comes from the generating Gradle, not from 8.13: it is the jar of Gradle 9.8.2 (Homebrew), sha256
`3b8a25775a69158b5ad2b1d17a80a88dc7b40a352a73eb27d06c612a7ce68e98`. Another local Gradle gives a different
jar. A change of the `gradle` pin regenerates the wrapper the same way, with the new published checksum.

`cargo run -p engine_cli -- android-gradle-warmup` renders this template into a temporary project, runs its
wrapper **online** for `bundleLab` and `packageLabUniversalApk` (which downloads the Gradle distribution,
the Android Gradle Plugin, the Kotlin Gradle plugin, AndroidX and the task-time tools such as aapt2 and
bundletool into `~/.gradle`; this is the I-7 and I-MH2 download) and discards the result. Set `JAVA_HOME`
(JDK 17) and `ANDROID_HOME` first. Running `./gradlew help` or `:app:dependencies` here would not do this:
the root and app build scripts are only `.tmpl` files until rendered, so no plugin is applied and nothing is
cached. The test artifacts (`junit`, `androidx.test`) are only fetched by the test tasks of a rendered project.

After that, every `engine export --package aab` runs `gradlew --no-daemon --offline` and downloads nothing.
`gradle.properties` sets `android.builder.sdkDownload=false`, so a missing SDK component fails the build
instead of AGP fetching it. The `internal` channel resolves the same artifacts as `lab` (the template turns
off `checkReleaseBuilds`, so AGP's lintVital tasks, which would fetch `lint-gradle` from Google Maven, never
run), so one warm-up covers both. Keep `versions.toml` and the wrapper properties on the same Gradle version;
a change of any pin needs the warm-up again.
Local state in this folder (`.gradle/`, `build/`, `local.properties`, dotfiles) is ignored by the export
and by the template identity.

## Insets

At targetSdk 36 the window is edge-to-edge and the surface is full-bleed. `EngineActivity` hides the status
bar (transient on a swipe), keeps the navigation bar, and on every insets change reports the union of the
system bars and the display cutout as the safe area, and the system gestures as the gesture area, to
`engine_host_insets` in surface pixels; MobileCore pads its UI by them (`content_rect`).

## Launching

The launcher activity is `engine.host.EngineActivity`:

```sh
adb shell am start -n com.example.game/engine.host.EngineActivity
adb shell am start -n com.example.game/engine.host.EngineActivity --es engine.lab "$REQUEST"
```

`scripts/mobile/launcher.py` resolves it from the installed app, so the check scripts also run the
development APK (`android.app.NativeActivity`).

## Not here yet

Restore and recovery screens beyond Restart (MH-07),
pacing policy and thermal-driven rates (MH-08), the Swift half of the production router and service bridge (MH-09; the Android half is done), crash reporting
(REL-9). Play Billing (MH-13) and the developer's upload key (U-07) are not in the template; `panel` and `store` bundles are built with a
throwaway key in the proofs and never uploaded.

## Predictive back and 16 KB (MH-04b)

The manifest sets `android:enableOnBackInvokedCallback="true"`. The `OnBackPressedCallback` is enabled
exactly while `EH_STATE_WANTS_BACK` is set: it logs one `engine back consumed=<bool>` line
(`scripts/check-android-back.py` reads it). Any other Back, and one the engine did not consume, sends the
task to the back with `moveTaskToBack(true)` and logs `engine back home moved=<bool>`; the activity is
never finished and the system back-to-home animation does not play. `scripts/check-16kb.py` checks the libraries of
an APK, an AAB or one `.so`, and `engine verify-package` runs it. `engine export --package project`
writes this template rendered for both variants (`lab` and `internal`) and stops before Gradle; the
manifest's `engineDevDiagnostics` placeholder gives `lab` the diagnostics meta-data and `internal` none.

## Production packaging (REL-5)

Three template parameters decide the production files: `{{release_variant}}` names the release build
type and its signing config (`internal`, `panel` or `store`; a `--package project` render keeps
`internal`), `{{lab_debuggable}}` is `false` only for `--no-debuggable`, and `{{allow_backup}}` is
`true` only when `release.toml` declares `[android].backup` (the export then rewrites both backup rule
files). `styles.xml.tmpl` takes `{{splash_background}}` (`@android:color/black` without `[art].splash`)
and the animated icon only with a splash image, as does `drawable/engine_cover.xml.tmpl` with
`{{splash_background}}` and its picture; the export writes the colour resource
`engine_splash_background` and `drawable-xxxhdpi/engine_splash.png`. Without `[art]`, `[android].backup`
and `--no-debuggable` the rendered files are byte-identical to the REL-4 render. The `lab` Cargo feature
of the native library is not a template parameter: the export builds the library with or without it.
