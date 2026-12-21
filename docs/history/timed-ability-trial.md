# Timed ability authoring trial

On October 25, 2026, a fresh Sol agent added Focus to the existing
[Kinetic Workshop](../../examples/workshop-game/README.md). It used the quickstart,
domain guides and public project operations without reading engine implementation
code. A separate Sol agent repaired the observed source-inspection failure;
the coordinator owned browser verification. No new game was created.

Focus widens the delivery gate for 180 gameplay ticks, then recharges for 360.
It composes existing one-shot timers, the player pause control, mapped input,
typed saved game state and bound UI. The game owns the delivery rule; the engine
does not gain an ability framework. A held or rejected press cannot reactivate
the ability when recharge ends. Active and recharging saves continue exactly.

## What blocked the author

The documented first-step `inspect --source-only` returned `build_not_fresh` on
the stale project. This prevented public source discovery before compilation.
The shared `Project` operation now falls back to bounded authored-structure
inspection for unbuilt/stale applications. It preserves exact source revisions,
custom values and prefab references, with `validation_catalog:null` and explicit
`registry_validation.status:"not_performed"`. Current builds retain validated
observations. Startup, implicit builds, recovery and publication remain excluded.
See [guard interpretation](../guides/agent-quickstart.md#find-the-right-application).

Two smaller prerequisites also needed repair: the example's lockfile lacked four
packages required by the SDK's SHA-256 dependency update, and its existing content
generator requires Python 3.11+ for `tomllib`. The lock repair preserves unrelated
versions; the README now states the Python requirement.

## Observed workflow

| Measurement | This run |
| --- | --- |
| First recorded clock to first passing ability assertion and save continuation | About 9m 15s |
| Cold native feedback attempt | 328.65s wall; 327.69s native Cargo |
| Warm feedback retry, including the ability check | 3.63s wall; 1.18s native Cargo |
| First paired native/Wasm development build | 272.74s wall |
| Final iteration verification, all 11 declared cases | 25.13s wall |
| Final browser wrapper, both backends | 29.45s wall |

These are individual observations on a shared host, not a benchmark distribution
or a promised latency. The task's actual start was not captured precisely; the
first exact clock is the stated timing origin. Remaining pre-result time includes
reading, authoring, lock repair, coordination and checks, not isolated typing time.

The cold compile produced reusable artifacts but was correctly rejected because
coordinator-owned SDK test edits changed inputs during compilation. That retry is
a coordination cost, not an authoring defect. The first browser attempt used a
selector that also matched Studio's entity tree; scoping it to `#game-ui` fixed
the test. Editing the helper invalidated the project publication, and a second
wrapper attempt refused the old build pin. Final native/Wasm and browser evidence
both bind the subsequent current build. All failed attempts remain in evidence.

Cold compilation dominated this run because the previous proof had deliberately
removed the project's Cargo cache. Warm native feedback was useful once that
cache existed. Keep one cache during active work, and freeze source before an
admitted proof; this trial does not justify retaining every completed fixture cache.

## Verification and repeatability

- Seven game Rust tests passed, including expiry/rearm, an off-center delivery
  that succeeds only with Focus, and paused active/recharge save continuation.
- Eleven declared scenarios passed exact native/Wasm state and JSON save checks,
  including the original four game scenarios and seven Focus scenarios.
- Authored UI checks passed at desktop, portrait and landscape sizes.
- Real Chromium checks passed on WebGL2 and WebGPU: F-key and authored-button
  activation, live HUD and gate width, frozen pause state, active/recharge
  IndexedDB saves across page reload, held-input rejection, rearm and restart.
- Seven CLI observation tests and six existing recipe tests passed, alongside
  focused CLI Clippy, formatting and generator-preservation checks.

Run `engine verify --project examples/workshop-game --mode iteration --output
NEW_DIRECTORY` for the declared tests, UI and parity. Then use the selected
development build's `web` path and `build_id` from `engine build-status`:

```sh
target/debug/engine serve --project examples/workshop-game --port 4186 --web SELECTED_WEB_PATH
# In a second terminal, with the service running:
node examples/workshop-game/tools/check-focus.mjs \
  --url http://127.0.0.1:4186 --build-id SELECTED_BUILD_ID --output NEW_BROWSER_DIRECTORY
```

The helper requires the SDK's pinned browser dependencies and a fresh output
directory. It checks freshness before and after execution and closes its browser.
Stop the service before offline cache cleanup. Changing proof source can invalidate
the selected build; rebuild and pin the current publication before launching it.

The [acceptance record](../evidence/timed-ability-trial.json) pins source hashes, evidence paths
and scope. Raw logs, screenshots, requests and failed attempts are retained under
`test-results/timed-ability-trial-20261025/`. The proof-owned 8.02 GiB Cargo cache
and three obsolete publications were removed after all children exited; source,
evidence, selected/recent publications and reusable SDK dependencies remain.

This is development-runtime acceptance. It does not establish release packaging,
native GPU/audio output, physical gamepad hardware or game balance. The gamepad
scenario checks mapped samples, and browser automation uses actual browser input
events. Historical reports are not acceptance for later source edits.
