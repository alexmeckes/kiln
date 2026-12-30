# Select scenario feedback

Use `engine scenario --project ROOT --request REQUEST.json`, MCP `engine_scenario`
or HTTP `POST /api/scenario`. All three share the same execution and response
selection. This is an observation primitive; agents choose edits, assertions and
follow-up checks.

Without a selection, requests return the complete result. On the CLI,
`kiln scenario --compact` and `kiln feedback --compact` default each request
to bounded evidence, including every case of a batch. The flag works before
or after the command. Explicit `response` settings take precedence. Use
`--compact-json` to minify without changing selection, or set
`"response":{"mode":"full"}` for snapshots, the catalog and exact saves.
The optional batch setting `compact_passing` further collapses successful cases.
MCP and HTTP clients can select the same compact format in the request.

For an exact save, use the full response and preserve the original JSON
text of `continuation.save`. A JavaScript parse and stringify round trip can
turn a floating-point script parameter such as `0.0` into `0`. When replaying
in the web player, pass the save text directly to `saved_candidate`.

Each scenario needs 1–128 assertions, even when selecting extra fields with
`response.paths`. To read a value without predicting it, use
`{"op":"exists","path":"/resources/engine.script_state@1/globals/hp"}`
in the `assertions` array. Read `actual` on the returned assertion. An
existence check establishes that the field is present. Check its value with
`eq` or a comparison when writing a regression.

`kiln test --compact` selects bounded results for **every** declared test,
including failures and cases that normally return a full snapshot. It keeps
authored compact paths. Scripted projects return the evidence under
`result.cases[].result` and compiled projects under `result.tests[].result`.
Use `kiln test --compact-json` to keep each test's original response choice.

```json
{
  "path": "scenes/main.scene.json",
  "ticks": 30,
  "seed": 17,
  "checkpoint_at": 15,
  "assertions": [
    { "path": "/tick", "op": "eq", "value": 30 },
    { "path": "/fault", "op": "eq", "value": null }
  ],
  "response": {
    "mode": "compact",
    "paths": ["/tick", "/fault", "/resources/my_game.state@1/score"]
  }
}
```

Replace the example game-resource pointer with a registered resource in your game.
Paths address the final generic snapshot, including `/active/...` for world
sessions. Up to 32 JSON pointers of at most 1,024 UTF-8 bytes are allowed, with
standard `~0` and `~1` escapes. An empty pointer selects the entire snapshot and
will normally exceed the individual detail budget. Invalid pointers or bounds
reject before startup; unknown paths are valid observations with `exists:false`.

Use `eq` or `ne` for equality and `lt`, `lte`, `gt` or `gte` for ordering.
`contains` checks for an array member or a substring. Give each comparison
one literal `value` or a second JSON pointer in `other`. Both pointers must
resolve in the same snapshot, even for `ne`. For example, this assertion
checks a live counter against its limit.

```json
{ "path": "/resources/my_game.state@1/score", "op": "lte", "other": "/resources/my_game.state@1/limit" }
```

Use `exists` to test presence or absence. It accepts an optional boolean
`value` that defaults to `true` and rejects `other`.

Add `"numeric": "big"` to an equality or ordering assertion to compare
[big numbers](../reference/big-numbers.md) beyond JSON's 2^53 limit.

```json
{ "path": "/resources/my_game.wallet@1/gold", "op": "gte", "value": "1.5e300", "numeric": "big" }
```

Use a non-negative number or a string such as `"1.5e300"` or `"50.625E299"`
(at most 64 characters, within BigNum range). Underflow reads as zero.
The engine reads both operands the same way, so `"1.5e3"` equals `"1500"`.
A missing or non-numeric operand in the snapshot fails the row. The engine
rejects `numeric` on `exists` and `contains`. These combinations and invalid
literals such as negative numbers, booleans and malformed or overflowing strings
return `invalid_assertion` before startup. Result rows keep their keys and add
`"numeric":"big"`. The same field works in `ui_observations` assertions.

Compact output includes:

- Overall `passed`, tick, requested ticks, seed, state hash and source revisions.
- Complete assertion counts, and assertion rows identified by their original
  `index`. Failed assertions receive the response budget first, then selected
  fields, then passing assertion rows. Returned rows retain actual/expected values,
  operators and existence flags unless explicitly omitted for size.
- Selected `fields` with `path`, `exists` and `value`. A present null has
  `exists:true,value:null`; a missing path has `exists:false,value:null`.
