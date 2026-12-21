# Guarded trail authoring

`engine trails --project ROOT --request request.json`, MCP `engine_trails`, and
`POST /api/trails` share one `Project::trails` implementation. Discover its exact
request contract with `engine schema` (`trails_schema`), or send this request to
`engine discover --project ROOT --request REQUEST.json`:

```json
{"operation":"get","kind":"operation","name":"trails"}
```

The emitter and preview schemas come from the same Rust providers as runtime
validation. The selected application must already be current.

Inspect an existing scene to obtain its original `document_revision`,
`validation_catalog` and emitter sources. Inspection can omit `emitter` to list
all authored emitters. It runs no game startup and does not compile a stale game.

```json
{"action":"inspect","scene":"scenes/main.scene.json"}
```

Prepare a complete emitter on an existing destination entity. Include the exact
original guards and an `emitter` UUID. `candidate` uses the registered
`engine.trail_emitter@1` schema. Omitted component fields take the
[documented source defaults](../reference/trails.md#authored-source); the response returns the
complete normalized component.

```json
{
  "action":"prepare",
  "scene":"scenes/main.scene.json",
  "emitter":"98010000-0000-4000-8000-000000000001",
  "document_revision":"ORIGINAL_DOCUMENT_REVISION",
  "validation_catalog":"ORIGINAL_VALIDATION_CATALOG",
  "candidate":{
    "capacity":64,
    "autoplay":false,
    "space":"world",
    "dimension":"xy",
    "sample_target":"98010000-0000-4000-8000-000000000002"
  }
}
```

Both owner and sample target need valid transforms. The complete selected game
registry admits the candidate scene, including unrelated game constraints,
entity dependencies, asset references and persisted byte limits. Preparation
returns exact component operations and writes nothing. Use ordinary `engine apply`
or a project transaction to publish those operations with the returned original
guards. Repeating the same successful apply request retains normal idempotency.
A conflict means reconsidering the candidate against a new observation.

These operations prepare authored sources; they do not invoke live playback
controls. If the authored scene already contains `engine.trail_state@1`, a source
change that no longer matches that retained state is rejected before preview
isolation. Preparation never silently drops history or restarts an emitter. A
live runtime edit must change the source and call `restart_trail` together, as
defined by the [runtime contract](../reference/trails.md#controls-and-source-changes).

Preview requires the same guards even without a candidate. It can preview an
existing emitter or a complete replacement. A replacement may also add an emitter
to an existing destination entity. Its `preview` object contains `ticks` (0–600),
optional Rust-sampled motion, and optional sorted `break_ticks`. Omitted fields
default to `ticks: 60`, `motion: null` and `break_ticks: []`.

```json
{
  "action":"preview",
  "scene":"scenes/main.scene.json",
  "emitter":"98010000-0000-4000-8000-000000000001",
  "document_revision":"ORIGINAL_DOCUMENT_REVISION",
  "validation_catalog":"ORIGINAL_VALIDATION_CATALOG",
  "preview":{
    "ticks":60,
    "motion":{"keys":[
      {"tick":0,"local_translation":[0,0,0]},
      {"tick":30,"local_translation":[2,1,0]},
      {"tick":60,"local_translation":[4,0,0]}
    ]},
    "break_ticks":[31]
  }
}
```

Motion drives the target's local translation, or the owner if no target is set.
Rotation and scale remain authored. Local trails need a distinct moving target
for a useful relative-motion preview. A stationary source can correctly produce
only a single point and no ribbon.

Only the detached preview enables autoplay. The returned `candidate_component`
and `operations` retain the authored autoplay setting and contain no preview
motion. The result includes the detached scene, complete request/identity,
final history, immutable render strips and peak counts. No game callbacks or
live world are stepped, and source locks are released before isolated execution.
The browser `preview_trails_json` binding uses this same Rust preview; drawing its
strips cannot advance the trail clock.

Use [sequence preparation](../reference/sequences.md#discover-prepare-and-preview) to author
trail timing alongside property tracks, audio and particles. Its typed `trail`
cues use the emitter UUID and a `play`, `pause`, `stop`, `restart` or `break`
control. Sequence preview retains complete scene context and rejects nonzero
saved trail clocks; it does not use this page's isolated motion stimulus.

See [trail runtime and rendering](../reference/trails.md) for pause/drain/restart semantics,
world/local ownership, save invariants and rendering limits.
