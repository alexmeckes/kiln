# Moving platforms and one-way ledges

`engine.character_platform2d@1` gives an ordinary 2D box explicit character
support behavior. A character can ride a translating platform and optionally
jump through its underside or drop through its top. The engine owns support
selection and swept motion; game code owns lift paths, input edges and goals.

## Author a platform

```json
{
  "engine.transform3d@1": {
    "translation": [0, 2, 0],
    "rotation": [0, 0, 0, 1],
    "scale": [4, 0.4, 1]
  },
  "engine.rigid_body2d@1": {
    "kind": "kinematic",
    "lock_rotation": true,
    "velocity": [2, 0]
  },
  "engine.collider2d@1": {"shape": "box"},
  "engine.character_platform2d@1": {"one_way": true}
}
```

The marker requires a fixed or velocity-driven kinematic body, locked rotation,
zero angular velocity and a nonsensor box. The composed world frame must stay
upright. This marker rejects tile compounds, character colliders, dynamic bodies
unless explicit rotating support is enabled below. Tile maps use their separate per-cell collision contract
below. Nonphysical parents follow the existing planar hierarchy
rules. Marked platform velocity is bounded to ±100 m/s on each axis; ordinary
bodies retain their separate ±1,000 m/s bound. `one_way` defaults to `false`.

Write a kinematic body's velocity before `physics2d.step`, for example through
`engine_physics2d::set_velocity`. The lab's `lab.platform_motion@1` is an example
game component that reverses a velocity at two authored endpoints. It does not
add a second physics integrator or teleport a platform along its path. Authored
transform edits are teleports; support is reconsidered after reconciliation and
teleport distance is never supplied as rider carry.

For collision-aware targets instead of a velocity driver, use
[platform commands](platform-moves.md). They feed the resolved path into the same
carry/push queries and retain a command receipt. Do not mix both motion drivers.

## Character input and evidence

A character uses the existing upright capsule controller described in
[2D physics](physics2d.md). Before `physics2d.step`, game policy writes
`CharacterMotor2d.desired_velocity`, `jump` and `drop_through`. Jump and drop are
consumed requests; translate button edges in the game plugin for one drop per
press. An admitted drop wins over a simultaneous jump on one-way support. A drop
on ordinary solid ground is consumed without suppressing a valid jump. Each
admitted drop excludes only its current platform or contiguous one-way tile run;
continuously requesting drop can admit another drop after a lower surface becomes
support.

The completed motor exposes these fields in snapshots and checkpoints:

| Field | Meaning |
| --- | --- |
| `support` | Stable collider UUID supporting the completed pose, including ordinary ground; `null` while unsupported |
| `support_tile` | First `[column,row]` of the supporting one-way tile run; `null` for ordinary geometry or a marked box platform |
| `ignored_platform` | One-way support currently excluded by an admitted drop, until the capsule clears its bottom or side |
| `ignored_tile` | `{entity,cell}` identifying the one-way tile run excluded by a drop until the capsule's head clears its top plane or leaves its horizontal span; other runs and solid cells remain active |
| `blocked_platform` | Carrier excluded after its upward carry is blocked, until the capsule clears its expanded volume |
| `requested_carry` | This tick's support motion requested in world meters |
| `applied_carry` | Carry actually admitted by collision sweeps, in world meters |
| `carry_blocked` | Carry was constrained by an obstruction |

These outputs describe completed simulation, not extra movement inputs. Walking,
jumping, dropping, support loss and collision filtering can detach a rider.
Support selection is geometric; a stored UUID never grants motion authority to a
missing or unrelated collider. Checkpoint restoration preserves support, ignored
platforms, tile-run identities and the solver history for exact continuation.

`applied_velocity` includes carry and the character's own completed movement.
Jumping detaches without inheriting platform velocity. An unmarked kinematic
body remains an ordinary obstacle for character sweeps and supplies no opt-in
carry; mark translating supports explicitly.

One-way filtering applies **only to character movement queries**. Rapier boxes
and tile geometry remain solid for dynamic bodies, raycasts, shape casts and
overlap queries. Collision and sensor
events retain their geometric overlap contract, so a
`physics2d.collision.started` event can occur while a capsule passes through a
one-way platform. Use the motor's grounded/support evidence and character events
for landing policy. This milestone does not add global one-way rigid-body
collision, conveyors, rigid-body riders or crush/damage rules.

Carry sweeps protect an existing rider against walls and ceilings. Moving platforms now use relative continuous casts against character motion,
including angular motion, so an airborne character can receive a swept push even
when the platform crosses it completely between tick boundaries. A prescribed kinematic path continues even when its rider is
obstructed. After blocked upward carry, the carrier is temporarily excluded from
that character's queries so the moving solid box cannot depenetrate the rider
through the ceiling. `blocked_platform` checkpoints this condition separately
from a requested one-way drop. The game must decide whether that situation causes
damage, changes the lift path or moves the character to safety.

## One-way tile runs

