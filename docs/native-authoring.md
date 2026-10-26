# Native authoring feedback

Use native authoring after a gameplay Rust edit when you need to discover a new
action or component and wire it into an existing scene before compiling Wasm:

```sh
target/debug/engine native-authoring --project /absolute/game \
  --request /absolute/game/.engine/scratch/author.json
```

This explicit dev workflow compiles only the project's native application, using
its existing private Cargo cache. It does not create or select a publication,
update Studio, or change the selected browser bundle. Normal discovery and
authoring operations keep their existing paired-build behavior.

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

The [October 25 acceptance record](native-authoring-acceptance.json) covers all
11 Workshop scenarios, exact native/Wasm and save comparisons, stale guards,
context-bound retries and unchanged browser selection during native authoring.
Warm discovery/inspection took about 3.6–5.1 seconds and exact retries under
40 milliseconds on a shared host. The final iteration took 50.9 seconds;
these individual samples are not performance guarantees. Cleanup removed about
7.6 GiB of generated output while retaining current publications and evidence.
