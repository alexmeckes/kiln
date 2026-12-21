# Explicit instances and analytic bursts

`engine.instance_set@1` draws an immutable `.instances` table without creating
simulation entities or physics bodies. `engine.instance_burst@1` stores a bounded
burst list and samples presentation transforms from an exact integer tick and
interpolation fraction. Both components require `engine.transform3d@1`; its
composed transform is the population's local frame. Mesh nodes use the same
node-local geometry convention as `engine.mesh@1.node_index`.

These primitives implement the instance sections of [pixel presentation](../architecture/pixel-presentation.md).
They work with the existing opaque/cutout material and packed-depth/shadow paths.
`palette_row` selects [toon material](toon-materials.md) atlas rows. `outline_ids`
selects per-instance, per-entity or disabled silhouette sources for
[material outlines](material-outlines.md). The full world pixel pipeline remains
a separate planned feature. Bursts are sampled continuously; [camera snapping](render-resolution.md)
changes the view, not individual burst transforms. Per-instance snapping remains
part of the planned world pixel renderer. This is ordinary 3D presentation, with no
per-instance gameplay authority.

## Immutable tables

Import through the ordinary `engine import` operation. EINS content is recognized
by bytes, stored as `.instances` and declared as asset kind `instance_table`.
Validation and export include `table` and `mesh` even for invisible populations.
The shared `engine_model::instances::InstanceTable` codec rejects unknown versions,
trailing bytes, invalid reserved words and all bounds violations before admission.

EINS v1 is little-endian: a 40-byte header (magic `EINS`, version u32=1, count u32,
reserved u32=0, position minimum float3 and maximum float3), followed by `count`
40-byte records (position float3, quaternion xyzw float4, uniform scale f32,
palette row u16, reveal key u16, reserved u32=0). Counts are 1..65,536; files are
at most 4 MiB. Positions and bounds are finite within ±10,000, bounds enclose every
position, quaternion norm differs from one by at most 1e-4, and scale is (0,1000].

```json
{
  "mesh": "<GLB sha256>",
  "mesh_node": 0,
  "table": "<EINS sha256>",
  "visible": [0, 1300],
  "shadows": "receive_only",
  "outline_ids": "instance"
}
```

`visible` is `[start,count]`, checked against the actual table. Scenes allow at
most 32 sets and 65,536 table records total, including dormant sets. The mesh must
have an existing selected node, no skeleton or morph targets, and opaque/cutout
materials. CPU project/package admission and renderer admission check these rules.
`shadows` is `cast`, `receive_only` (default), or `none`; `none` bypasses receiving
both directional and local shadows. Alpha blending is rejected.

The renderer creates immutable per-primitive GPU instance buffers and shares them
between color, packed-depth and shadow passes. Revealing another prefix changes
only the GPU draw range. Stable frames perform O(1) work per set; changing the
owner transform or material rebuilds that set's buffer. Whole-set bounds provide
view culling; off-camera shadow casters are retained for shadow views. Picking
returns the owner's stable UUID from the selected visible geometry, with no new
per-instance entity IDs. Explicit buffers are capped at 64 MiB and the table
cache at 4096 tables/32 MiB. Capability reports include `instance_sets` receipts and
`instance_set_uploads`, allowing a prefix test to prove no upload occurred.

`scripts/blender/export_instances.py` exports evaluated particle/geometry-node
instances with Blender-to-engine axis conversion. It rejects shear, nonuniform or
nonpositive scale and existing output files, and sorts by `reveal_key`. Run it
inside Blender with `-- --output NEW.instances [--object InstancerName]`. Its
encoding function can also be used without Blender. Actual Blender export is a
separate acceptance route; generating the checked-in table does not prove it.

## Analytic bursts

See the full component example and frozen bounds in
[the burst design](../architecture/pixel-presentation.md#analytic-bursts-engineinstance_burst1).
A plane specifies `center`; a dome specifies `center`, `radius`, `height` and
`exponent`. The dome joins a plane outside its radius. The deterministic hash
selects a landing point uniformly in the target disc and a small origin jitter.
Flight follows a parabola and stays at or above the sampled surface. Settling
contains the requested damped hops and aligns local up with the landing normal.
The end phase sinks/scales, uses the existing Bayer fade lane, or holds until the
game removes the burst. No callback, physics step or renderer clock is authoritative.

At most 32 bursts belong to one component. Component `max_live` caps list-order
admission at 1..1024; excess live instances are skipped and counted. Scene
validation checks the peak simultaneous capped populations across integer burst
lifetimes, allowing disjoint schedules. The renderer independently enforces 1024
live instances. All authored inputs remain serializable checkpoint state; evaluated
transforms and GPU buffers are reconstructible device state.

Hosts call `SceneRenderer::set_presentation_tick(tick,fraction)`. Ordinary draws
use the completed tick with fraction zero; interpolated draws use the previous
completed tick plus interpolation fraction, with tick zero fixed at zero. The
pure `engine_model::instances::burst_transform` takes integer age, never material
seconds. Its bounded interval check precedes float narrowing, so tick 100,000,000
and later exact continuation preserve one-tick resolution. Shared glam scalar
math and libm provide the native/Wasm arithmetic path. Rendering never mutates
component state. `set_burst_scale(0..1)` is a device-only quality cap and draws
`ceil(count*scale)` candidates per burst without changing simulation.

## Verification

Primitives-only fixtures live in `test-assets/instances/`: a static cube, a
1,300-record table, an authored instance scene and a burst source. They are not a
game. Focused checks:

```sh
cargo test -p engine_model --lib instances --locked -j2
cargo test -p engine_core --test render_extensions --locked -j2
cargo test -p engine_cli --lib instance_assets --locked -j2
cargo test -p engine_render --features native --test instances --locked -j2
node scripts/check-instance-vectors.mjs --output NEW_DIRECTORY
node scripts/check-instances-browser.mjs --output NEW_DIRECTORY
```

The native GPU tests require an actual adapter; set `ENGINE_INSTANCE_EVIDENCE` to
a report directory to retain PNG captures and capability receipts. They compare
1,300 instances with a 13-record prefix, prove the upload counter stays unchanged,
compare that prefix against ordinary mesh draws, and compare restored/rebased
burst captures at tick 100,000,000. The scalar helper compares complete f32 bit
vectors across native/Wasm, including near the JSON integer limit. It reuses the
SDK's target cache and writes report JSON only; it creates no disposable game.
The browser helper requires fresh `web/pkg`, checks WebGPU and WebGL2 and compares
captures only within one backend. `npm run test:host` additionally checks mocked
asset admission/retention, which does not establish GPU behavior.

Performance and unsupported-platform claims require measured evidence. The tests
above establish their recorded platform/build only; they do not establish the
512-instance 0.15 ms budget or the table population 5% CPU budget by themselves.
