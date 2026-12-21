# State-selected animation graphs

`engine.animation_controller@1` selects named pose graphs using typed gameplay
parameters. Install `FeaturesPlugin`, put the controller, `Rig` and
`AnimationParameters` on the same entity, and leave `Rig.autoplay` null. The
controller is exclusive with standalone `AnimationBlendGraph`, `AnimationMachine`
and `RigState`. Existing standalone graphs and clip machines retain their behavior.

This controller runs **inside `features.animation_blend`**. Write parameters before
that system; read animation events and extracted root intent afterward. There is
no additional controller system to order. A physics-root-motion consumer remains
after animation and before `physics.step`. Games choose movement authority: a
controller also works with a velocity-driven body and in-place animation.

Each controller operation checks the rig, graph definitions and joint bindings
before sampling. The current sample and outgoing fades share those checks and
the joint lookup for that operation. Each sample still checks its own clocks.
A later update, seek, explicit sample or restore checks the definitions again,
so edits from earlier systems take effect immediately. No validation state
enters a checkpoint.

## Authored contract

A compact example (the Rig must supply `walk`, `run` and `jump` clips):

```json
{
  "initial": "move",
  "autoplay": true,
  "graphs": {
    "gait": {
      "root": "speed",
      "nodes": {
        "walk": { "kind": "clip", "clip": "walk" },
        "run": { "kind": "clip", "clip": "run" },
        "speed": {
          "kind": "blend_1d",
          "parameter": "speed",
          "samples": [
            { "position": 3, "node": "walk" },
            { "position": 7, "node": "run" }
          ]
        }
      }
    },
    "air": { "root": "jump", "nodes": { "jump": { "kind": "clip", "clip": "jump" } } }
  },
  "states": {
    "move": {
      "graph": "gait",
      "sync_groups": [{ "leader": "walk", "followers": ["run"] }],
      "events": { "kind": "leaf", "leaf": "walk" }
    },
    "air": { "graph": "air", "events": { "kind": "leaf", "leaf": "jump" } }
  },
  "transitions": [
    {
      "from": "move",
      "to": "air",
      "priority": 10,
      "conditions": [{ "parameter": "grounded", "op": "eq", "value": false }],
      "blend_ticks": 6,
      "interruptible": true,
      "sync": { "kind": "restart" }
    },
    {
      "from": "air",
      "to": "move",
      "priority": 0,
      "conditions": [{ "parameter": "grounded", "op": "eq", "value": true }],
      "blend_ticks": 8,
      "interruptible": true,
      "sync": { "kind": "restart" }
    }
  ]
}
```

Graphs use the existing [1D/2D and masked-layer contract](animation-blending.md).
Embedded graph `autoplay` is superseded by controller `autoplay`. State
`sync_groups` defaults to an empty array; `events` is required so event authority
is always explicit. Transition `interruptible` defaults to true; `sync` is
required. Transition conditions reuse `AnimationCondition`: bool, number or text
with `eq`/`ne`, and numeric `lt`/`lte`/`gt`/`gte`. Values retain the existing finite
±1e12 numeric and 128-byte text bounds.

There are at most 32 states, 16 graphs, 256 aggregate graph nodes, 128 aggregate
clip leaves, 128 transitions, 16 conditions per transition, and eight sync groups
per state. Each graph keeps its existing 64-node, 32-leaf, depth-16 and mask
bounds. Fade durations are 0–3,600 ticks. The scene document and Rig key budgets
still apply. Discovery schemas and authoring validation report missing clips,
parameters, masks, state references, cyclic graphs and conflicting playback
owners before runtime startup.

## Decisions and transitions

One ordinary fixed tick evaluates every condition of each transition whose
`from` matches the selected state or `*`. Greatest priority wins; authored array
index breaks ties. A winning transition to the current state is a no-op that
**suppresses lower-priority fallback**. It does not restart clips. A running
noninterruptible fade blocks state changes until the tick after it completes;
its destination graph continues advancing normally.

