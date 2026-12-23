# Native authoring feedback

Use native authoring after a gameplay Rust edit when you need to discover a new
action or component and wire it into an existing scene before compiling Wasm:

```sh
target/debug/engine native-authoring --project /absolute/game \
  --request /absolute/game/.engine/scratch/author.json
```

After a Rust edit, this workflow compiles the project's native application in
its private Cargo cache. When the project has a current, verified dev publication,
native authoring uses its published game executable and leaves the compiler
cache alone. Inspect `build_route` for `cargo` or `publication`.
The publication route reports its `build_id` and zero `timings_ms.native_cargo`.
Both routes preserve Studio's selected build.

Reuse requires a compatible versioned publication, complete dependency tracking
and a matching source identity. Admission verifies the whole package. The
worker checks the original executable and publication again before returning a
read or committing an edit. The final check runs after the game's identity
factory returns. If a source file or packaged asset changes during that call,
the worker rejects the edit before the scene journal records a receipt.
A stale or damaged publication at initial preparation falls back to the
usual locked native build. All edit contexts, catalog guards and exact retry
rules below apply to both routes.

If dependency resolution rejects an outdated `Cargo.lock`, keep the build locked
and repair the project metadata explicitly. For an SDK checkout that already has
the required dependencies cached, `cargo metadata --offline --format-version 1
--manifest-path /absolute/game/Cargo.toml` resolves the updated dependency graph
while retaining compatible locked versions. Redirect its large JSON output to
scratch, inspect the lockfile diff, then retry native authoring. This changes the
project lockfile; it is not a read-only status check. Avoid regenerating the entire
lockfile merely to add a new SDK path dependency, because that can upgrade
unrelated registry packages. Finish the lockfile repair before starting a build;
changing the lock during compilation can waste the entire dependency build and
requires a new source observation. Missing offline dependencies need separate
resolution.

## Compact private authoring worker

Workshop links a dedicated executable for private native authoring. The gameplay
worker keeps its own link target, so inspecting a scene after a Rust edit leaves
the first gameplay assertion on the same executable. Each authoring context
pins the actual executable used for that observation. A current dev publication
continues to supply its full worker.

New game scaffolds include both workers. To enable the authoring worker in an
existing native wrapper, declare the empty `engine-feedback-worker` feature in
`app_native/Cargo.toml` and add this example.

```toml
[[example]]
name = "engine_authoring"
path = "src/authoring.rs"
required-features = ["engine-feedback-worker"]
```

Pass the same application factory in `app_native/src/authoring.rs`.

```rust
fn main() {
    engine_cli::authoring_entry_with_application(game::application);
}
```

Wrappers with dev dependencies or without the gated target continue to use the
full private binary. To measure the combined edit, assertion and inspection,
compare against a coordinator with compact gameplay support and full native
authoring. The comparison checks the complete scenario, save continuation and
inspection result, and requires identical gameplay executable bytes.

On a shared Mac, the full Workshop edit, gameplay assertion and scene
inspection took 4.27 s median with the full authoring binary and 3.67 s
with the dedicated worker. Eight of nine pairs were faster. Inspection
itself fell from 2.01 s to 1.68 s median. Using the generated starter's Cargo
profile on the same fixture, the combined loop fell from 4.22 s to 3.66 s median
and all nine pairs were faster. Gameplay feedback stayed at 1.98 s median.

```sh
python3 scripts/check-workshop-edit-loop.py --cases rust --inspect-after-rust \
  --compare-engine PREVIOUS_CLI --samples 9 --output NEW_DIRECTORY
```

## Discover and observe

The request contains one bounded operation. Discover uses the existing focused
discovery contract; inspect returns validated authored source without starting
gameplay:

```json
{"operation":"discover","request":{"operation":"list","kind":"action","search":"focus"}}
```

```json
{"operation":"inspect","path":"scenes/main.scene.json"}
```

