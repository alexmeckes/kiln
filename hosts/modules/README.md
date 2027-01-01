# Host modules (`engine.module@1`)

A host module bundles one SDK bridge for a platform service: native sources, manifest and Gradle
additions, disclosures and licence notices. `engine export` merges the modules a game enables in
`release/release.toml` (`[modules] enabled = ["ads.admob", ...]`) into the host template. The merger
is `crates/engine_cli_package/src/export/modules.rs`; the Android half is implemented, iOS joins with
REL-2 in January.

```
hosts/modules/<id>/
  module.toml            common: id, version, hosts, channels, services, disclosures, licences
  android/fragment.toml  Android part (owned by the Android package)
  android/src/...        Kotlin or Java sources
  ios/fragment.toml      iOS part (owned by the iOS package)
  ios/Sources/...        Swift sources
  LICENSES/...           notice files
```

## `module.toml`

```toml
format = "engine.module@1"
id = "ads.admob"                 # ^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$, at most 64 characters; the directory name
version = 1                      # integer; bump on any change to the merged output
hosts = ["android", "ios"]       # which fragment files must exist
channels = ["internal", "store"] # the export refuses the module on other channels; lab-only modules list ["lab"]
services = ["ads"]               # PS-0 services the module serves; two modules may not serve one
[disclosures]                    # common data types (App Privacy / Data safety)
data_types = [{ type = "device_id", purpose = ["advertising"], linked = false, tracking = "att_dependent" }]
[licenses]
notices = ["LICENSES/google-mobile-ads.txt"]   # shipped in THIRD_PARTY_NOTICES
```

## `android/fragment.toml` (every key optional)

```toml
gradle = ["group:artifact:<exact version>"]               # exact coordinates only
gradle_plugins = [{ id = "<plugin id>", version = "<exact version>" }]
manifest_application = ['<meta-data android:name="com.example.ID" android:value="${EXAMPLE_ID}"/>']
permissions = ["com.google.android.gms.permission.AD_ID"]  # rendered as <uses-permission> only
proguard = "proguard.pro"                                  # relative to android/
sources = ["src/main/kotlin/engine/modules/ads/AdsModule.kt"]  # explicit, .kt or .java, copied to app/
register = "engine.modules.ads.AdsModule"                  # Kotlin class taking an EngineModuleContext
config_files = []                                          # refused (module_key_unsupported) until REL-9
[disclosures]
data_types = []                                            # Android-only additions
```

A `manifest_application` entry is one XML element, which may have children, with an `android:name` on it; an entry starting with `@`
reads the file of that path (relative to `android/`, inside the module). An entry that uses a
`tools:` attribute makes the manifest declare `xmlns:tools`. A `permissions` entry renders a plain
`<uses-permission>`; a removal (`tools:node="remove"`) has no key yet.

## Merge rules

1. Modules apply in sorted `id` order; within a module, `module.toml` then the host fragment.
2. Conflicts are found by identity and fail `module_conflict` naming both modules: a Gradle
   coordinate (`group:artifact`, a different version), a plugin id, a manifest element
   (tag and `android:name`, different attributes), a source path with different content. Identical
   duplicates collapse. A permission is a name, so duplicates always collapse.
3. `${NAME}` (`[A-Z][A-Z0-9_]*`) resolves from `release.toml` `[modules."<id>"]` tables, then the
   non-secret environment (the `platform.toml` bindings come first: `${PLATFORM_ATT_USAGE}` from `att.usage` and `${PLATFORM_ATT_MARKDOWN_USAGE}` from `att.markdown_usage`, which falls back to `att.usage`). An unresolved name fails
   `placeholder_unresolved`; a name with a `KEY`, `TOKEN`, `PASSWORD`, `P8` or `KEYSTORE` segment fails
   `placeholder_secret`. Other `${...}` forms (`${applicationId}`) belong to Gradle and stay as written.
4. Paths stay inside the module (`module_path`); sources are listed explicitly, with no globs.
5. A module whose `channels` exclude the export channel is refused with `module_channel`, never dropped.
6. The merge is deterministic: sorted keys, LF, no timestamps. Each input file's SHA-256, each module's
   digest and the merged output's `merged_sha256` go into `export-manifest.json`.
7. `register` names are unique per host (`module_register_conflict`); a service served by two modules
   fails `module_service_conflict`.

A module may not replace a template file: a source that collides with one fails `module_conflict`.
The template renders each merged part inside a `{{#if}}` block, so with no module enabled every
rendered file is byte-identical to the unmerged template.

## Adding a module

1. Create `hosts/modules/<id>/` with `module.toml` and the host fragment.
2. List the module in the game's `release/release.toml` and its data types in the game's
   `release/declared-disclosures.json`; a release channel refuses data types the file lacks.
3. Run `cargo test -p engine_cli_package --lib -- export::` and an export on the channel the module allows.

`lab.overlay_proxy` is the first module: a full-screen stand-in for an ad that the lab device checks
use. It is idle unless the activity is launched with the `engine.lab.overlay` extra (see the Kotlin
source for its `key=value` list).

`core.router` is on every channel and supplies the production outbound router through `ServiceRouterFactory`; enable it beside any provider module. `lab.echo` is lab only and serves every PS-0 service, so it cannot be enabled next to a real provider (`module_service_conflict`); it answers each request through the port (an `ads.show` gets presented, impression, reward and dismissed after a delay set by the `engine.lab.echo` extra, `delay_ms=N`). It never sends `ads.loaded`, so a game that gates its ad button on `ads.availability` cannot be driven by it.

`notifications.local` (Android, every channel) serves `notifications`: it keeps the game's reminder
plan and shows each entry with one inexact `AlarmManager` alarm, also while the game is closed. It
adds the `POST_NOTIFICATIONS` and `RECEIVE_BOOT_COMPLETED` permissions and needs no Maven artifact.
The channel names come from `[notifications.channels]` in `platform.toml`. Its planner has a JVM
test in `android/jvm-test/`, which runs inside an exported project (the test says how).
