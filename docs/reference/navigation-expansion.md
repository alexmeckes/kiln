# Tile stations, rotating carriers and dynamic XY crowds

These extensions preserve the [platformer](platformer-navigation2d.md) and
[top-down](navigation2d-following.md) movement owners. They do not share motors.

## Tile-run platformer stations

A platformer node can include `tile_cell:[column,row]`, identifying the **first**
cell of an existing rectangular collision run on its support binding. Omit it for
ordinary fixed marked boxes. The support table still contains live entity UUIDs;
run coordinates are local geometry identities, not new entities or proxy colliders.
All nodes on a tile support must name runs; a map cannot be a carrier.

The map must be fixed, nonsensor and upright. Runs use the physics decomposition:
full boxes and one-way tops merge horizontally, with +X columns and -Y rows.
Convex polygon cells use `tile_edge`, the authored CCW edge index, together with
`tile_cell`. Only upward faces within the selected controller slope limit become
stations; steep or narrow faces remain collision obstacles. Preparation includes
buried runs as obstacles but creates stations only on fully exposed tops. Partly
covered runs are conservatively omitted. The existing32 station-support/128 static
surface/128 node/256 link budgets apply to faces, runs and boxes. Too-narrow exposed
runs reject preparation for the selected capsule. Automatic preparation preserves
stable run-specific station UUIDs and the original scene/catalog publication guards.

One-way landing and drop identity includes `CharacterMotor2d.support_tile`; two
runs on one map cannot impersonate each other. Ordinary solid runs additionally
match the observed foot height. Polygon stations sample their exact face normal and
line, including the vertical capsule foot lift on a slope. Walk links stay on one
face; jump links can connect faces. Ride endpoints remain flat. Polygon clearance
uses capsule sweeps against the complete convex cell, with a 0.1 mm tangent-contact
tolerance; it never inserts box proxies. Original edge order is identity, so
reordering vertices requires preparing and reviewing a new graph. Vertically aligned one-way drops use center stations
instead of inventing unnecessary lateral flight. Geometry edits that split or merge
runs require reconsidering the graph through normal guarded preparation.

## Rotating 2D carriers

Ride supports can opt into the existing `CharacterPlatform2d.rotating` policy:
solid fixed/kinematic boxes, no one-way rotation, bounded angular and surface speed.
Fixed station boxes remain upright. The saved navigation frame contains the actual
carrier top center and unit normal. Boarding and leaving require an adjacent level
dock (normal X magnitude <=0.02 and Y >=0.999, top-height difference <=0.04m).

While riding a rotating support, navigation submits zero horizontal steering and
lets physical anchor carry supply movement. It never adds angular or translational
carry twice. Loss of support, obstructed carry and timeout remain explicit failures.
Carrier motion/dwell is authored game policy; navigation does not predict future
paths or guarantee attachment through arbitrary rotations. The 3D extension below uses a separate yaw-only contract.

## Rotating 3D carriers

