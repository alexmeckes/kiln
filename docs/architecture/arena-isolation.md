# Explicit arena compatibility

Independent games no longer need the bundled arena simulation or its schema.
`engine_runtime` enables `physics2d` by default. Its optional `bundled-arena` feature
selects the legacy game; the selected application factory remains authoritative
in either configuration.

## Ownership

- `engine_model` owns engine-only authored types and validation. Its
  `default_registry`, `schema_catalog` and `Scene::from_json` no longer admit
  arena components. Use the selected application's registry for plugin content.
- `engine_legacy` owns the old input/snapshot wire adapters. These register
  nothing. Its opt-in `arena-schema` feature supplies the arena descriptors,
  validation, sample scene and legacy physics authoring adapters.
- `game_arena` owns the game simulation, state projection and the
  [bundled composition rules](../../crates/game_arena/src/composition.rs).
- `engine_runtime::compatibility` retains the public simulation wire API and
  forwards arena installation only when `bundled-arena` is enabled. Otherwise
  its default composition contains no arena registrations.

The optional `engine_runtime -> game_arena` Cargo edge still exists for source
compatibility. It is absent from generic production dependency graphs; the
[architecture policy](../architecture.json) requires it to remain optional and
outside runtime defaults. This is a compile-time boundary, not runtime unloading.

## Matching an SDK test to its player

When an `engine_runtime` example supplies snapshots, checkpoints or a package
catalog to the stock SDK browser or desktop player, build the example with
`--features bundled-arena`. For example, use the [world archive
commands](../../scripts/README.md#dormant-world-archive-conformance). A plain
`engine_runtime` build uses a different catalog and can assign different
presentation roles. If native and Wasm agree in isolation but the browser
rejects a checkpoint, check the two factories and rebuild matching payloads
before investigating save corruption.

Independent native and Wasm examples that only compare with each other
can keep the same generic factory on both targets.

## Independent game manifests

Stock CLI, web and desktop packages enable `bundled-arena` by default to retain
their existing launch behavior. Game wrappers must disable those host defaults:

```toml
# app_native/Cargo.toml
engine_runtime = { path = "/sdk/crates/engine_runtime" }
engine_cli = { path = "/sdk/crates/engine_cli", default-features = false }

# app_web/Cargo.toml
engine_runtime = { path = "/sdk/crates/engine_runtime" }
engine_web = { path = "/sdk/crates/engine_web", default-features = false, features = ["webgpu", "webgl"] }
```

`engine new` scaffolding also disables runtime defaults and lets engine-managed
builds select `physics2d`. See [physics selection](build-identities.md#omit-2d-physics-from-a-3d-game).
The checked-in reference games use explicit host defaults.
Existing authored wrappers require the same explicit edit; building a game does
not silently rewrite its source manifests. Preserve its game dependency features,
profiles and patches. Reconcile its lock through the normal project build flow.

Native/mobile export wrappers already disable desktop defaults. The iOS scene
wrapper additionally disables `engine_ios_scene` defaults while enabling
`bind-factory`. Standalone Android/iOS SDK entry packages keep bundled compatibility
as their default; this does not expand platform support.

Cargo features are additive. Another dependency can still request
`bundled-arena` or `engine_legacy/arena-schema`. Check the whole selected
application graph; `default-features = false` on just one dependency cannot undo
another dependency's request. Dev-only arena fixtures do not belong to the
production graph. The conservative source-identity scanner may still observe
optional dependency sources; dependency isolation does not promise that edits to
every unused source are excluded from build invalidation.

## Migrating Rust callers

| Previous use | Explicit replacement |
| --- | --- |
| `engine_model::sample_scene()` | `engine_legacy::sample_scene()` with `arena-schema` for the old arena fixture. Without that feature this helper returns an empty engine scene. |
| `engine_model::arena_scene_rules`, `PLAYER`, `PICKUP`, `ENEMY` | The same names in `engine_legacy` with `arena-schema`. |
| `engine_model::default_registry()` or `schema_catalog()` expecting arena/legacy physics | `engine_legacy::default_registry()` / `schema_catalog()` with `arena-schema`. Prefer the game's builder registry for new authoring code. |
| `Scene::from_json` / `scene.validate()` on plugin or arena content | `Scene::from_json_with_registry` / `validate_with_registry` with the selected registry; `engine_legacy::parse_scene` is the bundled compatibility parser. |
| Direct `engine_runtime` use expecting automatic arena play | Enable `engine_runtime/bundled-arena` explicitly. Independent factories do not need it. |

`engine_runtime::{InputFrame, Snapshot}` and the matching `Simulation` methods
remain available; their wire fields stay compatible. The wire types now live in
`engine_legacy`, and `game_arena` reexports them. These are compatibility views,
not generic game state contracts. Use logical actions and the core snapshot for
new game integrations. Generic CLI builds reject the `arena` scene template
explicitly; empty templates and selected-game authoring remain available.

Bundled catalog and serialized checkpoint compatibility are verified rather than
repinned. Project source identities still change with this migration: rebuilding
an independent project follows the normal [identity](build-identities.md) and
[durable progress](progress-saves.md) contracts. Do not bypass incompatible-save
checks or treat wire compatibility as an automatic game-progress migration.

## Repeatable checks

```sh
python3 scripts/check-architecture.py
python3 scripts/check-architecture.py --self-test
python3 scripts/check-arena-isolation.py --json
python3 scripts/check-arena-isolation.py --self-test
node scripts/check-application-isolation.mjs test-results/NEW_DIRECTORY
```

The graph check is locked/offline and compiles nothing. It checks active normal
and build dependencies for generic hosts and positive bundled controls, including
Android/iOS target declarations. It does not establish device execution.

The runtime proof reuses the existing motion plugin in a small SDK fixture. It
compares complete native/Node-Wasm catalogs, snapshots and checkpoints in generic
and bundled builds, including seven restored continuation ticks. The selected
application's complete state must also match across those feature configurations.
It records native/Wasm executable byte sizes and fallback component counts. These
are workload-specific measurements, not startup-latency or FPS guarantees.

The proof uses the shared SDK target, two build jobs, a fresh report directory and
temporary Node bindings removed in `finally`. It creates no game project or
private Cargo cache. Reports and complete state outputs remain; no GPU/device
behavior is claimed. Follow [storage discipline](../guides/build-storage.md) before running
it. The ordinary bundled commands still use the fresh CLI and production Wasm.
