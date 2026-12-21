# Input contexts, shared action state and buffered presses

`engine_core::input_contexts::InputContextsPlugin` adds scene-local routing after
physical devices have been mapped to registered logical actions. It is opt-in;
existing applications keep their input behavior. The extension and resource named
`engine.input_contexts@1` expose declarations and saved state through the catalog.

## Install and route

Register actions first, then install declarations:

```rust
use engine_core::input_contexts::{InputContext, InputContextsPlugin};

builder.add_plugin(InputContextsPlugin {
    default_context: "game".into(),
    contexts: vec![
        InputContext {
            name: "game".into(),
            actions: ["move", "confirm", "inventory"].map(str::to_owned).into(),
            modal: false,
            buffer_samples: 6,
        },
        InputContext {
            name: "inventory".into(),
            actions: ["confirm", "inventory"].map(str::to_owned).into(),
            modal: true,
            buffer_samples: 6,
        },
    ],
})?;
```

The default context is the permanent bottom stack entry. In startup, a system or
an `Engine::edited_candidate` operation, call
`world.push_input_context("inventory", owner)` and store the returned `ContextId`
in typed game state. `owner` is an optional incarnation-aware `EntityLifetime`.
`remove_input_context(id)` removes a non-default entry and cancels its buffered
presses. Names cannot be pushed twice concurrently; a new activation gets a new
ID. Removal is idempotent and may target a covered entry.

The last pushed eligible context has priority. It claims its declared actions,
even at zero value. A nonmodal context allows unrelated actions through; a modal
also blocks every lower context. An inactive owner temporarily stops routing;
an expired owner removes its context at the next input boundary. Recreating the
same UUID cannot revive it. Suppression cancels buffered presses for actions that
lose their route. Expired/inactive owners also cancel buffers on paused calls.

Ordinary systems receive the default context's routed `TickContext.input`.
Use `SystemDescriptor::in_input_context("inventory")` for another context's
values. Actions not declared in an eligible context are neutral. The registered
kernel pause action is consumed before routing and remains available regardless
of a modal. Routing is sampled once after deferred commands and time/message
boundaries, before scheduled systems. Stack changes made by systems affect the
next sample, never later systems in the same frame.

A context blocks actions, not simulation. Global player pause still freezes
ordinary systems; paused domain callbacks still receive neutral input. This
primitive does not enable game input while globally paused or change physics dt.
Revision-guarded DOM widget messages remain a separate transport, delivered to
the default context's systems; they are not selectively routed by action name.

## Shared edges and release barriers

`world.action_state(context, action)` returns a shared immutable observation:
`value`, `held`, `just_pressed`, `just_released`, `held_samples` and
`awaiting_release`. Nonzero mapped values count as held, including negative axes;
a sign change without passing through zero is not a new press. First press has
held duration one sample. At fixed 60 Hz, divide samples by 60 for seconds.
These counts do not use scaled time domains.

Every system sees the same edge for the complete accepted sample. Reading an edge
does not consume it. Device key repeat does not create new edges. When a route
changes while its raw action is held, the newly exposed context waits for a zero
sample before accepting that control. This includes returning from a modal and
re-enabling an owned context. For example, closing inventory with Confirm cannot
also trigger gameplay Confirm on the next tick while the key remains held.
A genuinely new press after a prior zero sample is accepted normally.

## Buffering, consumption and bounds

`buffered_presses(context, action)` returns retained `{sample, value}` records.
`take_buffered_press` removes the oldest once; `cancel_buffered_presses` explicitly
clears the queue and returns its previous length. Edges remain observable after
buffer consumption. Game code chooses the single consuming system and what the
press means; no game callback is serialized into the buffer.

`buffer_samples` is the eligibility window, including the press's birth sample.
Zero disables buffering, one retains only the current sample, and six retains
through age five. Expiry advances on admitted gameplay samples. Global pause
freezes buffer age and held duration, clears transient edges, and arms a release
barrier for resumption. Paused neutral host frames do not count as physical
release observations.

Limits: 16 contexts, 128 total action bindings across declarations, eight retained
presses per context/action, windows of 0–600 samples, and 256 KiB of complete saved
routing state. Full buffers reject the new boundary and quarantine the runtime;
there is no silent overwrite or drop. The input-resource update is staged, while
other earlier kernel work follows ordinary fault semantics. Names, actions,
clocks, stack serials, owner generations, scalar ranges and buffer histories are
validated on admission and restore.

## Saves and device capture