`engine.character_platform@1` accepts `rotating:true` and `yaw_speed` in world-Y
radians/second (default0, range-1..1). Rotating supports stay upright: no pitch or
roll. Ride navigation rejects [tilting platforms](platform-moves.md#tilting-3d-platforms). Fixed supports require zero velocity/yaw intent. Kinematics bound combined
center speed plus yaw tip speed to10m/s. The existing128-platform cap applies.
Policy and angular velocity are bound to complete solver checkpoint state; zero-time
policy edits update intent without advancing pose. Removing rotation opt-in requires
an unrotated pose. Physics backend identity changes for this new authority contract.

An off-center rider's anchor uses the same Rapier velocity integration as the deck.
The result is swept against other geometry; carry disables walking snap/autostep
and never rotates the upright capsule. Zero yaw uses the direct translation path,
avoiding artificial carry from quaternion round-off. Published support normals are
normalized before strict component validation. Existing obstruction receipts remain
visible. Bounded angle/tip speed limits the one-tick arc/chord approximation; this
is not arbitrary-axis attachment or a coupled crush solver.

Navigation stations remain fixed and unrotated. The carrier can turn while riding;
boarding/leaving additionally requires its local X direction to align with world X
within squared difference1e-6, alongside existing adjacent level dock checks.
Riding submits zero planar intent. Game policy must return the deck to a valid dock;
there is no prediction of future rotation. `scripts/check-rotating-carrier.mjs`
compares complete native/Wasm off-center carry and a rotating navigation lift with
mid-rotation save continuation.

## Sampled dynamic grid carving

Install `PhysicsNavigation2dPlugin` after physics (already present in new project
factories). Add `engine.navigation_obstacle2d@1` to an entity with a transform:

```json
{"grid":"GRID_UUID","half_extents":[0.5,1.0],"enabled":true}
```

This explicitly declares a local XY rectangle, projected through its composed
transform to a world-XY AABB. It implies no physical collider. Up to128 declarations
are admitted, half extents0.001..1000m, composed coordinates within +/-100000m.
The referenced grid must have both GridMap and NavigationGrid2d.

Controls run before `navigation2d.follow`. That system samples all obstacles once,
closes every grid cell with positive-area AABB intersection and unions those cells
with each follower's explicit exclusions. Normal radius-plus-skin clearance expands
those closures. It does not overwrite GridMap costs. The scope remains16 grids and
16384 total cells. Changed closures invalidate routes; existing replan intervals
and retry budgets apply. An obstacle covering the start or goal reports the normal
blocked endpoint outcome; no hidden teleport or free clearance is supplied.

`engine.navigation_carving2d@1` retains grid sources, ordered obstacle bounds,
derived cells and the sample tick. Restore validates source hashes and recomputes
the exact closed set. Physics completion, inspection and restore use that same
frame; they never resample post-movement poses. Zero-time edits preserve the last
observation until the next real tick. Historical obstacle IDs are provenance;
the authored obstacle's grid is a live reference. Dormancy rebases the sample clock.

## Cooperative local crowd steering

Add `engine.navigation_crowd2d@1` to a top-down navigation follower:

```json
{"neighbor_distance":10,"horizon_ticks":60,"priority":0}
```

Bounds are0.1..100m,1..120 ticks and priority-128..127. All64 possible followers are
captured before any intent writes. Neighbors on the same grid use their composed
radius plus skin and prior completed velocity, including followers without crowd
steering. Each opted-in actor retains up to63 ordered neighbor observations.

Nine deterministic candidates try preferred motion, right/left30°,60°,90°, half
speed and stop. A predicted encounter with a higher-priority actor slows preference;
equal priorities use UUID order. Candidates check one-tick grid clearance and
relative-circle collision over the authored horizon. Within the extra0.02m
avoidance margin, separating motion remains eligible. The solver still performs
all swept displacement. These are local predictions, not ORCA, reservations,
cooperative route planning or a deadlock-free dense-crowd guarantee.

Saved samples retain the policy, neighbor observations and candidate clearance
observations. Restore recomputes submitted velocity and compares the actual motor
receipt. It does not claim to prove historical physics/clearance observations from
a checksum. Terminal navigation, release and manual authority handoff are unchanged.

## Verification

```sh
cargo test -p engine_physics2d --test it --locked -- navigation3:: navigation_dynamic2d:: navigation_crowd2d:: navigation2d:: platformer_prepare:: platformer_navigation::
cargo test -p engine_cli --test it --locked -- navigation2d::
node scripts/check-navigation3.mjs NEW_OUTPUT
node scripts/check-rotating-carrier.mjs ANOTHER_NEW_OUTPUT
```

The engine-only helper requires12GiB free, reuses SDK native/release-Wasm caches
and writes a fresh report. It compares complete native/Wasm checkpoints and saved
continuation for solid/one-way tile jumps, same-map drops, a physically rotating
ride, obstacle closure/reopening and two head-on followers passing. It creates no
game and makes no GPU, universal route completeness or dense-crowd throughput claim.

## Polygon-route proof

`node scripts/check-polygon-routes.mjs OUTPUT` reuses the SDK cache and compares
native/Wasm preparation, physical slope walking, a jump to a box, complete solver
checkpoints and restored continuation exactly. It creates no game. Focused tests
also cover a blocking polygon overhang, an unwalkable slope and wrong edge binding.
