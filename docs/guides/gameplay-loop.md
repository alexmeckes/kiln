# Find rules, watch edits and verify repairs

Use `kiln loop` while developing a game. The same Rust project service handles
the CLI, `kiln_loop` (legacy `engine_loop`) and `POST /api/loop`. Scripted
games run in process. A Rust game needs a current selected build. Run
`kiln build --project ROOT --profile dev --native-only` after changing its Rust
code. A scene or test embedded in the Rust binary with `include_str!` or
`include_bytes!` also counts as a build input. Editing one makes the build
stale, including after a repair. Rebuild and rerun the check to verify that
new binary. The watcher never invokes Cargo.

## Try it on Prism Dash

From the SDK root, build the CLI once. These commands leave authored files
unchanged. Prism Dash has [visual checkpoints](visual-verification.md).
Checks use an offscreen graphics adapter and write evidence under
`.engine/evidence/visual/`.

```sh
cargo build --locked -p engine_cli --bin kiln
target/debug/kiln loop --project examples/scripted-arcade --request-json '{"operation":"suggest"}' --compact
target/debug/kiln loop --project examples/scripted-arcade --request-json '{"operation":"check","probes":0}' --compact
target/debug/kiln loop --project examples/scripted-arcade --request-json '{"operation":"watch","plan":{"probes":0}}' --polls 2
```

Omit `--polls` to watch until interrupted. The CLI emits a JSON line after
the initial run and on changes. A finite watch also emits a final summary.
You can pass a JSON file with `--request FILE` or pipe JSON to `--request -`.

Try the check again without `"probes":0`. Both authored tests can pass while
a generated route takes damage. The `no_damage` expectation describes the
winning route. A different route illustrates why an agent should inspect a
counterexample before turning that expectation into a general rule.

## Discover candidate invariants

`suggest` runs the declared single-scene scenarios and observes each input
boundary, including the initial state. Use `scene` to select one scene,
`scenarios` to add up to 16 [scenario histories](gameplay-contracts.md),
and `paths` to track up to 32 additional snapshot pointers. With no matching
histories, the selected scene or manifest entry gets 30 idle inputs. Session
tests appear in `skipped_sessions`. They still run in checks and repair verification.

Each entry in `scenes[].suggestions` contains a ready-to-use `invariant`,
its sources, and the number of histories and boundaries supporting it.

| Source | Evidence |
| --- | --- |
| `schema` | A registered numeric field bound holds for the observed entity. |
| `test` | An authored final assertion also holds throughout the history. |
| `history` | A tracked value stayed constant or within the reported range. |
| `relationship` | A numeric resource field stayed below a matching maximum or limit. |

An absent initial value may start at boundary one. A later gap or contradiction
disqualifies a candidate. Discovery suppresses existing unconditional checks,
withholds observed ranges for a scene with a failing history, and emits no
suggestions for a faulted scene. A transient script error also vetoes discovery.
The history identifies the script and the first affected boundary. Results are advisory. Review the hypothesis,
then copy the `invariant` into a scenario or an explicit search. Kiln never
rewrites the test suite.

The limit defaults to 24 suggestions per scene and accepts 1–32. Each run
covers up to 16 scenes and 4,096 boundaries. Per scene the miner tracks up to
256 fields and 512 predicates. `analysis_limited` flags bounded or truncated
analysis. Requested paths rank first. Short lists favor a mix of evidence
so a set of observed ranges cannot crowd out every schema rule.

## Watch an agent edit

On MCP, send `{"request":{"operation":"watch","interval_ms":1000}}` to
`kiln_loop`. On HTTP, post the inner request object to `/api/loop`.
Use `{"operation":"status"}` and `{"operation":"stop"}` on the same session.
There is one watcher per open project instance. Closing its owner also stops
it. Stop waits for an in-flight batch. A separate CLI process cannot control
an MCP or HTTP session.

The watch polls every 100–60,000 ms, default 1,000. It coalesces intervening
edits and checks the current bytes. `polls` counts observations, `runs` counts
completed verification batches, and `latest` contains the last report. Wait
for `checking:false` before using the current verdict. A broken file, stale
build or pending recovery invalidates the prior result. Successful and failed
cases with matching inputs can be reused within that session. Unrelated edits
cannot hide a failure. Manifest, scenario, source, asset and runtime changes
invalidate dependent cases. Streaming, platform, checkpoint-start and unpinned
embedded application cases run conservatively. A one-shot check always starts fresh.

A watch takes an optional `plan` with the same fields as `check`, minus
`operation`. Here is a complete request for an explicit check plus the
declared suite. The repair preview is optional and requires exactly one
explicit check. It applies only to that check. Automatic probes never trigger
a repair.

