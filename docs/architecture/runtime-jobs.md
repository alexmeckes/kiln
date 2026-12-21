# Budgeted runtime computations

`engine_core::jobs` supplies opt-in typed, resumable computations for deterministic
runtime work such as bounded graph search. Jobs run serially by default. Explicitly
registered parallel jobs can execute independent captured steps on bounded native
workers, with the same serial fallback on Wasm. This is not a parallel system
scheduler, asynchronous I/O service or wall-clock budget. Game rules and application
graph formats stay in the application plugin.
The separate [resource-loading contract](resource-loading.md) owns host I/O.

## Registration and work units

Install `RuntimeJobsPlugin { limits: JobLimits { work_units_per_tick: 3,
..JobLimits::default() } }`, then register each immutable implementation with
`builder.register_job::<Search>("game.search@1", descriptor)`. `RuntimeJob` defines
serializable, cloneable `Input`, `Progress` and `Output` types, and these methods:

```rust,ignore
fn reserved_bytes(input: &Self::Input) -> Result<usize, String>; // defaults to zero
fn validate_input(input: &Self::Input) -> Result<(), String>;
fn validate_progress(input: &Self::Input, progress: &Self::Progress)
    -> Result<(), String>;
fn validate_output(input: &Self::Input, progress: &Self::Progress,
    output: &Self::Output) -> Result<(), String>;
fn step(input: &Self::Input, progress: &Self::Progress)
    -> Result<JobStep<Self::Progress, Self::Output>, String>;
```

One call to `step` is **one declared work unit**. Return `Continue(progress)` or
`Complete { progress, output }`. Define a small bounded unit, such as expanding
one graph node with a bounded neighbor count. Input must capture every dependency
needed for deterministic continuation. Progress must contain the complete frontier,
visited set, tie-breaking state and other continuation data. Do not hide state in
a closure, static, RNG, mutable service or an unsaved allocation.

Callbacks receive only captured typed input and progress; they never receive an
`EngineWorld`. Implementations and validators are trusted Rust and must be pure,
deterministic, bounded and free of I/O, wall-clock reads and side effects. The
engine cannot preempt a callback that violates its declared unit contract. Input
and progress are read-only, including any interior state: callbacks must never
mutate them through shared pointers or interior mutability. Unit
quotas bound the number of callback calls, not CPU time or temporary allocations.
Version changes to callback semantics in the registration descriptor or compiled
application identity. Names and Rust marker types are unique; at most 64 types
can be registered. Descriptor JSON is bounded to 64 KiB and exact transport numbers.

## Opt-in native parallel execution

Register a reviewed pure implementation with
`builder.register_parallel_job::<Search>("game.search@1", descriptor)` and configure
`builder.set_job_worker_limit(4)?` after installing `RuntimeJobsPlugin`. Ordinary
`register_job` implementations retain serial execution. The worker limit defaults to one and accepts 1–8; it is a
transient host setting, not saved gameplay state. Parallel eligibility is explicit
in the catalog: switching registration mode changes checkpoint compatibility.
Changing only worker count does not; Wasm uses the same logical algorithm with
serial execution.

The boundary selects deterministic waves containing at most one step per distinct
job, preserving ascending-ticket round-robin order and the existing unit quota.
Native workers receive only captured input/progress, never the live world. All
workers join before the boundary continues; results are admitted in logical order,
not completion order. A job's next step cannot overlap its previous step. Ordinary
serial jobs are barriers to parallel work.

This is fork/join computation inside a tick, not background work spanning ticks.
A slow callback still delays that tick. Choose substantial independent work units;
thread startup and result admission can cost more than parallel execution saves
for small units. The callback purity contract also covers serialization and
validation: no thread-local randomness, shared mutable state, I/O or external effects.
Rust plugins remain trusted code rather than a sandbox.

Workers may compute later selected units before an earlier unit's result fails
admission. Such speculative results are discarded; complete queue publication
remains atomic. Application code must never depend on callback invocation counts
or completion timing. Native unwinding panics become job errors; process aborts
and Wasm traps cannot be recovered this way. Failure to create a native worker
also fails the boundary without publishing its candidate queue.

