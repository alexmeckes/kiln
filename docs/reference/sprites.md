# Sprite animation

`engine.sprite_animation@1` adds named atlas frames and deterministic fixed-tick
clips to an ordinary `engine.sprite@1` entity. Its texture, tint, layer and filter
remain on the Sprite. Existing static sprites need no animation component.

```json
{
  "frames": {
    "idle": {"uv_rect": [0, 0, 0.25, 1], "pivot": [0.5, 0]},
    "step": {"uv_rect": [0.25, 0, 0.5, 1], "pivot": [0.5, 0]}
  },
  "clips": {
    "walk": {
      "looped": true,
      "frames": [
        {"frame": "idle", "duration_ticks": 6},
        {"frame": "step", "duration_ticks": 6, "marker": "footstep"}
      ]
    }
  },
  "initial_clip": "walk",
  "autoplay": true
}
```

UV rectangles are normalized `[left, top, right, bottom]` coordinates from the
image's top-left. Pivots are normalized `[x,y]` anchors measured from the quad's
bottom-left. Frame `size` optionally overrides the Sprite's world dimensions;
otherwise its original dimensions are retained. Optional `flip_x` / `flip_y`
flags reverse texture sampling within those fixed geometric bounds. Sprite,
frame and runtime flip flags combine with XOR. Picking and collision remain
geometric; alpha pixels and visual flips do not redefine hit boxes.

The bounds are 256 frames, 64 clips, 1024 total frame steps, 216000 ticks per clip
and 4096 animated sprites per world. Names and markers contain 1–96 printable
UTF-8 bytes. A clip must contain at least one step, each lasting at least one tick.
A frame rectangle must have positive area within `[0,1]`. Pivots stay within
`[0,1]`, and optional dimensions within `[0.001,1000]`.

Weighted triangle meshes and bone animation use the optional
[SpriteSkin2d contract](skeletal2d.md). Sprite texture/frame/tint ownership remains
shared; explicit mesh geometry replaces quad size and anchor.

## Set up a sprite from image pixels

Import art with `engine asset-import --project ROOT --path sources/atlas.png`.
Use `result.asset_id` as `texture`; `engine assets --project ROOT` lists imports.
Then inspect the destination scene and submit this to `engine sprites --project
ROOT --request REQUEST.json` (or `engine_sprites` / `POST /api/sprites`):

```json
{
  "action": "prepare",
  "scene": "scenes/main.scene.json",
  "entity": "b1000000-0000-4000-8000-000000000001",
  "texture": "IMPORTED_ASSET_ID",
  "pixel_rect": [32, 16, 16, 16],
  "size": [1, 1],
  "anchor": [0.5, 0],
  "document_revision": "ORIGINAL_DOCUMENT_REVISION",
  "validation_catalog": "ORIGINAL_VALIDATION_CATALOG"
}
```

`pixel_rect` is **[x, y, width, height] from the image's top-left**, in whole pixels.
The operation decodes the imported PNG/JPEG, checks bounds, and converts to the
runtime's **[left, top, right, bottom]** UVs. The example selects pixels x=32..48,
y=16..32. `size` is in world units; `anchor` is normalized from the quad's bottom-left.
Omitted size/anchor and existing tint/filter/layer/flips are preserved (new sprites
use normal defaults). The entity must already exist and support a valid Sprite.

Preparation is read-only and runs no startup. It returns `candidate_component`,
texture dimensions and exact `operations`. Publish those operations with ordinary
`engine apply`, copying the returned document ID/revision and validation catalog
into the original request guards. A changed scene/catalog rejects preparation;
publication rechecks those same guards. Do not substitute newer guards blindly.

This operation sets up static sprites. It rejects entities already controlled by
sprite animation so a runtime frame cannot silently override the prepared UVs.
Use the named-frame animation preview below for animated sprites; frame UVs use
the same explicit left/top/right/bottom convention.

## Color space, blend modes, filtering, and 2D camera offset

- **Linear RGBA tint & HDR range:** `engine.sprite@1`, `engine.tilemap@1`, and
  `SpriteInstance2d` tint values `[r, g, b, a]` are multiplied directly in linear
  light space against the sRGB-decoded texture sample (`texture * tint`). RGB
  channels accept finite values in `[0.0, 16.0]` so sprites can drive HDR bloom
  without custom shaders; alpha stays in `[0.0, 1.0]`.
