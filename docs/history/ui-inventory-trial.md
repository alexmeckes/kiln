# Inventory authoring trial

The small inventory/equipment composition reuses
[`examples/ui-drag.scene.json`](../../examples/ui-drag.scene.json) without changing its
accepted source. The additive candidate lives in the
[fixture helper](../../crates/engine_runtime/examples/support/inventory_trial.rs);
its inventory rules and typed saved resource are fixture code, outside the engine.
The [oracle](../../crates/engine_runtime/examples/ui_inventory_trial.rs) compiles the
same factory for native and Wasm, using the SDK's existing `target` directory.
No independent game, worktree or private Cargo cache is created.

## Collection composition trial

The follow-up fresh Sol trial adds a compact Bag/Hand variant to the same
`ui_inventory_trial` oracle. Its
[fixture-only policy](../../crates/engine_runtime/examples/support/inventory_collection_trial.rs)
uses two collection owners and 40 stable item IDs. The Bag accepts before/after
item destinations; the empty Hand accepts a whole-entity drop. Only the sword can
be equipped. Returning it to the Bag appends it by explicit fixture policy, and
dropping onto a Bag item without before/after placement does not rearrange it.
The engine owns recognition and admission; the fixture owns possession and order.

The trial exposed two authoring gaps:

1. **Runtime source publication was documented only for external callers.**
   `Engine::edited_candidate` is unavailable inside an `EngineWorld` system.
   The [collection guide](../reference/ui-collections.md#changing-the-source) now distinguishes
   external candidate edits from scheduled projection. The fixture prepares every
   changed widget/state pair and validates its proposed inventory before writing
   either container. It skips unchanged collections and explicitly runs after
   widget input and drag admission, before UI projection.
2. **A custom drag harness can accidentally discard required messages.** The first
   attempt threw away the `Start` emitted by `Move`, then submitted only the
   release. The engine correctly rejected the missing revision. The
   [drag guide](../reference/ui-drag.md#verification) now explains ordered transition output;
   this fixture submits the complete start/drop output from a distant release.

The existing primitives were sufficient for this composition. There is no new
inventory subsystem or automatic transfer policy. The repeatable check below
compares the full native/Wasm result, including the added collection cases and
saved continuation. Its temporary bindgen package is now removed in `finally`,
including after failed comparisons; JSON evidence and binary/source hashes remain.

This is deterministic simulation and authoring evidence. It does not establish
physical pointer behavior, native window execution, or browser execution of the
custom inventory factory. The separate collection browser fixture checks the
shared pointer/wheel contracts; native acceptance remains a separate gate.

The recorded trial interval began at 2026-10-24 09:55:56 UTC, after initial
documentation reading. First full parity passed at 09:59:51 UTC: 3 minutes
55 seconds with a warm SDK cache and parent review assistance. This is one
assisted authoring observation, not a cold-build or autonomous-agent benchmark.
Eight new collection cases run alongside the original nine inventory cases and
20 popup cases. A negative case exhausts the Hand revision and proves failed
second-owner preparation leaves the Bag and inventory untouched. The final
source was rebuilt and compared after a Clippy correction; the
[acceptance record](../evidence/ui-inventory-composition-acceptance.json) pins that result.

## Original composition

The panel contains Sword and Potion sources, a Hand target, item details,
Inspect buttons, Unequip, and an Equip/Cancel modal. The engine admits typed drops;
the fixture validates source UUID, payload, possession and slot policy. A sword
drop creates a pending transfer; confirmation applies it once. A potion is an
engine-admitted item drop which game policy rejects. Equipment, pending intent,
inspection and transfer count are serializable Rust state. Modal game policy
independently rejects covered actions even when a trusted scenario bypasses host
routing.

## Fresh-author observations

The trial began with `AGENTS.md`, `docs/guides/agent-quickstart.md`, implementation status,
the UI domain contract and focused discovery. The first captured timestamp was
2026-10-24 03:34:20 UTC. Eight initial public calls covered two catalog searches,
five exact descriptors and the existing fixture's source-only inspection. The
first two discovery calls each completed in about 0.13 seconds; no application
build or startup was needed. Requests and responses are retained in
`.engine/scratch/ui-inventory-trial/` and
`.engine/evidence/ui-inventory-trial/` for this checkout.

Actual friction, in order of consequence:

1. **Draggable items were excluded from keyboard focus.** Drag recognition marked
   an element interactive after focus order/routing had already been computed.
   The browser's pointer-down focus request therefore also failed. The parent
   investigation reproduced this with real browser keyboard Tab before the fix:
   `test-results/ui-inventory-20261023/focus-before/report.json` reports
   `Drag source missing from Tab order`, with null focus. The repair includes
   enabled visible drag sources in shared focus resolution and focuses native
   drag sources on pointer-down. It does not invent keyboard drag or equip rules.
   The composition oracle explicitly requires the sword source in focus order.
2. **The initial trial lacked a shared tooltip contract.** Focused discovery with
   `{"operation":"list","search":"tooltip","limit":10}` returned
   `matched_count:0`. The first panel used explicit Inspect buttons and a details
   region. The follow-up adds [anchored popups and tooltips](../reference/ui-popups.md), including
   shared hover/focus delay, edge placement, modal eligibility and lifetime resets.
   Sword and Potion descriptions remain fixture data; the engine owns no item or
   equipment rules. The original discovery evidence describes the earlier build.
3. **Scratch scenes are outside Project operations.** The quickstart recommends
   `.engine/scratch/` for request drafts. Attempting source-only Project inspection
   of the composed scene there returned `reserved_path`, message
   `Hidden project paths are not exposed`. Direct `engine check` of the candidate
   succeeded with no diagnostics. The original fixture was not changed. Request
   drafts belong in scratch; a persistent authored scene needs an ordinary source
   path and original revision/catalog guards. This failure is not a gameplay bug.
4. The broad substring search `search:"ui"` also matches descriptions such as
   “requires”, yielding 56 components and a cursor after the first 40 rows. Exact
   component names or `search:"engine.ui"` avoid this extra browsing.

## Reproduction

The browser popup phases use the SDK's bundled `dash` action as a focusable
placeholder. Enable `bundled-arena` on both fixture builds to match the SDK
browser factory. Without it, startup rejects the unregistered action. This
setting applies to the test fixture only. Run the builds serially using the
existing SDK cache.

```sh
cargo build -p engine_runtime --example ui_inventory_trial --features bundled-arena --locked -j 2
cargo build -p engine_runtime --example ui_inventory_trial --features bundled-arena --target wasm32-unknown-unknown --release --locked -j 2
node scripts/check-ui-inventory-trial.mjs test-results/NEW_INVENTORY_TRIAL
```

The checker invokes the native oracle, binds the matching Wasm example with the
pinned `.tools/bin/wasm-bindgen`, and compares the **complete** JSON results,
including saved checkpoints. It never runs Cargo. It creates a fresh evidence
directory with native/Wasm results, artifact hashes, timings and `report.json`.
The SDK's default Wasm cannot restore this custom fixture factory's catalog;
substituting it would invalidate the comparison.

The extended oracle also produces `popup_cases` and default-factory
`browser_popups` phases. The latter deliberately omit custom inventory behavior,
so the SDK browser can exercise actual pointer/focus, placement and load/reset
without pretending to run the fixture's item rules. After rebuilding the SDK
CLI and browser Wasm together, run:

```sh
node scripts/check-ui-popup-browser.mjs --proof test-results/NEW_INVENTORY_TRIAL --output test-results/NEW_POPUP_BROWSER
```

The browser check covers WebGPU and WebGL and retains screenshots. It is separate
from exact custom-factory conformance and native window acceptance.

The original nine cases cover focus eligibility, explicit inspection, incompatible item policy,
typed target rejection, modal cancellation, exactly-once confirmation and pending
save continuation, equipped save restoration, modal interruption of an active
gesture, and rejection of a queued drop after source destruction/recreation.
The native build completed on its first compile in 53.17 seconds; the matching
release Wasm build completed on its first compile in 150.09 seconds. The retained
check at `test-results/ui-inventory-20261023/trial/report.json` passed all nine
cases with complete native/Wasm result and checkpoint equality. Oracle execution
took 250.52 ms native and 206.14 ms Wasm. The comparison finished at
2026-10-24 03:41:56 UTC, about 7 minutes 36 seconds after the first captured
timestamp, including discovery, composition, concurrent review and both builds.
These are one observed warm-cache trial, not general build/performance claims.

The load case resets `UiDragState` as required by the host contract and proves
that an old release then emits no message. This is a **contract simulation**, not
an actual host load test. Existing drag browser acceptance owns real pointer and
save/load capture reset; focus browser acceptance owns browser Tab and modal
routing. This oracle adds fixture rule/save composition evidence. It does not
establish native window execution, physical tooltip behavior, keyboard dragging,
or cross-GPU rendering equality.

## Original visual composition review

The 800×600 panel and open-modal previews passed a small browser review in Chrome
155.0.8059.85. Native authored `ui-layout` reports supplied the geometry to the
actual `GameHostUi` renderer. All visible DOM rectangles matched those reports,
and text fit without clipping. The title, item labels, details and confirmation
controls were readable; no fixture layout change was needed. Screenshots and
the retained local preview harness are under
`test-results/ui-inventory-20261023/visual/` (`panel.png`, `modal.png`,
`report.json`, `review.json`, `preview.mjs`).

The modal deliberately covers two background controls. Only those exact
`ui_interactive_overlap` pairs are allowed by the check; routing must mark both
covered controls noninteractive/ineligible and reserve focus for Equip/Cancel.
The initial overly strict zero-diagnostics expectation is recorded in
`harness-refinement.json`. The default SDK Wasm supplies only its read-only focus
helper in this preview. It does not run the custom inventory factory, exercise
game input/saves, or establish GPU backend acceptance. Wasm/wrapper bytes are
frozen before serving so a concurrent SDK rebuild cannot change their identity.
