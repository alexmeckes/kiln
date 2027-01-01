# Target-aware project checks

Run `engine doctor --project ROOT --target web` before a build or export to find
static source problems and missing local prerequisites. Desktop and mobile
targets default to native (`--target macos`); pass `--backend webgl` to check the
opt-in WebView shell on macOS or Windows. iOS also
accepts `--ios-platform simulator|device` (default simulator). Windows packaging
must be checked on Windows. Doctor resolves an omitted backend exactly as export does.

Doctor never compiles, selects a build, runs game startup, opens a device, exports,
or repairs content. Manifest projects require an already current selected build:
a missing/stale build blocks registry-dependent checks, with an explicit build
command. It never substitutes the bundled game's registry. Legacy projects without
`engine.toml` use the bundled registry. Registration and validation callbacks are
trusted application code; the engine does not sandbox arbitrary plugin callbacks.

The same operation is available through MCP `engine_doctor` with
`{"request":{"target":"macos","backend":"native"}}` and HTTP
`POST /api/doctor` with `{"target":"macos","backend":"native"}`.
Discover operation `doctor` through focused discovery; its full-schema key is
`doctor_schema`.

## Report contract

A completed operation returns `ok:true` even when it finds problems. Always inspect
`result.passed`, `coverage`, `truncated` and `not_checked`. CLI doctor exits 1 when
`passed:false`; malformed requests also exit 1 with the ordinary error envelope.
HTTP/MCP retain the ordinary successful transport envelope for a completed report.

The report records the target, backend and selected iOS platform (null for other
targets). Each finding has a stable `code`, `severity`, `stage`, scene path, entity UUID,
component name, JSON `pointer`, message, bounded details and remediation. `expected`
and `actual` are included when the underlying validator supplies them; otherwise
null means unavailable. Remediation commands are argument arrays with the concrete
project root. No automatic fix is implied. Inspect the source and current contract,
then use normal guarded authoring operations to repair it.