Read responses contain `scope:"native_authoring"`, `acceptance:false`, a native
`context`, and the ordinary operation response in `result`. Preserve the entire
context, catalog revision and document revision from your original observation.
Discovery's catalog pagination rules still apply. Source inspection supplies
authoring guards, not a runtime snapshot.

## Apply against the original observation

Send `operation:"apply"`, the same scene `path`, the original `context`, and an
ordinary `project.apply` request in `request`. The apply request must include its
original `documents` and `validation_catalog` guards. Use a stable request ID.
Validation and the scene journal are shared with ordinary authoring; this route
does not weaken component, asset or document validation.

Changing source code, build settings, the executable, catalog or guarded scene
invalidates an uncommitted request. Observe again and reconsider the edit after
a confirmed conflict; do not just replace its guards. A successful mutation
returns the committed receipt without inventing a refreshed native context.
Scene content can itself be a compiled input, so the mutation may make its own
original context stale. Read again before preparing another mutation.

Guarded apply and UI layout check the original source hash before invoking Cargo.
While Cargo resolves locked dependencies, the coordinator can verify the retained
dev publication. It rechecks the observed inputs before using the executable or
starting a fallback compile. On Workshop, seven alternating warm pairs on the
same Mac reduced a guarded rename from 985 to 964 ms and a two-viewport layout
check from 853 to 828 ms. Combined user and system CPU time across the command
and its children fell from 1.51 to 1.25 seconds for each operation.

If a response is lost, retry the **identical complete request**, including its
context and request ID. Context is included in the journal's request identity;
reusing the ID with another context or payload is a conflict. A completed receipt
can be recovered even if subsequent source edits no longer compile. Timeouts do
not imply that a mutation was rolled back. Preserve any pending-decision or
reconciliation diagnostic and its retained journal evidence.
Recovery checks the stored catalog against the original request, not today's
registry. A mismatched stored catalog is journal corruption; an external third
scene value still requires reconciliation and is never overwritten.

Requests accept optional `timeout_ms` (100–120000, default 10000). The deadline
covers the supervised application worker, including registration and validation;
Cargo compilation is outside it. Trusted Rust callbacks are not sandboxed.

MCP `engine_native_authoring` and HTTP `POST /api/native-authoring` call the same
`Project` operation. Their request schema is also exposed through discovery.

## Check authored UI before Wasm

