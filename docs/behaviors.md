# Gameplay behaviors

`engine.behavior@1` composes registered Rust commands and conditions into bounded,
deterministic gameplay state machines. It works with both XY and XYZ scenes.
`FeaturesPlugin` installs the types and scheduler; a project using
`FeaturesTypesPlugin` can opt into the scheduler separately with `BehaviorPlugin`.
The existing logical input-action registry remains a separate contract.

## Author a behavior

A behavior owns an initial state, typed scalar parameters, named entity bindings
and an ordered array of states. Each state has optional `enter` and `exit` command
lists and ordered transitions. Commands and conditions select registered
capabilities; arbitrary JSON writes and executable expressions are unsupported.

```json
{
  "initial": "closed",
  "parameters": {
    "delay": { "type": "integer", "value": 120 }
  },
  "bindings": [{ "name": "door_motion", "entity_id": "b7000000-0000-4000-8000-000000000003" }],
  "states": [
    {
      "name": "closed",
      "transitions": [{ "to": "open", "trigger": { "kind": "input", "action": "interact" } }]
    },
    {
      "name": "open",
      "enter": [{ "capability": "sequence.play", "target": "door_motion" }],
      "transitions": [
        {
          "to": "closed",
          "trigger": { "kind": "after", "ticks": { "kind": "parameter", "name": "delay" } }
        }
      ]
    }
  ]
}
```

Here `interact` must be a registered logical action, and `door_motion` must bind
an entity with a valid sequence. This fragment demonstrates the state clock and
sequence start; author a closing sequence/section and a corresponding command if
the mechanism should visually close again.

Calls use `{capability, target?, arguments?}`. Omitting the target selects the
behavior owner. A target names a binding, never an arbitrary UUID in an argument.
Scalar arguments use `{kind:"parameter",name}` or
`{kind:"literal",value:{type,value}}`. An argument declared as `entity` instead
requires `{kind:"binding",name}` and resolves that named binding to a UUID for the
typed callback. Entity arguments cannot use UUID text literals or scalar parameters;
bindings cannot appear in scalar arguments or timers. Scalar values have exactly one of `bool`, `integer`,
`number` or `text` types; integers/numbers are bounded to ±1e12 and text to 256 bytes.
Capability argument names and types must match exactly. Entity identities live
only in the binding table, whose bounded UUID slots participate in ordinary
prefab and additive-layer remapping. Prefab parameters may specialize the authored
behavior's scalar defaults through the existing typed field bindings.

The runtime retains its own parameter values. `set_behavior_parameter` preserves
the declared type and validates every affected command, condition and timer before
publishing the value. `behavior.set_bool`, `behavior.set_integer`,
`behavior.set_number` and `behavior.set_text` expose this control to authored calls.
Changing authored graph structure or defaults requires a fresh runtime; it never
silently resets an existing machine or migrates its checkpoint.

## Agent authoring

Run `engine behavior --project ROOT --request REQUEST.json`, MCP `engine_behavior`
or HTTP `POST /api/behavior` with the same request:

```json
{ "action": "inspect", "scene": "scenes/main.scene.json" }
```

Inspection returns the selected application's command/condition descriptors and
up to 32 behavior owners (16 by default). `entity_id` selects one destination,
including an entity that has no behavior yet. To continue a page, supply
`after_entity_id` with the original `document_revision` and `validation_catalog`.

Prepare a complete replacement using those original guards:

```json
{
  "action": "prepare",
  "scene": "scenes/main.scene.json",
  "entity_id": "b7000000-0000-4000-8000-000000000001",
  "document_revision": "OBSERVED_DOCUMENT_REVISION",
  "validation_catalog": "OBSERVED_VALIDATION_CATALOG",
  "candidate": { "initial": "idle", "states": [{ "name": "idle" }] }
}
```

Preparation validates the complete candidate against the selected application's
registry, including logical actions registered after feature types. It returns
exact ordinary `component.remove`/`component.add` operations and the original
guards. Publish through `engine apply` or a guarded project transaction. A
conflict requires a new observation and reconsidered edit, not substituted guards.
These operations never build, run startup, execute commands or mutate source.
Use isolated debugger scenarios to inspect running state and transition decisions.

## Execution and delivery

- A newly admitted owner records pending entry without executing commands during
  startup or reconciliation. Its initial `enter` list runs on its first unpaused
  fixed tick.
- Owners run in stable UUID order. Transitions run in descending priority, with
  authored order breaking ties. Conditions are evaluated in source order and
  short-circuit on the first false result. The first eligible transition wins.
- An owner takes at most one transition per tick, including self-transitions.
  Cyclic graphs cannot create an unbounded same-tick loop. Exit commands run
  before the destination's entry commands, in authored order.
