# Scene sequences

`engine.sequence@1` coordinates typed property tracks on stable entity UUIDs,
named timeline sections, audio cues, particle bursts, GPU-effect controls, trail controls and gameplay markers. It is
generic engine data; game decisions remain in the game's plugin. Skeletal
animation retains its separate pose and root-motion contracts.

## Discover, prepare and preview

`engine sequence --project ROOT --request request.json`, MCP `engine_sequence`
and `POST /api/sequence` share `Project::sequence`. The same request schema appears
in `engine schema` and focused `engine discover`. All actions require a current
selected application for manifest projects. They never compile, recover a pending
transaction, write a scene or run game startup.

Start with a bounded inspection:

```json
{"action":"inspect","scene":"scenes/main.scene.json","limit":16}
```

The response contains original `document_id`, `document_revision` and
`validation_catalog` guards, registered `target_contracts`, and `entities` with
their current sequence and typed targets. Each target reports its current value,
availability and an ownership or shape rejection reason when applicable. Inspect
an exact entity with `entity_id`. Names are registered contracts, not arbitrary
JSON pointers, labels or ECS indices.

`sequence_owners` identifies existing sequences that already address each target;
`available` describes the target adapter's eligibility, not permission for a
second owner. Candidate validation diagnoses competing sequence owners. Each
entity returns at most 256 target entries and reports `total_targets` and
`targets_truncated`. For a parameter-heavy plugin catalog, set `property` to an
exact registered name to narrow the inspection.

Inspection returns at most 32 entities per page (16 by default). When
`page.truncated` is true, use `page.next_after_entity_id` as `after_entity_id` and
retain the first page's `document_revision` and `validation_catalog`. Paged
inspection rejects changed sources rather than mixing observations. Do not combine
`entity_id` and `after_entity_id`.

Prepare a complete sequence on an existing destination anchor:

```json
{
  "action":"prepare",
  "scene":"scenes/main.scene.json",
  "entity_id":"<sequence owner UUID>",
  "document_revision":"<original document revision>",
  "validation_catalog":"<original catalog>",
  "candidate":{
    "duration_ticks":120,
    "autoplay":true,
    "looped":false,
    "tracks":[{
      "target":{"entity_id":"<target UUID>","property":"<registered property>"},
      "weight":1,
      "keys":[
        {"tick":0,"value":{"type":"scalar","value":0},"easing":"smooth_step"},
        {"tick":120,"value":{"type":"scalar","value":1}}
      ]
    }],
    "sections":{"opening":{"start_tick":0,"end_tick":60}},
    "cues":[{"tick":60,"action":{"kind":"marker","name":"halfway"}}]
  }
}
```

Use a discovered property whose type and bounds admit those key values; scalar
keys are not valid for vector or quaternion targets. Preparation validates the
complete candidate scene against the selected application's registry, including
competing writers, target existence and cue references. It also validates the
complete declared asset closure and persisted scene size. Success returns the
normalized `candidate_component` and exact remove/add `operations`; it does not
publish them.

Apply those operations with the returned original guards through `engine apply`
or `transact`. The existing transaction protocol owns publication, idempotent
retries and undo. Reuse the same request ID and payload for an uncertain retry.
After a confirmed conflict, inspect and reconsider the edit; never substitute
newer guards into an old candidate blindly.

`action:"preview"` accepts the same guards and destination, optional `candidate`,
`ticks` (0–600) and `seed` (unsigned 32-bit). Omitting the candidate previews the
existing authored sequence. The response includes the same publishable operations
plus a descriptor under `preview`:

- `candidate_scene` is the complete validated scene copy.
- `sequence_entity_id`, `ticks` and `seed` select the isolated experiment.
- `document_revision` and `validation_catalog` retain its original authority.
- `executed:false` and `gpu_verified:false` distinguish preparation from execution
  and rendered device evidence.

The browser consumes that descriptor with
`WasmSimulation.sequence_preview(JSON.stringify(candidate_scene), sequence_entity_id,
ticks, seed)`. This creates a detached runtime with the selected application's
registered types and only the sequence's required feature systems. It does not run
game startup, gameplay systems or step the live game. Inspect the returned
simulation using ordinary state and renderer APIs. Load its required assets and
render separately to establish browser evidence. Constructing a normal game
simulation from the candidate is not equivalent to this isolated preview.

