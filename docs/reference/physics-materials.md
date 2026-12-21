# Physics materials

`PhysicsPlugin` and `Physics2dPlugin` install optional collider-wide materials.
Use them to control sliding and bounce through the same contract in 3D and XY.
They apply to fixed, dynamic and kinematic bodies, including sensor colliders;
sensors retain material values but produce no physical response.

| Dimension | Component | Rust type |
| --- | --- | --- |
| 3D | `engine.physics_material3d@1` | `engine_physics::PhysicsMaterial3d` |
| XY | `engine.physics_material2d@1` | `engine_physics2d::PhysicsMaterial2d` |

The shared type is `engine_core::physics_material::PhysicsMaterial<D>`. Types-only
physics plugins register its authoring contract. Discover the selected
application's fields with `engine discover` or `engine schema`.

```json
{
  "friction": 0,
  "restitution": 0.1,
  "friction_combine": "min",
  "restitution_combine": "average"
}
```

Both coefficients are dimensionless. Friction must be finite in `[0, 10]` and
restitution in `[0, 1]`. Each coefficient independently defaults to `null`, meaning
use its existing source: `RigidBody.friction/restitution` in 3D or
`Collider2d.friction/restitution` in XY. Existing defaults remain unchanged,
including the different default restitution (3D `0.2`, XY `0`). Omission and an
empty component both use those values and average combination.

One material covers every part of an entity's collider, including compound shapes
and tile compounds. This is physical contact behavior, separate from rendering
materials. It does not add per-part materials, surface assets, conveyor velocity,
static/dynamic friction pairs or custom solver callbacks. Character motors retain
their movement/support policies; a collider material does not make a swept motor
slide like a dynamic body.

## How two surfaces combine

Friction and restitution each choose their rule independently:

| Rule | Combined coefficient |
| --- | --- |
| `average` | `(a + b) / 2` |
| `min` | `min(a, b)` |
| `multiply` | `a * b` |
| `max` | `max(a, b)` |

If surfaces specify different rules, **max > multiply > min > average** decides
which formula applies. Endpoint order does not change precedence. For example,
friction `0` with `min` makes an average-rule surface slippery; an opposing `max`
rule wins instead. Multiplying friction values can produce a pair coefficient
above 10; the bound of 10 applies to each authored surface, not the combined value.
No arbitrary priority number or silent coefficient clamping is added.

## Edits, inspection and lifetime

Author material components through the ordinary guarded scene operations, or
change them in a trusted game callback before `physics.step` / `physics2d.step`.
Reconciliation happens before integration. Accepted zero-time edits also reconcile;
pause stops integration but does not prevent explicit material edits.

Effective coefficient/rule changes update the existing collider in place,
preserving body/collider handles, pose, velocity, mass properties and joint
attachments. This also applies to material-only edits of the legacy coefficient
fields. Changed materials invalidate cached contact processing and wake the owning
body; the next physics step refreshes affected contacts and wakes resting contact
partners, including bodies resting on a changed fixed floor. Existing completed
contact observations remain historical until the next completed sample.

Unchanged effective values do not touch the solver or reset sleep history. Editing
a legacy coefficient hidden by an explicit override also leaves solver bytes
unchanged. Removing the component restores the latest legacy values. A shape or
other structural edit may still rebuild the collider; the material reapplies to
the new allocation. The 2D rebuild path also discards legacy pair-cache entries
owned by the removed allocation, so zero-time rebuilds remain saveable; new pairs
are discovered on the next step. Inactive bodies retain their configured material.
A new entity
incarnation receives only its own authored settings.

Both dimensional crates export a read-only inspector:

```rust
let material = engine_physics::physics_material(world, body_id)?;
// friction, restitution, friction_combine, restitution_combine, enabled, target
```

Inspection reports the last reconciled collider values and target incarnation.
It does not sample pending component edits or report a combined contact-pair
coefficient. Disabled colliders report their configured values with `enabled: false`.

## Saves and verification

Checkpoints retain authored and cached materials, full backend coefficients/rules
and pending contact invalidation. Restore validates their agreement without
applying setters, waking bodies or sampling new contacts. Forging matching
component/cache values cannot hide different backend material state. The new
registered components change catalog identity: rebuild native/Wasm together;
older exact checkpoints are not migrated automatically.

Run the existing small floor-and-box fixture with a fresh output directory:

```sh
CARGO_BUILD_JOBS=2 cargo test --locked -p engine_runtime --test it -- physics_material::
node crates/engine_runtime/examples/verify_physics_material.mjs test-results/material-NEW
```

The fixture compares complete native-dev/release-Node-Wasm snapshots and
checkpoints for sliding, bouncing, rule selection, sleeping-floor edits, override
removal, masked legacy edits, pause, activation, geometry rebuilds, incarnation
replacement and save continuation. Focused tests also cover all 16 supported rule
pairs in both endpoint orders, invalid input/membership, fixed/kinematic/dynamic
and sensor admission, and forged saved coefficients/rules.

It uses the shared SDK cache with two Cargo jobs and requires at least 12 GiB free.
It creates no game or private compiler cache. This is simulation evidence, not
rendered-pixel, device or performance evidence. The [acceptance record](../evidence/physics-materials-acceptance.json)
identifies the checked source, artifacts and storage cleanup.