- `after` counts complete unpaused ticks spent in a state. It accepts an integer
  argument from 1 through 216000. Entry starts at elapsed zero. A state entered
  during a transition starts accumulating elapsed ticks on the next tick.
- Input triggers use `pressed` (default), `released` or `held` with a finite
  threshold in 0..1. Their last sampled action values are checkpoint state.
- `pause_behavior` freezes state timers and command execution. Input observations
  still advance while paused, so resuming does not synthesize an old press edge.
  Signals delivered during a pause expire; pausing does not create a backlog.
  Pause is sampled when the scheduler visits an owner. A trusted callback that
  pauses its currently executing owner finishes the current command list and
  transition; the pause takes effect on that owner's next scheduler visit.

`emit_behavior_signal(world, source_id, target_id, name)` queues an authoritative
named signal for **the next tick**, independent of producer schedule. A null target
broadcasts. The scheduler snapshots the complete due frame before visiting owners,
so every matching owner can observe a broadcast regardless of UUID order. Every
emission has a checkpointed monotonically increasing sequence number. Queue
capacity failure returns an error instead of silently dropping a signal. The
`signal.broadcast` capability emits from its target binding or owner. Signal
triggers can additionally filter their source through a named binding.

`sequence_marker` triggers read the prior completed `SequenceCueFrame`, matching
both the bound sequence owner and marker name. They never scan the bounded
`GameEvent` history. Signals and markers are notifications; payload expressions,
request/reply correlation and arbitrary event-pattern matching are not provided.

Physics interaction and animation event conditions also read the preceding
completed producer tick. Their own bounded, checkpointed observations are
independent of `GameEvent` retention. Multiple owners can see the same occurrence;
reading it does not consume it. An owner paused during delivery does not accumulate
a notification backlog.

## Movement, interaction and animation adapters

The bundled runtime and newly scaffolded projects expose these integrations through
the same `engine behavior` discovery and guarded preparation operations. Independent
factories opt in explicitly; discovery always reports the selected factory.

| Adapter | Commands | Conditions |
| --- | --- | --- |
| 3D navigation | `navigation.move_to` with numeric world-space `x`, `y`, `z`; `navigation.cancel` | `navigation.pending`, `following`, `arrived`, `blocked`, `failed`, `cancelled` |
| Top-down 2D navigation | `navigation2d.move_to` with numeric world-space `x`, `y`; `navigation2d.cancel` | `navigation2d.pending`, `following`, `arrived`, `blocked`, `failed`, `cancelled` |
| 2D/3D interactions | None; the solver owns contacts | `physics.sensor_touching`, `sensor_entered`, `sensor_exited`, `contact_touching`, `contact_entered`, `contact_exited`; corresponding `physics2d.*` names |
| Sprite playback | `sprite.set_clip` with `clip`, `restart`; `sprite.play`, `pause`, `restart` | `sprite.clip`, `playing`, `finished`, `marker`, `looped`, `finished_event` |
| Animated tiles | `tiles.play`, `pause`, `restart`; `tiles.seek` with integer `position_ticks` | None |
| Rig playback | `rig.set_clip` with `clip`, `restart`, integer `fade_ticks`; `rig.play`, `pause`, `restart` | `rig.clip`, `playing`, `finished`, `marker`, `looped`, `finished_event` |
| Animation controllers | Existing `animation.bool`, `animation.number`, plus `animation.text` | `animation.controller_state` |
| Trails | `trails.play`, `pause`, `stop`, `restart`, `break` | None |

All table abbreviations retain their row's namespace. Discover exact argument
names/types rather than inferring optional defaults: every declared argument is
required. Clip comparisons and completion conditions take `clip`; marker conditions
also take `marker`. Playback conditions and trail commands take no arguments.
The [animated-tile controls](animated-tiles.md) operate on the level map's shared
clock; `tiles.play`, `pause`, and `restart` also take no arguments.

`navigation.*` commands submit intent through the [3D capsule follower](navigation.md).
`navigation2d.*` commands use the [world XY grid and swept-circle follower](navigation2d-following.md).
Both preserve the follower's authored enabled setting; physics owns displacement.
Every explicit command increments a request revision, including another request
for the same goal. Prior arrival/failure is hidden while that request is pending.
`inspect_navigation_request` and `inspect_navigation2d_request` expose submitted
and sampled revisions, the latest explicit request kind (`move_to` or `cancel`),
destination, pending state, status and reason. Direct policy edits that clear a
destination do not claim an explicit cancel. Conditions refer to the follower's
latest request, not a private ticket retained by each caller. Multiple owners
targeting one follower share and replace its policy in deterministic owner order;
normally give a follower one behavior owner. `failed` includes blocked and
unreachable outcomes; inspect the retained reason to distinguish routing failure,
retry exhaustion and physical obstruction.