Cancellation, replacement, owner expiry and deadlines retain their existing
boundary rules. There is no concurrent live-world cancellation while a boundary
is running and no forced interruption of a callback. Running and pending saves
contain only the existing captured continuation and results, never worker handles.
Restore validates without executing steps; the next admitted boundary resumes the
saved work under the selected host worker count.

## Submit, revise and consume

```rust,ignore
let owner = world.entity_lifetime(actor_id).ok_or("Missing actor")?;
let handle = world.submit_job::<Search>(
    &owner, captured_graph, initial_frontier,
    JobOptions { input_revision: 7, expires_tick: Some(world.tick() + 120) },
)?;
// Save handle in registered typed game state.
match world.job_observation(&handle)?.map(|observation| observation.status) {
    Some(JobStatus::Completed { output, .. }) => {
        // Apply application policy to the published output, then acknowledge it.
        world.take_job_receipt(&handle)?;
    }
    Some(JobStatus::Cancelled { reason }) => { /* application recovery */ }
    _ => {}
}
```

`JobOptions::default()` uses revision zero and no deadline. Revision and deadline
must fit the engine's exact integer bound. `expires_tick` must be strictly later
than submission and is an exclusive gameplay-tick deadline: at tick >= deadline,
the next admitted boundary cancels before publishing or doing work.

`replace_job(&handle, input, progress, options)` atomically resets captured state
and returns a new handle. It requires a strictly newer explicit input revision
and the original live owner incarnation. A replacement can reset a running,
pending or terminal record. Success discards its previous result and continuation;
every old handle becomes stale immediately. Invalid input, progress, revision,
deadline or capacity leaves the original record and pending result unchanged.
The ticket and fair-queue position are retained. This API does not observe live
graph edits automatically: the producer must capture new inputs and revise or
cancel when their dependencies change.

Handles include scene identity, a monotonic ticket and input revision. They
serialize inside ordinary game resources without requiring their job marker type
to implement serde or Clone. Reads, cancellation and acknowledgement all compare
the captured revision and registered job type. A stale, acknowledged or
cross-scene handle cannot affect a different record. Handles are scene-local:
never copy them between independently built runtimes, including two fresh
runtimes built from the same scene. Restored continuations intentionally retain
valid saved handles. Acknowledgement never rewinds ticket serials.

`job_observation` returns `Running { progress, work_units }`,
`Pending { progress, work_units }`, `Completed { progress, work_units, output }`
or `Cancelled { reason }`. A newly queued record is Running with zero units.
Pending output is deliberately absent from this typed consumer API.
`take_job_receipt` acknowledges only a terminal record, returning its historical
owner, input revision and `Completed { output }` or `Cancelled { reason }`
outcome. Running/pending work cannot be acknowledged. Results are retained until
acknowledged and never flow through the lossy diagnostic event ring. The engine
never applies computed output to gameplay components; application consumers own
that decision and any additional live dependency checks they need.

## Boundary, fairness, pause and ownership

Only a valid gameplay-admitted step runs the job boundary. It executes after
[deferred structural commands](entity-lifecycle.md), before messages, time domains
and every scheduled system. In order, it:

1. Cancels pending/running records with expired owner incarnations or deadlines.
2. Publishes eligible completions produced by an earlier admitted boundary.
3. Selects running active records in ascending-ticket round-robin order, starting
   after the checkpointed last-served ticket and wrapping as needed. Each selection
   spends one unit; at most `work_units_per_tick` units are spent in total.

A completion becomes Pending immediately and receives no further units. Its
output becomes visible at the **next admitted boundary**, before consumers. Jobs
submitted by systems first receive work at the following admitted boundary. Jobs
submitted between ticks can receive work on the next step, and still need a
second boundary to publish. Pending results are rechecked for owner incarnation
and deadline before publication; replacing input or deleting/recreating an owner
cannot publish the old result. Destroying an owner through a deferred command
cancels its job before any pending completion can publish that same step.

