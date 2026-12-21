# Automatic sprite atlas preparation

`engine sprites` now accepts `action:"pack"` through CLI, HTTP `/api/sprites` and
MCP `engine_sprites`. It packs already imported PNG/JPEG content into one immutable
PNG and prepares a complete Sprite plus named SpriteAnimation. Preparation is
read-only, requires a current selected application and never runs game startup.

```json
{
  "action":"pack",
  "scene":"scenes/main.scene.json",
  "request":{
    "entity":"b1000000-0000-4000-8000-000000000001",
    "frames":{
      "idle":{"asset_id":"IMPORTED_SHA256","pivot":[0.5,0]},
      "step":{"asset_id":"OTHER_IMPORTED_SHA256","pivot":[0.5,0]}
    },
    "options":{"max_size":2048,"padding":2,"trim":true,"pixels_per_unit":100},
    "clips":{"walk":{"looped":true,"frames":[
      {"frame":"idle","duration_ticks":6},
      {"frame":"step","duration_ticks":6,"marker":"footstep"}
    ]}},
    "initial_clip":"walk",
    "autoplay":true,
    "document_revision":"ORIGINAL_SCENE_OBSERVATION",
    "validation_catalog":"ORIGINAL_CATALOG_OBSERVATION"
  }
}
```

The entity must exist. Frame names are stable author-chosen names, not filenames.
Pivots use the existing bottom-left normalized convention. The default pivot is
center, options are as shown and autoplay defaults true. Clips remain explicit;
the operation does not guess animation order from source names. Existing sprite
color/filter/layer/flips survive. Complete existing animation is replaced by the
supplied clips and generated frames; existing weighted sprite skins are rejected
because their UV topology cannot be safely inferred from this mapping.

Packing sorts by descending trimmed height, then width, then frame name, using
shelves without rotation. It tries power-of-two pages and chooses the smallest
fitting area, breaking ties by width. `max_size` is a power of two from1..2048.
This is deterministic bounded packing, not a globally optimal rectangle solver.
Failure returns an explicit error; it never resizes source pixels or creates extra
pages silently. There are at most256 frames,32MiB total encoded source bytes,
16Mi source pixels and a2048×2048 output. Existing per-texture decode bounds still
apply. Padding0..8 extrudes each edge and corner; UVs exclude that padding.
No mip chain is generated. Select appropriate padding/filtering for your use.

Trim removes fully transparent borders, but expands the retained rectangle to
include the original pivot. This preserves the existing runtime's normalized
pivot bounds and exactly preserves every visible pixel's world position relative
to the entity. An empty image retains a transparent pixel around its pivot.
`pixels_per_unit` is explicit0.01..4096; generated frame dimensions must still be
0.001..1000 world units. Different original image sizes remain different world
sizes. No alpha threshold, lossy resampling or collision resizing is implied.

The result retains the original document ID/revision/catalog and returns:

- `atlas.asset_id`, dimensions, source content IDs and algorithm version.
- `atlas.frames`: original image size, top-left trim rectangle, packed pixel
  rectangle, normalized UVs, adjusted pivot and world size for every named frame.
- `atlas.png_hex`: exact PNG bytes as lowercase hex, at most32MiB of text. For large
  results redirect CLI JSON to an ignored scratch file rather than pasting it into
  a conversation. The byte hash is `atlas.asset_id`.
- `candidate_component`, exact `operations` and a preparation hash for evidence.

Decode `atlas.png_hex` into an ignored `.engine/scratch/atlas.png`, import it with
ordinary `engine asset-import`, and verify the returned hash matches. Preparation
has not imported anything. Then publish `operations` through ordinary `engine
apply` using the result's original document/catalog guards. Asset import is an
immutable blob operation; only the scene publication changes authored consumers.
A conflict requires reconsidering the edit, never replacing the guards blindly.
Retry an uncertain publication with the same request ID and payload.

All candidate component/scene/plugin and typed asset validation runs during
preparation using the generated PNG as a read-only asset overlay. Publication
rechecks normal validation against the imported bytes. Exports follow the Sprite's
typed texture reference and include the generated atlas; unused source images are
not runtime dependencies. Keep source attribution and preparation metadata for
future repacking. This operation does not create a tracked reimport recipe or
repin one; changed source content requires explicit new packing and review.

Checks: shared `engine_assets` atlas unit tests verify exact pixels, padding,
nonoverlap, trim/pivot alignment and bounds. CLI `sprites` tests prove read-only
preparation, import, apply/retry/conflict, playback sampling and typed export.
`node scripts/check-atlas-packing.mjs test-results/NEW` retains an actual atlas PNG
and requires exact native/Wasm encoded bytes plus frame metadata. No renderer or
simulation behavior changed; this is authoring and image-encoding evidence.
