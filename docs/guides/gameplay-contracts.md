# Gameplay contracts and bounded exploration

A player can lose health and recover before a final assertion runs. Add an
invariant to check each input boundary. Use `kiln explore` to find an input
sequence that breaks it, replay that sequence in Studio, and keep the failing
rule as a regression test. The simulation, script analysis, assertion evaluator,
search and reducer all run in Rust.

## Try it in Prism Dash

From the SDK checkout, build the CLI once. The [opening check](../../examples/scripted-arcade/checks/opening.json)
explores idle, up and right to a depth of three inputs. It checks two properties
on every noninitial state. The [first-hit check](../../examples/scripted-arcade/checks/first-hit.json)
intentionally violates a stronger property. Both files live outside the declared
test suite.

```sh
cargo build --locked -p engine_cli --bin kiln
game=examples/scripted-arcade
target/debug/kiln explore --project "$game" --request checks/opening.json --compact
mkdir -p test-results/contracts
target/debug/kiln explore --project "$game" --request checks/first-hit.json --compact > test-results/contracts/hit.json
```

The last command exits with status 1. A counterexample is a successful request
with `ok: true`, `result.passed: false` and `result.verdict: "counterexample"`.
The first hit occurs at input 14. Kiln reduces the tape to six inputs, then
independently verifies the reduced failure and the exact replay. The writer
trace points to the Runner script changing HP from 3 to 2.

Open `hit.json` in Studio's replay panel with the saved Prism Dash scene
loaded. **Explain writer** traces the watched HP value. At the end of the
verified tape, **Review regression → Download failing scenario** keeps the
rule and removes the old hashes. The live game and authored scene stay
unchanged. You can also use the two requests directly from a shell with
`jq`.

```sh
jq -e '.result.counterexample.replay' test-results/contracts/hit.json |
  target/debug/kiln scenario --project "$game" --request - --compact
jq -e '.result.counterexample.regression' test-results/contracts/hit.json |
  target/debug/kiln scenario --project "$game" --request - --compact
```

The first replay must pass. The second command intentionally fails until the
game satisfies the rule. When a failure represents a bug, save the regression
under the game's `tests/`, add its relative path to `engine.toml` and verify
the fix with the full suite. A checkpoint-backed regression retains normal
checkpoint compatibility requirements. Prefer a fresh start for durable tests.