Every job has an `EntityLifetime` owner. Submission rejects stale owners. The
owner's inherited activation gates both work and successful-result publication;
inactive owners retain their exact continuation/pending completion. Expired
owners and deadlines cancel before that activation gate. Already published
outcomes remain historical provenance and readable after owner destruction.

Global player pause freezes the entire job boundary, including automatic
cancellation and publication. No paused independent-domain pump spends units.
Jobs use the gameplay tick; named time-domain scales, zero scale, domain pause
and processing modes do not change them. Save, restore, startup, checkpoint
inspection and zero-time reconciliation never execute a computation step or
publish a pending completion. Preview builders retain typed registration and
validation but explicitly disable job execution; that flag changes catalog
identity, so live and preview checkpoints are incompatible.

`cancel_job(&handle)` immediately records `Explicit` cancellation for running or
pending work; repeated cancellation returns false. `cancel_jobs_owned(&lifetime)`
does the same for exactly one incarnation. Explicit cancellation discards pending
successful output, is available during an authorized zero-time edit, and cannot
undo published output. Automatic reasons are `OwnerExpired` and
`DeadlineExpired`. Cancellation does not remove entities or other subsystem work.

## Bounds, errors and exact checkpoints

Default limits are **64 total records**, **64 units per admitted tick**, **64 KiB
per record** and **512 KiB for the complete queue**. The configurable maxima are
64 records, 4096 units, 512 KiB per record and 4 MiB total. Limits must be positive;
total bytes must cover at least the per-record limit. Terminal unacknowledged
records retain their slot and byte cost. Active records reserve 128 additional
bytes each for terminal metadata so later cancellation/publication cannot exhaust
an already admitted record's envelope. Queue metadata is part of the total bound.

`try_submit_job` has the same validation as `submit_job` but returns
`JobAdmission::AtCapacity` for full slot/aggregate budgets without consuming a
ticket. Invalid jobs and a per-record limit too small for the job remain errors;
retrying cannot repair that configuration. Checked callbacks expose both methods.

A job can implement `reserved_bytes(input)` with a conservative bound for its
complete serialized record throughout execution, including input, progress,
output and metadata. Nonzero reservations remain charged until acknowledgement,
including cancelled/completed receipts. Admission checks the reservation and
steps cannot exceed it. This lets producers wait for capacity without an admitted
job unexpectedly exhausting the shared byte budget as its frontier grows. Zero
preserves the legacy per-boundary growth checks. Saved reservations are recomputed
from captured input and must agree; reservation calculations are trusted bounded
callbacks with the same purity contract as validators.

`job_input` reads the immutable capture with normal handle guards.
`job_input_identity` supplies an opaque transient equality token for derived
consumer validation caches. It survives boundary clones but changes on
submission, replacement and resource decoding/restore, even for the same saved
handle. Keep it outside saves; use it only to skip recertifying an unchanged
capture, never to choose gameplay outcomes.

Payloads are immutable shared data in memory. Lazy typed caches are populated
from decoded JSON, never from pre-serialization Rust values, preserving custom
serde round-trip behavior. Transient certificates avoid
revalidating unchanged typed payloads, and exact cached JSON sizes avoid scanning
those payloads again during queue accounting. New continuation/output resets the
certificate; decoding a save rebuilds sizes and reruns validators. Metadata,
clocks, ownership and configured byte limits are still checked at each boundary.
These caches are never serialized and do not affect scheduling or publication.

Captured input/progress and every returned continuation/result pass JSON number,
byte, typed decoding and registered validation checks. The complete queue byte
budget is checked in logical unit order and before boundary publication. Parallel
waves may already have computed later pure units when an earlier result fails.
Failed submission/replacement is atomic and consumes no ticket. A callback error,
invalid continuation/result, unsafe JSON number, exhausted counter or exceeded
work-output byte bound quarantines the session under the normal kernel contract.
The candidate job queue does not publish partial boundary changes on failure;
earlier pause/deferred effects follow the kernel's existing fault semantics.

