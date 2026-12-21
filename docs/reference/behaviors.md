# Gameplay behaviors

`engine.behavior@1` composes registered Rust commands and conditions into bounded,
deterministic gameplay state machines. It works with both XY and XYZ scenes.
`FeaturesPlugin` installs the types and scheduler; a project using
`FeaturesTypesPlugin` can opt into the scheduler separately with `BehaviorPlugin`.
The existing logical input-action registry remains a separate contract.

For game-owned hold progress with proximity, interruption policies and saved
continuation, use the complementary [interaction pattern](interaction-patterns.md).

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
| Finite GPU effects | `gpu_particles.burst` with integer `count`; `drain`, `stop`, `restart` | `gpu_particles.finished`; see [transport semantics](gpu-particles.md#behavior-and-sequence-controls) |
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
[guarded grid authoring](../guides/navigation2d-authoring.md) to prepare that source. It does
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
frame for other observers. When a respawned producer resumes after a gap, its
first update starts a fresh frame. Observers cannot consume markers from before
the gap. Existing producer semantics are preserved: sprite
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
never move the sampled point. Use [trail authoring](../guides/trails-authoring.md) to prepare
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
finite GPU bursts/drain/stop/restart, trail playback/history, nonspatial audio cues, sprite/rig playback, animated tiles, typed animation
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

Flat and hierarchical state machines and bounded behavior trees are implemented;
see the composition contracts below. Nested orthogonal statechart regions, scripts, planners,
async capability callbacks and automatic checkpoint migration remain unsupported.

## Verification

Run `cargo test -p engine_features --test it --locked -- behavior::`, then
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

`cargo test -p engine_features --test it --locked -- trails_behavior::` drives all five
trail commands through named bindings and verifies exact restored continuation.
The [2D follower checks](navigation2d-following.md#behavior-capabilities-and-checks)
and [trail checks](trails.md#verification) cover their separate native/Wasm fixtures.

## Hierarchical states

A state can declare `parent` and a composite state must declare `initial`, naming
one direct child. The behavior's top-level `initial` names a root. There are at
most eight states in an active path; the existing 32-state/128-transition bounds
still apply. Cycles, missing defaults and initial children outside their parent
are rejected. Flat graphs retain their existing semantics and serialized defaults.

```json
{"initial":"alive","states":[
  {"name":"alive","initial":"patrol","transitions":[
    {"to":"dead","priority":100,"trigger":{"kind":"signal","name":"killed"}}
  ]},
  {"name":"patrol","parent":"alive"},
  {"name":"chase","parent":"alive"},
  {"name":"dead"}
]}
```

`BehaviorState.state` is the active leaf. `hierarchy` records root-to-leaf frames
with independent entry and elapsed clocks. Parent timers continue through sibling
transitions and freeze while paused. All active states contribute transitions:
descending explicit priority first, deeper source second, authored index third.
This lets a high-priority ancestor interrupt its descendants. Decisions identify
the source state; at most one transition occurs per tick.

Initial entry commands run root-to-leaf on the first unpaused tick. A transition
exits leaf-to-ancestor, retains the common prefix outside the transition's source,
and enters toward the destination, following initial children to a leaf. Ancestor
and self transitions are external: their source exits/reenters even when the target
is inside it. Retained ancestor clocks advance; new states start at zero. Entry
and exit commands retain trusted callback/error quarantine semantics. Each graph has one active path. Use the independent region group below for several
paths on one entity; history pseudo-states and same-tick transition loops remain unsupported.

Restore validates active paths, retained clock ordering, transition ownership,
destination descent and decision order. Dormant worlds rebase each entry timestamp
without advancing elapsed timers. `prepare` accepts these fields through the same
original-guard authoring operation.

## Independent state-machine regions

Use `engine.behavior_regions@1` for **1..4 named FSM graphs on the same entity**.
It is exclusive with `engine.behavior@1` and `engine.behavior_tree@1`. Every region
uses the existing flat/hierarchical FSM executor, capability registry and validation;
there is no second scripting language or concurrent callback execution.

```json
{"regions":[
  {"name":"movement","behavior":{"initial":"grounded","states":[
    {"name":"grounded","transitions":[{"to":"airborne","trigger":{"kind":"input","action":"jump"}}]},
    {"name":"airborne"}
  ]}},
  {"name":"action","behavior":{"initial":"idle","states":[
    {"name":"idle","transitions":[{"to":"attacking","trigger":{"kind":"input","action":"attack"}}]},
    {"name":"attacking","transitions":[{"to":"idle","trigger":{"kind":"signal","name":"interrupt"}}]}
  ]}}
]}
```

Register the input actions in the selected factory. Each `behavior` is a complete
ordinary graph, with its own parameters, bindings, initial state and transitions.
State names may repeat across regions. Transitions and parent/default-child links
stay inside their region. Across the group, limits remain **32 states, 128
transitions, 32 parameters and 32 bindings**; the region count does not multiply
these limits. Single FSMs and groups share the 128-owner bound.

Each region has its own active path, elapsed clocks, previous input, parameter
values, decisions and entry/exit history in `engine.behavior_regions_state@1`.
`inspect_behavior_regions` returns these states in authored region order. One
transition per region may run per unpaused tick. Owners run in stable UUID order;
region groups run after single FSM owners and before behavior trees. Within a
group, region callbacks execute in authored order. Later regions can observe
ordinary resource/control writes from earlier callbacks. This is deterministic
serial composition, not simultaneous evaluation or conflict arbitration.

For explicit cross-region interruption, use the registered
`behavior.region_signal` command with text arguments `region` and `name`, or
`emit_behavior_region_signal(world, source_id, target_id, region, name)` from Rust.
Its target must have that region at admission. Delivery uses the existing bounded
signal queue and always occurs next tick, even when the receiving region appears
later in the authored array. An ordinary broadcast or owner-targeted signal goes
to every region on that owner; a region-targeted signal reaches only that named
region. Signals delivered while locally paused/inactive are not retained for resume.
Pending signals retain the existing UUID-not-incarnation semantics; regions do
not turn them into lifetime-safe subscriptions.

`pause_behavior_region` freezes only one region; `pause_behavior_regions` freezes
the group while preserving individual pause flags. `behavior.region_pause`
exposes named-region pause to authored commands (`region` text, `paused` bool).
Local pause and inherited inactivity still sample input edges, preventing a held
button from becoming a fresh press on resume. Global engine pause freezes the
scheduler under its existing input policy. A pause issued during a callback does
not abort that region's current transition; later regions observe the new flags.

Use `set_behavior_region_parameter` or the registered `behavior.region_set_bool`,
`region_set_integer`, `region_set_number`, and `region_set_text` commands. Each
command takes `region`, `name` and the typed `value`; updates validate the target
graph before publication. Ordinary `behavior.set_*` commands still target single
FSM owners. Generic sequence/audio/movement capabilities work from regions using
their own binding tables. Game code owns conflicting writes to shared targets and
any cancellation/compensation for work started by entry commands.

Restore validates ordered region coverage, source hashes, paths, clocks, input
histories and decisions without executing callbacks or replaying entry/exit effects.
Dormant world clocks rebase every region and parent entry timestamp while local
elapsed clocks remain frozen. Graph changes still require a fresh runtime;
checkpoints do not migrate between incompatible sources or simulation builds.

Agent authoring uses `engine behavior` with `action: "prepare_regions"`, the same
scene/entity/original revision/catalog fields as `prepare`, and a complete group
as `candidate`. Inspection includes `behavior_regions` and registered region
controls. Preparation rejects missing actions, unknown regions and invalid bindings
without startup; publication uses the returned guarded operations. Installing a
group does not silently remove an existing FSM/tree.

The existing composition proof now includes a three-region fixture: concurrent
movement/action/status, targeted interruption, exact entry/exit order, independent
and global pause, pending-signal save continuation and dormant restoration.

```sh
cargo test -p engine_features --locked -j2 --test it -- behavior_regions::
node scripts/check-behavior-composition.mjs test-results/NEW-REGION-PROOF
```

See [source-pinned acceptance](../evidence/behavior-regions-acceptance.json). This is simulation
proof, not GPU or device-input acceptance.

## Behavior trees

`engine.behavior_tree@1` is a separate owner, exclusive with an FSM on the same
entity. It uses the same typed scalar parameters, named UUID bindings and registered
command/condition descriptors. The tree has 1..32 named nodes, a `root`, maximum
depth eight, and exactly one parent for every non-root node. Cycles, sharing and
unreachable nodes are rejected; at most 128 tree owners are admitted.

Nodes are explicit tagged objects:

- `sequence` / `selector`: 1..16 ordered `children`. These are memory composites:
  saved cursors resume a running child without reevaluating earlier siblings.
- `reactive_selector`: 1..16 ordered `branches`, each with `conditions` (0..16
  registered pure condition calls, combined with AND) and a `child`. Every running
  tick picks the first eligible branch before any command runs. Empty conditions
  provide an unconditional fallback. A changed choice cancels the displaced subtree
  in authored child order and resets its memory before starting the replacement.
  An unchanged choice retains task clocks. No eligible branch cancels active work
  and returns failure; child failure propagates without trying another branch.
- `reactive_sequence`: a pure prefix of 1..16 `conditions` (AND) and a `child`
  subtree. Rechecks the prefix each tick before resuming the child. A failed prefix
  cancels and resets the running child and returns failure. Use a normal sequence
  as its child for multiple memory tasks after the reactive guards.
- `parallel`: 1..16 ordered `children` and `success:"all"|"any"`. These are
  cooperative serial visits, not threads. Completed children latch. All-policy
  fails on the first failure; any-policy succeeds on the first success, stopping
  that tick's traversal. Otherwise all-policy needs every success and any-policy
  needs every failure to finish. Terminal decisions cancel and reset remaining
  running subtrees before returning; unvisited children remain idle.
- `condition`: one read-only registered `call`; returns success or failure.
- `wait`: a normal behavior `trigger`; returns running until its timer, input,
  signal or prior-tick sequence marker matches.
- `task`: `start`, `tick` and `cancel` command arrays (up to16 each), optional
  `success` and `failure` condition calls, and required `timeout_ticks` (1..216000).
  Start executes once; tick executes on each admitted task sample. Failure takes
  precedence over success. No success condition means immediate success after the
  commands. A waiting task times out with cancellation before another tick command.
- `invert`: one `child`; swaps success/failure and preserves running.
- `repeat`: one `child` and `count` (1..256). Successful iterations reset the child;
  the next iteration begins on the next fixed tick. Failure propagates.

```json
{"root":"work","nodes":{
  "work":{"kind":"sequence","children":["delay","notify"]},
  "delay":{"kind":"wait","trigger":{"kind":"after","ticks":
    {"kind":"literal","value":{"type":"integer","value":30}}}},
  "notify":{"kind":"task","timeout_ticks":1,"start":[
    {"capability":"signal.broadcast","arguments":{"name":
      {"kind":"literal","value":{"type":"text","value":"ready"}}}}
  ]}
}}
```

The scheduler evaluates FSM owners first, then tree owners, each in stable UUID
order, against one shared signal-delivery frame. Commands still queue next-tick
signals. Every node is visited at most once per tick. Completed trees remain
terminal until `restart_behavior_tree`; they do not repeat implicitly.

`inspect_behavior_tree` returns statuses, cursors, task/wait timers, parameters,
input observations and the visited-node trace. `pause_behavior_tree` freezes task
execution while consuming input edges/deliveries. `stop_behavior_tree(world,id,
context)` requires the current fixed-tick context and runs each running task's
cancel list once. Restarting a running tree is rejected until it is stopped.
Parameter changes use `set_behavior_tree_parameter` with complete capability
validation. Existing `behavior.set_*` commands remain FSM controls; project
commands may call the typed tree helper. Callbacks may update tree parameters or
pause; stop/restart cannot reenter evaluation. Errors quarantine the runtime.
Task failure predicates are normal completion; cleanup for interrupted work belongs
in `cancel`. Reactive guards use a single pre-command decision per selector visit;
parameter writes in cancellation cannot retroactively change that decision. Up to
32 unique nodes and 8192 pure guard calls are possible per owner per tick; no loops
revisit a node. Use prior-tick producer conditions for observations.

Tree state is source-bound and fully checkpointed. Restore verifies that parent
cursors and child statuses form a coherent execution frontier, and rejects an
in-progress callback. This establishes state consistency, not proof that arbitrary
trusted callbacks historically ran. Explicit cancellation and timeout are preserved
across saves. Dormancy freezes relative task clocks and rebases producer stamps.

Inspection includes both owner types. Use `action:"prepare_tree"` with the same
scene/entity/document/catalog fields and a complete tree `candidate`; publication
uses the returned ordinary operations. Preparation executes no commands. Replace
an FSM with a tree using an explicit guarded removal/addition transaction; preparation
never silently removes the other authority.

```sh
cargo test -p engine_features --test it --locked -- behavior_hierarchy:: behavior_tree:: behavior::
cargo test -p engine_cli --test it --locked -- behavior::
node scripts/check-behavior-composition.mjs test-results/NEW-COMPOSITION-PROOF
node scripts/check-behavior-reactive.mjs test-results/NEW-REACTIVE-PROOF
```

The engine-only proof compares complete native/Wasm snapshots and checkpoints for
hierarchies, completion, cancellation, timeout, pause, signals and dormant saves.
Both checks reuse the SDK native-dev and release-Wasm caches. Each writes its
native and Wasm results and `report.json` to a fresh directory. Neither creates
a game workspace or an independent build cache.