A named [tile definition](tilesets.md#slopes-and-one-way-tile-surfaces) can use
`solid:true` with `collision:{"kind":"one_way_top"}`. The guarded tile operation
projects the source into an ordinary fixed tile compound. Do not add
`engine.character_platform2d@1` to that map: it neither moves nor supplies carry.
Maps containing one-way tops require an upright composed world frame; separate
maps containing only solid boxes or convex slopes may rotate in the XY plane.

Adjacent one-way cells in one row merge into a contiguous run. Its stable address
is the map UUID plus its first `[column,row]`; an interior cell is not another
support identity. A gap, a solid cell, a polygon or another row ends a run. A
drop excludes exactly that run, so a character can pass through an upper ledge
and land on a lower one in the same map. The persistent collider stays intact;
character-only query geometry supplies the independent exclusions.

Checkpoint validation checks that saved tile supports/exclusions still name
existing run starts and agree with the authored map and completed motor state.
Game code should set `drop_through`, not write these receipt fields. The
[mechanisms course](mechanics2d.md) combines stacked runs, slopes, shape-query
combat and jointed mechanisms; its proof helper is
`node scripts/check-mechanics-course.mjs NEW_OUTPUT_DIRECTORY` after a current
Engine Lab build and published scene.

## Play and inspect the course

Build Engine Lab and open `scenes/platforms.scene.json` in its Studio or player.
Keep a service for another game on its existing port; use a separate free port
for this project.

```sh
cargo engine build --project examples/engine-lab --profile dev
cargo engine serve --project examples/engine-lab --port 4190 --web web
```

Use A/D or the arrow keys to walk, Space to jump, S or Down to drop, and R to
restart. The on-screen hold buttons expose the same logical actions. The orange
capsule starts on the cyan horizontal ferry. Transfer to the green vertical
lift, then jump up the purple one-way ledges to the gold summit. Jumping from
below a ledge passes through it; descending from above lands on it. Dropping
returns to the safety floor. Restart places the rider on the fixed boarding
ledge, so the moving ferry's current position cannot trap a respawn.

The HUD displays the supporting UUID suffix, grounded state, ignored/blocked
platforms, requested/applied carry and obstruction result. Full UUIDs and values remain in
the ordinary motor component for `engine scenario`, inspection and debugger
assertions. Lab action names are `lab.platform_move`, `lab.platform_jump`,
`lab.platform_drop` and `lab.platform_restart`; these do not change controls in
the lab's other scenes.

`scripts/prepare-platform-course.py` creates a draft under `.engine/scratch`.
Its `--publish` mode observes the complete project inventory, preserves that
original observation and read set, and publishes the scene through
`engine transact`. Regeneration requires `--replace`; a conflict retains the
request and response and is never retried with refreshed guards. Scenario files
are ordinary regression test sources rather than transaction scene documents.

Run `node scripts/check-platform-course.mjs` after a current Engine Lab build.
It checks declared carry/drop assertions, complete native/Wasm snapshot equality,
exact saved continuation and physical input mappings. Native/Wasm conformance
does not establish browser rendering or whether the course is enjoyable; browser
play evidence is recorded separately.

The [acceptance record](../evidence/platforms2d-acceptance.json) distinguishes the shared Rust
physics proof, final compiled course replay and real browser observation. It records
review fixes and retained failures for sparse handles and obstructed carriers.

[Platformer navigation](platformer-navigation2d.md) can plan explicit jump/drop and ferry/elevator routes through these motors and supports. Carrier paths remain game-owned.

## Rotating supports and fast crossings

Set `character_platform2d.rotating:true` to opt a solid fixed/kinematic box into
rotation. Omit one-way mode and allow rotation on the body; game policy sets its
angular velocity before physics. Angular speed is bounded to ±6 rad/s and the
sum of centre speed plus angular speed times box circumradius to 100 m/s.
Legacy markers retain their upright translating contract. One-way tops and
existing authored platformer ride links still require upright translation.

An upright capsule follows its support point's predicted rigid motion. Carry
sweeps subdivide the arc into at most 32 segments, bounding chord deviation by a
quarter of the character skin; an excessive step interval rejects rather than
silently skipping collision work. The capsule itself does not rotate. Support
is reconsidered geometrically at the resulting pose and can be lost when the
surface becomes too steep. Pre-step transform edits remain teleports.

Relative continuous casts catch a marked platform crossing the capsule's intended
trajectory. The earliest eligible contact (stable UUID ties) supplies a swept
normal push in addition to any existing support carry. `pushed_by` records its
UUID; `requested_carry`/`applied_carry` include that displacement. Masks,
one-way exclusions and jump/drop policies remain active. Nearby candidates use
a conservative swept-circumcircle broad phase, including rotational arcs.

A wall or ceiling limits that motion. A blocked push or rotating carry records
`blocked_platform`, excluding that prescribed platform until separation so that
end-pose depenetration cannot force the capsule through the obstacle. Platforms
continue their prescribed path; use receipts for game-owned crush/damage policy.
This resolves one earliest additional platform contact per character/tick,
not a coupled rigid-body crushing simulation or arbitrary simultaneous carrier
wedges. Unmarked kinematic bodies retain ordinary obstacle semantics.

`examples/support/carrier_motion.rs` tests rotation, horizontal/vertical 100 m/s
crossings, blocked upward pushes and full checkpoint continuation. Run the
`node scripts/check-mechanism-expansion.mjs NEW_OUTPUT_DIRECTORY` for exact native/Wasm evidence.
