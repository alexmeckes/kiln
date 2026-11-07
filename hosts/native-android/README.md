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

`gradle/wrapper/gradle-wrapper.properties` pins Gradle 8.13 but has no `distributionSha256Sum`, and
`gradlew` and `gradle-wrapper.jar` are not committed yet: an `--package aab` export fails with
`gradle_wrapper_missing` until they are generated once, with the approved commands:

```sh
cd hosts/native-android
gradle wrapper --gradle-version 8.13 --distribution-type bin \
  --gradle-distribution-sha256-sum "$(curl -fsSL https://services.gradle.org/distributions/gradle-8.13-bin.zip.sha256)"
./gradlew --no-daemon help
```

Exports run `gradlew --no-daemon --offline`, so the AGP and Maven artifacts must already be in
`~/.gradle` (`./gradlew --no-daemon :app:dependencies` downloads them once). Keep `versions.toml` and
the wrapper properties on the same Gradle version.

## Insets

At targetSdk 36 the window is edge-to-edge and the surface is full-bleed. `EngineApplication` sends the
union of the system bars and the display cutout in physical pixels on every change; the Rust platform
adapter pads its UI by them (`content_rect`). Before the first report the activity's own rectangle is used.

## Not in v0

`EngineActivity`, Choreographer pacing, predictive back, the registration seam, the fragment merger,
host modules (and with them `lab.overlay_proxy`'s Android half), store icons, splash and backup rules.
