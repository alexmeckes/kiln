# Pinned physics dependencies

These directories contain upstream Apache-2.0 source, not engine-authored code:

- Rapier 3D 0.36.0: https://github.com/dimforge/rapier
- Parry 3D 0.31.1: https://github.com/dimforge/parry

Source was copied from the exact crates.io packages. Each directory retains its
upstream README, original manifest, Cargo VCS provenance and Apache-2.0 LICENSE.
Upstream tests, examples, benches and their manifest entries/dev dependencies are
omitted. The only runtime semantic change is the patch below. Rust source is also
normalized with the repository's pinned Rust 1.98.1 formatter; those formatting
changes do not alter behavior. Rapier's manifest
points directly to the adjacent Parry package; engine_physics points directly to
Rapier. This works in independent game workspaces without consumer patch tables.
Both packages are excluded from the SDK workspace's test/Clippy members. They live
beside engine-owned crates because Cargo automatically includes path dependencies
nested inside explicit workspace members, even when listed in `exclude`.
`cargo fmt --all` intentionally includes these local dependencies and verifies the
same normalized formatting as engine source.

## Reproducing an update

1. Fetch the exact crates.io archives and verify their SHA-256 checksums below.
   Retain the licenses, upstream README, original manifests and Cargo VCS metadata.
2. Copy runtime sources into the versioned sibling directories here. Remove the
   upstream test/example/bench files and corresponding normalized-manifest targets
   and dev-dependencies; do not modify runtime algorithms during that cleanup.
3. Point Rapier's Parry dependency to the adjacent package and engine_physics to
   Rapier. Retain `serde-serialize` and `enhanced-determinism`, and reapply the narrow
   `VectorExt::angle` patch if the new upstream version still needs it.
4. Run `cargo fmt --all` using the root `rust-toolchain.toml`, then verify
   `cargo fmt --all -- --check`. Compare semantic changes against the upstream
   sources separately from this reproducible formatting-only normalization.
5. Refresh the SDK and independent-game lockfiles without upgrading unrelated
   dependencies. Run the native physics tests and the complete native/Wasm mesh
   checkpoint/contact/save regression before updating provenance and checksums.

## Deterministic angle patch

`parry3d-0.31.1/src/math/vector_ext.rs`, `VectorExt::angle` explicitly calls
`simba::scalar::ComplexField::acos` when `enhanced-determinism` is enabled.
Upstream calls the inherent `f32::acos` under `std`, bypassing Simba's `libm_force`
feature. Rapier's serialization enables `std`, so upstream computes triangle-mesh
angle-weighted vertex pseudo normals differently on native and Wasm (six bytes
differ in the included wedge regression before tick 1).

Simba 0.10.2's `libm_force` implementation delegates this call to `libm::acosf`.
This patch preserves the formula, collision triangles, two-sided internal-edge
constraints and every serialized field; it does not quantize state or remove data
from equality comparisons. A backend version change rejects older checkpoints.
Remove this fork when an upstream release fixes deterministic `VectorExt::angle`.

Regression: `examples/physics-mesh.scene.json` and
`scripts/check-physics-conformance.mjs` compare complete native/Wasm snapshots and
backend checkpoints at tick 0 and after mesh contact, plus save continuation.

## Package checksums

- `rapier3d-0.36.0.crate`: SHA-256 `c2e2b20538584bb3ba5bfe6a66c2d9a242ee17d15e5398be0fa35279c7d73739`
- `parry3d-0.31.1.crate`: SHA-256 `7b626edc0b497dba4bdf6e1e0797895294ed9f61dac2bd28cb5d34d37ad2ca7e`