- Fault diagnostics and save-continuation verdict/boundary when requested.
  A fault or continuation failure still makes overall `passed:false`.
  `continuation.state_matches` records whether the original and restored
  states agree (null if unavailable). `restored_passed` records the restored
  run's checks. A repeatable gameplay failure can leave both runs failing
  with identical state.

When a runtime fault prevents completion, `assertion_summary.blocked_by_fault`
is true. Assertions stay failed even if the last available values happen to
match. Check `fault` first. Kiln suppresses the redundant assertion diagnostics
in `failure_summary` and skips the trace suggestion for the interrupted run.

On a compact CLI failure, `result.next.why` may contain an argument array
for a project-local scenario. A failed invariant takes priority over final
assertions. Its `--tick` argument selects the input boundary of the first
violation, even if the value recovered later. Pass the array directly to
a process runner. Inline requests, stdin, external files,
batch IDs and world sessions do not identify a replayable single-scene file.

In a scripted project you can keep a draft in `.engine/scratch/` and pass
its project-relative path directly to `why --scenario` or `branch --scenario`.
Local `script-check --file` and `--scene` also accept drafts. Use ordinary
project files for nested requests, MCP, HTTP and compiled game workers.
Symlinks and other hidden paths remain unavailable to these replay commands.

Response selection never changes stepping,
assertion evaluation, save restoration, full-state continuation comparison or the
state hash. It does not make an incomplete simulation check pass. Transport
`ok:true` still requires checking `result.passed`.

## Bounds and omitted detail

Compact results are limited to **64 KiB of encoded JSON** before pretty printing
or transport envelopes. Individual detail fields are limited to 2 KiB encoded.
An oversized field is absent from its row and named in
`omitted.FIELD.encoded_bytes`; it is never replaced by a misleading null or string
ellipsis. Oversized fault fields use the same `omitted` metadata. Other excluded fault
details disclose `details_omitted` and the original encoded size; bounded known
diagnostic fields remain available.

`response.truncated` reports any size omission. `response.omitted_assertions` and
`response.omitted_fields` count whole rows excluded by the total budget. Assertion
summary counts still include every assertion, so omitted failure rows cannot be
mistaken for a passing run. Request fewer paths/assertions or use full output for
additional detail. Omitting snapshot/catalog/save payloads is intentional compact
selection, separately listed in `response.omitted_state`, not size truncation.
The API does not store another evidence artifact or rerun automatically.

Use `"response":{"mode":"full"}` on a scenario, or omit both `response` and
`--compact`, for the complete snapshot, catalog, save and restored snapshot. Full mode accepts
no `paths`. Existing replay consumers remain compatible. The shared native/Wasm
verifier explicitly requests full output even if a declared scenario prefers
compact responses; source guards still bind the exact authored request. `engine
profile` retains full profiling observations and rejects compact selection in its
embedded scenario.

This saves response transport and agent context. It is not a promise of faster
simulation: snapshot construction, assertions and continuation checks still run.

On 12 archived Workshop cases, compact evidence assembly took 1.10 ms for
the suite, down from 9.99 ms across eight alternating warm pairs. The projector
accounts for each encoded row once and checks the final response against the
64 KiB limit. All 12 compact results matched the previous output exactly. With
Rust tests and gameplay included, the public suite measured 9.03 s before and
8.86 s after on the shared host. A single zero-tick case with 128 final assertions
and 128 UI assertions at the save boundary measured 147 ms before and 150 ms after.

## Observe live UI at input boundaries

Add `ui_observations` to an ordinary scenario to check the UI produced by gameplay,
including resource-bound text, visibility, clipping and interaction eligibility.
The same request works through native `feedback`, scenario CLI/MCP/HTTP and the
declared suite. This is a read-only query over the running world using the shared
Rust layout solver; it does not use authored fallback values or open a device.

For example, add this field to a Workshop Focus scenario that holds `focus`:

```json
{
  "ui_observations": [
    {
      "at": 30,
      "viewport": [390, 844],
      "assertions": [
        {"path":"/elements/10000000-0000-4000-8000-000000000108/text/plain_text","op":"eq","value":"FOCUS ACTIVE / 3s"},
        {"path":"/elements/10000000-0000-4000-8000-000000000108/visible","op":"eq","value":true},
        {"path":"/elements/10000000-0000-4000-8000-000000000107/interactive","op":"eq","value":true},
        {"path":"/diagnostics","op":"eq","value":[]}
      ]
    }
  ]
}
```

