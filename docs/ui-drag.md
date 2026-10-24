# Shared UI drag and drop

Drag sources and drop targets are explicit UI components. The engine recognizes
and validates gestures; game code decides whether an admitted drop transfers an
item, rearranges a card, or performs another action. It never edits an inventory
or moves the dragged entity automatically.

Discover `engine.ui_drag_source@1` and `engine.ui_drop_target@1` with
`engine discover`, then author them through ordinary guarded scene operations.
Both require `engine.ui@1`.

```json
{
  "engine.ui_drag_source@1": {
    "payload": { "kind": "item", "value": "map" },
    "threshold": 8,
    "disabled": false
  }
}
```

```json
{
  "engine.ui_drop_target@1": {
    "accepts": ["item"],
    "disabled": false
  }
}
```

A payload kind contains 1–96 ASCII letters, digits, dots, underscores or hyphens.
Its value contains at most 1024 UTF-8 bytes and no control characters. Targets
accept 1–16 unique kinds; thresholds are finite CSS-pixel distances from 0 to 128.
One drag owns one pointer at a time. Collection targets can opt into
`item_axis: "horizontal" | "vertical"` to sample an individual destination and
before/onto/after placement. See [item destinations](ui-collections.md#dropping-onto-items)
for source guards, same-collection drops and empty-container behavior.

Payloads have an explicit kind and bounded string value. Values are opaque game
data, not implicit entity references. Source pointer ownership cannot overlap
with click actions, other form widgets, or virtual hold/stick controls on the same
entity. A [virtualized collection](ui-collections.md#dragging-items) is an explicit
exception: its cells share the recognizer, select below the threshold, and emit
stable item IDs with collection source hashes when dragged. A drop target declares supported payload kinds; game-specific permission
and transfer rules still belong in the game plugin.

Visible, enabled drag sources participate in shared keyboard/controller focus,
including scope defaults and restoration. Pointer or touch capture focuses its
source when it belongs to the active keyboard scope. Hidden, fully clipped,
disabled or out-of-scope sources cannot receive
focus. Focus only changes device observation and focused styling: Enter, Space
and controller activation do not synthesize a click, drop or game action.
Drag gestures still require a pointer; keyboard drag and tooltip/inspection
content are not supplied by this component.

## Device recognition and simulation admission

The same Rust recognizer serves native input and the Wasm browser adapter. It
uses shared layout rectangles, clipping, modal routing, and entity lifetimes.
The pointer must cross the source's distance threshold before a drag starts.
Pointer movement does not move authored geometry. Hosts may use the transient
observation to draw their own drag feedback.

Start, move, drop, and cancel are ordered semantic input messages. They commit
at a fixed tick, with source revision and source/target incarnation checks.
Admission rechecks current declarations, visibility, disabled state and modal
membership. Hit geometry and clipping belong to the sampled layout observation;
the tick does not reconstruct a host viewport or scroll position. A target disappearing between pointer release and the tick cannot
receive the drop. Repeating an already admitted revision cannot apply it again.

Game systems read `UiDragEvents` (`engine.ui_drag_events@1`) after
`features.ui_drag` in the schedule, checking `events.tick == context.tick`.
Scope-changing systems that must block a queued drop run before
`features.ui_drag`. These are explicit current-tick observations, not the diagnostic
event ring and not an unbounded history. The engine reports input admission;
game code must still validate its own operation before applying effects.

## Cancellation, saves and replay

Removing, disabling, hiding or recreating a source invalidates its capture.
Modal changes and focus loss cancel affected gestures. A removed or recreated
source releases device capture, but its expired incarnation cannot publish a
runtime cancellation into the replacement. Same-incarnation hidden/modal
cancellation can still be delivered. A drop outside an eligible
target, or onto a target accepting another kind, does not become an accepted drop.

Device pointer capture and queued host input are transient. Loading a save or
replacing a session discards them; an old pointer release cannot affect the new
runtime. Source revisions and admitted event observations are checkpoint state.
Replay supplies the recorded semantic input messages to the same fixed-tick
admission path, without reconstructing physical mouse or touch ownership.

## Verification

`examples/ui-drag.scene.json` contains one draggable item, two typed targets and
an initially inactive modal. It has no game rules. The repeatable native/Wasm
oracle and real browser check reuse the SDK build and write a fresh evidence
directory; they do not create another game or compiler cache.

```sh
cargo build -p engine_runtime --example ui_drag --locked -j 2
node scripts/check-ui-drag.mjs test-results/NEW_DRAG
node scripts/check-ui-drag-browser.mjs --proof test-results/NEW_DRAG --output test-results/NEW_BROWSER
```

Rebuild the matching SDK CLI and browser Wasm first. The oracle compares full
checkpoints and shared recognition, including save continuation and repeated
input rejection. Browser checks exercise real pointer input on WebGPU/WebGL;
focus-loss injection is a separate adapter check. The native player fixture
also checks its device adapter and compares recorded state with Wasm. Mobile
regressions exercise existing virtual controls, lifecycle and saves on emulators;
they do not establish OS drag-gesture coverage or physical-phone performance.

The [acceptance record](ui-drag-acceptance.json) pins the checked sources and
evidence. Native window acceptance remains pending while the Mac is locked.

The [inventory composition trial](ui-inventory-trial.md) shows fixture-owned
equipment decisions, confirmation and saves composed from these primitives.

Custom hosts call `ui_drag_transition` (full layout) or
`ui_drag_observation_transition` (compact observation). Preserve message order
and reserve bounded capacity for terminal cancellation. `Synchronize` acknowledges
fresh runtime revisions only after queued input has committed and a new layout
has been observed; never acknowledge against the old report immediately after
draining a queue. `Cancel` ends same-runtime ownership; load/session replacement
instead discards both `UiDragState` and pending input.

Keep the messages from **every** transition, including `Move`, in order. A move
crossing the threshold emits `Start`; discarding that output and submitting only
the later `Drop` loses its prerequisite revision, so admission correctly rejects
it. A test can also use `Down` followed by a distant `Up`: that release emits both
start and drop messages. Supply the whole returned message list rather than
constructing a drop from its last element. The
[collection composition trial](ui-inventory-trial.md#collection-composition-trial)
exercises this path with fixture-owned equipment and rearrangement rules.
