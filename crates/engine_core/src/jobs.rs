//! Deterministic, explicitly budgeted captured computations. A work unit is one
//! trusted pure callback, not a hard time limit or an operating-system task.
use super::*;
use crate::deferred_commands::EntityLifetime;
use crate::scopes::{ScopeCancellation, ScopeId};
use std::{fmt, marker::PhantomData, ops::Deref, sync::OnceLock};

pub const RUNTIME_JOBS: &str = "engine.runtime_jobs@1";
pub const MAX_RUNTIME_JOBS: usize = 64;
pub const MAX_JOB_TYPES: usize = 64;
pub const MAX_WORK_UNITS_PER_TICK: u32 = 4096;
pub const DEFAULT_JOB_BYTES: usize = 64 * 1024;
pub const DEFAULT_TOTAL_JOB_BYTES: usize = 512 * 1024;
pub const MAX_JOB_BYTES: usize = 512 * 1024;
pub const MAX_TOTAL_JOB_BYTES: usize = 4 * 1024 * 1024;
// Admission leaves room for terminal status metadata (publication tick or
// cancellation reason) without making a valid active job fail on completion.
const TERMINAL_RESERVE_BYTES: usize = 128;

/// All limits participate in catalog identity. Unacknowledged receipts occupy a
/// slot and byte capacity; capacity never silently evicts work or results.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct JobLimits {
    pub max_jobs: usize,
    pub work_units_per_tick: u32,
    pub max_job_bytes: usize,
    pub max_total_bytes: usize,
}
impl Default for JobLimits {
    fn default() -> Self {
        Self {
            max_jobs: MAX_RUNTIME_JOBS,
            work_units_per_tick: 64,
            max_job_bytes: DEFAULT_JOB_BYTES,
            max_total_bytes: DEFAULT_TOTAL_JOB_BYTES,
        }
    }
}
impl JobLimits {
    fn validate(&self) -> Result<(), String> {
        if self.max_jobs == 0
            || self.max_jobs > MAX_RUNTIME_JOBS
            || self.work_units_per_tick == 0
            || self.work_units_per_tick > MAX_WORK_UNITS_PER_TICK
            || self.max_job_bytes == 0
            || self.max_job_bytes > MAX_JOB_BYTES
            || self.max_total_bytes < self.max_job_bytes
            || self.max_total_bytes > MAX_TOTAL_JOB_BYTES
        {
            return Err("Invalid runtime job limits".into());
        }
        Ok(())
    }
}

/// Captured input/progress are the only callback arguments. Implementations must
/// be deterministic, pure, bounded per unit, and must not perform I/O, read clocks,
/// use global state or mutate a world. Validators obey the same purity contract.
/// Callback implementations and semantics must be versioned in the descriptor
/// or application identity. Rust callbacks cannot be forcibly preempted.
pub trait RuntimeJob: Send + Sync + 'static {
    type Input: Clone + Serialize + DeserializeOwned + Send + Sync + 'static;
    type Progress: Clone + Serialize + DeserializeOwned + Send + Sync + 'static;
    type Output: Clone + Serialize + DeserializeOwned + Send + Sync + 'static;
    /// Optional upper bound for the complete serialized record, including input,
    /// progress, output and metadata. A nonzero reservation is charged until the
    /// receipt is acknowledged. The runtime rejects steps that exceed it.
    /// Return zero for legacy payloads whose growth is checked per boundary.
    fn reserved_bytes(_input: &Self::Input) -> Result<usize, String> {
        Ok(0)
    }
    fn validate_input(input: &Self::Input) -> Result<(), String>;
    fn validate_progress(input: &Self::Input, progress: &Self::Progress) -> Result<(), String>;
    fn validate_output(
        input: &Self::Input,
        progress: &Self::Progress,
        output: &Self::Output,
    ) -> Result<(), String>;
    fn step(
        input: &Self::Input,
        progress: &Self::Progress,
    ) -> Result<JobStep<Self::Progress, Self::Output>, String>;
}

/// Backpressure never consumes a ticket or publishes partial state. A job that
/// cannot fit the configured per-record limit is an error, not backpressure.
pub enum JobAdmission<J> {
    Submitted(JobHandle<J>),
    AtCapacity,
}

pub enum JobStep<P, O> {
    Continue(P),
    Complete { progress: P, output: O },
}

/// Revision is chosen explicitly by the producer; replacements must increase it.
/// Expiry is an exclusive deadline in gameplay ticks: tick >= deadline cancels
/// before publication/work. It freezes with the global gameplay clock.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct JobOptions {
    pub input_revision: u64,
    pub expires_tick: Option<u64>,
}

/// Transient identity of an immutable captured input. Clones retain it; resource
/// decoding and replacement mint a new identity, including for the same handle.
/// Never persist this token or use it as simulation state.
#[derive(Clone, Debug, Default)]
pub struct JobInputIdentity(Arc<()>);
impl PartialEq for JobInputIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for JobInputIdentity {}