- **Per-sprite blend mode:** `engine.sprite@1` accepts an optional `blend` field:
  `"alpha"` (default, omitted during serialization) for standard alpha blending,
  or `"additive"` (`SrcAlpha, One` color blend preserving destination alpha) for
  glows, beams, and impact flashes. Adjacent quads only batch when blend modes
  match, preserving painter order.
- **Texture filtering & mipmap padding:** `filter: "nearest"` clamps sampling to
  mip level 0 (`lod_max_clamp = 0`) for crisp pixel art. `filter: "linear"`
  samples the uploaded sRGB mip chain with trilinear mipmap filtering using
  pre-clamp UV gradients, preventing aliasing when sprites scale down or zoom
  out. Because hardware mip levels average neighboring texels, leave at least
  2–4 pixels of extruded or transparent padding around frames in linear-filtered
  atlases (or use the [atlas packer](atlas-packing.md), which adds deterministic
  edge padding automatically).
- **2D camera offset & deterministic shake:** `engine.camera2d@1` accepts an
  optional `offset: [x, y]` in world units (`[-4000, 4000]`, default `[0, 0]`,
  omitted at default). The renderer applies `offset` to the 2D camera viewport
  center at presentation time without mutating entity transforms or hierarchy
  state, making it safe for screen shake and lookahead. Games that want built-in
  deterministic trauma/decay screen shake can attach `CameraShake2d`
  (`engine.camera_shake2d@1`), which advances deterministically at fixed ticks
  and drives `engine.camera2d@1.offset` cleanly through checkpoints and saves.

## Game-owned 2D sprite batches

Dense 2D populations such as bullet curtains, pickups, and crowd props can exceed
the scene's 4,096-entity cap (`MAX_ENTITIES = 4096`) without creating one ECS
entity per sprite. `SpriteBatches2d` (containing up to 256 `SpriteBatch2d` groups
of `SpriteInstance2d`, bounded to the shared `MAX_2D_QUADS = 65_536` 2D quad
budget across scene sprites, tilemaps, and batches) submits directly to the
renderer:

- **Renderer submission:** Call `SceneRenderer::set_sprite_batches(batches)`,
  `SceneRenderer::set_interpolated_sprite_batches(prev, curr, alpha)`, or
  `SceneRenderer::clear_sprite_batches()`. Batch quads participate in frustum
  culling, painter ordering (`layer`, Z depth, batch submission order), additive
  blending, linear mipmapping, and HDR tinting alongside scene sprites.
- **Fixed-tick simulation & 2-tick interpolation:** Opt into the deterministic
  resource `engine.sprite_batches@1` (`SPRITE_BATCHES2D`) via
  `EngineBuilder::enable_sprite_batches()`, update it from fixed-tick systems via
  `EngineWorld::sprite_batches_mut()`, and sample smooth sub-tick frames via
  `PresentationHistory::sprite_batches(engine, alpha)` (or standalone
  `interpolate_sprite_batches(prev, curr, alpha)`). Instances with a non-zero
  `id` match by `id`; instances with `id == 0` match positionally when counts
  agree; unmatched spawns snap cleanly. `position` interpolates linearly and
  `rotation` follows the shortest angular arc.
- **Entity-free flipbook animation & 2D spatial queries:** Use
  `engine_features::SpriteFlipbook` (and `sample_sprite_clip_at`) to animate
  thousands of `SpriteInstance2d` instances directly from authored
  `SpriteAnimation` clips without creating ECS animation entities. For fast
  proximity checks, targeting, and swept projectile hits across dense 2D
  populations, use `engine_features::SpatialHash2d` — a deterministic,
  allocation-reusable spatial hash grid supporting `query_radius`, `query_aabb`,
  `nearest_k`, and swept segment / raycast queries with stable sorted IDs.

## Pixel sprites in 3D