The complete scene remains as visual context. All sequence tracks receive their
initial sample, then only the selected sequence plays; other sequence clocks stay
paused. Its cue recipients retain configured mixer music or emitter autoplay.
Unreferenced particle/trail emitters, mixers and legacy audio sources are paused.
GPU emitters named by the selected sequence advance; unrelated GPU phases, batches
and pending requests remain frozen without rewriting their sources. This still
initializes feature state on the detached copy; it does not initialize only the
selected component or mutate the original authored source.

The preview starts at world tick zero. Retained trail history with nonzero
admission, age, emission or birth clocks is rejected; use a source-only authored
scene for a fresh preview. Compatible tick-zero trail state and its generation
remain intact. The preview never clears incompatible sequence or trail state to
make a candidate pass. Its checkpoint binds the requested sequence owner, so
restoring cannot switch selection to another sequence.

Only sequence property tracks move targets in this preview. It does not run rig
solvers, physics or game movement; a frozen target in visual context is not a
preview of solved character motion. Trail sampling runs once after the selected
sequence and uses the resulting transforms.

## Bounds and ownership

A scene admits at most 64 sequences. Each sequence has a duration of 1–216,000
fixed ticks, up to 64 tracks, 4,096 total keys, 128 cues and 32 named sections.
Keys start at tick zero and increase strictly. Values are explicitly tagged
`scalar`, `vec2`, `vec3`, `vec4` or `quaternion`; the registered target validates
their exact type and legal range. Easing belongs to the interval leaving a key:
`linear`, `step`, `ease_in`, `ease_out` or `smooth_step`. Parameterized curves
use objects: `{"back_out": {"overshoot": 1.70158}}`, for example. `back_in`,
`back_in_out` and `spring` are also available; see
[curve parameters and bounds](ui-stylized.md#b-overshoot-and-spring-easing).

Properties have one sequence owner, including paused and completed sequences.
[Runtime property tweens](runtime-tweens.md) share these typed adapters but cannot
replace a sequence owner. Tween completion/cancellation releases its own ownership.
Use parallel tracks in that owner to coordinate entities. Per-track and sequence
weights blend against captured initial values, never against a previous sampled
frame. Physics, rig poses and other feature-owned properties retain their existing
authority; incompatible direct property writers are rejected. A sequence must not
move a physics-owned body or bypass a root-motion consumer.

Audio cues name an existing mixer entity and cue, with optional gain and world
position. Particle cues name an existing emitter entity and burst count, with an
optional world position. Marker cues carry a name. These use the normal audio and
particle intent systems, preserve cue ordering and do not depend on device
completion. The audio and particle guides define their admission and capacity
behavior.

GPU cues use `{"kind":"gpu_particles","entity_id":"<effect UUID>",
"control":{"kind":"burst","count":24}}` as their action. Controls also include
`{"kind":"drain"}`, `{"kind":"stop"}` and `{"kind":"restart"}`. They require
finite emission and use the shared [GPU transport contract](gpu-particles.md#behavior-and-sequence-controls).
Preflight applies the whole ordered batch to candidate queues, including existing
requests and intervening clears, before sampling properties. Births capture only
the final pose at the next real GPU update; forward seek does not create
intermediate births or skipped aging. Suppressed seek emits no GPU controls.

Trail cues select one of five typed controls on an existing
`engine.trail_emitter@1` entity:

```json
{"tick":12,"action":{"kind":"trail","entity_id":"<emitter UUID>","control":"play"}}
```

`control` is `play`, `pause`, `stop`, `restart` or `break`, with the same
[trail control semantics](trails.md#controls-and-source-changes) as Rust and
behavior commands. A trail cue changes playback flags or resets history; it never
records a point. Pausing or finishing the sequence does not implicitly stop the
trail. Author a `stop` cue to drain existing points, or `pause` to freeze their
ages. Cue targets and their sample-target dependencies remain live references,
including while a sequence is paused or completed.

Material program targets use `surface.parameter` and an explicit `parameter`
name. That parameter must already have an authored override on `engine.surface@1`
so its runtime type is unambiguous. Project admission also checks the override
against the immutable program. A missing override is not an invitation to infer
an arbitrary JSON path or mutate the program asset.

## Playback and checkpoints

Game plugins call the public `engine_features` controls before
`features.sequence`:

- `play_sequence(world, owner)` resumes from the current position, or restarts the
  selected interval if already completed; `pause_sequence(world, owner)` holds it.
- `play_sequence_section(world, owner, Some(name))` selects a named interval and
  starts at its beginning. `None` selects the complete duration.
- `set_sequence_weight(world, owner, weight)` changes the 0–1 sequence blend
  strength. It multiplies each track's authored weight.
- `seek_sequence(world, owner, tick, policy)` moves within the selected interval.
  `skip_sequence(world, owner, policy)` samples its end.

`SequenceSeekCues::Suppress` scrubs without sound, particle, GPU, trail or marker cues.
`DeliverForward` delivers the open/closed interval `(old_tick, destination_tick]`
and rejects a backwards seek. Normal entry cues, including tick-zero cues, are
deferred to the first playing fixed tick. Looping delivers the end before the
next start. Same-tick cues preserve their authored array order. Target property
values are sampled before delivering cues, so an effect born on a moving entity
uses the sequence's current frame.

Separate sequence owners execute in stable UUID order. A forward seek preflights
the full crossed particle-cue batch, including already queued requests; more than
32 pending bursts or 8,192 requested particles is rejected before sampling or
emitting cues. Use suppressed scrubbing or deliver smaller ranges across ticks.

Trail restart capacity is also checked across the complete cue batch before
property writes. Every restart increments an existing state's generation; the
first restart of an emitter without state creates generation zero. Multiple
same-tick controls retain authored order, including end-before-start cues at a
loop boundary.

A forward seek can deliver trail controls at several sequence positions, but
only the next actual trail update records the final solved pose. It does not
invent intermediate samples or age history by the skipped range. Suppressed
scrubbing does not add a break or reset trail history; an author must request
that explicitly. Later controls in the normal schedule take precedence, so a
sequence play cue can resume a trail paused by an earlier behavior command.

These queue checks do not make every runtime helper transactional. A typed plugin
setter or a particle birth frame can fail after earlier track writes or cues.
Scheduled game systems must propagate helper errors with `?`, allowing the engine
to quarantine the runtime; never catch such an error and continue the same world.
For an atomic interactive control, use
`Engine::edited_candidate(|world| seek_sequence(world, owner, tick, policy))`
and propagate the result. A rejected candidate leaves the original engine intact.

### Consume gameplay cues

Read `last_sequence_cues(world)` in a game system scheduled after
`features.sequence`. Its checkpointed `SequenceCueFrame` resource,
`engine.sequence_cues@1`, retains ordered typed deliveries containing `owner`,
`cue_index`, `sequence_tick`, `cycle` and the complete cue `action`. Select marker
actions to drive gameplay; audio, CPU/GPU particle and trail actions have already entered
their normal consumers and must not be dispatched a second time. Saved cue frames
are historical receipts: restore does not replay them or require their past
targets to remain alive once the authored references have been removed.

Only consume a frame when `frame.tick == world.tick()` inside a scheduled system.
The frame records the producer tick; after a completed engine step, observation
sees `frame.tick == engine.tick() - 1` for a frame produced by that step. A frame
may remain from an earlier tick when no new cues were delivered, so its presence
alone is not a new delivery. Each game consumer owns its own scheduling policy;
reading the frame does not drain it.

The cue frame is a scene-scoped resource. Base-scene travel resets it, while
closed persistent entity groups retain their sequence/trail playback components.
Additive layer removal retains the frame as history. Neither path replays saved
cue actions; read-only transition preparation changes neither state nor receipts.

The shared frame admits at most 16,384 deliveries per producer tick, including
explicit seeks and normal playback across all sequences. Delivery batches check
the remaining capacity before execution and reject overflow explicitly. The
small, rolling `world.events()` history remains diagnostic output and can evict
early events within a busy tick; it is not the authoritative gameplay cue stream.

`engine.sequence_state@1` stores the source hash, clock, selected section, loop
count, sequence weight, once-captured track bases and cue-delivery counters.
Pause and completion retain property ownership and sampled output. Changing the
source beneath an existing playback state is rejected rather than silently
reinterpreting those captured values. Restore validates the source binding and
exact resampled output without running startup or replaying past cues. These
clocks and controls run in Rust at fixed simulation ticks; browser frame timing
does not affect sequence state.

## Register plugin targets

Plugins extend `SequenceTargetRegistry::builtin()` with typed
`SequenceTargetAdapter::component` adapters, then install that registry **before**
adding `FeaturesPlugin` or the focused `TweenPlugin`. `PropertyTargetsPlugin`
preserves an already installed custom registry and does not install playback.
Register the destination component first. The adapter
receives the actual Rust component type, validates a cloned candidate, and only
then publishes a write. No generic JSON setter is exposed.

For a registered `Charge` component with scalar `amount`, the adapter is:

```rust
use engine_features::sequence_targets::{
    SequenceTargetAdapter, SequenceTargetDescriptor, SequenceTargetRegistry,
    SequenceValue, SequenceValueType,
};

let mut targets = SequenceTargetRegistry::builtin();
targets.register(SequenceTargetAdapter::component::<Charge>(
    SequenceTargetDescriptor {
        property: "game.charge.amount".into(),
        component: "game.charge@1".into(),
        value_types: vec![SequenceValueType::Scalar],
        parameter: false,
        bounds: Some([0.0, 1.0]),
        write_paths: vec!["/amount".into()],
        description: "Normalized charge amount".into(),
    },
    |charge, _| Ok(SequenceValue::Scalar(charge.amount)),
    |charge, _, value| {
        let SequenceValue::Scalar(amount) = value else {
            return Err("Charge requires a scalar".into());
        };
        charge.amount = *amount;
        Ok(())
    },
    validate_charge,
    |_scene, _target| Ok(()),
))?;
targets.install(builder)?;
builder.add_plugin(engine_features::FeaturesPlugin)?;
```

`validate_charge` is the same whole-component validator used by component
registration. Replace the final ownership callback when another system owns this
property. `write_paths` declares every component-relative JSON pointer the setter
can change. Parameterized adapters append the escaped parameter name to each path.
Aliases and overlapping parent/child writes conflict even when their registered
property names differ. Trusted Rust setters must honor their declaration.

Target descriptors enter both authoring and runtime catalog identity. A changed
contract invalidates old guards and incompatible checkpoints. As with systems,
changes to callback behavior must change the compiled application identity or a
versioned declaration; descriptors are not a hash of executable code. Registry
services are immutable code shared by worlds, while all playback values stay in
serializable components.

## Verification

`cargo test -p engine_cli --test it --locked -- sequence:: discovery::` covers shared
CLI/HTTP/MCP behavior, bounded discovery, ownership and type diagnostics, original
guard conflicts, dependency checks, read-only preparation, publication retries
and undo. Runtime tests and exact native/Wasm conformance establish playback and
checkpoint behavior. A preview descriptor alone does not establish those results
or browser rendering.

The focused engine checks are:

```sh
cargo test -p engine_core --test extensions --locked
cargo test -p engine_features --test it --locked -- sequence:: sequence_targets:: sequence_trails::
cargo test -p engine_runtime --test it --locked -- sequence_preview:: sequence_trails_preview:: scene_layers_sequence_trails::
node crates/engine_features/examples/verify_sequence.mjs
```

The conformance fixture compares complete output, including a plugin-defined
typed target, cue receipts and saved continuation. After rebuilding the native
CLI and Wasm, use `scripts/serve-render-capabilities.py --port 4192 --web web`
and the `/sequence-capabilities.html` fixture with `backend=webgpu` and
`backend=webgl`. It verifies rendered property changes, DOM UI, ordered intent and
checkpoint continuation without creating an audio device.

Trail cue rendering uses a separate fixture. With matching native CLI and Wasm
builds, regenerate its Rust observations and run both backends:

```sh
node crates/engine_features/examples/verify_trails.mjs
node scripts/check-trails-browser.mjs --output test-results/NEW-SEQUENCE-TRAIL-RUN
```

This checks sequence-controlled start/pause/break/drain/restart pixels, isolated
preview phases and restored rendering against the fresh Rust fixture. The older
`sequence-capabilities.html` property fixture does not establish this trail scope.
See the [script prerequisites](../../scripts/README.md#trails-and-ribbon-effects).

Recorded build hashes, commands, browser scope and known limits are in
[sequence acceptance](../evidence/sequences-acceptance.json).