The private `engine.runtime_jobs@1` scene resource checkpoints all captured inputs,
progress, work counts, revisions, owner generations, deadlines, pending successful
outputs, publication boundaries, terminal outcomes, ticket serial and fairness
cursor. Restore validates the complete saved state and typed relationships without
calling `step`; it neither recomputes nor restarts unfinished work. Stale owners
and expired deadlines are allowed in a save and cancel at the next admitted
boundary. Future generations, invalid typed data, impossible completion boundaries,
unknown registered kinds, invalid revisions and byte/capacity violations reject
admission. Historical data is validated against the matching registered algorithm;
a checkpoint is not a cryptographic certificate that its computation was executed.

Whole-scene checkpoints/archives retain the queue. The plugin declares its absolute
submission, deadline, readiness and publication ticks through `ClockFields`; dormant
resume shifts them together without spending work or expiring a sleeping scene.
Captured application input timestamps are not inferred or rebased. Entity-only persistent or layer
transfers and ordinary session resources do not transfer jobs. Ticket ownership
is not an instruction to follow an entity into another world. Registered job
names/descriptors, quotas, scheduling/publication contract and preview execution
mode enter both runtime and authoring catalogs. Builders without the plugin
retain their previous catalog and schedule.

## Checked callbacks and verification

Checked `SystemWorld` exposes the same typed job methods. Declare
`system_access::JOBS` (`"$jobs"`) read permission to observe; write permission
permits submission, replacement, cancellation and acknowledgement. Submission and
replacement additionally require `ENTITIES` read permission to validate live owner
identity; capturing `entity_lifetime` also requires it. Writes permit reads. A
`$jobs` declaration without `RuntimeJobsPlugin` rejects before startup. Ignored
access errors still latch violations, and access-plan conflicts include `$jobs`.
The capability grants no component references, structural mutation or callback
access to the world.

Run `cargo test -p engine_core --test jobs --locked`. Focused checks cover bounded
work/fairness, every continuation/publication phase, exact restore, replacement
and stale handles, owner recycling, inherited inactivity, expiry, paused independent
pumps, byte/slot bounds, invalid saves, preview isolation, callback quarantine and
checked capabilities. The combined `jobs_volumes` fixture uses a bounded captured
graph search and explicit query volumes without game rules; the matching native/
Wasm conformance route is documented in the [scripts guide](../../scripts/README.md).

See the [combined acceptance record](../evidence/jobs-volumes-acceptance.json) for the tested
build, operation counts and exact native/Wasm continuation scope.

For one nested action lifetime shared with other subsystem work, use the explicit
[ownership-scope adapters](ownership-scopes.md). Cancellation preserves prior
observations and completed effects; each subsystem retains its existing bounds.

Parallel execution checks use `cargo test -p engine_core --test parallel_jobs
--test parallel_jobs_fixture --test parallel_jobs_restore --locked -j 2` and
`node scripts/check-parallel-jobs.mjs NEW_DIRECTORY`. Native probes establish
concurrent execution, serial barriers, ordered failure, worker joining and atomic
queue rejection. The shared fixture compares complete native/Wasm checkpoints and
continuation, including serial versus four-worker native execution.

Run `cargo run --release -p engine_core --example parallel_jobs --locked -j 2 --
--benchmark` for small and expensive captured-work measurements. It compares exact
results and reports complete boundary timing, including worker creation and result
validation; it is not a rendering or general frame-time benchmark.

The [recorded parallel-job acceptance](../evidence/parallel-jobs-acceptance.json) includes a
five-sample native release measurement across 11 boundaries: the expensive fixture
fell from 147.97 ms serial to 119.77 ms with four workers (19% less elapsed time),
while the small fixture rose from 0.47 ms to 1.71 ms. Validation remains serial and
is deliberately included. These are workload/host measurements, not a general
frame-rate guarantee; serial execution remains the default.