Checks reuse the selected application's strict scene parser, typed component and
scene wiring validators, registered asset dependencies, hash/type/content validators,
and declared regression-suite discovery. Native checks reuse the player's authored
input, widget, text and audio restrictions through a device-independent module.
They also inspect each unique declared audio asset, compare authored cue/source
durations with its validated frame count, and aggregate the native 128 MiB
decoded-PCM (`frames × channels × 2 or 4 bytes`, see
[residency](../reference/audio.md#native-and-mobile-residency)) / 1,024-asset budget per scene. Shared references count once;
dormant variants are included. No audio device or game startup is required.
The `native_audio_residency` observation reports `assets`, `resident_bytes`, the
`rule` (`decoded_pcm_i16_f32`) and the caps whenever a scene declares audio; with several scenes it names the largest.
Prerequisite checks inspect host compatibility, executable presence, installed
pinned Rust target directories, Android SDK paths, pinned mobile SDK/store deadlines
(`hosts/sdk-deadlines.toml`: `sdk_deadline_approaching` warning within 90 days of an
unsatisfied deadline affecting the target, `sdk_deadline_expired` error after it) and
12 GiB build headroom; they do not execute tools to verify versions or SDK usability.

Doctor inspects authored `.scene.json` documents, including inactive scenes, under
the existing project discovery rules. It holds the observation guard, refuses
pending recovery, and rechecks source bytes, asset bytes, inventory and selected
build identity. Observed hashes describe this check; they are not publication guards.
Cooperating writers are excluded by the guard; arbitrary external writers are not
transactional. Observation may create lock/journal directories, but does not repair
journals or modify authored files/build publications.

Bounds: 64 scenes, 64 MiB total scene bytes, 128 MiB cached encoded asset bytes,
256 findings and a 1 MiB compact JSON report (before transport formatting). Existing per-document, asset and
project-discovery bounds still apply. Exceeding a bound or truncating evidence
cannot produce a pass. Asset admission may report only its first failure per scene;
repair and rerun to reveal subsequent asset failures. Invalid scenes skip their
asset and target checks while other scenes continue.

## Platform

When the selected game registers `engine.platform_manifest@1`, doctor adds a `platform` stage:
the manifest against `platform.toml` for the request's target (`web`; `macos` and `windows` as
`desktop`; `android`; `ios`), through the same `Bindings::validate` the exports use. A game
without the manifest gets `coverage.platform = "not_applicable"` and no finding. When the build
is missing or stale the stage is `not_checked`, as every registry-dependent stage is. A
`platform.toml` edit changes `source_hash`, so run `engine build` after every bindings edit
before `doctor` or `export`.

An absent file follows the export. On `android` the defaults are validated and every finding is
reported, because Android exports package them. On `web`, `desktop` and `ios` only
`platform_unmapped_key` and `platform_reserved_analytics_name` are reported, because nothing is
packaged from a missing file there. A game with an empty manifest and no file therefore has no
`platform` finding on any target.

The code comes from the shape of the issue path and the manifest, never the message text.
Pointers are `/platform.toml/<path with / for .>`; `details` is `{path, message}`. The
`analytics.provider`, `analytics.endpoint` and `analytics.consent_mode` bindings are checked
before the manifest's event names.

| Code | Severity | Issue path |
| --- | --- | --- |
| `platform_reserved_analytics_name` | error | `analytics.<event>` or `analytics.<event>.<param>` naming a manifest event or parameter, or `user_properties.<name>` (Firebase only) |
| `platform_real_unit_on_test_channel` | error | `placements.<key>.<platform>.{dev,lab,panel}` holding an id that is not a published test unit |
| `platform_test_unit_on_live_channel` | error | `placements.<key>.<platform>.{internal,store}` holding a published test unit |
| `platform_unmapped_key` | error | a missing `products.<key>.<platform>`, placement slot, `urls.<key>` or `notifications.channels.<key>` |
| `platform_binding_invalid` | error | every other issue: empty or over-long ids (checked before the test-unit rule), HTTPS, consent sheet, `first_party` off the browser, `att.usage`, purposes, bounds |
| `platform_service_unsupported` | error | `/extensions/engine.platform_manifest@1/{products,placements}` on `web` or `desktop` |
| `platform_service_unsupported` | warning | `/extensions/engine.platform_manifest@1/notification_channels` on `web` or `desktop` |
| `platform_att_markdown_missing` | warning | `att.markdown_usage` absent (`ios`) |
| `platform_android_verification` | warning | `purchases_require_verification` (`android`); unproven until `licenceTesterPurchaseVerifies` passes on a phone |
| `platform_fetch_interval_low` | warning | `remote_config.minimum_fetch_interval_s` below 3,600 |

A warning blocks neither the stage nor the report. A manifest with a product or placement fails
plain `engine doctor` (target `web`) with `platform_service_unsupported` by design; check such a game
with `--target android` or `--target ios`. A notification channel only warns there.
`observations.platform` is `{bindings, bindings_sha256, target, manual_release_checks}`; the five
manual checks are the ones [platform services](../architecture/platform-services.md) lists and no file can prove.

## Scope and verification

A pass establishes only the declared static checks. It does not establish gameplay,
composed worlds, unused prefab sources, runtime-created content, viewport layout,
GPU support, runtime-created or composed-world audio residency, mobile input
usability or paged residency.
Web/WebView device capability checks are explicitly `not_checked`. Packaging,
signing, actual SDK/tool usability, device input/lifecycle and save continuation
remain separate acceptance checks. Run [game verification](game-verification.md)
and the relevant [desktop](desktop-exports.md), [native](native-player.md),
[Android](mobile-exports.md) or [iOS](ios-exports.md) acceptance afterward.

The small fault-injection fixture is repeatable without building a new game:

```sh
cargo test -p engine_cli --lib doctor::tests --locked
cargo test -p engine_cli --test it --locked -j2 -- project_doctor::
```

It covers custom registry validation without startup, independent invalid scenes,
missing declared assets, broken references, native widget restrictions, stale/missing
builds, bounded reports and matching CLI/MCP/HTTP diagnostics. The HTTP case needs
permission to bind a local socket. Test fixtures use temporary directories and the
existing SDK Cargo cache; no project compiler cache or export is created.