Exact checkpoints preserve the stack, ownership, previous raw values/routes,
shared states, release barriers, local sample clock and pending buffers. Restoring
alone neither resamples devices nor regenerates edges. A deterministic replay
continues from the exact saved logical input history, including captures/resets.
The state is scene-local, and does not implicitly follow persistent entities or
transfer between players. Whole-scene archives retain its local clock; it is not
an absolute simulation timestamp to rebase.

Browser device capture is a separate observation. For opted-in runtimes,
`GameHost.clearInput()` schedules one `engine.input_capture_reset@1` message for
the next input sample. Native/custom hosts can use `capture_reset_message()`.
The message has the nil UUID and empty object payload, is validated and consumed
by the kernel, and belongs in captured replay input. On that sample, held device
values are suppressed until release; no synthetic pressed/released edge is
emitted. Previously accepted logical buffers remain available to explicit
consumers. Thus load can preserve an accepted buffered action without treating a
currently held gamepad button as another press.

The shipped host sends this reset after scene/capture replacement, focus loss,
visibility loss and enable/disable transitions. The first post-reset sample is a
baseline: a control already down then must be released. Thirty-one widget edits
may accompany a reset; any remaining queued edit stays pending for the following
sample, preserving the existing 32-message transport bound. Stale keyboard repeat events cannot resurrect keys cleared by the host; a fresh
keydown is required. Legacy runtimes do not receive reset messages. Hosts must still map physical input in Rust and keep
DOM focus/composition as device observations.

## Host channels

A trusted host plugin can reserve up to four nil-entity channels on the same message
lane with `EngineBuilder::register_host_channel(channel, handler)`. Names match
`^engine\.[a-z][a-z0-9_.]*@[1-9][0-9]{0,3}$` (at most 96 bytes), and
`engine.input_capture_reset@1` is reserved. The feature is opt-in: with no channel
registered the catalog has no `host_channels` key, checkpoint bytes are unchanged and
every message behaves as before. Registration is part of catalog identity.

With a channel registered, admission rejects, before any mutation and like an unknown
action, a nil-entity message on an unregistered, unreserved channel that matches the
pattern; a registered-channel message on any other entity; and more than 16
registered-channel messages in one step. Nil-entity messages outside the pattern keep
their old behavior. `InputState::validate` is unchanged: it has no registry and hosts
use it to measure remaining lane capacity.

Immediately after player-input admission and before scope expiry, the kernel removes
registered-channel messages from the lane in lane order and calls each handler once, in
channel-name order, with its own messages and a `HostBoundary { tick, gameplay_admitted }`.
This happens on every step call, including paused calls (`gameplay_admitted: false`,
the tick does not advance), with an empty slice when a channel has nothing. Systems
never see registered-channel messages in `TickContext.input`. Every other message keeps
its position and order, so the capture reset reaches input contexts exactly as before,
with or without a channel registered. A handler error quarantines the runtime like a
system error. `Engine::advance` still delivers messages on its first tick only. See
[platform services](../architecture/platform-services.md#host-channels-on-the-message-lane).

## Verification

```sh
cargo test -p engine_core --test input_contexts --test core_primitives --test time_domains --test deferred_commands --test player_controls --test profiling --locked
node scripts/check-entity-lifecycle.mjs test-results/NEW-INPUT-PROOF --input-contexts
node scripts/check-input-contexts-browser.mjs test-results/NEW-INPUT-BROWSER
```

The engine-only fixture compares eight save points and four-step uninterrupted
versus restored continuations, then exact native/release-Wasm output. Unit tests
cover selective routing, owner expiry/recreation/activation, capture reset, pause,
expiry, cancellation, overflow and malformed state. The browser helper uses real
keyboard events, shipped `GameHost`, actual Rust mapping/routing and localStorage
save/load. It checks a held control across a modal, one-shot buffered consumption,
a stale held gamepad sample after load and a fresh edge after release. Gamepad API
samples are controlled, not physical controller evidence. Every captured browser
operation and full snapshot is replayed exactly by the native fixture.

Run the parity helper first so both fixture binaries are current. It requires
12 GiB free and uses temporary Node bindings. Both helpers reuse SDK caches
and write to separate fresh directories without creating a game project. The
browser helper keeps its web bindings with the evidence. The run does not test
GPU rendering, a physical gamepad or the standalone IndexedDB envelope.
See [recorded acceptance](../evidence/input-contexts-acceptance.json) and
[storage discipline](../guides/build-storage.md).