/// Scene-local identity. Restored continuations accept saved handles. Do not copy
/// handles between independent runtimes, including two builds of the same scene.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, bound = "")]
pub struct JobHandle<J> {
    scene_id: String,
    ticket: u64,
    input_revision: u64,
    #[serde(skip)]
    marker: PhantomData<fn() -> J>,
}
impl<J> Clone for JobHandle<J> {
    fn clone(&self) -> Self {
        Self {
            scene_id: self.scene_id.clone(),
            ticket: self.ticket,
            input_revision: self.input_revision,
            marker: PhantomData,
        }
    }
}
impl<J> fmt::Debug for JobHandle<J> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JobHandle")
            .field("scene_id", &self.scene_id)
            .field("ticket", &self.ticket)
            .field("input_revision", &self.input_revision)
            .finish()
    }
}
impl<J> PartialEq for JobHandle<J> {
    fn eq(&self, other: &Self) -> bool {
        self.scene_id == other.scene_id
            && self.ticket == other.ticket
            && self.input_revision == other.input_revision
    }
}
impl<J> Eq for JobHandle<J> {}
impl<J> JobHandle<J> {
    pub fn ticket(&self) -> u64 {
        self.ticket
    }
    pub fn input_revision(&self) -> u64 {
        self.input_revision
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobCancellation {
    Explicit,
    OwnerExpired,
    DeadlineExpired,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum JobStatus<P, O> {
    Running {
        progress: P,
        work_units: u64,
    },
    /// The output is deliberately unavailable until the next admitted boundary.
    Pending {
        progress: P,
        work_units: u64,
    },
    Completed {
        progress: P,
        work_units: u64,
        output: O,
    },
    Cancelled {
        reason: JobCancellation,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JobObservation<P, O> {
    pub owner: EntityLifetime,
    pub input_revision: u64,
    pub status: JobStatus<P, O>,
}
pub type TypedJobObservation<J> =
    JobObservation<<J as RuntimeJob>::Progress, <J as RuntimeJob>::Output>;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum JobOutcome<O> {
    Completed { output: O },
    Cancelled { reason: JobCancellation },
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JobReceipt<O> {
    /// Historical provenance; published receipts survive owner destruction.
    pub owner: EntityLifetime,
    pub input_revision: u64,
    pub outcome: JobOutcome<O>,
}

/// Private immutable transport data. Cloning a boundary candidate shares payloads;
/// deserialization rebuilds their sizes rather than trusting saved cache metadata.
#[derive(Clone, Debug)]
struct CachedPayload(Arc<Payload>);
struct Payload {
    value: Value,
    bytes: usize,
    decoded: OnceLock<Arc<dyn Any + Send + Sync>>,
}
impl fmt::Debug for Payload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Payload")
            .field("value", &self.value)
            .field("bytes", &self.bytes)
            .field("decoded", &self.decoded.get().is_some())
            .finish()
    }
}
impl CachedPayload {
    fn new(value: Value) -> Result<Self, String> {
        let bytes = serialized_len(&value)?;
        Ok(Self(Arc::new(Payload {
            value,
            bytes,
            decoded: OnceLock::new(),
        })))
    }
    fn bytes(&self) -> usize {
        self.0.bytes
    }
}
impl Deref for CachedPayload {
    type Target = Value;
    fn deref(&self) -> &Value {
        &self.0.value
    }
}
impl Serialize for CachedPayload {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.value.serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for CachedPayload {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

/// Count exactly the bytes the ordinary JSON serializer would write, without
/// allocating another potentially large buffer.
fn serialized_len(value: &impl Serialize) -> Result<usize, String> {
    struct Counter(usize);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_add(bytes.len())
                .ok_or_else(|| std::io::Error::other("Runtime job byte counter overflow"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, value).map_err(|error| error.to_string())?;
    Ok(counter.0)
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum State {
    Running,
    Pending {
        ready_tick: u64,
        output: CachedPayload,
    },
    Completed {
        ready_tick: u64,
        published_tick: u64,
        output: CachedPayload,
    },
    Cancelled {
        reason: JobCancellation,
    },
}
impl State {
    fn active(&self) -> bool {
        matches!(self, Self::Running | Self::Pending { .. })
    }
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    kind: String,
    #[serde(skip)]
    input_identity: JobInputIdentity,
    // A successful certificate covers immutable input, reservation, progress and
    // optional output only. Owner/clock/publication checks always run separately.
    // New progress replaces this cache; resource decoding starts it empty.
    #[serde(skip)]
    validated_payload: Arc<OnceLock<()>>,
    // Input validation/reservation remain valid when only progress advances.
    // This certificate, like the payload cache, starts empty after decoding.
    #[serde(skip)]
    validated_input: Arc<OnceLock<()>>,
    #[serde(default, skip_serializing_if = "is_zero")]
    reserved_bytes: usize,
    owner: EntityLifetime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scope: Option<ScopeId>,
    input_revision: u64,
    submitted_tick: u64,
    expires_tick: Option<u64>,
    input: CachedPayload,
    progress: CachedPayload,
    work_units: u64,
    state: State,
}
fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// One serialization contract serves both actual records and their lightweight
/// size envelopes, so optional fields and state layouts cannot drift apart.
#[derive(Serialize)]
struct RecordWire<'a, P> {
    kind: &'a str,
    #[serde(skip_serializing_if = "is_zero")]
    reserved_bytes: usize,
    owner: &'a EntityLifetime,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<&'a ScopeId>,
    input_revision: u64,
    submitted_tick: u64,
    expires_tick: Option<u64>,
    input: P,
    progress: P,
    work_units: u64,
    state: StateWire<'a, P>,
}
#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum StateWire<'a, P> {
    Running,
    Pending {
        ready_tick: u64,
        output: P,
    },
    Completed {
        ready_tick: u64,
        published_tick: u64,
        output: P,
    },
    Cancelled {
        reason: &'a JobCancellation,
    },
}
impl Record {
    fn wire<'a, P>(&'a self, payload: impl Fn(&'a CachedPayload) -> P) -> RecordWire<'a, P> {
        let state = match &self.state {
            State::Running => StateWire::Running,
            State::Pending { ready_tick, output } => StateWire::Pending {
                ready_tick: *ready_tick,
                output: payload(output),
            },
            State::Completed {
                ready_tick,
                published_tick,
                output,
            } => StateWire::Completed {
                ready_tick: *ready_tick,
                published_tick: *published_tick,
                output: payload(output),
            },
            State::Cancelled { reason } => StateWire::Cancelled { reason },
        };
        RecordWire {
            kind: &self.kind,
            reserved_bytes: self.reserved_bytes,
            owner: &self.owner,
            scope: self.scope.as_ref(),
            input_revision: self.input_revision,
            submitted_tick: self.submitted_tick,
            expires_tick: self.expires_tick,
            input: payload(&self.input),
            progress: payload(&self.progress),
            work_units: self.work_units,
            state,
        }
    }
    fn serialized_bytes(&self) -> Result<usize, String> {
        let (output_bytes, output_placeholder) = match &self.state {
            State::Pending { output, .. } | State::Completed { output, .. } => (output.bytes(), 4),
            _ => (0, 0),
        };
        // Each unit placeholder is exactly JSON `null` (four bytes).
        Ok(serialized_len(&self.wire(|_| ()))? - 8 - output_placeholder
            + self.input.bytes()
            + self.progress.bytes()
            + output_bytes)
    }
}
impl Serialize for Record {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.wire(|payload| payload).serialize(serializer)
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeJobs {
    serial: u64,
    cursor: u64,
    entries: BTreeMap<u64, Record>,
}
#[derive(Clone)]
struct JobBinding {
    ty: TypeId,
    descriptor: Value,
    parallel: bool,
    validate: fn(&Record) -> Result<(), String>,
    step: fn(&CachedPayload, &CachedPayload) -> Result<WireStep, String>,
}
struct WireStep {
    progress: CachedPayload,
    output: Option<CachedPayload>,
}
#[derive(Clone)]
pub(crate) struct JobRegistry {
    limits: JobLimits,
    bindings: BTreeMap<String, JobBinding>,
    execute: bool,
    worker_limit: usize,
}

#[derive(Default)]
pub struct RuntimeJobsPlugin {
    pub limits: JobLimits,
}
impl Plugin for RuntimeJobsPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        self.limits.validate()?;
        if builder.registry.runtime_jobs.is_some() {
            return Err("RuntimeJobsPlugin is already installed".into());
        }
        builder.register_resource(RUNTIME_JOBS, RuntimeJobs::default(), validate_shape)?;
        builder.register_resource_clock_fields::<RuntimeJobs>(
            RUNTIME_JOBS,
            ClockFields::new(&[
                "/entries/*/submitted_tick",
                "/entries/*/expires_tick",
                "/entries/*/state/ready_tick",
                "/entries/*/state/published_tick",
            ]),
        )?;
        builder.registry.runtime_jobs = Some(JobRegistry {
            limits: self.limits.clone(),
            bindings: BTreeMap::new(),
            execute: true,
            worker_limit: 1,
        });
        Ok(())
    }
}

fn wire<T: Serialize>(value: &T) -> Result<CachedPayload, String> {
    let value = serde_json::to_value(value).map_err(|e| e.to_string())?;
    validate_wire_numbers(&value)?;
    CachedPayload::new(value)
}
fn decode<T: DeserializeOwned + Send + Sync + 'static>(
    payload: &CachedPayload,
) -> Result<Arc<T>, String> {
    if payload.0.decoded.get().is_none() {
        // Always decode from immutable transport, including freshly returned
        // progress/output. Seeding this cache from pre-wire Rust values would
        // change behavior for custom or intentionally lossy serde implementations.
        let value = T::deserialize(&payload.0.value).map_err(|error| error.to_string())?;
        let _ = payload.0.decoded.set(Arc::new(value));
    }
    payload
        .0
        .decoded
        .get()
        .unwrap()
        .clone()
        .downcast::<T>()
        .map_err(|_| "Runtime job payload decoded with a different registered Rust type".into())
}
fn decode_owned<T: Clone + DeserializeOwned + Send + Sync + 'static>(
    payload: &CachedPayload,
) -> Result<T, String> {
    Ok((*decode::<T>(payload)?).clone())
}
// A job's reservation does not know which optional engine-owned scope tag it
// will carry. Add that exact immutable wire overhead without changing ordinary
// jobs' reservation values or serialization.
fn job_reservation<J: RuntimeJob>(
    input: &J::Input,
    scope: Option<&ScopeId>,
) -> Result<usize, String> {
    let declared = J::reserved_bytes(input)?;
    if declared == 0 {
        return Ok(0);
    }
    let Some(scope) = scope else {
        return Ok(declared);
    };
    let overhead = serialized_len(scope)?
        .checked_add(9) // Comma plus the JSON field name `"scope":`.
        .ok_or("Scoped runtime job reservation overflow")?;
    let base = declared
        .checked_add(overhead)
        .ok_or("Scoped runtime job reservation overflow")?;
    let original_digits = declared.ilog10();
    let mut reserved = base;
    loop {
        // The reservation is itself serialized. Crossing a decimal boundary
        // adds bytes to the record, which the final reservation must also cover.
        // This monotone fixed point takes at most usize's decimal digit count.
        let growth = (reserved.ilog10() - original_digits) as usize;
        let next = base
            .checked_add(growth)
            .ok_or("Scoped runtime job reservation overflow")?;
        if next == reserved {
            return Ok(reserved);
        }
        reserved = next;
    }
}

fn validate_typed<J: RuntimeJob>(record: &Record) -> Result<(), String> {
    let input = decode::<J::Input>(&record.input)?;
    let progress = decode::<J::Progress>(&record.progress)?;
    if record.validated_input.get().is_none() {
        J::validate_input(&input)?;
        if record.reserved_bytes != job_reservation::<J>(&input, record.scope.as_ref())? {
            return Err("Runtime job reservation does not match captured input".into());
        }
        let _ = record.validated_input.set(());
    }
    J::validate_progress(&input, &progress)?;
    if let State::Pending { output, .. } | State::Completed { output, .. } = &record.state {
        let output = decode::<J::Output>(output)?;
        J::validate_output(&input, &progress, &output)?;
    }
    Ok(())
}
fn step_typed<J: RuntimeJob>(
    input: &CachedPayload,
    progress: &CachedPayload,
) -> Result<WireStep, String> {
    let input = decode::<J::Input>(input)?;
    let progress = decode::<J::Progress>(progress)?;
    match J::step(&input, &progress)? {
        JobStep::Continue(progress) => Ok(WireStep {
            progress: wire(&progress)?,
            output: None,
        }),
        JobStep::Complete { progress, output } => Ok(WireStep {
            progress: wire(&progress)?,
            output: Some(wire(&output)?),
        }),
    }
}
impl EngineBuilder {
    /// Set the maximum number of concurrent captured job callbacks (1..=8).
    /// This host execution setting does not affect the catalog or saved state.
    /// Wasm always executes callbacks on the simulation thread.
    pub fn set_job_worker_limit(&mut self, workers: usize) -> Result<&mut Self, String> {
        if !(1..=8).contains(&workers) {
            return Err("Runtime job worker limit must be 1..=8".into());
        }
        self.registry
            .runtime_jobs
            .as_mut()
            .ok_or("Install RuntimeJobsPlugin first")?
            .worker_limit = workers;
        Ok(self)
    }

    /// Opt a pure captured job into concurrent execution with other opted-in jobs.
    /// The same purity and bounded-unit contract applies on every platform.
    pub fn register_parallel_job<J: RuntimeJob>(
        &mut self,
        name: &str,
        descriptor: Value,
    ) -> Result<&mut Self, String> {
        self.register_job::<J>(name, descriptor)?;
        self.registry
            .runtime_jobs
            .as_mut()
            .unwrap()
            .bindings
            .get_mut(name)
            .unwrap()
            .parallel = true;
        Ok(self)
    }

    /// Register immutable typed callback code; no job callback executes here.
    pub fn register_job<J: RuntimeJob>(
        &mut self,
        name: &str,
        descriptor: Value,
    ) -> Result<&mut Self, String> {
        if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            return Err("Job names require 1..128 non-control characters".into());
        }
        validate_wire_numbers(&descriptor)?;
        if serialized_len(&descriptor)? > DEFAULT_JOB_BYTES {
            return Err("Job descriptor exceeds 64 KiB".into());
        }
        let registry = self
            .registry
            .runtime_jobs
            .as_mut()
            .ok_or("Install RuntimeJobsPlugin first")?;
        if registry.bindings.len() >= MAX_JOB_TYPES {
            return Err("Runtime job type capacity reached".into());
        }
        if registry.bindings.contains_key(name)
            || registry
                .bindings
                .values()
                .any(|b| b.ty == TypeId::of::<J>())
        {
            return Err("Duplicate runtime job name or Rust type".into());
        }
        registry.bindings.insert(
            name.into(),
            JobBinding {
                ty: TypeId::of::<J>(),
                descriptor,
                parallel: false,
                validate: validate_typed::<J>,
                step: step_typed::<J>,
            },
        );
        Ok(self)
    }
}
fn binding<J: RuntimeJob>(registry: &Registry) -> Result<(&str, &JobBinding), String> {
    registry
        .runtime_jobs
        .as_ref()
        .ok_or("Install RuntimeJobsPlugin first")?
        .bindings
        .iter()
        .find(|(_, binding)| binding.ty == TypeId::of::<J>())
        .map(|(name, binding)| (name.as_str(), binding))
        .ok_or("Unregistered runtime job type".into())
}
fn validate_shape(queue: &RuntimeJobs) -> Result<(), String> {
    if queue.serial > MAX_TICK
        || queue.cursor > queue.serial
        || queue.entries.len() > MAX_RUNTIME_JOBS
        || queue
            .entries
            .keys()
            .any(|id| *id == 0 || *id > queue.serial)
    {
        return Err("Invalid runtime job identity or capacity".into());
    }
    Ok(())
}
fn record_charge(record: &Record, bytes: usize) -> usize {
    let terminal = if record.state.active() {
        TERMINAL_RESERVE_BYTES
    } else {
        0
    };
    (bytes + terminal).max(record.reserved_bytes)
}
fn has_capacity(queue: &RuntimeJobs, limits: &JobLimits) -> Result<bool, String> {
    validate_shape(queue)?;
    let bytes = queue_bytes(queue, true)?;
    Ok(queue.entries.len() <= limits.max_jobs && bytes <= limits.max_total_bytes)
}

#[inline]
fn decimal_digits(value: u64) -> usize {
    value.max(1).ilog10() as usize + 1
}

#[inline]
fn empty_queue_bytes(queue: &RuntimeJobs) -> usize {
    // Exact byte length of `{"serial":<u64>,"cursor":<u64>,"entries":{}}`.
    34 + decimal_digits(queue.serial) + decimal_digits(queue.cursor)
}

fn queue_bytes(queue: &RuntimeJobs, reserve_capacity: bool) -> Result<usize, String> {
    // The empty header already includes the entries object's braces. Each entry
    // then adds its quoted decimal ticket, colon, record and separating comma.
    let mut bytes = empty_queue_bytes(queue);
    for (position, (ticket, record)) in queue.entries.iter().enumerate() {
        let actual = record.serialized_bytes()?;
        let record_bytes = if reserve_capacity {
            record_charge(record, actual)
        } else {
            actual
        };
        let key_bytes = decimal_digits(*ticket) + 3;
        bytes = bytes
            .checked_add(key_bytes)
            .and_then(|bytes| bytes.checked_add(record_bytes))
            .and_then(|bytes| bytes.checked_add(usize::from(position > 0)))
            .ok_or("Runtime job capacity arithmetic overflow")?;
    }
    Ok(bytes)
}
fn validate_capacity(queue: &RuntimeJobs, limits: &JobLimits) -> Result<(), String> {
    if !has_capacity(queue, limits)? {
        return Err("Runtime job total capacity exceeded; acknowledge receipts".into());
    }
    Ok(())
}
fn validate_record_with_bytes(
    record: &Record,
    actual: usize,
    limits: &JobLimits,
    binding: &JobBinding,
) -> Result<(), String> {
    if record.reserved_bytes > 0
        && actual
            + if record.state.active() {
                TERMINAL_RESERVE_BYTES
            } else {
                0
            }
            > record.reserved_bytes
    {
        return Err("Runtime job exceeded its declared reservation".into());
    }
    if record_charge(record, actual) > limits.max_job_bytes {
        return Err("Runtime job payload capacity exceeded; increase max_job_bytes".into());
    }
    if record.validated_payload.get().is_none() {
        if record.validated_input.get().is_none() {
            validate_wire_numbers(&record.input)?;
        }
        validate_wire_numbers(&record.progress)?;
        match &record.state {
            State::Pending { output, .. } | State::Completed { output, .. } => {
                validate_wire_numbers(output)?
            }
            _ => {}
        }
        (binding.validate)(record)?;
        // Publish only successful validation. Candidate clones may share this
        // certificate because payloads are private and immutable, and every step
        // replaces it before validating returned progress/output.
        let _ = record.validated_payload.set(());
    }
    Ok(())
}
fn validate_record(
    record: &Record,
    limits: &JobLimits,
    binding: &JobBinding,
) -> Result<(), String> {
    validate_record_with_bytes(record, record.serialized_bytes()?, limits, binding)
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let Some(registry) = &world.registry.runtime_jobs else {
        return Ok(());
    };
    let queue = world
        .resource::<RuntimeJobs>()
        .ok_or("Missing runtime job state")?;
    validate_shape(queue)?;
    if queue.entries.is_empty() {
        if empty_queue_bytes(queue) > registry.limits.max_total_bytes {
            return Err("Runtime job total capacity exceeded; acknowledge receipts".into());
        }
        return Ok(());
    }
    if queue.entries.len() > registry.limits.max_jobs {
        return Err("Runtime job total capacity exceeded; acknowledge receipts".into());
    }
    let mut total_bytes = empty_queue_bytes(queue);
    let mut entry_bytes = Vec::with_capacity(queue.entries.len());
    for (position, (ticket, record)) in queue.entries.iter().enumerate() {
        let actual = record.serialized_bytes()?;
        let record_bytes = record_charge(record, actual);
        let key_bytes = decimal_digits(*ticket) + 3;
        total_bytes = total_bytes
            .checked_add(key_bytes)
            .and_then(|bytes| bytes.checked_add(record_bytes))
            .and_then(|bytes| bytes.checked_add(usize::from(position > 0)))
            .ok_or("Runtime job capacity arithmetic overflow")?;
        entry_bytes.push(actual);
    }
    if total_bytes > registry.limits.max_total_bytes {
        return Err("Runtime job total capacity exceeded; acknowledge receipts".into());
    }
    let generation = world
        .resource::<entity_lifecycle::EntityLifecycle>()
        .unwrap()
        .serial;
    for (record, actual) in queue.entries.values().zip(entry_bytes) {
        let valid_id = engine_model::is_canonical_uuid(&record.owner.entity_id);
        if !valid_id
            || record.owner.generation > generation
            || record.input_revision > MAX_TICK
            || record.submitted_tick > world.tick
            || record.work_units > MAX_TICK
            || record
                .expires_tick
                .is_some_and(|tick| tick <= record.submitted_tick || tick > MAX_TICK)
        {
            return Err("Invalid runtime job owner, revision or time".into());
        }
        if let Some(scope) = &record.scope {
            crate::scopes::validate_scope_binding(world, scope, &record.owner)?;
            // Open scopes with a stale owner remain restorable until the next
            // structural boundary expires the scope. Closed scopes cannot retain
            // active work, even when its output was only pending publication.
            if record.state.active() && !crate::scopes::scope_is_active(world, scope) {
                return Err("Active runtime job belongs to a closed ownership scope".into());
            }
        }
        match &record.state {
            State::Pending { ready_tick, .. } | State::Completed { ready_tick, .. } => {
                if record.work_units == 0
                    || *ready_tick <= record.submitted_tick
                    || *ready_tick > world.tick.saturating_add(1)
                {
                    return Err("Invalid runtime job completion boundary".into());
                }
                if let State::Completed { published_tick, .. } = record.state
                    && (published_tick < *ready_tick
                        || published_tick > world.tick
                        || record
                            .expires_tick
                            .is_some_and(|expiry| published_tick >= expiry))
                {
                    return Err("Invalid runtime job publication boundary".into());
                }
            }
            _ => {}
        }
        let binding = registry
            .bindings
            .get(&record.kind)
            .ok_or("Unknown saved runtime job kind")?;
        validate_record_with_bytes(record, actual, &registry.limits, binding)?;
    }
    // Stale owners remain restorable. Only the next admitted boundary cancels.
    Ok(())
}

impl EngineWorld {
    pub fn submit_job<J: RuntimeJob>(
        &mut self,
        owner: &EntityLifetime,
        input: J::Input,
        progress: J::Progress,
        options: JobOptions,
    ) -> Result<JobHandle<J>, String> {
        match self.try_submit_job::<J>(owner, input, progress, options)? {
            JobAdmission::Submitted(handle) => Ok(handle),
            JobAdmission::AtCapacity => {
                Err("Runtime job capacity reached; acknowledge receipts".into())
            }
        }
    }
    /// Submit without treating a full shared queue as a runtime failure.
    pub fn try_submit_job<J: RuntimeJob>(
        &mut self,
        owner: &EntityLifetime,
        input: J::Input,
        progress: J::Progress,
        options: JobOptions,
    ) -> Result<JobAdmission<J>, String> {
        self.try_submit_job_with_scope::<J>(owner, None, input, progress, options)
    }
    /// Submit a captured computation under an active, live ownership scope.
    pub fn submit_scoped_job<J: RuntimeJob>(
        &mut self,
        scope: &ScopeId,
        input: J::Input,
        progress: J::Progress,
        options: JobOptions,
    ) -> Result<JobHandle<J>, String> {
        match self.try_submit_scoped_job::<J>(scope, input, progress, options)? {
            JobAdmission::Submitted(handle) => Ok(handle),
            JobAdmission::AtCapacity => {
                Err("Runtime job capacity reached; acknowledge receipts".into())
            }
        }
    }
    /// Scope liveness and complete scoped byte capacity are checked before a
    /// ticket is consumed. Failed admission leaves both queues unchanged.
    pub fn try_submit_scoped_job<J: RuntimeJob>(
        &mut self,
        scope: &ScopeId,
        input: J::Input,
        progress: J::Progress,
        options: JobOptions,
    ) -> Result<JobAdmission<J>, String> {
        let owner = crate::scopes::require_live_scope(self, scope)?;
        self.try_submit_job_with_scope::<J>(&owner, Some(scope.clone()), input, progress, options)
    }
    fn try_submit_job_with_scope<J: RuntimeJob>(
        &mut self,
        owner: &EntityLifetime,
        scope: Option<ScopeId>,
        input: J::Input,
        progress: J::Progress,
        options: JobOptions,
    ) -> Result<JobAdmission<J>, String> {
        let (name, binding) = binding::<J>(&self.registry)?;
        let limits = &self.registry.runtime_jobs.as_ref().unwrap().limits;
        if self.entity_lifetime(&owner.entity_id).as_ref() != Some(owner) {
            return Err("Runtime job owner incarnation is not live".into());
        }
        validate_options(options, self.tick)?;
        let mut candidate = self.resource::<RuntimeJobs>().unwrap().clone();
        let ticket = candidate
            .serial
            .checked_add(1)
            .filter(|id| *id <= MAX_TICK)
            .ok_or("Runtime job ticket serial exhausted")?;
        let record = Record {
            kind: name.into(),
            input_identity: JobInputIdentity::default(),
            validated_payload: Arc::default(),
            validated_input: Arc::default(),
            reserved_bytes: job_reservation::<J>(&input, scope.as_ref())?,
            owner: owner.clone(),
            scope,
            input_revision: options.input_revision,
            submitted_tick: self.tick,
            expires_tick: options.expires_tick,
            input: wire(&input)?,
            progress: wire(&progress)?,
            work_units: 0,
            state: State::Running,
        };
        validate_record(&record, limits, binding)?;
        if candidate.entries.len() >= limits.max_jobs {
            return Ok(JobAdmission::AtCapacity);
        }
        candidate.serial = ticket;
        candidate.entries.insert(ticket, record);
        if !has_capacity(&candidate, limits)? {
            return Ok(JobAdmission::AtCapacity);
        }
        *self.resource_mut::<RuntimeJobs>().unwrap() = candidate;
        Ok(JobAdmission::Submitted(JobHandle {
            scene_id: self.scene_id.clone(),
            ticket,
            input_revision: options.input_revision,
            marker: PhantomData,
        }))
    }
    fn job_record<J: RuntimeJob>(&self, handle: &JobHandle<J>) -> Result<Option<&Record>, String> {
        let (name, _) = binding::<J>(&self.registry)?;
        if handle.scene_id != self.scene_id
            || handle.ticket == 0
            || handle.ticket > MAX_TICK
            || handle.input_revision > MAX_TICK
        {
            return Ok(None);
        }
        Ok(self
            .resource::<RuntimeJobs>()
            .unwrap()
            .entries
            .get(&handle.ticket)
            .filter(|record| record.kind == name && record.input_revision == handle.input_revision))
    }
    pub(crate) fn job_has_scope<J: RuntimeJob>(
        &self,
        handle: &JobHandle<J>,
    ) -> Result<bool, String> {
        Ok(self
            .job_record(handle)?
            .is_some_and(|record| record.scope.is_some()))
    }
    /// Replace captured inputs atomically. A failed replacement preserves the old
    /// revision and output; success makes every old handle stale immediately.
    pub fn replace_job<J: RuntimeJob>(
        &mut self,
        handle: &JobHandle<J>,
        input: J::Input,
        progress: J::Progress,
        options: JobOptions,
    ) -> Result<JobHandle<J>, String> {
        let old = self
            .job_record(handle)?
            .ok_or("Stale or unknown runtime job handle")?;
        if options.input_revision <= old.input_revision {
            return Err("Runtime job replacement requires a newer input revision".into());
        }
        if self.entity_lifetime(&old.owner.entity_id).as_ref() != Some(&old.owner) {
            return Err("Runtime job owner incarnation is not live".into());
        }
        if let Some(scope) = &old.scope {
            crate::scopes::require_live_scope(self, scope)?;
        }
        validate_options(options, self.tick)?;
        let (_, binding) = binding::<J>(&self.registry)?;
        let limits = &self.registry.runtime_jobs.as_ref().unwrap().limits;
        let record = Record {
            kind: old.kind.clone(),
            input_identity: JobInputIdentity::default(),
            validated_payload: Arc::default(),
            validated_input: Arc::default(),
            reserved_bytes: job_reservation::<J>(&input, old.scope.as_ref())?,
            owner: old.owner.clone(),
            scope: old.scope.clone(),
            input_revision: options.input_revision,
            submitted_tick: self.tick,
            expires_tick: options.expires_tick,
            input: wire(&input)?,
            progress: wire(&progress)?,
            work_units: 0,
            state: State::Running,
        };
        validate_record(&record, limits, binding)?;
        let mut candidate = self.resource::<RuntimeJobs>().unwrap().clone();
        candidate.entries.insert(handle.ticket, record);
        validate_capacity(&candidate, limits)?;
        *self.resource_mut::<RuntimeJobs>().unwrap() = candidate;
        Ok(JobHandle {
            scene_id: self.scene_id.clone(),
            ticket: handle.ticket,
            input_revision: options.input_revision,
            marker: PhantomData,
        })
    }
    pub fn job_input_identity<J: RuntimeJob>(
        &self,
        handle: &JobHandle<J>,
    ) -> Result<Option<JobInputIdentity>, String> {
        Ok(self
            .job_record(handle)?
            .map(|record| record.input_identity.clone()))
    }
    /// Read the immutable captured input, with the same scene/type/revision
    /// guards as observations. This never samples live dependencies or runs work.
    pub fn job_input<J: RuntimeJob>(
        &self,
        handle: &JobHandle<J>,
    ) -> Result<Option<J::Input>, String> {
        self.job_record(handle)?
            .map(|record| decode_owned(&record.input))
            .transpose()
    }
    pub fn job_observation<J: RuntimeJob>(
        &self,
        handle: &JobHandle<J>,
    ) -> Result<Option<TypedJobObservation<J>>, String> {
        let Some(record) = self.job_record(handle)? else {
            return Ok(None);
        };
        let status = match &record.state {
            State::Running => JobStatus::Running {
                progress: decode_owned(&record.progress)?,
                work_units: record.work_units,
            },
            State::Pending { .. } => JobStatus::Pending {
                progress: decode_owned(&record.progress)?,
                work_units: record.work_units,
            },
            State::Completed { output, .. } => JobStatus::Completed {
                progress: decode_owned(&record.progress)?,
                work_units: record.work_units,
                output: decode_owned(output)?,
            },
            State::Cancelled { reason } => JobStatus::Cancelled {
                reason: reason.clone(),
            },
        };
        Ok(Some(JobObservation {
            owner: record.owner.clone(),
            input_revision: record.input_revision,
            status,
        }))
    }
    /// Acknowledging a terminal result releases capacity; running/pending outputs
    /// cannot be taken. Publication does not apply the output to gameplay state.
    pub fn take_job_receipt<J: RuntimeJob>(
        &mut self,
        handle: &JobHandle<J>,
    ) -> Result<Option<JobReceipt<J::Output>>, String> {
        let Some(record) = self.job_record(handle)? else {
            return Ok(None);
        };
        let outcome = match &record.state {
            State::Completed { output, .. } => JobOutcome::Completed {
                output: decode_owned(output)?,
            },
            State::Cancelled { reason } => JobOutcome::Cancelled {
                reason: reason.clone(),
            },
            _ => return Ok(None),
        };
        let receipt = JobReceipt {
            owner: record.owner.clone(),
            input_revision: record.input_revision,
            outcome,
        };
        self.resource_mut::<RuntimeJobs>()
            .unwrap()
            .entries
            .remove(&handle.ticket);
        Ok(Some(receipt))
    }
    /// Cancellation is immediate and idempotent; no successful output publishes.
    pub fn cancel_job<J: RuntimeJob>(&mut self, handle: &JobHandle<J>) -> Result<bool, String> {
        if self
            .job_record(handle)?
            .is_none_or(|record| !record.state.active())
        {
            return Ok(false);
        }
        self.resource_mut::<RuntimeJobs>()
            .unwrap()
            .entries
            .get_mut(&handle.ticket)
            .unwrap()
            .state = State::Cancelled {
            reason: JobCancellation::Explicit,
        };
        Ok(true)
    }
    pub fn cancel_jobs_owned(&mut self, owner: &EntityLifetime) -> usize {
        if !self.resource::<RuntimeJobs>().is_some_and(|queue| {
            queue
                .entries
                .values()
                .any(|record| &record.owner == owner && record.state.active())
        }) {
            return 0;
        }
        let queue = self.resource_mut::<RuntimeJobs>().unwrap();
        let mut count = 0;
        for record in queue
            .entries
            .values_mut()
            .filter(|record| &record.owner == owner && record.state.active())
        {
            record.state = State::Cancelled {
                reason: JobCancellation::Explicit,
            };
            count += 1;
        }
        count
    }
}
/// Scope cancellation is structural maintenance, including during a paused
/// pump. It never runs callbacks or rewrites already published terminal history.
pub(crate) fn cancel_scoped(
    world: &mut EngineWorld,
    scopes: &BTreeSet<ScopeId>,
    reason: &ScopeCancellation,
) {
    if scopes.is_empty()
        || !world.resource::<RuntimeJobs>().is_some_and(|queue| {
            queue.entries.values().any(|record| {
                record.state.active()
                    && record
                        .scope
                        .as_ref()
                        .is_some_and(|scope| scopes.contains(scope))
            })
        })
    {
        return;
    }
    let queue = world.resource_mut::<RuntimeJobs>().unwrap();
    let reason = match reason {
        ScopeCancellation::Explicit => JobCancellation::Explicit,
        ScopeCancellation::OwnerExpired => JobCancellation::OwnerExpired,
    };
    for record in queue.entries.values_mut().filter(|record| {
        record.state.active()
            && record
                .scope
                .as_ref()
                .is_some_and(|scope| scopes.contains(scope))
    }) {
        record.state = State::Cancelled {
            reason: reason.clone(),
        };
    }
}

/// Terminal receipts still retain their binding until explicitly acknowledged.
pub(crate) fn has_scope_references(world: &EngineWorld, scopes: &BTreeSet<ScopeId>) -> bool {
    world.resource::<RuntimeJobs>().is_some_and(|queue| {
        queue.entries.values().any(|record| {
            record
                .scope
                .as_ref()
                .is_some_and(|scope| scopes.contains(scope))
        })
    })
}

fn validate_options(options: JobOptions, tick: u64) -> Result<(), String> {
    if options.input_revision > MAX_TICK
        || options
            .expires_tick
            .is_some_and(|expiry| expiry <= tick || expiry > MAX_TICK)
    {
        return Err("Invalid runtime job input revision or deadline".into());
    }
    Ok(())
}

pub(crate) fn execution_enabled(registry: &Registry) -> bool {
    registry
        .runtime_jobs
        .as_ref()
        .is_some_and(|jobs| jobs.execute)
}
pub(crate) fn disable_execution(registry: &mut Registry) {
    if let Some(jobs) = &mut registry.runtime_jobs {
        jobs.execute = false;
    }
}
type CapturedStep = (
    fn(&CachedPayload, &CachedPayload) -> Result<WireStep, String>,
    CachedPayload,
    CachedPayload,
);

fn execute_step_ref(
    step: fn(&CachedPayload, &CachedPayload) -> Result<WireStep, String>,
    input: &CachedPayload,
    progress: &CachedPayload,
) -> Result<WireStep, String> {
    // A panic is a failed boundary, never a detached worker or partial queue.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| step(input, progress)))
        .unwrap_or_else(|_| Err("captured callback panicked".into()))
}

fn execute_step((step, input, progress): CapturedStep) -> Result<WireStep, String> {
    execute_step_ref(step, &input, &progress)
}

fn execute_steps(work: Vec<CapturedStep>) -> Vec<Result<WireStep, String>> {
    #[cfg(not(target_arch = "wasm32"))]
    if work.len() > 1 {
        if crate::parallel::worker_count() > 1 {
            // Route through the persistent pool to avoid per-tick OS thread spawns.
            // Every participating worker joins before this returns, preserving strict
            // selection order even when callbacks finish or fail out of order.
            let mut results: Vec<Option<Result<WireStep, String>>> =
                (0..work.len()).map(|_| None).collect();
            crate::parallel::for_each_chunk_mut(&mut results, 1, |offset, slot_chunk| {
                for (local_idx, slot) in slot_chunk.iter_mut().enumerate() {
                    let (step, ref input, ref progress) = work[offset + local_idx];
                    *slot = Some(execute_step_ref(step, input, progress));
                }
            });
            return results
                .into_iter()
                .map(|slot| slot.expect("every captured job slot executed"))
                .collect();
        }
        // Single-core host fallback: still allows bounded concurrency probes to overlap.
        return std::thread::scope(|scope| {
            let handles: Vec<_> = work
                .into_iter()
                .map(|unit| {
                    std::thread::Builder::new().spawn_scoped(scope, move || execute_step(unit))
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| match handle {
                    Ok(handle) => handle
                        .join()
                        .unwrap_or_else(|_| Err("captured worker panicked".into())),
                    Err(_) => Err("could not spawn captured job worker".into()),
                })
                .collect()
        });
    }
    work.into_iter().map(execute_step).collect()
}

fn next_ticket(eligible: &BTreeSet<u64>, cursor: u64) -> u64 {
    *eligible
        .range((
            std::ops::Bound::Excluded(cursor),
            std::ops::Bound::Unbounded,
        ))
        .next()
        .or_else(|| eligible.first())
        .expect("work selection requires a nonempty eligible set")
}

fn merge_step(
    candidate: &mut RuntimeJobs,
    eligible: &mut BTreeSet<u64>,
    registry: &JobRegistry,
    ticket: u64,
    tick: u64,
    result: Result<WireStep, String>,
) -> Result<(), String> {
    let record = candidate.entries.get_mut(&ticket).unwrap();
    let binding = &registry.bindings[&record.kind];
    let next = result.map_err(|error| format!("Runtime job {} step: {error}", record.kind))?;
    record.progress = next.progress;
    record.validated_payload = Arc::default();
    record.work_units = record
        .work_units
        .checked_add(1)
        .filter(|units| *units <= MAX_TICK)
        .ok_or("Runtime job work counter exhausted")?;
    if let Some(output) = next.output {
        record.state = State::Pending {
            ready_tick: tick
                .checked_add(1)
                .filter(|tick| *tick <= MAX_TICK)
                .ok_or("Runtime job completion tick exhausted")?,
            output,
        };
        eligible.remove(&ticket);
    }
    validate_record(record, &registry.limits, binding)?;
    candidate.cursor = ticket;
    // Validate each logical result in serial order. Later pure callbacks in a
    // parallel wave may already have computed speculative results; none become
    // authoritative unless the entire boundary is admitted.
    validate_capacity(candidate, &registry.limits)
}

pub(crate) fn advance(world: &mut EngineWorld) -> Result<(), String> {
    // Validators and custom serde are trusted callback code too. A native
    // unwinding panic must quarantine through the same boundary error path.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| advance_candidate(world)))
        .unwrap_or_else(|_| Err("Runtime job boundary callback panicked".into()))
}

fn advance_candidate(world: &mut EngineWorld) -> Result<(), String> {
    validate_world(world)?;
    let registry = world.registry.runtime_jobs.as_ref().unwrap();
    let queue = world.resource::<RuntimeJobs>().unwrap();
    if !queue.entries.values().any(|record| record.state.active()) {
        return Ok(());
    }
    let mut candidate = queue.clone();
    let mut changed = false;
    // All admission, invalidation and publication precede all work and systems.
    for record in candidate
        .entries
        .values_mut()
        .filter(|record| record.state.active())
    {
        if world.entity_lifetime(&record.owner.entity_id).as_ref() != Some(&record.owner) {
            record.state = State::Cancelled {
                reason: JobCancellation::OwnerExpired,
            };
            changed = true;
        } else if record
            .expires_tick
            .is_some_and(|expiry| world.tick >= expiry)
        {
            record.state = State::Cancelled {
                reason: JobCancellation::DeadlineExpired,
            };
            changed = true;
        } else if world.is_entity_active(&record.owner.entity_id)
            && let State::Pending { ready_tick, output } = &record.state
            && world.tick >= *ready_tick
        {
            record.state = State::Completed {
                ready_tick: *ready_tick,
                published_tick: world.tick,
                output: output.clone(),
            };
            changed = true;
        }
    }
    let mut eligible: BTreeSet<_> = candidate
        .entries
        .iter()
        .filter(|(_, record)| {
            matches!(record.state, State::Running)
                && world.is_entity_active(&record.owner.entity_id)
        })
        .map(|(id, _)| *id)
        .collect();
    if !changed && eligible.is_empty() {
        return Ok(());
    }
    let mut remaining = registry.limits.work_units_per_tick;
    while remaining > 0 && !eligible.is_empty() {
        let first = next_ticket(&eligible, candidate.cursor);
        let record = &candidate.entries[&first];
        let binding = &registry.bindings[&record.kind];
        let wave_limit = registry
            .worker_limit
            .min(remaining as usize)
            .min(eligible.len());
        let can_parallel = wave_limit > 1 && binding.parallel && {
            let second = next_ticket(&eligible, first);
            registry.bindings[&candidate.entries[&second].kind].parallel
        };
        if !can_parallel {
            // Preserve the legacy single-unit dispatch path without allocating
            // wave vectors, including a parallel unit before a serial barrier.
            let result =
                execute_step((binding.step, record.input.clone(), record.progress.clone()));
            merge_step(
                &mut candidate,
                &mut eligible,
                registry,
                first,
                world.tick,
                result,
            )?;
            remaining -= 1;
            continue;
        }
        // A wave is a prefix of the serial round-robin schedule with no repeated
        // ticket. Continuations depend on the preceding unit, so stop at wrap.
        let mut tickets = Vec::with_capacity(wave_limit);
        let mut cursor = candidate.cursor;
        while tickets.len() < wave_limit {
            let ticket = next_ticket(&eligible, cursor);
            if tickets.contains(&ticket) {
                break;
            }
            let record = &candidate.entries[&ticket];
            if !registry.bindings[&record.kind].parallel {
                if tickets.is_empty() {
                    tickets.push(ticket);
                }
                break;
            }
            tickets.push(ticket);
            cursor = ticket;
        }
        let work: Vec<_> = tickets
            .iter()
            .map(|ticket| {
                let record = &candidate.entries[ticket];
                (
                    registry.bindings[&record.kind].step,
                    record.input.clone(),
                    record.progress.clone(),
                )
            })
            .collect();
        let results = execute_steps(work);
        for (ticket, result) in tickets.into_iter().zip(results) {
            remaining -= 1;
            merge_step(
                &mut candidate,
                &mut eligible,
                registry,
                ticket,
                world.tick,
                result,
            )?;
        }
    }
    // Publication/cancellation metadata is covered by the active reservation,
    // and is still rechecked before committing the complete boundary candidate.
    for record in candidate.entries.values() {
        validate_record(record, &registry.limits, &registry.bindings[&record.kind])?;
    }
    validate_capacity(&candidate, &registry.limits)?;
    *world.resource_mut::<RuntimeJobs>().unwrap() = candidate;
    Ok(())
}
pub(crate) fn include_catalog(registry: &Registry, catalog: &mut Value) {
    if let Some(jobs) = &registry.runtime_jobs {
        catalog["runtime_jobs"] = json!({
            "version":1,"limits":jobs.limits,"execution_enabled":jobs.execute,
            "clock":"gameplay_ticks","boundary":"after_deferred_commands_before_messages_time_and_systems",
            "order":"round_robin_ticket_with_checkpointed_cursor","completion":"next_admitted_boundary",
            "owner":"entity_incarnation_and_inherited_activation","scope":"scene",
            "types":jobs.bindings.iter().map(|(name,binding)| (name.clone(),binding.descriptor.clone())).collect::<BTreeMap<_,_>>()
        });
        let parallel: Vec<_> = jobs
            .bindings
            .iter()
            .filter(|(_, binding)| binding.parallel)
            .map(|(name, _)| name)
            .collect();
        if !parallel.is_empty() {
            catalog["runtime_jobs"]["parallel_types"] = json!(parallel);
        }
    }
}

#[cfg(test)]
mod payload_cache_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn record() -> Record {
        Record {
            kind: "test.escaped\\\"name@1".into(),
            input_identity: JobInputIdentity::default(),
            validated_payload: Arc::default(),
            validated_input: Arc::default(),
            reserved_bytes: 0,
            scope: None,
            owner: EntityLifetime {
                entity_id: "fa000000-0000-4000-8000-000000000001".into(),
                generation: 1,
            },
            input_revision: 0,
            submitted_tick: 0,
            expires_tick: None,
            input: wire(&json!({"text":"quoted \"value\"\n\\\t", "nested":[null,true,0.1]}))
                .unwrap(),
            progress: wire(&json!({"cursor":1,"padding":"A".repeat(8192)})).unwrap(),
            work_units: 0,
            state: State::Running,
        }
    }

    #[test]
    fn cached_record_and_queue_lengths_match_complete_json_in_every_state() {
        let output = wire(&json!({"answer":[1,2,3],"escaped":"\u{0} \" \\ é"})).unwrap();
        let states = [
            State::Running,
            State::Pending {
                ready_tick: 10,
                output: output.clone(),
            },
            State::Completed {
                ready_tick: 10,
                published_tick: 100,
                output,
            },
            State::Cancelled {
                reason: JobCancellation::Explicit,
            },
            State::Cancelled {
                reason: JobCancellation::OwnerExpired,
            },
            State::Cancelled {
                reason: JobCancellation::DeadlineExpired,
            },
        ];
        for state in states {
            for digits in [0, 9, 10, 99, 100, MAX_TICK, u64::MAX] {
                for reserved in [0, 2048, MAX_JOB_BYTES] {
                    let mut record = record();
                    record.state = state.clone();
                    record.owner.generation = digits;
                    record.input_revision = digits;
                    record.submitted_tick = digits;
                    record.expires_tick = Some(digits);
                    record.work_units = digits;
                    record.reserved_bytes = reserved;
                    assert_eq!(
                        record.serialized_bytes().unwrap(),
                        serde_json::to_vec(&record).unwrap().len()
                    );
                    let restored: Record =
                        serde_json::from_slice(&serde_json::to_vec(&record).unwrap()).unwrap();
                    assert_eq!(
                        serde_json::to_value(&restored).unwrap(),
                        serde_json::to_value(&record).unwrap()
                    );
                    assert_eq!(
                        restored.serialized_bytes().unwrap(),
                        record.serialized_bytes().unwrap()
                    );
                    assert!(restored.validated_payload.get().is_none());
                    assert!(restored.validated_input.get().is_none());
                    assert!(restored.input.0.decoded.get().is_none());
                    assert_ne!(restored.input_identity, record.input_identity);

                    let mut queue = RuntimeJobs {
                        serial: digits,
                        cursor: digits,
                        entries: BTreeMap::new(),
                    };
                    assert_eq!(
                        queue_bytes(&queue, false).unwrap(),
                        serde_json::to_vec(&queue).unwrap().len()
                    );
                    for ticket in [1, 9, 10, 100, MAX_TICK, u64::MAX] {
                        queue.entries.insert(ticket, record.clone());
                        let actual = serde_json::to_vec(&queue).unwrap().len();
                        assert_eq!(queue_bytes(&queue, false).unwrap(), actual);
                        let extra: usize = queue
                            .entries
                            .values()
                            .map(|record| {
                                let actual = serde_json::to_vec(record).unwrap().len();
                                record_charge(record, actual) - actual
                            })
                            .sum();
                        assert_eq!(queue_bytes(&queue, true).unwrap(), actual + extra);
                    }
                }
            }
        }
    }

    #[test]
    fn scoped_reservations_cover_their_own_decimal_growth_and_exact_wire_size() {
        struct Boundary;
        impl RuntimeJob for Boundary {
            type Input = usize;
            type Progress = ();
            type Output = ();
            fn reserved_bytes(input: &usize) -> Result<usize, String> {
                Ok(*input)
            }
            fn validate_input(_: &usize) -> Result<(), String> {
                Ok(())
            }
            fn validate_progress(_: &usize, _: &()) -> Result<(), String> {
                Ok(())
            }
            fn validate_output(_: &usize, _: &(), _: &()) -> Result<(), String> {
                Ok(())
            }
            fn step(_: &usize, _: &()) -> Result<JobStep<(), ()>, String> {
                Ok(JobStep::Continue(()))
            }
        }
        let scope: ScopeId = serde_json::from_value(json!({
            "scene_id":"fa000000-0000-4000-8000-000000000000", "serial":1
        }))
        .unwrap();
        for declared in [990, 9990, 99_990] {
            let mut ordinary = record();
            ordinary.reserved_bytes = declared;
            ordinary.input = wire(&"").unwrap();
            ordinary.progress = wire(&()).unwrap();
            let padding = declared - ordinary.serialized_bytes().unwrap() - TERMINAL_RESERVE_BYTES;
            ordinary.input = wire(&"x".repeat(padding)).unwrap();
            assert_eq!(
                ordinary.serialized_bytes().unwrap() + TERMINAL_RESERVE_BYTES,
                declared
            );
            assert_eq!(
                job_reservation::<Boundary>(&declared, None).unwrap(),
                declared
            );

            let direct = declared + serialized_len(&scope).unwrap() + 9;
            let adjusted = job_reservation::<Boundary>(&declared, Some(&scope)).unwrap();
            assert_eq!(adjusted, direct + 1);
            let mut scoped = ordinary;
            scoped.scope = Some(scope.clone());
            scoped.reserved_bytes = adjusted;
            assert_eq!(
                scoped.serialized_bytes().unwrap() + TERMINAL_RESERVE_BYTES,
                adjusted
            );
            assert_eq!(
                scoped.serialized_bytes().unwrap(),
                serde_json::to_vec(&scoped).unwrap().len()
            );
            let restored: Record =
                serde_json::from_value(serde_json::to_value(&scoped).unwrap()).unwrap();
            assert_eq!(restored.scope, scoped.scope);
            assert_eq!(
                restored.serialized_bytes().unwrap(),
                scoped.serialized_bytes().unwrap()
            );
            let queue = RuntimeJobs {
                serial: 1,
                cursor: 0,
                entries: BTreeMap::from([(1, restored)]),
            };
            assert_eq!(
                queue_bytes(&queue, false).unwrap(),
                serde_json::to_vec(&queue).unwrap().len()
            );
        }
        assert_eq!(job_reservation::<Boundary>(&0, Some(&scope)).unwrap(), 0);
        assert!(job_reservation::<Boundary>(&usize::MAX, Some(&scope)).is_err());
    }

    #[test]
    fn cached_payloads_preserve_legacy_json_without_transient_fields() {
        let record = record();
        let wire = serde_json::to_value(&record).unwrap();
        assert_eq!(
            wire,
            json!({
                "kind":record.kind,"owner":record.owner,
                "input_revision":0,"submitted_tick":0,"expires_tick":null,
                "input":*record.input,"progress":*record.progress,"work_units":0,
                "state":{"status":"running"}
            })
        );
        assert!(wire.get("reserved_bytes").is_none());
        assert!(wire.get("input_identity").is_none());
        assert!(wire.get("validated_payload").is_none());
        assert!(wire.get("validated_input").is_none());
        assert_eq!(
            serialized_len(&record).unwrap(),
            serde_json::to_vec(&record).unwrap().len()
        );
        let clone = record.clone();
        assert!(Arc::ptr_eq(&record.input.0, &clone.input.0));
        assert!(Arc::ptr_eq(&record.progress.0, &clone.progress.0));
    }

    #[test]
    fn successful_payload_certificates_are_shared_but_never_restored() {
        static VALIDATIONS: AtomicUsize = AtomicUsize::new(0);
        fn validate(_: &Record) -> Result<(), String> {
            VALIDATIONS.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn unused_step(_: &CachedPayload, _: &CachedPayload) -> Result<WireStep, String> {
            unreachable!()
        }
        let binding = JobBinding {
            ty: TypeId::of::<()>(),
            descriptor: json!({}),
            parallel: false,
            validate,
            step: unused_step,
        };
        let limits = JobLimits::default();
        let record = record();
        validate_record(&record, &limits, &binding).unwrap();
        let initial = VALIDATIONS.load(Ordering::SeqCst);
        let mut candidate = record.clone();
        validate_record(&candidate, &limits, &binding).unwrap();
        candidate.work_units = 10;
        candidate.state = State::Cancelled {
            reason: JobCancellation::Explicit,
        };
        validate_record(&candidate, &limits, &binding).unwrap();
        assert_eq!(VALIDATIONS.load(Ordering::SeqCst), initial);
        candidate.progress = wire(&json!({"cursor":2})).unwrap();
        candidate.validated_payload = Arc::default();
        validate_record(&candidate, &limits, &binding).unwrap();
        assert_eq!(VALIDATIONS.load(Ordering::SeqCst), initial + 1);
        let restored: Record =
            serde_json::from_value(serde_json::to_value(&candidate).unwrap()).unwrap();
        validate_record(&restored, &limits, &binding).unwrap();
        assert_eq!(VALIDATIONS.load(Ordering::SeqCst), initial + 2);
        assert!(record.validated_payload.get().is_some());
        // Cached typed validity never bypasses the current record's byte limit.
        let tiny = JobLimits {
            max_job_bytes: 1,
            ..limits
        };
        assert!(validate_record(&record, &tiny, &binding).is_err());
    }

    #[test]
    fn typed_decoding_is_lazy_shared_and_rebuilt_from_wire_on_restore() {
        let payload = wire(&vec![1_u32, 2, 3]).unwrap();
        assert!(payload.0.decoded.get().is_none());
        let first = decode::<Vec<u32>>(&payload).unwrap();
        let second = decode::<Vec<u32>>(&payload.clone()).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(*first, [1, 2, 3]);
        assert!(decode::<Vec<u64>>(&payload).is_err());
        assert!(Arc::ptr_eq(&first, &decode::<Vec<u32>>(&payload).unwrap()));
        let restored: CachedPayload =
            serde_json::from_value(serde_json::to_value(&payload).unwrap()).unwrap();
        assert!(restored.0.decoded.get().is_none());
        let restored_value = decode::<Vec<u32>>(&restored).unwrap();
        assert_eq!(*first, *restored_value);
        assert!(!Arc::ptr_eq(&first, &restored_value));
    }

    #[test]
    fn input_validation_and_reservation_survive_only_progress_advancement() {
        static INPUT_VALIDATIONS: AtomicUsize = AtomicUsize::new(0);
        static RESERVATIONS: AtomicUsize = AtomicUsize::new(0);
        struct Probe;
        impl RuntimeJob for Probe {
            type Input = u32;
            type Progress = u32;
            type Output = u32;
            fn reserved_bytes(_: &u32) -> Result<usize, String> {
                RESERVATIONS.fetch_add(1, Ordering::SeqCst);
                Ok(0)
            }
            fn validate_input(_: &u32) -> Result<(), String> {
                INPUT_VALIDATIONS.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
            fn validate_progress(input: &u32, progress: &u32) -> Result<(), String> {
                if progress > input {
                    return Err("Probe progress exceeds input".into());
                }
                Ok(())
            }
            fn validate_output(_: &u32, _: &u32, _: &u32) -> Result<(), String> {
                unreachable!()
            }
            fn step(_: &u32, _: &u32) -> Result<JobStep<u32, u32>, String> {
                unreachable!()
            }
        }
        let binding = JobBinding {
            ty: TypeId::of::<Probe>(),
            descriptor: json!({}),
            parallel: false,
            validate: validate_typed::<Probe>,
            step: step_typed::<Probe>,
        };
        let mut source = record();
        source.input = wire(&5_u32).unwrap();
        source.progress = wire(&0_u32).unwrap();
        let limits = JobLimits::default();
        validate_record(&source, &limits, &binding).unwrap();
        let inputs = INPUT_VALIDATIONS.load(Ordering::SeqCst);
        let reservations = RESERVATIONS.load(Ordering::SeqCst);
        let mut candidate = source.clone();
        for progress in 1..=3_u32 {
            candidate.progress = wire(&progress).unwrap();
            candidate.validated_payload = Arc::default();
            validate_record(&candidate, &limits, &binding).unwrap();
            assert_eq!(INPUT_VALIDATIONS.load(Ordering::SeqCst), inputs);
            assert_eq!(RESERVATIONS.load(Ordering::SeqCst), reservations);
        }
        let restored: Record =
            serde_json::from_value(serde_json::to_value(&candidate).unwrap()).unwrap();
        validate_record(&restored, &limits, &binding).unwrap();
        assert_eq!(INPUT_VALIDATIONS.load(Ordering::SeqCst), inputs + 1);
        assert_eq!(RESERVATIONS.load(Ordering::SeqCst), reservations + 1);
        let mut replacement = record();
        replacement.input = wire(&6_u32).unwrap();
        replacement.progress = wire(&0_u32).unwrap();
        validate_record(&replacement, &limits, &binding).unwrap();
        assert_eq!(INPUT_VALIDATIONS.load(Ordering::SeqCst), inputs + 2);
        assert_eq!(RESERVATIONS.load(Ordering::SeqCst), reservations + 2);
    }
}
