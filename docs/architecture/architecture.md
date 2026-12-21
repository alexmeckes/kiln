# Primitives, composition and game policy

The engine is organized by dependency and responsibility, not by a single tower
of increasingly powerful crates. Simulation, rendering and authoring have
different consumers. Start with this map to choose an owner, then use the
[code map](../history/code-map.md#where-to-make-a-change) for the contract and checks.

## Layers and boundaries

| Role | Owner | Responsibility |
| --- | --- | --- |
| Foundations | `engine_parallel`, `engine_model`, `engine_numeric`, `engine_assets` | Shared persistent worker pool, authored data/validation, portable numeric values, asset decoding. No game or runtime dependencies. |
| Kernel primitives | `engine_core` | Typed state, entities/lifetimes, time, signals, actions, scheduling, checkpoints and presentation samples. No features, physics, runtime or game dependency. |
| Domain mechanisms and composed systems | `engine_ui`, `engine_audio`, `engine_animation`, `engine_script`, `engine_features`, `engine_physics`, `engine_physics2d` | Reusable UI/layout/text shaping (`engine_ui`), audio sources/mixer/acoustics (`engine_audio`), keyframe/skeletal/IK/sprite animation (`engine_animation`), deterministic scripting VM (`engine_script`), composed feature orchestration and remaining mechanisms (`engine_features` re-exporting all extracted sub-crates for backwards compatibility), and 2D/3D physics. Physics consumes feature contracts; domain crates do not depend on the solver crates. |
| Presentation | `engine_render` | Read-only GPU rendering from sampled data. Depends on domain data, never runtime sessions, game rules or host adapters. |
| Compatibility adapters | `engine_legacy` | Explicit old wire formats; arena schemas require `arena-schema`. Registers nothing implicitly. |
| Application composition | `engine_runtime` | Factories, plugin assembly, recipes, sessions, scene admission and save envelopes. Chooses and wires mechanisms. |
| Game policy | `game_arena` or an independent game's crate | Health, rewards, win conditions and game-specific ability/AI rules. Game plugins register against lower-level contracts. |
| Hosts | `engine_web`, `engine_desktop`, `engine_android`, `engine_ios`, `engine_ios_scene` | Translate platform input, UI, audio, rendering and persistence into shared contracts. They do not define simulation rules. |
| Authoring and transport | `engine_cli`, browser Studio in `web/` | Guarded project operations and clients. Project operations own editing semantics; HTTP/MCP/CLI and Studio expose them. |

These are roles, not a promise that every crate has exactly one level. The
[dependency policy](../architecture.json) lists permitted direct workspace edges,
including optional and platform-specific dependencies. For example, physics
depends on feature contracts and the CLI composes runtime and export services.
Moving those contracts to new crates is useful only when it removes a concrete
dependency or build-cost problem; an extra crate alone does not make a primitive.

## Choose the lowest reusable owner

| Need | Reusable mechanism | Composition or policy above it |
| --- | --- | --- |
| A timed ability | Core time domains, timers, lifetime scopes and signals | A game decides cooldown, cost and effects; a recipe may wire common controls. |
| An actor reaching a destination | Navigation queries and physics movement contracts | Route followers and entity targets compose those contracts; a game chooses goals and consequences. |
| An interactive shop | UI layout, focus, resource bindings and collection controls | A game supplies prices, inventory rules and purchase policy. |
| A controllable character | Logical input, motors, animation and camera mechanisms | `engine_runtime::recipes` installs supported wiring; the game owns damage/death policy. |
| A rendered effect | Particle/material data and renderer mechanisms | A game chooses when an effect fires; a host submits sampled presentation. |

A primitive owns its invariants, validation and state transitions. A composed
system combines primitives and may own additional checkpointed state. A recipe
installs a supported arrangement of those systems. Game policy decides what the
arrangement means in that particular game. Composed systems can be engine
features when their contracts are reusable; they do not all belong in game code.

Before adding a module, ask which state it owns, which lower-level contracts it
consumes, and whether its rules make sense in more than one game. Keep policy out
of the kernel, renderer and device callbacks. Follow the existing
[domain invariants](engine-contracts.md) for ordering, destruction and restore.

## Where assembly lives

UI, input, property targets, tweens and audio can be selected independently with the
[focused plugins](feature-bundles.md).
Other domains retain their existing plugin and full-bundle contracts.

The public domain modules in `crates/engine_features/src/` own their mechanisms.
The private [composition directory](../../crates/engine_features/src/composition/mod.rs)
owns default assembly:

- `schema.rs`: shared descriptor construction.
- `types.rs`: plugin registration and cross-component scene validation.
- `runtime.rs`: system scheduling, startup, world validation and reconciliation.
- `ui_bundle.rs` and `input_bundle.rs`: shared registrations and lifecycle wiring
  used by both focused plugins and the full bundle.
- `audio_bundle.rs`: shared source/mixer lifecycle and source registration, with
  focused audio validation and asset declarations.
- `tween_bundle.rs`: focused composition over shared property adapters and tween
  execution; it does not install sequence playback or target component owners.

`FeaturesTypesPlugin` and `FeaturesPlugin` remain public crate-root types.
Moving assembly does not change their Rust identities, registration order,
schedule, callback behavior or the public domain module paths. Keep shared
descriptors canonical; do not duplicate them in transports or recipes.

The [runtime crate](../../crates/engine_runtime/src/lib.rs) composes selected
applications and generic runtime services. Its
[recipes](../../crates/engine_runtime/src/recipes/mod.rs) compose supported gameplay
wiring. These are separate from the reusable domain modules they install.

### Explicit optional compatibility

The generic runtime enables `physics2d` by default. Stock hosts
explicitly enable `bundled-arena`; independent wrappers disable host defaults.
Projects select the optional solver through [physics selection](build-identities.md#omit-2d-physics-from-a-3d-game).
The optional runtime-to-game edge remains a source-compatibility boundary,
checked by policy and by resolved production dependency graphs.

Arena selection rules live in `game_arena::composition`. Legacy schemas and
physics authoring adapters live in `engine_legacy` behind `arena-schema`;
`engine_model::default_registry` is engine-only. Existing runtime input/snapshot
wire methods remain available without requiring the arena game.

See [arena isolation and migration](arena-isolation.md) for the feature matrix,
Rust API changes, old-scene parsing, save limits and repeatable checks. This
separation does not imply runtime plugin unloading or guaranteed frame-rate gains.

## Keep the boundary reviewable

Run these after adding a crate or changing dependencies:

```sh
python3 scripts/check-architecture.py
python3 scripts/check-architecture.py --self-test
```

The checker uses locked, offline Cargo metadata without compiling. It requires
each workspace member to have a role, rejects undeclared workspace dependency
edges and production/build cycles, and reports stale exceptions. It checks
normal, build and dev dependencies separately, including renamed dependencies
and optional/target-specific declarations on hosts other than this one.
`--json` provides structured diagnostics.

The policy is an explicit allowlist, not inferred from crate name or a numeric
layer. A new edge requires an architectural decision and a policy update; do not
just widen it to silence a failure. The checker cannot determine whether Rust
code contains game policy, enforce module-level ownership, or prove runtime
correctness. Review those responsibilities and run the relevant
[verification routes](../history/code-map.md#where-to-make-a-change). Preserve public type
identities, catalog contracts and exact native/Wasm state when reorganizing
code. Rebuild matching artifacts; source hashes must still reflect the changed
files, and project checkpoint compatibility follows the
[build identity contract](build-identities.md).
