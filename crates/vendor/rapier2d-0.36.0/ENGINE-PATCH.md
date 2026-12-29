# Engine Rapier2D provenance

Source: crates.io `rapier2d` 0.36.0, Apache-2.0.
Archive SHA-256: `e6708b492a19e936d66ba45fd0749ea8e20275f9a8e9891050944c35b8305349`.
Packaged `.cargo_vcs_info.json` records commit
`b716d375efc0201003f0cd9ef7168eee0b62c177` and upstream `dirty: true`.
That metadata is retained verbatim; the verified release archive is the source pin.

The engine directly depends on this path so independent game workspaces use the
same implementation without root-only `[patch]` tables. Parry2D remains the exact
0.31.1 registry dependency selected in lockfiles. `serde-serialize` and
`enhanced-determinism` remain enabled. Original manifest and README are retained. The crate archive omits LICENSE; the
Apache-2.0 license text is copied from the existing same-version Rapier3D vendor
source (the upstream project has the same declared license). Upstream test targets/dev dependencies were removed from the normalized
manifest; runtime source is formatted with the repository's pinned formatter.

The character slope patch is in
`src/control/character_controller.rs`, `compute_hit_info`: use
`self.up.angle_to(toi.normal1).abs()` for 2D floor inclination. Glam's
`Vec2::angle_to` returns a signed angle; slope policy compares unsigned inclination
to positive maximum/minimum angles. Without the absolute value, the mirrored steep
slope is classified as nonslip and holds an idle capsule suspended indefinitely.
No arithmetic rounding, tolerances, solver state or serialization was changed.

Regression: `engine_physics2d/tests/character_tiles.rs`,
`steep_slopes_slide_down_on_both_faces_without_input`. Before the patch the negative
slope retained the capsule at Y=5.2205367 after 180 ticks; both orientations must
slide down to the floor. Companion tests cover both climbable orientations,
blocked steep slopes, small/large steps and exact full native/Wasm continuation.

To reproduce: verify and extract the release archive; retain `src`, `Cargo.toml`,
`Cargo.toml.orig`, `.cargo_vcs_info.json`, and `README.md`; copy the upstream
Apache-2.0 LICENSE as above; remove only
normalized-manifest test targets/dev dependencies and its explicit resolver;
apply the absolute-angle and deterministic joint-limit changes with their explanatory comments; format using
`cargo fmt --all`; run the crate tests and `verify_physics2d.mjs`. Reassess the patch
against the upstream controller when updating the dependency.

## Deterministic 2D joint limits

`src/dynamics/solver/joint_constraint/joint_constraint_helper.rs`,
`AngularLimitParams::new`, calls `simba::scalar::ComplexField::sin_cos` under
`enhanced-determinism`, preserving the upstream formula. The inherent `f32`
method under `std` bypasses Simba's pinned libm path. This is the same reviewed
math-path correction as the 3D fork, with 2D's full center angle (not 3D's
half-center angle). The mechanisms fixture uses asymmetric hinge limits
`[0, 1.13564]`, starts outside the stop and drives against it, exercising an
active row whose center is approximately `0.56782`.

Single-body impulse joint angular motors use the generic SIMD/Simba angle path.
The separate multibody generic builder's inherent sine calls are not admitted:
this engine rejects multibody joint membership on restore and creates only
impulse joints. Spring constraints use coupled linear axes and no angles.
The 2D conformance fixture includes all admitted joint kinds and compares entire
solver checkpoints plus continuation; no quantization or excluded fields.

## Peak joint load

The shared [vendor guide](../README.md#joint-substep-load-observation-2d-and-3d)
describes the additional diagnostic-only substep observation and serialized field.
Reapply it alongside the angle patches when reproducing this package.

## Deferred BVH wait

A pool worker no longer blocks on the pass it spawned. See the shared
[vendor guide](../README.md#deferred-bvh-wait-patch-2d-and-3d).