3D cancellation preserves the capsule's existing airborne/gravity behavior and
cannot take displacement authority from a root-motion consumer. 2D cancellation
clears future route movement and queued motor intent. The 2D follower routes over
an explicit static grid with conservative radius-plus-skin clearance; use
[guarded grid authoring](navigation2d-authoring.md) to prepare that source. It does
not plan platformer jumps, support/drop motion or moving-obstacle avoidance.

Interaction conditions use the target binding (or owner) and an explicit second
entity argument:

```json
{
  "capability": "physics2d.sensor_entered",
  "target": "zone",
  "arguments": { "other": { "kind": "binding", "name": "actor" } }
}
```

Both bindings must have the matching dimension's rigid body and collider. Sensor
conditions require at least one sensor; contact conditions require two solid
colliders. Each
optional observation plugin retains at most 256 unique authored pairs per dimension,
deduplicated across behavior owners. It samples the Rapier narrow phase after the
solver. Collision masks and sensor/contact semantics therefore remain the solver's
contract. Startup and zero-time world reconciliation establish a baseline without
inventing edges; ordinary fixed ticks compare previous/current membership. Tick-end
sensors can miss crossings between samples.

Additive layer edits preserve pending observations for unchanged pairs. Replacement
world travel creates a new scene-local solver and observation frame, even when
bound entities persist: pending old-world physics edges expire, the continuous
clock is retained, and the destination can report a new entry after its first
completed physics step. Saving/restoring that destination preserves its new frame.
These conditions do not perform ray
picking, select the nearest interactable or infer game-specific use permissions.

Sprite and rig commands call existing playback controls. `finished` reports retained
nonlooping completion, whereas `finished_event` reports completion in the prior tick.
`marker` and `looped` likewise report prior-tick occurrence presence. The runtime
stores up to two frames per producer and 256 distinct occurrences per frame;
duplicate identical occurrences report presence once, and overflow faults explicitly.
Restarting or selecting a clip during the current behavior tick preserves the prior
frame for other observers. Existing producer semantics are preserved: sprite
restart/clip selection can emit an initial-frame marker, while rig/controller
seek or reset does not invent crossed markers. Playback streams validate their
source, clip/marker names and clocks on restore.

Direct rig playback commands reject rigs owned by blend graphs, animation machines
or controllers. Drive those through typed animation parameters. Controller marker, clip and completion conditions accept only clips declared as
event sources. Clip/completion checks use the controller's sampled parameter gates;
explicitly admitted leaves may count independently of their visual weight.
Standalone blend graphs have no authoritative clip event source and reject named
clip/completion conditions (their overall playing state remains inspectable). Existing pose blending, root-motion
extraction and physical displacement ownership remain in their subsystems.