After native `inspect`, send the entire original `context` with
`operation:"ui_layout_batch"`. Its `request` uses the existing
[UI batch contract](../reference/ui.md#batch-authored-observations):

```json
{
  "operation": "ui_layout_batch",
  "context": {"project_id":"ORIGINAL_HASH","source_hash":"ORIGINAL_HASH","identities":{},"native_sha256":"ORIGINAL_HASH"},
  "request": {
    "validation_catalog": "ORIGINAL_CATALOG_HASH",
    "queries": [
      {"query":{"scene":"scenes/main.scene.json","viewport":[1280,720]},"document_revision":"ORIGINAL_DOCUMENT_HASH"},
      {"query":{"scene":"scenes/main.scene.json","viewport":[390,844]},"document_revision":"ORIGINAL_DOCUMENT_HASH"},
      {"query":{"scene":"scenes/main.scene.json","viewport":[844,390]},"document_revision":"ORIGINAL_DOCUMENT_HASH"}
    ]
  }
}
```

Replace the example context with the complete observed object, including its
identities; do not construct or refresh it yourself. Unlike exploratory ordinary
UI queries, this route requires the original catalog and every document revision.
All queries share one native preparation and supervised worker. The existing
limits apply: 1–16 queries, 64 KiB inner request and 8 MiB retained results.

`result.results` contains complete authored layouts, diagnostics and optional
mapped logical input. No gameplay startup or simulation step runs. Source,
executable and every original scene guard are rechecked before returning; stale
input fails the complete batch. The response retains the native context and
`acceptance:false`. Layout diagnostics still need assessment against your UI
policy; a successful query is not a passing visual check. Live bindings, GPU
pixels and device behavior require their separate checks.

Repeat the broken-and-repaired Focus HUD check with:

```sh
python3 scripts/check-native-ui-layout.py \
  --owned-project examples/workshop-game --output test-results/NEW_DIRECTORY
```

It checks desktop, portrait and landscape layouts, original guard rejection,
unchanged browser publications and complete authored native/Wasm equivalence.
It measures one three-viewport batch against three single-item batches, restores
original fixture bytes and cleans its private cache in `finally`. The final
iteration also verifies the existing gameplay scenarios and save continuations.

The October 25 acceptance record covers all
nine authored layout/input comparisons and all 11 existing gameplay/save cases.
Three alternating-order warm samples measured a median 2.13 seconds for one
three-viewport batch versus 6.37 seconds for three single-item batches. These are
shared-host observations, not performance guarantees. Cleanup removed 7.25 GiB
of generated output while retaining current publications and evidence.

## Live desktop scene hot-reload

To inspect guarded scene edits (`apply` / `transact`) live in a native desktop
window without relaunching the player on every edit, start standalone play with
opt-in hot-reload:

```sh
target/debug/engine play --project /absolute/game --profile dev --hot-reload
```

The player polls the authored scene file and also reloads on demand when you
press `F6`. Every reload validates a fresh candidate simulation (`Simulation::new`,
UI/input/resource validation) before swapping `PlayerRuntime::Scene` and snapping
`PresentationHistory`. Invalid JSON or schema failures roll back cleanly—keeping
the running simulation intact, reporting a bounded error in the title bar and
the F3 HUD line (`HOTRELOAD OK:<ok> ERR:<err>`), and recovering on the next
valid save. A game with a `ProgressContract` re-enters the scene with its last saved
record instead of the registered defaults, and a record that cannot be prepared fails the
reload ([durable progress](native-player.md#durable-progress)). `--hot-reload` is rejected with `--target web`, `--coop-join`, and
`--offscreen`.

## Check behavior, then the paired build

Run a declared native scenario as soon as the wiring is ready:

```sh
target/debug/engine feedback --project /absolute/game \
  --request /absolute/game/tests/ability.scenario.json
target/debug/engine verify --project /absolute/game --mode iteration \
  --output /absolute/game/.engine/evidence/NEW_DIRECTORY
```

Check `result.passed` for scenario assertions. Native feedback establishes neither
native/Wasm parity nor device behavior. Iteration verification builds the pair
and checks the declared scenarios and save continuations. Full target verification
remains the packaging and device acceptance route.

The repeatable check uses the existing Workshop Focus fixture:

```sh
python3 scripts/check-native-authoring.py \
  --owned-project examples/workshop-game --output test-results/NEW_DIRECTORY
```

It temporarily changes the Focus declaration and HUD label, verifies original
guards and exact retries, restores authored bytes, and runs native feedback plus
complete iteration verification. Native steps deliberately point wasm-bindgen
at an absent executable and check that selected publications remain unchanged.
The helper retains reports and cleans its owned fixture cache in `finally`.
Use `--keep-build-cache` only for an immediate follow-up investigation.

The native-authoring, native UI layout and live UI feedback proof helpers accept
`--timeout SECONDS` (5,400 by default). It bounds each proof-owned command and is
also passed to the nested iteration verifier, avoiding an unexpected shorter
build deadline. A timeout remains a failed, unverified stage; inspect retained
logs and rerun into a fresh output directory with an appropriate explicit limit.

The October 25 acceptance record covers all
11 Workshop scenarios, exact native/Wasm and save comparisons, stale guards,
context-bound retries and unchanged browser selection during native authoring.
Warm discovery/inspection took about 3.6–5.1 seconds and exact retries under
40 milliseconds on a shared host. The final iteration took 50.9 seconds;
these individual samples are not performance guarantees. Cleanup removed about
7.6 GiB of generated output while retaining current publications and evidence.
