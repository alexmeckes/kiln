# Target-aware project checks

Run `engine doctor --project ROOT --target web` before a build or export to find
static source problems and missing local prerequisites. For native macOS use
`--target macos --backend native`; Android and iOS default to native. iOS also
accepts `--ios-platform simulator|device` (default simulator). Windows packaging
must be checked on Windows. Desktop defaults to the WebView backend, as export does.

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
reserved-byte / 1,024-asset budget per scene. Shared references count once;
dormant variants are included. No audio device or game startup is required.
Prerequisite checks inspect host compatibility, executable presence, installed
pinned Rust target directories, Android SDK paths and 12 GiB build headroom;
they do not execute tools to verify versions or SDK usability.

Doctor inspects authored `.scene.json` documents, including inactive scenes, under
the existing project discovery rules. It holds the observation guard, refuses
pending recovery, and rechecks source bytes, asset bytes, inventory and selected
build identity. Observed hashes describe this check; they are not publication guards.
Cooperating writers are excluded by the guard; arbitrary external writers are not
transactional. Observation may create lock/journal directories, but does not repair
journals or modify authored files/build publications.

Bounds: 64 scenes, 64 MiB total scene bytes, 64 MiB cached encoded asset bytes,
256 findings and a 1 MiB compact JSON report (before transport formatting). Existing per-document, asset and
project-discovery bounds still apply. Exceeding a bound or truncating evidence
cannot produce a pass. Asset admission may report only its first failure per scene;
repair and rerun to reveal subsequent asset failures. Invalid scenes skip their
asset and target checks while other scenes continue.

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
cargo test -p engine_cli --test project_doctor --locked
```

It covers custom registry validation without startup, independent invalid scenes,
missing declared assets, broken references, native widget restrictions, stale/missing
builds, bounded reports and matching CLI/MCP/HTTP diagnostics. The HTTP case needs
permission to bind a local socket. Test fixtures use temporary directories and the
existing SDK Cargo cache; no project compiler cache or export is created.

For `--target web`, the `platform_bindings` stage checks the optional
`platform.toml` with the ship export validator. A finding names the file and
field, for example `/analytics/endpoint`. Coverage is `not_configured` when the
file is absent. A missing or stale game build still allows source-only checks
such as HTTPS endpoints and consent sheet settings. A current build also checks
the selected game's manifest and its declared keys.
