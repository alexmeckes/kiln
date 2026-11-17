# Shaped emission and timed particle bursts

The pooled [particle subsystem](particles.md) supports authored disk and sphere
birth positions, cone velocities and fixed-tick emission schedules. These are
ordinary `engine.particle_emitter@1` fields; the shared effects inspection,
candidate preview and guarded publication operations use the same validation.
Game code still decides when to play, stop, restart or explicitly trigger an effect.

## Shapes and velocity

This emitter produces a repeating ring of upward sparks:

```json
{
  "capacity": 128,
  "seed": 37,
  "autoplay": true,
  "space": "world",
  "shape": { "kind": "disk", "inner_radius": 0.3, "outer_radius": 0.5 },
  "velocity_shape": {
    "kind": "cone",
    "axis": [0, 1, 0],
    "half_angle_radians": 0.35,
    "speed": [2, 4]
  },
  "timed_bursts": [
    { "tick": 0, "count": 24 },
    { "tick": 6, "count": 8 }
  ],
  "burst_period_ticks": 60,
  "lifetime_ticks": [20, 40],
  "acceleration": [0, -9.8, 0],
  "blend": "additive"
}
```

All positions and velocities start in the emitter's local frame. A disk lies in
local XY; rotate its transform to orient the plane. A sphere uses all three axes.
Inner and outer radii must be finite and ordered within 0–1,000 metres. Sampling
is uniform in annular area or spherical-shell volume. Equal nonzero radii produce
a ring or spherical surface; both radii zero produce a point.

The default `shape: {"kind":"box"}` retains `position_min`/`position_max`.
Disk and sphere require those inactive fields to retain their defaults `[0,0,0]`;
nondefault inactive fields are rejected. Use the emitter transform to offset a
shape. The default `velocity_shape: {"kind":"box"}` retains the existing
`velocity_min`/`velocity_max` sampling. Cone mode requires those inactive fields
to retain their defaults `[-1,0,-1]` and `[1,2,1]`. Omit them when authoring a cone.

A cone's axis components must lie in −1–1 and its length must be at least 0.001;
the sampler normalizes it. Its half angle is 0–π radians. Zero gives a single
direction, π gives the full sphere. Directions are uniform in solid angle and
speed is uniform within an ordered 0–100 metres/second range. Velocity sampling
is independent of position sampling: a sphere birth does not imply radial velocity.
Emitter scale and rotation affect both samples through the existing captured
birth frame. World particles retain that frame; local particles follow the current
hierarchy. Size remains a world-space diameter independent of scale.

## Timed emission

`timed_bursts` is an ordered list of `{tick,count}` entries. Its clock counts only
updates where emission is enabled. Tick zero fires on the first emitting update;
new particles have age zero. An omitted/null `burst_period_ticks` plays the
schedule once per restart. A period repeats those offsets, must exceed the final
scheduled tick, and requires a nonempty schedule.

| Bound                         | Limit                           |
| ----------------------------- | ------------------------------- |
| Timed burst entries           | 0–32, strictly increasing ticks |
| Authored tick offset          | 0–3,599                         |
| Count per entry               | 1–8,192                         |
| Sum of counts in one schedule | At most 8,192                   |
| Optional repeating period     | 1–3,600 ticks                   |

Each update first ages/expires live particles, then admits queued explicit/startup
bursts, then the scheduled burst, then the continuous rate. Scheduled births
capture the emitter frame on that update; explicit bursts retain the frame captured
by their command. All share the same pool, private serial counter and saturation
receipts. Capacity drops still consume serials, so a full pool cannot shift a later
particle's random sample. Startup `burst` is separate and does not repeat with the
schedule.

| Control             | Schedule effect                                                                                                                   |
| ------------------- | --------------------------------------------------------------------------------------------------------------------------------- |
| Autoplay            | Begin emission; schedule tick zero occurs on the first update.                                                                    |
| `play_particles`    | Enable emission and resume the retained schedule clock.                                                                           |
| `pause_particles`   | Freeze both age and emission clocks, plus pending commands.                                                                       |
| `stop_particles`    | Disable emission and clear explicit pending bursts. Existing particles age out; the schedule clock remains at its current offset. |
| `restart_particles` | Clear births/counters, reset both clocks, start a new generation and play the authored startup burst and schedule.                |
| `emit_particles`    | Resume the age clock and queue an explicit burst; preserve emission enablement. An enabled paused schedule/rate resumes too.      |

Inspect `ParticleState.emission_ticks` to observe the number of emitting updates.
`elapsed_ticks` remains the age clock and can advance while stopped. Pause freezes
both. A source edit requires `restart_particles` in the same game system, as with
the previous source contract.

## Agent workflow and verification

Use `engine effects`/`engine_effects` to inspect the source and original guards,
preview a complete candidate emitter, then publish the returned
`candidate_component` through guarded apply/transact. The preview's `burst`
override affects only the startup burst; `burst:0` still plays the candidate's
authored schedule. Preview always runs an isolated fixed-tick engine and never
executes game startup or advances the live effect.

Checkpoint state binds both clocks to the source fingerprint and preserves
pending commands, birth frames, serials and counters. Restore rejects an emission
clock beyond the age clock, a continuous-rate remainder inconsistent with that
clock, or serial counters smaller than the source's automatic birth requests.
Existing capacity, source, birth and world clock checks also apply.
These are admissibility checks, not authentication of historical game
commands. Old exact saves do not migrate across the changed simulation build.

New shape sampling uses independent private integer-hash lanes. Legacy box,
lifetime and rotation lanes are unchanged. Pinned Rust `libm` operations preserve
the native/Wasm arithmetic path for square/cube roots and trigonometry. Neither
sampling nor inspection consumes gameplay RNG.

```sh
cargo test -p engine_features --test it --locked -- particles:: particles_shapes::
node crates/engine_features/examples/verify_particles.mjs
cargo test -p engine_cli --test it --locked -- effects::
```

The focused tests cover shell geometry, uniform sampling, degenerate shapes, cone
limits, schedule ordering, saturation, paused/stopped clocks, captured frames,
source rejection and exact checkpoint continuation. The particle verifier compares
complete native/Wasm catalogs, snapshots, checkpoints and detached previews,
including four shaped schedule cases. Passing those checks establishes simulation
and presentation-data parity; it does not establish new GPU/browser evidence.

For collisions, sub-emitters, mesh particles, decals and soft fading, see
[expanded effects](effects-expansion.md). Ribbons have a separate
[trail contract](trails.md); GPU simulation is not implemented.