Trail commands delegate to the [typed trail controls](trails.md#controls-and-source-changes)
before `features.trails` samples the current tick. Pause freezes history, stop
drains it, and restart clears history and binds the current source. Named bindings
select an emitter; omitting `target` selects the behavior owner. These commands
never move the sampled point. Use [trail authoring](trails-authoring.md) to prepare
sources and isolated previews without executing live behavior commands.

To compose an independent factory, matching the scaffold's registration order:

```rust
let mut behaviors = engine_features::BehaviorRegistry::builtin();
engine_physics::register_navigation_behaviors(&mut behaviors)?;
engine_physics2d::register_navigation2d_behaviors(&mut behaviors)?;
engine_physics::register_physics_behaviors(&mut behaviors)?;
engine_physics2d::register_physics2d_behaviors(&mut behaviors)?;
behaviors.install(&mut builder)?;
builder.add_plugin(engine_physics::PhysicsPlugin)?;
builder.add_plugin(engine_physics2d::Physics2dPlugin)?;
builder.add_plugin(engine_features::FeaturesPlugin)?;
builder.add_plugin(engine_physics::PhysicsNavigationPlugin)?;
builder.add_plugin(engine_physics2d::PhysicsNavigation2dPlugin)?;
builder.add_plugin(engine_physics::PhysicsBehaviorPlugin)?;
builder.add_plugin(engine_physics2d::Physics2dBehaviorPlugin)?;
```

`engine_runtime::gameplay_behavior_registry()` returns the same combined registry
for factories already depending on the runtime crate. Feature-only factories get
sprite/rig/controller and trail adapters in `BehaviorRegistry::builtin()`. Keep
physics capabilities and their corresponding runtime plugins paired. Authoring-only
builders can use `PhysicsBehaviorTypesPlugin` / `Physics2dBehaviorTypesPlugin`
after feature and physics types to validate subscriptions without running a solver.

## Capabilities and authority

`BehaviorRegistry::builtin().descriptors()` returns discoverable command and
condition contracts. Builtin commands control sequences, particle playback/bursts,
trail playback/history, nonspatial audio cues, sprite/rig playback, animated tiles, typed animation
and behavior parameters, named broadcasts and UI locales. Builtin conditions compare
typed scalars, inspect animation/sequence playback and inspect toggle/numeric/text
UI values.

Behavior runs after typed widget/locale input consumers and before UI resolution,
sequence, animation decisions/playback, navigation followers, physics, mixer,
particle and trail consumers. Widget edits can therefore drive an authored behavior
and update its locale during the same tick.
Sequence markers are deliberately observed from the preceding producer tick.

All commands call existing public subsystem controls. Sequences retain exclusive
property ownership; the mixer owns voice admission; particle bursts use the bounded
queue. Behavior does not directly move rigid bodies, capsule controllers or rigs.
Optional navigation commands issue requests to the physical follower, which runs
after behavior and before physics. Interaction observations run after physics.
Do not register a second displacement consumer for a root-motion or navigation
controlled character.

Custom Rust capabilities use `BehaviorRegistry::register_command<P>` and
`register_condition<P>`, where `P: DeserializeOwned`. Each registration supplies a
versioned descriptor, typed argument validator, read-only scene validator and typed
execution/evaluation callback. Start with `builtin()`, add custom capabilities,
then install the registry **before** `FeaturesPlugin` (or `FeaturesTypesPlugin`).
The registry is immutable after installation. Its complete descriptor participates
in catalog/checkpoint identity; change its version or application identity when
callback semantics change. Conditions receive only `&EngineWorld`; commands receive
`&mut EngineWorld`. Access declarations describe intent and remain advisory.

Commands run trusted Rust. A returned error includes owner, state, call index and
capability in the fault, and the engine quarantines the runtime. Earlier writes in
that tick are not rolled back. Agent experiments should use isolated sessions or
`edited_candidate` when testing direct controls; never swallow a callback failure
and continue the live tick.

## Inspection, saves and limits

`engine.behavior_state@1` exposes active/previous state, entry tick, elapsed ticks,
paused/pending-entry flags, typed current parameters, prior input values, transition
count and last transition. `evaluated_state` identifies the source state for the
latest priority-ordered `decisions`: each considered transition records eligibility
and a concrete trigger or failed-condition reason. Lower-priority transitions after
a winner are intentionally unevaluated. `inspect_behavior(world,id)` returns this
same typed state for agents; generic snapshots and debugger queries expose it too.

Checkpoints retain the full signal queue, parameter values, input edges and clocks.
Restore validates source hashes, referenced states, scalar types, decision order,
clock bounds and delivery windows before replacing live state. Previewing or
inspecting authored data never executes registered commands.

| Bound                                    | Maximum |
| ---------------------------------------- | ------- |
| Behavior owners                          | 128     |
| States per owner                         | 32      |
| Transitions per owner                    | 128     |
| Entry/exit/condition calls per list      | 16      |
| Parameters and entity bindings per owner | 32 each |
| Arguments per capability                 | 16      |
| Commands plus conditions per registry    | 128     |
| Pending signals                          | 256     |
| Interaction pairs per physics dimension   | 256     |
| Animation frames per producer             | 2       |
| Distinct animation occurrences per frame  | 256     |
| Transitions per owner per tick           | 1       |

Flat state machines are implemented. Hierarchical/parallel statecharts, behavior
trees, scripts, planners, async capability callbacks and automatic checkpoint
migration are not part of this contract.

## Verification

Run `cargo test -p engine_features --test behavior --locked`, then
`node crates/engine_features/examples/verify_behavior.mjs`. The independent helper
builds the same engine-only fixture for native and Wasm and compares the complete
result: typed catalog, 2D/3D state snapshots, queued signals, parameter updates,
input edges, paused timer continuation, checkpoints and invalid-graph rejection.
The fixture is in `crates/engine_features/examples/support/behavior.rs`; tests also
cover custom typed commands, explicit callback failure quarantine, source mutation,
forged saves, prefab binding remapping, queue bounds and UUID-independent broadcast
observation. These are simulation proofs; they do not establish GPU or device
behavior.

For the integrations, run the `behavior_bindings` and `behavior_animation` feature
tests, `behavior_navigation` physics tests, and each physics crate's interaction
tests. `node crates/engine_runtime/examples/verify_behavior_integrations.mjs` builds
one engine-only fixture for native and Wasm and compares the complete result,
including request state, producer observations and saved continuation. This helper
writes its reports under `target/`; it does not run a browser or render audio.

`cargo test -p engine_features --test trails_behavior --locked` drives all five
trail commands through named bindings and verifies exact restored continuation.
The [2D follower checks](navigation2d-following.md#behavior-capabilities-and-checks)
and [trail checks](trails.md#verification) cover their separate native/Wasm fixtures.
