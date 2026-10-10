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
Each argument is either `{kind:"parameter",name}` or
`{kind:"literal",value:{type,value}}`. Values have exactly one of `bool`, `integer`,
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

Physics-trigger and animation-marker policies can bridge into
`emit_behavior_signal` in their owning game/plugin systems. Schedule a bridge
after its producer and select only current-tick events if reading `world.events()`;
that diagnostic history is bounded and may have dropped events. A bridge requiring
lossless guarantees must instead read an authoritative producer state/receipt or
emit the behavior signal directly at the producer. This milestone does not claim
automatic lossless physics or rig-marker subscription from the diagnostic ring.

## Capabilities and authority

`BehaviorRegistry::builtin().descriptors()` returns discoverable command and
condition contracts. Builtin commands control sequences, particle playback/bursts,
nonspatial audio cues, numeric/boolean animation parameters, typed behavior
parameters, named broadcasts and UI locales. Builtin conditions compare typed
scalars, inspect sequence playback and inspect toggle/numeric/text UI values.

Behavior runs after typed widget/locale input consumers and before UI resolution,
sequence, animation decisions, mixer and particle consumers. Widget edits can
therefore drive an authored behavior and update its locale during the same tick.
Sequence markers are deliberately observed from the preceding producer tick.

All commands call existing public subsystem controls. Sequences retain exclusive
property ownership; the mixer owns voice admission; particle bursts use the bounded
queue. Behavior does not directly move rigid bodies, capsule controllers or rigs.
Navigation and physics projects can register typed commands that issue movement
requests to their owning plugin and order behavior before the movement consumer.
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
