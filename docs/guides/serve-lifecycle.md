# Public project service lifecycle

For a project with `runtime = "scripted"`, `kiln serve --project GAME --port PORT --web web`
runs the service in the current process using the supplied web bindings.
Build the SDK web package before opening [Studio replay](playtest-recording.md).

For a Rust game, `kiln serve --project GAME --port PORT --web web` builds or reuses the current
publication and launches its matching compiled service. It remains attached to
that child. `engine dev` additionally watches source changes, retains the running
last-good child during compilation, and replaces it after a successful build.
Studio observes the newly selected publication and reloads when no edit is
pending. A compiler failure leaves the selected publication and existing live
browser game available; it does not make broken source a launchable build.

The wrapper owns a parent-watch pipe for its direct service. Keep that writer
alive while waiting for the service; Rust's `Child::wait` closes stdin still
stored inside `Child`. Closing the watch pipe early makes the service interpret
an ordinary wait as parent loss. Parent exit must close the pipe and end the
watched service. This supervision covers the direct trusted application, not
arbitrary plugin-created process trees.

Run the repeatable public-interface/browser proof with the existing counter
fixture from the packaging or first-run investigation:

```sh
python3 scripts/check-serve-workflow.py \
  --fixture EXISTING_COUNTER_FIXTURE \
  --output test-results/serve-lifecycle/NEW_RUN
```

Build a current `target/debug/engine` first. The helper needs pinned Rust/Wasm and
bindgen, Node, installed Playwright/Chrome, POSIX `ps`/signals, local loopback and
12 GiB free. It copies only authored files from the existing fixture and owns at
most one private target. It does not scaffold another game or borrow another
project's cache. Compiler work should run sequentially.

The helper builds one coherent native/Wasm publication, launches the public
`serve` wrapper, observes submitted WebGL and WebGPU frames, and checks the known
counter factory. It then sends SIGTERM to the wrapper PID only and requires its
watched service and port to disappear before fallback cleanup. A separate public
`dev` launch exercises the existing counter multiplier edit, automatic browser
reload and changed compiled behavior, intentional compiler failure with live
last-good continuation, and recovery to another changed multiplier. It then
sends SIGKILL to the wrapper PID only and checks the same service shutdown.

Reports retain wrapper/service process observations, commands, selected IDs,
simulation identities, counter values, failed compiler status, browser errors,
screenshots and storage cleanup. Frame submission does not establish GPU
completion, display latency, physical input or audible output. Parent-only
checks happen before any process-group cleanup; fallback cleanup is reported and
cannot convert an orphan failure into a passing result. Browsers and owned groups
stop before `finish_proof` runs from `finally`. Sources and evidence remain;
compiler caches are removed unless `--keep-build-cache` was explicitly selected.

Recorded acceptance is in the portable report.
The earlier first-run measurement retains its historical
direct-service bypass and does not establish public-wrapper behavior.

## Recorded local acceptance

The October 21 macOS run passed with Chrome 155 on both backends. The public
`serve` wrapper stayed alive through initial frame submission and known counter
behavior. Parent-only SIGTERM ended its watched service in 0.102 seconds; the
owned group was empty and its port closed. Public `dev` observed multiplier
28 → 29, retained the 29 factory during an intentional compiler error, advanced
the existing live counter from 29 to 58, then automatically reloaded multiplier
30 after recovery. Both backends reported the corresponding publication and
simulation identities with no page errors or asset errors. Parent-only SIGKILL
ended the final watched service in 0.224 seconds with an empty group and closed
port. Neither shutdown needed fallback cleanup.

One local edit-to-both-observed-frames-and-behavior clock was 22.688 seconds;
recovery took 21.194 seconds. These clocks include automatic polling/reload and
sequential browser checks; no performance threshold is claimed. The initial cold
native/Wasm build took 358.649 seconds, with unrelated compiler work observed
outside this task. Counter assertions are smoke checks with small tolerances;
this service-only change does not claim new exact simulation conformance.
Screenshots follow the counter moving outside the default camera, so they do not
claim visible scene geometry. The submitted-frame counters and loaded identities
are the rendering evidence.

The proof created one private target, peaking at 5,249,163,264 allocated bytes at
the final measurement. After both services and browsers stopped, `finish_proof`
removed that target and the obsolete first publication (112,934,912 bytes),
retaining source, logs, screenshots, the report and two recent publications.
Existing user caches were untouched. Raw evidence is under
`test-results/serve-lifecycle-20261021/run-01`; the portable report preserves the
tested source and CLI hashes, IDs, observations and explicit limits.