```json
{
  "operation": "watch",
  "interval_ms": 1000,
  "plan": {
    "probes": 0,
    "checks": [
      {
        "scenario": {
          "path": "scenes/main.scene.json",
          "ticks": 3,
          "seed": 7,
          "invariants": [
            {
              "name": "hp_cap",
              "from": 1,
              "check": {
                "path": "/resources/engine.script_state@1/globals/hp",
                "op": "lte",
                "value": 3
              }
            }
          ],
          "assertions": [{ "path": "/fault", "op": "eq", "value": null }]
        },
        "search": {
          "kind": "exhaustive",
          "choices": [{ "actions": {} }, { "actions": { "move_up": 1 } }]
        }
      }
    ],
    "preview_repair": {
      "entity": "60000000-0000-4000-8000-000000000010",
      "component": "engine.script@1",
      "pointer": "/source"
    }
  }
}
```

`declared` defaults to true. Every declared case keeps its inputs, assertions,
invariants and checkpoint. Up to 16 explicit [explorations](gameplay-contracts.md#choose-a-search)
may add replay, exhaustive or fixed-seed random searches. The combined explicit
step budgets may total 500,000. Declared tapes may total 100,000 inputs.
The expanded request limit is 1 MiB. Large reports cap evidence at 3 MiB.
Run a truncated case separately to recover its details.

`probes` defaults to four and accepts 0–8. Eligible single-scene cases with
invariants get separate seeded tapes using idle and up to 15 distinct authored
input frames. Probes keep the invariant checks and drop route-specific final
goals. The original declared tests always run as authored when selected.

| Report status | Interpretation |
| --- | --- |
| `passed` | All selected checks succeeded within their stated scope. |
| `failed` | A declared test or explicit search failed. See `summary.failures`. |
| `inconclusive` | A budget ran out. See `summary.inconclusive`. |
| `findings` | Only generated probes found failures. See `summary.probe_findings`. |

Check all three lists when results are mixed. Only `passed` gives a successful
exit. Save an individual failing `cases[].result` exploration to open its
revision-bound replay in Studio. Keep `counterexample.regression` as the
unpinned test to rerun after editing. The exact replay still describes the old
state.

## Repair one field

Use `operation: "repair"` with the failing `check` and a `target` in that
check's scene. Target an existing scalar by stable entity UUID, component kind
and component-relative JSON pointer. An external agent can provide `proposals`
as an array of replacement values. Kiln tries them first, then derives values
from observed assertion failures. The built-in agent handles numeric corrections,
literal equality and standalone numeric `game_set` or `game_add` statements
for script globals. More complex edits can use supplied replacement values,
including a complete script source. No external model or shell command runs.

The default budget is eight attempts, with a maximum of 16. Each value must
fit in 64 KiB. Attempts include the failed verification stage. A proposal
must pass the reduced regression, repeat the original search with its original
budget, and pass **every declared scenario** on the staged bytes. A replay also
rechecks any original checkpoint. Script source repairs add a script-error
check to the search. The regression and declared suite also monitor the
edited script at each boundary, including in world sessions. A new failure can
guide the next proposal. An exhausted search cannot
authorize publication.

For a watched failure, read `cases[].result.repair`. No preview edits the
game. Inspect `before`, `after` and `verification`. A data-only repair can
return `verified_preview`. Player-facing changes require
[visual review](visual-verification.md#review-a-repair). A `review_required`
result remains unpublished until someone inspects the frames and supplies
a matching approval. A manual repair can also target a visual failure when
the gameplay check already passes.

To publish, send a fresh repair operation using the returned
`check` and `repair.target`. For a manual preview, keep the original proposals
and attempt budget too. Add `publish` with that `preview_id` and a new
`request_id`. The following JavaScript builds a request from a watch report.

```js
const failure = latest.cases.find((row) => row.id === 'check/1').result;
const preview = failure.repair;
if (!['verified_preview', 'review_required'].includes(preview?.status))
  throw new Error('No verified repair');
const request = {
  operation: 'repair',
  check: failure.check,
  target: failure.repair.target,
  publish: { preview_id: preview.preview_id, request_id: crypto.randomUUID() },
};
if (preview.status === 'review_required') {
  // Read the approval downloaded after inspecting this preview in Studio.
  request.publish.visual_review = JSON.parse(await approvalFile.text());
}
```

Publication recomputes the proof, checks the original inventory, test suite,
runtime, validation catalog and complete read set, and commits the exact
tested scene through Kiln's journal. Retry an uncertain write with the same
request and ID. A stale preview requires fresh inspection. `unresolved`,
`inconclusive`, `visual_failure` and `no_failure` never publish.

These results cover local scenario execution and the requested search bounds.
Use [full verification](game-verification.md) for Rust tests, platform parity
and acceptance. To reproduce the isolated Prism Dash edit, repair, retry and
native/Wasm save check, run the [contract verification script](gameplay-contracts.md#reproduce-native-and-wasm-checks).
