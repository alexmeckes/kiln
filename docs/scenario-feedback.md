# Select scenario feedback

Use `engine scenario --project ROOT --request REQUEST.json`, MCP `engine_scenario`
or HTTP `POST /api/scenario`. All three share the same execution and response
selection. This is an observation primitive; agents choose edits, assertions and
follow-up checks.

Existing requests return the complete result. Add `response` for compact feedback:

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

The complete result is computed first. Response selection never changes stepping,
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

Use `"response":{"mode":"full"}` (or omit `response`) for the original complete
result, including snapshot, catalog, save and restored snapshot. Full mode accepts
no `paths`. Existing replay consumers remain compatible. The shared native/Wasm
verifier explicitly requests full output even if a declared scenario prefers
compact responses; source guards still bind the exact authored request. `engine
profile` retains full profiling observations and rejects compact selection in its
embedded scenario.

This saves response transport and agent context. It is not a promise of faster
simulation: snapshot construction, assertions and continuation checks still run.

## Existing UI/VFX iteration proof

```sh
cargo test -p engine_cli --lib scenario::response --locked
cargo test -p engine_cli --test playtest_scenarios --locked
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

See [recorded evidence and limits](scenario-feedback-acceptance.json). Wall times
and byte sizes are local observations, not a productivity or universal latency
benchmark. Rendering proof is separate from compact result correctness.
