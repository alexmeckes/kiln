# 2D mechanisms and collision course

Engine Lab's `scenes/mechanics.scene.json` combines reusable 2D geometry, tile
surfaces, joint constraints and read-only collision queries in one playable scene.
The engine owns collision and solver state. The Lab's
`game/src/mechanics_course.rs` owns attack input edges, projectile lifetime, target
hit counts and HUD text. These game rules are not dependencies of the engine.

Build and serve the independent project on an available port:

```sh
cargo build -p engine_cli --locked
target/debug/engine build --project examples/engine-lab --profile dev
target/debug/engine serve --project examples/engine-lab --port 4190 --web web
```

Select the mechanisms course and enter Play. A/D or arrows move, Space jumps,
S/Down drops through the current one-way tile run, E fires, F checks a melee
volume, and R returns the rider to the start and clears attack counters. Restart
keeps the mechanisms' current physical state. On-screen hold buttons use the
same logical actions.

From left to right the course contains thin query targets, a compound U-shaped
crate, tile slopes, two stacked one-way runs, a limited motor hinge, a motor slider,
a soft spring bob and a fixed bracket. The displayed attack counter and ordinary
`engine.physics_joint_state2d@1` components expose completed results. A thin gold
target is crossed within one projectile tick; a shape sweep catches it before the
projectile advances to its endpoint. The red melee target uses a separate mask.
Targets are sensors and do not obstruct the rider.

## Reusable contracts

- [Physics2D](physics2d.md): explicit polygon/compound shapes, shape casts,
  overlap queries and checkpointed character movement. Query rotation is fixed
  during a sweep; distance is measured in world metres. Start-overlap is explicit.
- [Tilesets](tilesets.md): named tile collision overrides prepared with their
  complete visual/physical projection. Slopes use bounded convex polygons.
- [Platforms](platforms2d.md): one-way filtering affects character movement only.
  Ordinary rigid bodies and public queries still see the complete tile geometry.
- [Joints](joints2d.md): fixed, hinge, slider and force-limited soft spring
  constraints with stable endpoint IDs, bounded settings and complete saves.

Adjacent one-way tiles in the same row form one support surface, identified by
its first cell. Dropping through one run retains other rows and solid geometry in
the same map. Maps with one-way tiles must remain world-upright. This does not
add one-way rigid-body contacts, ropes, breakable joints, vehicles, rotating
character carriers or continuous relative-motion projectile collision.

## Author and verify

`python3 scripts/prepare-mechanics-course.py` imports the original procedural
atlas and prepares a scratch candidate without publishing it. It asks Rust's
`engine_tiles` operation to derive the map, then constructs game-owned entities.
`--publish` writes through a transaction with the original complete observation,
read set and validation catalog; an existing scene also requires explicit
`--replace`. Conflicts retain requests and responses without refreshing guards.

After a current build and published scene:

```sh
cargo test -p engine_physics2d --locked
node crates/engine_physics2d/examples/verify_physics2d.mjs
target/debug/engine test --project examples/engine-lab
node scripts/check-mechanics-course.mjs test-results/mechanics-course-new
```

The shared physics proof compares complete release native/Wasm outputs including
solver bytes and geometric query witnesses. The compiled course proof compares
complete native/Wasm snapshots and restored continuation with an active projectile.
The authored scenario tests thin hits, held input edges and joint observations.
Those checks do not establish browser rendering; real browser observations are
recorded separately in the [acceptance record](../evidence/mechanics2d-acceptance.json).