Entering another state initializes its graph clocks, optionally transfers phase,
then advances them for that tick. `fade_mode` defaults to `"frozen"`: capture the
currently displayed pose **after root stripping and before IK**, then blend it
toward the live destination. An interruption reconstructs the pose from retained
clocks and fades, never from already IK-modified transforms.

Set `"fade_mode":"live"` on a transition to keep the outgoing graph advancing.
Its clocks, synchronized followers, sampled parameters and any interrupted fade
are retained in controller state. Both sides sample the current parameters on
playing ticks or explicit `sample`; pause freezes their clocks and fade progress.
`seek` clears the entire fade chain. At most four outgoing sources may coexist;
a fifth nested live interruption rejects rather than silently changing modes.
Finished inner fades retire their sources. Mixed frozen/live interruptions are
allowed. A duration of zero or one produces the destination on its entry tick.

Only the **destination graph** supplies events and root-motion intent in either
mode. Continuing an outgoing visual clock does not reissue markers, loop/finish
observations or root displacement. Root extraction precedes interpolation; IK
runs once after the complete pose is blended.
This policy is explicit; it does not attempt to infer gameplay authority from
visual blend weights. See [root motion](root-motion.md) and
[collision-aware consumption](character-root-motion.md).

## Phase synchronization

Each sync group names a clip leaf leader and one or more followers. Groups are
disjoint: a leaf cannot be another group's leader or follower. Every group clip
must loop. Leaders advance one clip tick per engine tick; a follower samples:

`floor(leader_position * follower_duration / leader_duration)`

and shares the leader's cycle count. Follower duration may be at most 16 times
leader duration, bounding a single update to 0–16 crossed clip ticks. Independent
leaves advance one tick. The arithmetic uses integer durations, not a floating
phase accumulator. All synchronized clocks and cycle counts are checkpointed.

A transition can instead declare:

```json
{ "kind": "phase", "source_leaf": "walk", "target_leaf": "run" }
```

This copies the source leaf's normalized **position**, using integer floor, to
the destination entry clock. The destination leaf must be independent or a sync
leader; a follower target is rejected. Its group derives follower positions
from that leader. Other destination clocks restart at zero, and all destination
cycle counts restart at zero. A looping target mapped to its endpoint starts at
zero. A wildcard source must resolve the named source leaf in every possible
source state. States using the same graph still follow this explicit entry policy.

The handoff is a discontinuity, not a travelled interval. The recorded previous
clocks are taken **after** phase transfer. Root motion then integrates only the
ordinary destination advance. When a follower crosses several ticks, translation
and yaw are integrated tick by tick, rotating each later travel vector into the
interval's initial heading frame. This preserves curved paths and loop seams;
subtracting only the two endpoint poses would lose winding or double-turn travel.

## Explicit events

Use `events: {"kind":"none"}` for silent playback or
`{"kind":"leaf","leaf":"walk"}` to select exactly one source. That leaf emits
regardless of its visual weight; every other leaf is silent. There is no implicit
highest-weight or threshold policy. A shared DAG leaf is visited once.

For each crossed tick, markers retain authored order. At a loop seam, endpoint
markers precede next-cycle tick-zero markers, then a loop event. One-shots emit
finished once on first reaching the endpoint; holding the endpoint emits nothing.
Startup, entry phase transfer, explicit sample, reset and seek emit no markers.
The subsequent ordinary destination advance can emit markers crossed that tick.

Events use `animation.controller.marker`, `.looped` and `.finished`. Their message
is JSON `{leaf,clip,kind,tick,cycle,marker}`; `marker` is null for loop/finish.
State changes also emit `.transition`. Engine event history is bounded and
retained: consumers must process fresh event ticks, rather than replay the whole
history on every update.

## Observation, control and restore

`AnimationBlendState` remains the sole current clock/weight record. The additional
`AnimationControllerState` contains:

