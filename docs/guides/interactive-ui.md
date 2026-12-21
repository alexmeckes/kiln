# Wire an interactive game panel

Use the existing [Workshop fixture](../../examples/workshop-game/README.md) for a
complete example of a timed action, changing button state, an animated modal and
saved continuation. Its game policy lives in
[`game/src/panel.rs`](../../examples/workshop-game/game/src/panel.rs); the engine
supplies the primitives below. This is an example composition, not an installed
recipe or a new UI framework.

| Responsibility              | Existing primitive                                             | Workshop use                                                  |
| --------------------------- | -------------------------------------------------------------- | ------------------------------------------------------------- |
| Action delivery             | `UiElement.action` and registered logical actions              | Focus, open guide and close guide                             |
| Cooldown and saved progress | [Time domains and timers](../architecture/time-domains.md)                     | Existing Focus active/recharge timers                         |
| Ready/disabled appearance   | [Named themes and styles](../reference/ui-visuals.md#reusable-named-styles) | Saved `attention` and `disabled` flags; current button label  |
| Text from game state        | [Resource bindings](../reference/ui.md#hud-bindings-and-edge-anchors)       | Focus status and remaining time                               |
| Panel movement              | [Runtime tweens](../reference/runtime-tweens.md) targeting `ui.offset`      | Saved entry/exit motion without rewriting layout rectangles   |
| Focus and covered input     | [UI focus scopes](../reference/ui-focus.md)                                 | Visible modal owns input and declares a default Close control |
| Responsive geometry         | [UI layout](../reference/ui.md)                                             | One authored panel checked in portrait and landscape          |

## Ordering and ownership

Register game actions and saved state before authoring their scene wiring. With
a stale paired build, use [native authoring](native-authoring.md) to compile the
game, discover its current catalog and publish against original scene/context
guards before compiling Wasm.

The game owns eligibility: check cooldown/completion when accepting an action,
then derive the button's disabled flag and label from that same state. Disabling
a style blocks device activation of that element; it does not prohibit a plugin
or scenario from submitting the named action directly.

Run panel controls before `features.tweens` and `features.ui_widgets`. Set logical
visibility before shared routing admits widget input. Keep the modal visible
through its closing tween; hiding it when Close is first pressed would release
the input boundary while the panel is still leaving. Store the tween ticket in
game state, use `Replace` to reverse an in-progress motion from its sampled value,
and hide only after that ticket stops owning work. Missing tween observations
mean no retained work, not a durable completion receipt.

Run visual synchronization after gameplay changes and before `features.ui`.
Use `ui.offset` for layout-owned elements; do not animate their solved rectangles.
The modal does not pause gameplay clocks. Workshop deliberately lets its cooldown
continue and separately blocks its own aim/launch/Focus policy while the guide is
open. Hosts also suppress physical gameplay input under a modal. While running,
Escape is consumed and pulses the modal's `back_action` if it has one ([UI focus](../reference/ui-focus.md#shared-routing)); the game's action owns dismissal. The native host
reserves Escape to resume a paused game, including a load with an open modal,
without dismissing that modal.

## Saves and verification

Save logical visibility, the current animation ticket and game timers through
registered state. A load resumes their recorded progress. Device focus, held
pointer capture and composition history are transient: the restored modal
resolves its default focus rather than restoring an old DOM/native handle.
Overlap diagnostics use the resulting modal eligibility: covered background
controls are excluded, but overlapping controls inside the active modal are
still reported.

The fixture's declared `interactive-panel` scenario checks UI state at input
boundaries and saves midway through entry during recharge. Its Rust regression
also covers reopening and reversing a closing tween after restoration.

Assert against the live report's typed values. UI reports expose `f32` color
channels widened to JSON numbers, so authored `0.08` is observed as
`0.07999999821186066`. Workshop's generator derives exact color expectations
with an `f32` round trip. Do not round observed reports or weaken complete
native/Wasm comparisons to hide a mismatch.

Run the existing project's iteration verifier for complete native/Wasm state and
save continuation. Then use its
[`check-interactive-ui.mjs`](../../examples/workshop-game/tools/check-interactive-ui.mjs)
against a current development service for real browser mouse/keyboard input,
focus, layout, IndexedDB reload and both GPU backends. Native device execution
is a separate check; neither headless parity nor a browser screenshot proves it.
