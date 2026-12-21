# Warm gameplay edit feedback

Studio boot now reuses its first project response and embedded assets. It performs
one complete project discovery instead of two, while schema/scene validation and
ordinary refresh behavior remain intact. The measurements below establish reduced
redundant work; they do not establish a wall-clock latency gain.

The lifecycle proof's 22.688-second edit clock includes sequential browser clicks,
stepping, JSON dumps and screenshots. It is not a first-frame measurement. The
warm-edit mode of `check-serve-workflow.py` measures three repeated code edits in
one copied existing counter project, then runs the same last-good compiler
failure/recovery and parent-only service teardown checks.

```sh
python3 scripts/check-serve-workflow.py \
  --fixture EXISTING_COUNTER_FIXTURE \
  --warm-samples 3 --keep-build-cache \
  --output test-results/warm-edit-feedback/BASELINE
# After the measured bottleneck has been changed and the CLI rebuilt:
python3 scripts/check-serve-workflow.py \
  --existing-project test-results/warm-edit-feedback/BASELINE/project \
  --warm-samples 3 \
  --output test-results/warm-edit-feedback/CANDIDATE
```

Retain the baseline cache only for this comparison. Both invocations use the same
copied fixture and private target. Candidate preparation first builds the changed
SDK into that target; this untimed preparation is separate from the warm gameplay
samples. Stop all owned processes between invocations, serialize compiler work,
and keep the platform, browser, profile and environment consistent. The final
invocation calls `finish_proof` after browser/service teardown. If the comparison
is abandoned, its owner must run bounded offline cleanup on the retained project.
No user project cache or shared target is involved.
`--existing-project` requires the helper's ownership marker and a successful
prior report that explicitly retained its copied fixture/cache. An unrelated
project is rejected before source edits, builds or cleanup.

Each timed interval starts immediately before replacing the existing counter
multiplier and ends when both browser contexts independently observe a new loaded
publication with a submitted frame. The observers run concurrently. Only the
shipped Studio makes build-status requests during that interval; the observer's
extra HTTP status request, factory stepping, JSON dumps and screenshots occur
afterward. The matching source code, publication/identity and counter behavior are
then checked before another edit. Both WebGL and WebGPU use fresh contexts once
per condition and remain open across that condition's samples.

The report records Node monotonic first-observation clocks and browser
`timeOrigin + first_submitted_at_ms` timestamps separately. Browser first
submission and observer detection are distinct endpoints; the epoch-derived
latency is a same-machine timestamp observation, not a GPU-completion measurement.
`dev-timings.jsonl` timestamps existing service phase/ready messages. Studio's
ordinary `/api/reload` responses and main-frame navigations are observed without
adding service requests. These records attribute compilation/staging, service
restart, status polling, navigation/submission and observer lag. Phase clocks can
overlap and must not be summed as if serial. Report medians and ranges across
samples, and retain all samples rather than discarding slow observations.

Frame submission establishes browser work submission and identity, not displayed
pixels, GPU completion, physical input or audio. Counter checks retain the small
smoke tolerances used by the lifecycle proof. Parent-only shutdown still happens
before process-group fallback; failure/recovery remains outside the repeated
warm latency samples. No performance threshold is imposed by this helper.

## Recorded local acceptance

The October 21 macOS investigation used the existing counter fixture, Chrome 155,
and both WebGL and WebGPU. All nine recorded warm samples remain in the evidence:

| Condition | Three edit-to-both-frame observations | Median |
| --- | --- | ---: |
| Original baseline | 20.825, 20.334, 21.754 s | 20.825 s |
| Discarded compact identity probe | 32.872, 27.935, 23.035 s | 27.935 s |
| Final Studio boot reuse | 33.224, 27.380, 31.350 s | 31.350 s |

These sequential runs do not show an end-to-end improvement. The machine had
uncontrolled load and unrelated compiler work; the only available baseline load
snapshot was taken after its samples. Compiler preparation is excluded. Baseline
counter multipliers were 30–35; the discarded experiment reused that copied cache
for 35–40. After its cleanup, final acceptance copied authored source into
`final/project` for 40–45, using one new private target. The code expression and
workload stayed the same. At most one task-owned private target existed at once.

The initial phase attribution found a roughly two-second identity probe on the
build path. Removing catalog construction did not improve the measured loop.
Ten alternating warmed probes found only about 63 ms median wall-time reduction,
and review found a skipped fallible authoring-preparation boundary. That Rust
experiment was discarded; all four affected Rust files were restored. First
executable admission and OS/process costs were not isolated well enough to
attribute the full first-launch phase to catalog construction.

A separate six-boot resource profile found the actual duplicate startup request:
the second serial `/api/project` cost 666–888 ms, median 740 ms. This led to the
narrow Studio change. A controlled ABBA comparison then used exact old/new
`web/app.js` source bytes against the same final game, CLI, native/Wasm payload
hashes, simulation identity and authoring identity. Every variant was packaged by
public `engine build` and served by the public `engine serve` wrapper. Native and
Wasm were reused on every build; no compiler target was created. There were four
fresh contexts per backend per condition, with all sixteen samples retained.

| Controlled boot observation | Before | After |
| --- | ---: | ---: |
| Project requests before first frame | 2 | 1 |
| Separate asset-list requests | 1 | 0 |
| Schema / scene requests | 1 / 1 | 1 / 1 |
| Median navigation to observed frame | 3.326 s | 3.944 s |
| WebGL median | 3.696 s | 4.800 s |
| WebGPU median | 3.053 s | 3.717 s |

This comparison confirms removal of one complete project scan and the duplicate
asset-list request. It does not show a boot wall-time improvement. Identical
new-code blocks ranged from 2.236 to 7.499 seconds amid substantial endpoint-time
variation. No slow samples were discarded and no retakes were used to select a
favorable result. The 740 ms attribution observation is not a promised saving.

Final public `dev` acceptance passed on both backends: three warm reloads ran the
changed factory; the intentional compiler failure retained the selected identity
and continued the live counter from 44 to 88; recovery loaded multiplier 45.
Parent-only SIGKILL stopped the watched service, emptied its group and closed the
port without fallback cleanup. The existing declared-suite verifier separately
passed exact complete native/Wasm state, serialized-save continuation and native
save import into Wasm. Every ABBA service also stopped after parent-only SIGTERM
without fallback cleanup. Actual renderer backends were checked.

The comparison checked the expected source bytes before every temporary write,
restored the final source in `finally`, and republished the fresh selected final
build. Its final build ID and native/Wasm hashes match the exact-parity proof.
The two task compiler targets were sequentially removed; peak measured private
compiler storage was 6,837,010,432 bytes. Final cleanup removed its 5,258,190,848-byte
target, then pruned obsolete publications after ABBA. Sources, reports, screenshots,
the before/after publications and hash receipts remain. An unused 47 MB static
browser copy was removed; the rejected experiment's small native benchmark copy
remains an evidence artifact. User caches were untouched.

The [portable acceptance report](../evidence/warm-edit-feedback-acceptance.json) records
all trial/raw-report hashes, all ABBA samples and public-build reuse receipts,
source/payload identities, exact verification and cleanup. Local raw evidence and
the pinned ABBA runner are under `test-results/warm-edit-feedback-20261021`.
That historical runner intentionally checks exact local source hashes and fixture
paths; it is not a general command for mutating arbitrary projects. The repeated
warm mode above is the reusable feedback measurement entrypoint.
