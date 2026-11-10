# Android host template (`native-android@0`)

A pinned Gradle project that `engine export --target android --package aab` renders per game
(see [mobile exports](../../docs/mobile-exports.md#gradle-route-aab) and the
[release pipeline](../../docs/release-pipeline.md#android-packaging)). Files ending in `.tmpl` have
`{{name}}` placeholders replaced and `{{#if name}}` blocks kept or dropped; everything else is
copied as is. `README.md` and `versions.toml` are not copied into the project.

| File | Role |
| --- | --- |
| `versions.toml` | Pins: Gradle, AGP, compile/target/min SDK, build-tools, NDK, JDK. Recorded in `export-manifest.json`. |
| `settings.gradle`, `build.gradle.tmpl`, `gradle.properties` | Root project (Java only: no Kotlin plugin in v0). |
| `app/build.gradle.tmpl` | `lab` (debuggable, development key) and `internal` (upload key from `ENGINE_ANDROID_UPLOAD_*`) build types, uncompressed native libraries and assets. |
| `app/src/main/AndroidManifest.xml.tmpl` | `hasCode="true"`, `EngineApplication`, the unchanged `android.app.NativeActivity` with `engine_android`. |
| `app/src/main/java/engine/host/EngineApplication.java` | Reports system-bar and cutout insets to Rust (`nativeInsets`), then starts `EngineModules`. |
| `app/src/main/java/engine/host/EngineModules.java.tmpl` | Generated; v0 starts no host module. |
| `app/src/main/res/values*/styles.xml` | `EngineTheme`; the cutout mode `always` applies from API 30. |

The export adds `app/src/main/assets/` (verified content), `app/src/main/jniLibs/arm64-v8a/libengine_android.so`
and, after the build, removes the `build/` and `.gradle/` directories.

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
the Android Gradle Plugin and the task-time tools such as aapt2 and bundletool into `~/.gradle`; this is
the I-7 download) and discards the result. Set `JAVA_HOME` (JDK 17) and `ANDROID_HOME` first. Running
`./gradlew help` or `:app:dependencies` here would not do this: the root and app build scripts are only
`.tmpl` files until rendered, so no plugin is applied and nothing is cached.

After that, every `engine export --package aab` runs `gradlew --no-daemon --offline` and downloads nothing.
`gradle.properties` sets `android.builder.sdkDownload=false`, so a missing SDK component fails the build
instead of AGP fetching it. The `internal` channel resolves the same artifacts as `lab` (the template turns
off `checkReleaseBuilds`, so AGP's lintVital tasks, which would fetch `lint-gradle` from Google Maven, never
run), so one warm-up covers both. Keep `versions.toml` and the wrapper properties on the same Gradle version;
a change of any pin needs the warm-up again.
Local state in this folder (`.gradle/`, `build/`, `local.properties`, dotfiles) is ignored by the export
and by the template identity.

## Insets

At targetSdk 36 the window is edge-to-edge and the surface is full-bleed. `EngineApplication` sends the
union of the system bars and the display cutout in physical pixels on every change; the Rust platform
adapter pads its UI by them (`content_rect`). Before the first report the activity's own rectangle is used.

## Not in v0

`EngineActivity`, Choreographer pacing, predictive back, the registration seam, the fragment merger,
host modules (and with them `lab.overlay_proxy`'s Android half), splash and backup rules.
