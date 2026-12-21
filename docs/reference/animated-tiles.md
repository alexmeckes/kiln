# Animated tiles

Named level maps can animate atlas frames with one deterministic integer clock
per map. Terrain resolves each cell's base frame first. An animation matching that
base frame then samples its displayed frame. Source cells, collision, tags and the
authored `engine.tilemap@1` projection stay unchanged.

Add optional `frame_animations` to a map's `tileset`:

```json
{
  "frame_animations": [
    {
      "base_frame": 12,
      "clip": {
        "looped": true,
        "frames": [
          {"frame": 12, "duration_ticks": 6},
          {"frame": 13, "duration_ticks": 4},
          {"frame": 14, "duration_ticks": 6}
        ]
      }
    }
  ]
}
```

Each base frame is unique and lies inside the map's atlas. Every clip starts with
its base frame, so tick zero matches the original static projection. All steps,
including currently unused definitions, refer to that same atlas texture. The
existing typed tileset texture dependency includes every animation frame in
validation, reimport and export.

There are at most 64 animations, 1,024 total steps and 216,000 ticks per clip.
Each step lasts at least one tick. The existing bounds of 4,096 cells per map and
16 maps/16,384 cells per scene continue to apply. Empty animation definitions are
omitted from serialized maps; existing static map values retain their shape.

## Sampling and controls

`engine.tile_animation_state@1` records `source_hash`, `position_ticks` and
`playing`. A new map starts at position zero, playing unless its optional
`animation_autoplay` is false. Each ordinary simulation tick advances the shared
clock once. Hidden maps also advance. Pausing keeps the clock unchanged.

Every animation samples its own duration from that clock. Steps own half-open
intervals. Loops use integer modulo and expose their completed cycle count;
nonloops hold their last frame at and after the endpoint. An all-nonloop map
stops at its longest declared duration. A dormant looping definition keeps the
shared clock running, so newly painted cells enter its existing phase.

Sampling applies exactly one substitution. A displayed frame that matches another
animation's base frame does not recursively invoke that animation. Terrain and
ordinary cells selecting the same base frame share its animation. Picking retains
its geometric cell shape, and animation never changes occupancy, collision or tags.

Game systems schedule controls before `features.tile_animation`:

- `tile_animation_play(world, entity)` resumes the retained clock; completed
  all-nonloop maps remain complete.
- `tile_animation_pause(world, entity)` retains the clock and pauses.
- `tile_animation_restart(world, entity)` restarts at zero and plays. It is the
  explicit operation that can adopt revised animation definitions.
- `tile_animation_seek(world, entity, position_ticks)` changes the shared clock
  without stepping. It retains playback unless all nonloops have completed.
  All-nonloop seeks may not exceed the longest duration. Looping maps permit
  any integer position through the engine's `MAX_TICK` bound.

Behaviors expose the same adapters as `tiles.play`, `tiles.pause`,
`tiles.restart` and `tiles.seek(position_ticks: Integer)`. Targets use the existing
explicit entity binding table. Preparation validates that the target has animated
tiles and checks seek bounds against its source. Parameter updates revalidate
those bounds before changing state. Behavior Integer arguments also retain their
existing nonnegative seek limit of 1e12. Behavior execution precedes tile sampling,
so pause and restart take effect in the same simulation tick.

Controls do not emit gameplay markers or completion events. Use sprite or rig
animation for actors requiring those behavior observations. Animating a clock at
its maximum bound returns an error rather than wrapping or losing integer precision.

The source digest covers texture identity, atlas dimensions, all animation
records and autoplay. Repainting cells or changing collision does not reset
phase. Ordinary controls, sampling and restore reject a mismatched source;
explicit restart validates and adopts a new source. Saved terminal playing states
and impossible clocks are rejected. Retained clocks are unchanged by zero-delta
world admission or reconciliation. A dynamically spawned map without runtime
state samples its initial clock until its next update installs that state; this
representation also has exact save continuation. Restore never runs startup.

The named presentation modifier changes only the cloned render tilemap. It uses
the authored projection's already resolved base frames, samples each shared clip
once, and applies those samples across cells. Rendering does not advance clocks,
change authoritative state or create per-cell entities.

## Agent observations and preview

`sample_tile_animation(map, position_ticks)` is a read-only Rust helper returning
complete row-major cell explanations: coordinate, semantic tile name, base frame,
displayed frame and optional animation step, local position, cycle and completion.
It validates the entire source and the requested integer clock before sampling.

`preview_tile_animation(scene, entity, ticks)` samples up to 600 ticks without
calling game startup or loading a physics plugin. Its private clock advances
regardless of authored autoplay. The result includes the sampled clock, cell
explanations, presentation and a detached static scene containing only the chosen
tilemap and transform ancestors. That scene intentionally omits source ownership,
collision and runtime state; it is preview output, never a replacement for the
complete authored map and its canonical generated components. Original inputs
remain unchanged. The public tile authoring operation retains its original guards
and complete candidate separately for publication.

Through CLI, HTTP or MCP, inspect the map to obtain `document_revision` and
`validation_catalog`, then send a tile request with `action: "preview"`, `scene`,
`map`, `ticks` and both original guards. Optional `candidate` replaces the complete
`LevelMap`. The response includes `candidate_components`, exact `operations`,
resolved base cells and changed-cell evidence separately from `preview`.
Animation-only changes count as source and visual changes for affected cells;
dormant definitions produce source operations without claiming changed cells.
Persist all returned operations with the original guards through apply/transact.
A conflict requires reconsidering the candidate from a new observation.

## Verification

```sh
cargo test -p engine_features --test it --locked -- tile_animation:: tiles:: terrain::
node crates/engine_features/examples/verify_tile_animation.mjs
# After matching bundled CLI/Wasm builds and the fresh report above:
node scripts/check-tile-animation-browser.mjs --output NEW_DIRECTORY
cargo test -p engine_cli --test it --locked -- tiles::
```

The focused tests cover unequal durations, looping and hold-last boundaries,
terrain precedence, single substitution, invalid dormant definitions, all bounds,
paused/terminal controls, source drift and explicit adoption, corrupted saves,
late spawn, retained admission and solid-map preview isolation. The conformance
helper compares entire native/Wasm snapshots, checkpoints and sampled presentation,
including saved continuation and read-only preview. The browser harness uses the
report's Rust-derived solid map and frame samples, binds an original colored atlas,
and checks actual pixels, immutable drawing/source/collision and saved continuation
on both WebGPU and WebGL2. It serves static files on an ephemeral loopback port,
creates no audio device, and writes fresh screenshots and hashed evidence.