To try another move, put the reduced regression in the game's
`.engine/scratch/` directory and run `kiln feedback --compact` on that file.
The suggested `why` command traces HP at input 6. Use its
`before_input.boundary` to [branch at input 5](playtest-recording.md#compare-moves-from-one-checkpoint)
and observe `/resources/engine.script_state@1/globals/hp`. Waiting for one
input keeps 3 HP. The branch verifies execution independently of the original
rules. Copy the regression's `invariants` onto the selected replay and run
`kiln scenario` to check that the new route also satisfies them.

## Write a temporal expectation

Scenarios keep their usual final `assertions`. Each optional invariant has a
unique name and one `check` using the same snapshot pointers, comparisons,
`other` pointer operands and numeric modes. An optional `when` guard uses the
same assertion format.

```json
{
  "path": "scenes/main.scene.json",
  "ticks": 60,
  "seed": 7,
  "checkpoint_at": 30,
  "invariants": [
    {
      "name": "health_in_range",
      "from": 1,
      "when": { "path": "/resources/engine.script_state@1/globals/status", "op": "eq", "value": "playing" },
      "check": { "path": "/resources/engine.script_state@1/globals/hp", "op": "gte", "value": 0 }
    }
  ],
  "assertions": [{ "path": "/fault", "op": "eq", "value": null }]
}
```

- Boundary zero is the initial state after any recorded controls. Boundary
  `n` follows `n` inputs and the controls at that boundary. Pauses can make
  several boundaries share a simulation tick. `from` defaults to zero. Use
  `from: 1` for variables initialized by the first gameplay tick.
- A missing operand in a guard fails the rule. Use an explicit `exists`
  guard for an optional entity. A false guard skips the check. Inspect
  `invariants.checks` when a rule may never become active.
- Up to 32 rules run in declaration order. Names contain 1–64 ASCII letters,
  digits, dots, underscores or hyphens. Pointers allow up to 512 bytes and
  literal operands up to 2 KiB each.
- The scenario continues after a failed expectation. Both full and compact
  responses report the first failure, total checks and failures, boundary
  count, and a SHA-256 digest over the ordered state hashes. A restored
  continuation must match the original observations and state at each
  boundary. The Wasm verifier checks the complete authoritative hash history
  and both restored runs. A failure at an intermediate tick cannot be hidden
  by a later matching final state.
- Profiling records invariant work outside system timers. Comparing profiles
  with different observation settings can still change wall time. Ordinary
  scenarios without invariants do no extra per-boundary hashing.

## Choose a search

The `explore` request wraps a scene `scenario` and optional `search` and
`limits` objects. Use [focused discovery](discovery.md) with
`{"operation":"get","kind":"operation","name":"explore"}` for the schema. MCP accepts `kiln_explore` with a `request` argument. HTTP accepts
the request body at `POST /api/explore`. Existing `engine_*` aliases work too.

| Search | Inputs | Successful verdict |
| --- | --- | --- |
| `{"kind":"replay"}` (default) | The scenario's tape, including holds, ordered messages and recorded pauses. Supplied hashes must match the original run. | `replayed` |
| `{"kind":"exhaustive","choices":[{"actions":{}},{"actions":{"move_up":1}}]}` | Breadth-first exploration through `scenario.ticks` in the given choice order. | `bounded_safe` |
| `{"kind":"random","seed":17,"runs":20,"choices":[{"actions":{}},{"actions":{"dash":1}}]}` | Deterministic input samples from a separate random stream. The game seed stays fixed. | `sampled` |

Generated searches take 1–16 distinct logical input frames. Include idle
explicitly if it is possible. Omit `actions`, `playtest` and `checkpoint_at`
from their scenario. Actions must be registered and in range. Invariants
run at every reachable boundary and final assertions run at the requested
depth. Exhaustive search merges identical authoritative state hashes only
at the same depth. Its first failure is shortest within this input alphabet
and seed. A safe result covers only the requested bounds. Sampling provides
no exhaustive guarantee.

The frontier stores choice indices and digests. Kiln reconstructs a parent
from its prefix, checks the digest, and uses a typed rollback snapshot between
siblings. `stats.steps` includes prefix reconstruction and restored steps.
A tape with hashes or a requested save must fit the search budget in full.
Kiln checks the whole tape even if a rule fails early. `stats.completed_tapes`
counts checked terminal states after merging in exhaustive mode.

| Bound | Default | Maximum |
| --- | ---: | ---: |
| `limits.max_states` | 4,096 | 32,768 |
| `limits.max_steps` | 16,384 | 100,000 |
| `limits.max_shrinks` | 128 | 1,024 |
| Exhaustive depth | supplied | 64 |
| Replay or random depth | supplied | 3,600 |
| Random runs | supplied | 1,024 |

Budget exhaustion returns `inconclusive` with `passed: false` and the
exhausted limit. Search accepts single-scene logical input only. Use
[ordinary scenarios](scenario-inputs.md) for sessions, live device mapping,
platform mocks or UI observations. Expanded requests are limited to 512 KiB.
Each possible generated tape must fit 256 KiB. Evidence is bounded to 2 MiB.

### Inspect a counterexample

Kiln trims the suffix after the first failure. For invariants and runtime
faults the reducer then tries deleting chunks and simplifying individual
frames. Final assertions preserve the original horizon. Generated choices
stay in the specified alphabet. Each accepted edit must reproduce the same
rule or assertion and operand presence, or the identical runtime error.
Reduction is best effort, with a separate 32,768-step cap. A zero
`max_shrinks` keeps the first failing prefix.

The output contains `counterexample.detail`, optional causal `why` evidence,
and two ordinary requests. `replay` checks the hash after every boundary
and a midpoint save continuation. `regression` retains the failing rule
and rechecks it without the old hashes. For a faulting step, only the
completed prefix can be replayed exactly. The attempted input is separate
and retained by the regression. Studio permits inspection of this prefix
and disables promotion of the faulted run.

For a player-facing scene, inspect `counterexample.visual` alongside the
input tape. Studio's **View failure frames** displays the original frames
around the verified boundary. The [visual verification guide](visual-verification.md)
covers event checkpoints, screenshot baselines and review of proposed repairs.

## Declare Rust components and systems

The [charge meter](../../crates/engine_core/examples/support/gameplay_contracts.rs)
is a complete Rust example. Run it with
`cargo run --locked -p engine_core --example gameplay_contracts`.

```rust
use engine_core::{component_contract, contracts::BoundedU32};

component_contract! {
    pub struct Health {
        pub hp: BoundedU32<0, 100>,
        pub max_hp: BoundedU32<1, 100>,
    }
    kind: "game.health@1",
    validate: |health| {
        if health.hp.get() > health.max_hp.get() {
            return Err("HP exceeds capacity".into());
        }
        Ok(())
    },
}
```

- `component_contract!` emits a strict serde component and a field
  descriptor. Register with `EngineBuilder::register_contract::<Health>()`
  or `ComponentRegistry::register_contract::<Health>()`. The optional
  `requires` array and cross-field validator share the same registry path.
  The macro uses the game crate's `serde`, `serde_json` and `bevy_ecs`.
- `BoundedU32<MIN, MAX>`, `FiniteF32`, `NonNegativeF32`, `PositiveF32` and
  `UnitInterval` use checked constructors and scalar JSON. Invalid input
  returns an error. Implement `FieldContract` to describe another field type.
- Implement `TypedSystem` or use `typed_system!` with a [typed query](../architecture/typed-queries.md).
  The callback receives the tick context, stable UUID and selected row.
  Reads and writes come from the types, including optional and excluded
  components. Supply ordering through the descriptor. Manual permissions
  on this registration path are rejected.
- `EngineBuilder::tick_effects()` and `Engine::tick_effects()` expose stable
  access sets. A write grants a read. Parallel output buffers permit deferred
  commands and events. Trusted callbacks and unrestricted activity checks
  are opaque. These reports describe engine access within the Rust trust
  model. They do not restrict arbitrary native I/O.
- Implement `contracts::Invariant` for a component and register with
  `add_invariant` to enforce a hard world rule. Checks run in UUID order at
  complete validation points, including startup and restoration. A failed
  step quarantines its engine. Periodic validation can defer the check.
  Use scenario invariants for observations that should keep recording.

## Audit script effects

```sh
target/debug/kiln script-check --source '// @kiln-effects {"reads":["tick"],"writes":["globals"]}
game_set("time", tick());'
```

`report.effects` lists possible reads, writes and emissions across all resolved
function bodies and branches, including calls skipped by a dry run. The
optional JSON comment is an allowlist. An undeclared operation or unresolved
call fails compilation with its source location. Omit the comment to retain
the usual execution behavior. Opaque calls prevent incremental reuse.

| Category | Script effect names |
| --- | --- |
| Input and state | `tick`, `input`, `entities`, `params`, `vars`, `globals`, `cooldowns`, `rng`, `signals` |
| Transforms and presentation | `self.transform`, `world.transform`, `visual`, `ui`, `camera`, `audio` |
| Emissions | `cue`, `event`, `signal` |

The analysis is conservative. For example, a dynamically named global may
refer to cooldown storage. `get_var_or` can read both global and local state.
`set_visible` may update both `visual` and `ui`. `play_cue` may also read
the emitter position and update an `audio` mixer. Removing an entity includes
its components, variable cleanup and the cooldown flush.
Script effect names describe VM operations. Rust effect names identify
registered components, resources and engine capabilities.

## Recheck affected cases

```sh
target/debug/kiln test --project examples/scripted-arcade --changed --compact
```

The first run executes the declared scenarios. Later runs skip only cases
with a matching passing entry. The result names each executed or unchanged
case, its reasons, asset count, script effects and dependency digest. A
change to one scenario reruns it. Editing a shared scene reruns its
consumers. A different manifest, executable, application identity or
selected build invalidates the affected baseline. Referenced asset bytes
are checked against their content IDs, including indirect dependencies.
The suite, sources and assets are checked again before publication.

MCP `kiln_test_changed` takes no arguments. HTTP `POST /api/test-changed`
takes `{}`. Both update the same local selection hints under
`.engine/evidence/changed-scenarios-v1.json`. Invalid or missing hints cause
fresh work. Sessions, streaming scenes, platform mocks, checkpoint starts,
unresolved script effects and unpinned embedded Rust factories always run.
The limit is 100,000 total declared inputs for incremental feedback.
Rust projects use an existing fresh selected build for both exploration
and incremental tests. Use `kiln build --profile dev --native-only` after
changing game code.

Treat these hints as disposable local data. `passed` covers the executed
scope. `test --changed` skips Cargo tests and Wasm. Full `kiln test`,
`kiln verify` and change publication ignore the cache entirely.

For live checks after agent edits, use [the gameplay loop](gameplay-loop.md).
It can suggest rules from histories and schemas, then preview a scoped repair
for a verified counterexample.

## Reproduce native and Wasm checks

```sh
cargo build --locked -p engine_cli
./scripts/build-web.sh --dev
node scripts/verify/check-gameplay-contracts.mjs
node scripts/browser/check-studio-replay.mjs
```

The first script compares the Rust fixture across targets, checks the full
Prism Dash state history and both save continuations, exercises search and
replay, and verifies incremental selection in a temporary project. It also
breaks a copy of the health script, verifies a repair, and compares the
repaired state hash and native/Wasm save continuations. The
browser test opens the exploration in Studio, traces the writer, downloads
the failing case and runs it through the CLI.

For a standalone Rust game, use a paired Sky Citadel build.

```sh
target/debug/kiln build --project examples/sky-citadel --profile dev
node scripts/verify/check-playtest-replay.mjs
```

The verifier checks selection of the published game, traces the failing
property to `sky_citadel.telemetry`, replays the reduced inputs in Wasm
and verifies that a second incremental invocation skips unchanged cases.