| Field                | Observation                                                                                                                                                        |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `state`              | Selected authored state.                                                                                                                                           |
| `sampled_parameters` | Typed parameter values at the last decision/sample; later live edits may be pending.                                                                               |
| `decision`           | Tick, kind, source state, applicable transition condition results, all matching indices, selected index, whether taken, fade lock, prior fade progress and reason. |
| `fade`               | Transition index, elapsed ticks, and either a frozen root-stripped/pre-IK pose or bounded outgoing graph clocks/parameters/nested fade.                                                                                |
| `previous_clips`     | Destination clocks before the sampled advance, after any phase handoff.                                                                                            |
| `advanced`           | Whether this sample represents an ordinary tick interval.                                                                                                          |
| `events`             | Ordered records emitted by that sample, not a queue to consume repeatedly.                                                                                         |

`decision.condition_results` maps applicable authored transition indices to
per-condition booleans. Missing entries indicate a different `from` state;
matching indices and `selected` expose priority suppression, while
`blocked_by_fade` and `fade_before` expose the interruption rule. State events and
decisions remain the last sampled observation during pause. Use their sample tick
or fresh engine events to avoid treating retained observations as newly emitted.

Public helpers are `reset_animation_controller`, `pause_animation_controller`,
`resume_animation_controller`, `sample_animation_controller`, and
`seek_animation_controller(world, rig_id, elapsed_tick)`. Pause freezes clocks,
fades and sampled parameters; live parameter edits take effect on explicit sample
or the next playing tick. Seek preserves the selected state and playing flag,
derives synchronized followers, clears the fade and emits zero root motion.
Sample preserves clocks/fade progress and resamples parameters and IK. Legacy rig
or standalone-graph controls reject controller ownership. `sample_two_bone_ik`
routes through controller reconstruction. Schedule controls before animation and
any physics/root consumer; resampling after consumption is not a second movement
submission.

`active_animation_graph(world, rig_id)` resolves either standalone or controller
ownership without fabricating a public graph component. A late-spawned controller
with both observation components absent is a valid pending state; its next update
initializes both. Partial observation state is invalid.

Restore reconstructs decisions, condition results, graph weights, clock advances,
phase relationships, explicit events, faded poses, root output and sampled IK.
Derived fields must match exactly. Frozen extracted translation axes remain at
joint rest. Captured historical fade poses are validated state, not cryptographic
proof of the historical input that produced them. No startup replay is needed.
Returned system errors quarantine the runtime; arbitrary earlier plugin writes
are not rolled back.

An owner check validates the controller definition and rig once, then checks both
the current parameters and the saved sample against their graph bindings. The
sample can differ from the live inputs after a paused edit. Checks apply to every
declared graph, including inactive ones.

## Verification and remaining scope

```sh
cargo test -p engine_features --test it --locked -- animation_controller:: controller_conformance::
node crates/engine_features/examples/verify_controller_conformance.mjs
```

These cover unequal-duration clocks, zero-step followers, curved yaw intervals,
explicit zero-weight event sources, interrupted pre-IK fades, public-control
ownership, invalid definitions/live state, late initialization, re-signed derived
state mutations and complete native/Wasm checkpoint continuation. Physical bridge
and Signal Run tests exercise the same controller with actual movement consumers.
The [acceptance record](../evidence/animation-controller-acceptance.json) pins the tested
builds, guarded campaign transaction, browser captures and exact continuation evidence.

Motion matching, inertialization, automatic transition generation, a visual graph
editor, full-body IK, foot planting and automatic retarget calibration remain
outside this contract. Sync groups use integer sampled clip time and explicit leaders; there
is no automatic foot-contact phase detection. Visual fades retain destination-only gameplay events and root intent in both modes.

## Multiple explicit event streams

`events.kind:"sources"` admits up to eight distinct leaf streams with optional
sampled typed conditions and optional first-source marker-name deduplication.
See [animation event and modifier contracts](animation-modifiers.md#events-across-blending)
for ordering, event bounds and restored observations. Existing `leaf` and `none`
behavior is unchanged; outgoing frozen poses and live sources remain silent.