For pixel-art sprites placed in a 3D pixel-mode scene, `engine.sprite@1` takes
`orientation` (`xy` or `camera_plane`), `pixel_scale`, `depth` (`quad` or `pivot`),
`alpha` (`blend` or `cutout`) and `outline_ids`; every field defaults to today's
behaviour and is omitted from the serialized component at its default. `prepare`
accepts `"pixel_scale": true`: the candidate gets the field and keeps `size`
as given, because the renderer derives the world size from the frame's pixels and
`pixel_world_size`. `pixel_scale` with `filter: "linear"` is rejected, as is
`camera_plane` on an entity with `engine.light2d_receiver@1`. The rendering rules
(corner snap, pivot depth, cutout pass, outlines) are in
[pixel presentation](../architecture/pixel-presentation.md#pixel-sprites-in-3d).

## Runtime contract

`engine.sprite_animation_state@1` stores source hash, selected clip, integer
`position_ticks`, completed loop `cycles`, `playing`, and runtime flip flags.
The first frame is sampled at tick zero. Each simulation tick advances one clip
tick; a step owns its half-open interval. A loop wraps to position zero. A
nonloop reaches its duration, stops and continues displaying the last frame.
Paused and hidden sprites retain their clocks; hidden sprites continue advancing
unless explicitly paused.

Game plugins schedule controls before `features.sprite_animation`. Public Rust
helpers in `engine_features` are:

- `sprite_set_clip(world, entity, clip, restart)`: select and play a clip at zero.
  Selecting the current clip with `restart = false` changes nothing, including a
  paused clock; this is safe to call from per-tick locomotion decisions.
- `sprite_play` / `sprite_pause`: retain the selected clip and clock. Playing a
  completed nonloop leaves it complete.
- `sprite_restart`: restart and play the current clip. This explicitly adopts a
  changed source; if that source removed the selected clip, its initial clip is
  used. Existing runtime flips survive.
- `sprite_seek(world, entity, position_ticks)`: sample directly without emitting
  crossed markers. A loop's position must be below its duration. A nonloop may
  seek to its endpoint, which pauses playback. Other seeks retain play state.
- `sprite_set_flips(world, entity, flip_x, flip_y)`: change orientation without
  restarting animation.
- `sprite_frame(source, state)`: return the current named frame without mutation.

`features.initialize` installs missing state and emits the initial frame events.
Later dynamically spawned sources may lack state until their first update; their
read-only presentation already shows the initial frame. Restore does not run
startup. Complete source/clock validation rejects changed definitions, missing
clips, impossible loop positions and playing terminal nonloops before admitting
a checkpoint. A rejected restore leaves the original runtime intact.

The engine emits `sprite.frame` when entering a step, `sprite.marker` for its
optional marker, `sprite.loop` on wrapping and `sprite.finished` once on nonloop
completion. Frame/marker messages contain JSON with clip, frame, step index and
cycle; marker messages also contain `marker`. Loop/finish messages contain the
clip name. Explicit clip changes/restarts enter their first frame immediately;
seeks and pure observation emit no events. Events use the ordinary bounded
256-entry engine history, so game consumers should process events at their tick
and must not treat that history as an unbounded event queue.

Presentation is a read-only projection. `EngineWorld::presentation` invokes
named, versioned modifiers in stable name order; the sprite modifier clones and
updates only the render Sprite. Its authored component never accumulates sampled
UVs, pivots, dimensions or flip flags. Modifier names participate in the runtime
catalog, and modifier errors use the ordinary admission/quarantine path.

Each serial update or observation may reuse validation and the source digest for
consecutive exactly equal typed definitions. This memo holds at most one source,
lives only for that call, and still checks every actor's state against its source.
No persistent cache is mutated by drawing or retained across ticks. Scene
validation also shares typed decoding only within its existing immutable
validation context; semantic validators still run.

Eligible built-in definitions also use the trusted typed adapter during
discard-only validation, avoiding JSON that no scene consumer reads. This is a
wire/roundtrip check, not a semantic-validation shortcut. Unsafe numeric values
retain the original codec path; public scenes, snapshots and saves remain complete.
See [runtime validation work](../history/runtime-validation-work.md) for the contract and checks.

## Agent and Studio preview

`Project::sprites`, `engine sprites`, MCP `engine_sprites` and HTTP `/api/sprites`
share read-only inspection and detached preview. The request identifies a scene,
entity, optional clip and up to 600 ticks. Candidate definitions must carry their
original document revision and validation catalog. Persist the returned candidate
with ordinary guarded scene operations; preview clocks and clip overrides are
not authored changes.

The reusable Rust `preview_sprite_animation(scene, entity, clip, ticks)` keeps
only the selected Sprite and transform ancestors in an isolated FeaturesPlugin
world. It never calls game startup, simulates physics or steps the live runtime.
It returns the current named frame, complete playback state, render presentation
and a static sampled scene with animation components removed. Studio can draw
that scene through its normal renderer without duplicating animation logic.

The returned state describes the private preview source: an optional clip and
forced autoplay can change its source hash. Never copy that state into authored
content. The original source passed to the helper is unchanged.

## Camera visibility and rendering cost

Each render view conservatively culls sprite rectangles and tile cells against
its homogeneous camera clip planes, including near/far planes. The test uses
composed geometry (size, pivot, rotation, reflection and shear), retaining
intersections and numerically uncertain edges. Tilemaps first reject fixed 16×16
cell chunks, avoiding cell reads and quad construction for offscreen chunks.
Wholly contained maps/chunks skip per-tile clipping checks.
No authored data, animation clocks or checkpoints change during culling. Camera
changes and secondary views are evaluated independently on every draw.

Visible quads keep the existing layer, world-Z, UUID and tile-index painter order;
only adjacent compatible materials/textures are batched. Picking still queries
the complete geometry. Camera visibility does not unload assets, relax source
capacity limits, hide missing textures/programs or bypass surface validation.
The complete active source remains limited to 65,536 sprite/tile cells; this is
render-work reduction, not world streaming or occlusion culling. Note that this
65,536-quad renderer budget covers combined standalone sprites and tilemap cells
(`engine.tilemap@1` packs many tile cells onto one entity), whereas each
standalone `engine.sprite@1` requires its own entity and shares the scene's
4,096-entity cap (`MAX_ENTITIES = 4096`). Games that need more than 4,096
simultaneous 2D sprites can use [game-owned 2D sprite batches](#game-owned-2d-sprite-batches)
to draw up to 65,536 instances outside the entity cap.

`ArenaRenderer.capabilities_json().sprites.visibility` reports `source_cells`,
`visited_tile_cells`, `skipped_tile_cells`, `tested_quads`, `emitted_quads` and
`culled_sprites` for the last view (primary after a completed frame). Cell counts
include empty slots; `tested_quads` counts individual clipping checks and skips
contained tile regions. Tested/emitted quad counts exclude particles. Secondary
`render_pipeline.views` receipts expose their own `sprite_visibility` and
`sprite_batches`. The existing `sprites.quad_count` plus
`instance_upload_bytes`/`instance_buffer_bytes` describe the shared sprite/XY
particle buffer. Buffer capacity can retain a previous larger view; it does not
shrink on each draw. See [measurement scope](../history/performance.md#sprite-and-tile-camera-culling--2026-10-11).

## Verification

```sh
cargo test -p engine_core --test presentation_modifiers --locked
cargo test -p engine_features --test it --locked -- sprite_animation::
node crates/engine_features/examples/verify_sprite_animation.mjs
cargo test -p engine_render -p engine_web --lib --locked
node scripts/check-sprites-browser.mjs --output .engine/scratch/sprites-browser-NEW
node scripts/check-sprite-culling-browser.mjs --output test-results/culling-NEW
cargo clippy -p engine_web --target wasm32-unknown-unknown --locked -- -D warnings
```

The conformance harness compares complete native/Wasm catalogs, snapshots,
events, checkpoints, paused continuation and isolated preview output with exact
JSON equality. Renderer tests verify UV reversal with unchanged bounds and
translate the shader for WebGL; actual texture orientation and atlas filtering
also require browser verification on both backends.

This milestone supports explicit rectangular frames. It does not trim or pack
images, infer sprite sheets, implement skeletal 2D deformation, animate collision
shapes, or perform pixel-perfect picking.

Separate source images can now be [packed automatically](atlas-packing.md) with deterministic padding, pivot-preserving trim and complete named frame/clip setup.