This fragment supplements a complete scenario, including its existing final-state
`assertions`. Use the queried game's entity IDs and expected values. Each UI
assertion addresses the **complete layout report**. All the operators above
apply. Both `path` and `other` resolve in that boundary's layout. Use
`/elements/ID/rect`, `/clip`, `/visible`, `/interactive`, text or routing fields as
needed; an observation does not automatically impose a visual policy.

`at` is an **input-frame boundary**, in `0..ticks`, not the simulation clock.
Boundary zero follows startup; boundary N follows N input frames. Paused frames
can have different `at` values with the same simulation tick. Boundary pause
controls and checkpoint restoration run before observation, then the next input
frame runs. Multiple viewports at the same boundary observe the same state.
Requests may be unsorted; full results retain their original request order.

Each full `ui_observations` result contains `index`, `at`, the active simulation
`tick`, complete `layout`, evaluated `assertions` and `passed`. A
`ui_observation_summary` counts requested, observed, passing, failing and missing
observations. Failed assertions or observations skipped by a runtime fault make
the scenario fail. Layout errors and capacity errors reject explicitly rather
than returning a passing partial result. Queries do not advance simulation or
change checkpoints. These unprojected reports do not establish camera-projected
world UI, pixels, font rendering or device focus behavior.

When `checkpoint_at` is supplied, the restored runtime repeats every requested
observation at or after that boundary, including the boundary immediately after
restoration. `continuation.restored_ui_observations` and
`restored_ui_observation_summary` retain this subset.
`continuation.ui_observations_match` compares the complete original/restored rows
using the same semantic JSON equality as state assertions. It contributes to both
continuation and overall `passed`. Earlier observations are not replayed on the
restored runtime. The paired verifier additionally compares every live layout on
Wasm, after a Wasm save and after loading the native save, without filtering fields
or applying numeric tolerances.

Bounds: at most 16 observations, 1–128 assertions per observation with at most
128 UI assertions total, 64 KiB encoded UI request and 8 MiB combined original and
restored UI evidence. Viewport and scroll bounds use the shared layout contract;
invalid request bounds fail before startup. Scroll-target validity is checked
against the live world at the requested boundary. Full response mode retains the
complete evidence. Compact mode preserves verdicts/counts and bounded assertion
diagnostics, explicitly declaring omitted layouts and any truncated detail.
`profile` rejects live UI observations before startup: use scenario feedback for
these checks rather than including layout work in simulation timing.

Repeat the existing Focus ability proof with:

```sh
python3 scripts/check-live-ui-feedback.py \
  --owned-project examples/workshop-game --output test-results/NEW_DIRECTORY
```

It covers ready, active, recharging and ready-again HUD states, paused boundaries,
three viewport sizes, failure controls and save restoration. Native feedback runs
with wasm-bindgen unavailable and leaves browser selection unchanged. The final
paired iteration verifies all declared cases. The helper retains evidence and
cleans its owned private cache in `finally`; `--keep-build-cache` is only for an
immediate follow-up investigation.

The October 25 acceptance record covers 66
live observations and 660 original UI assertions across seven Focus cases, plus
45 restored observations on each save path. All 11 declared scenarios pass paired
verification. The short warm scenario measured a median 62.67 ms with UI checks
versus 59.59 ms without; these whole-case shared-host samples are not a solver
performance guarantee. Cleanup removed 7.22 GiB of generated output.

## Existing UI/VFX iteration proof

```sh
cargo test -p engine_cli --lib scenario::response --locked
cargo test -p engine_cli --test it --locked -- playtest_scenarios::
cargo test -p engine_cli --test project_service compact_scenario_selection --locked
node scripts/check-scenario-feedback.mjs \
  --fixture test-results/EXISTING_UI_VFX_ACCEPTANCE \
  --output test-results/NEW_FEEDBACK_CHECK
```

The last check reuses the combined-effects fixture produced by
`check-ui-vfx.py`, current SDK CLI/Wasm and Chromium. It copies only its small
scene/assets plus an existing UI header; it does not create a game, compile,
export or copy Cargo caches. It edits particle colors/sizes and UI text/height
through guarded public operations, compares full/compact failures before the edit
and passes afterward, and checks exact native/Wasm save continuation. WebGPU and
WebGL restore matching tick-30 states, inspect UI text/layout, capture before/after
frames and verify changed pixels below the UI. Audio is disabled. Owned browsers
and the server close in `finally`; source/request/results and screenshots remain.

See recorded evidence and limits. Wall times
and byte sizes are local observations, not a productivity or universal latency
benchmark. Rendering proof is separate from compact result correctness.
