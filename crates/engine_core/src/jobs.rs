//! Deterministic, serial, explicitly budgeted computations. A work unit is one
//! trusted pure callback, not a hard time limit or an operating-system task.
use super::*;
use crate::deferred_commands::EntityLifetime;
use std::{fmt, marker::PhantomData};

pub const RUNTIME_JOBS: &str = "engine.runtime_jobs@1";
pub const MAX_RUNTIME_JOBS: usize = 64;
pub const MAX_JOB_TYPES: usize = 64;
pub const MAX_WORK_UNITS_PER_TICK: u32 = 4096;
pub const MAX_JOB_BYTES: usize = 64 * 1024;
pub const MAX_TOTAL_JOB_BYTES: usize = 512 * 1024;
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
            max_job_bytes: MAX_JOB_BYTES,
            max_total_bytes: MAX_TOTAL_JOB_BYTES,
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

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
enum State {
    Running,
    Pending {
        ready_tick: u64,
        output: Value,
    },
    Completed {
        ready_tick: u64,
        published_tick: u64,
        output: Value,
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
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    kind: String,
    owner: EntityLifetime,
    input_revision: u64,
    submitted_tick: u64,
    expires_tick: Option<u64>,
    input: Value,
    progress: Value,
    work_units: u64,
    state: State,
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
    validate: fn(&Record) -> Result<(), String>,
    step: fn(&Value, &Value) -> Result<WireStep, String>,
}
struct WireStep {
    progress: Value,
    output: Option<Value>,
}
#[derive(Clone)]
pub(crate) struct JobRegistry {
    limits: JobLimits,
    bindings: BTreeMap<String, JobBinding>,
    execute: bool,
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
        });
        Ok(())
    }
}

fn wire<T: Serialize>(value: &T) -> Result<Value, String> {
    let value = serde_json::to_value(value).map_err(|e| e.to_string())?;
    validate_wire_numbers(&value)?;
    Ok(value)
}
fn decode<T: DeserializeOwned>(value: &Value) -> Result<T, String> {
    serde_json::from_value(value.clone()).map_err(|e| e.to_string())
}
fn validate_typed<J: RuntimeJob>(record: &Record) -> Result<(), String> {
    let input = decode::<J::Input>(&record.input)?;
    let progress = decode::<J::Progress>(&record.progress)?;
    J::validate_input(&input)?;
    J::validate_progress(&input, &progress)?;
    if let State::Pending { output, .. } | State::Completed { output, .. } = &record.state {
        J::validate_output(&input, &progress, &decode::<J::Output>(output)?)?;
    }
    Ok(())
}
fn step_typed<J: RuntimeJob>(input: &Value, progress: &Value) -> Result<WireStep, String> {
    match J::step(
        &decode::<J::Input>(input)?,
        &decode::<J::Progress>(progress)?,
    )? {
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
        if serde_json::to_vec(&descriptor)
            .map_err(|e| e.to_string())?
            .len()
            > MAX_JOB_BYTES
        {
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
fn validate_capacity(queue: &RuntimeJobs, limits: &JobLimits) -> Result<(), String> {
    validate_shape(queue)?;
    let reserved = queue
        .entries
        .values()
        .filter(|record| record.state.active())
        .count()
        * TERMINAL_RESERVE_BYTES;
    if queue.entries.len() > limits.max_jobs
        || serde_json::to_vec(queue).map_err(|e| e.to_string())?.len() + reserved
            > limits.max_total_bytes
    {
        return Err("Runtime job total capacity exceeded; acknowledge receipts".into());
    }
    Ok(())
}
fn validate_record(
    record: &Record,
    limits: &JobLimits,
    binding: &JobBinding,
) -> Result<(), String> {
    let reserved = if record.state.active() {
        TERMINAL_RESERVE_BYTES
    } else {
        0
    };
    if serde_json::to_vec(record).map_err(|e| e.to_string())?.len() + reserved
        > limits.max_job_bytes
    {
        return Err("Runtime job payload capacity exceeded".into());
    }
    validate_wire_numbers(&record.input)?;
    validate_wire_numbers(&record.progress)?;
    match &record.state {
        State::Pending { output, .. } | State::Completed { output, .. } => {
            validate_wire_numbers(output)?
        }
        _ => {}
    }
    (binding.validate)(record)
}
pub(crate) fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let Some(registry) = &world.registry.runtime_jobs else {
        return Ok(());
    };
    let queue = world
        .resource::<RuntimeJobs>()
        .ok_or("Missing runtime job state")?;
    validate_capacity(queue, &registry.limits)?;
    let generation = world
        .resource::<entity_lifecycle::EntityLifecycle>()
        .unwrap()
        .serial;
    for record in queue.entries.values() {
        let valid_id = uuid::Uuid::parse_str(&record.owner.entity_id)
            .is_ok_and(|id| id.to_string() == record.owner.entity_id);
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
        validate_record(record, &registry.limits, binding)?;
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
        let (name, binding) = binding::<J>(&self.registry)?;
        let limits = &self.registry.runtime_jobs.as_ref().unwrap().limits;
        if self.entity_lifetime(&owner.entity_id).as_ref() != Some(owner) {
            return Err("Runtime job owner incarnation is not live".into());
        }
        validate_options(options, self.tick)?;
        let mut candidate = self.resource::<RuntimeJobs>().unwrap().clone();
        if candidate.entries.len() >= limits.max_jobs {
            return Err("Runtime job capacity reached; acknowledge receipts".into());
        }
        let ticket = candidate
            .serial
            .checked_add(1)
            .filter(|id| *id <= MAX_TICK)
            .ok_or("Runtime job ticket serial exhausted")?;
        let record = Record {
            kind: name.into(),
            owner: owner.clone(),
            input_revision: options.input_revision,
            submitted_tick: self.tick,
            expires_tick: options.expires_tick,
            input: wire(&input)?,
            progress: wire(&progress)?,
            work_units: 0,
            state: State::Running,
        };
        validate_record(&record, limits, binding)?;
        candidate.serial = ticket;
        candidate.entries.insert(ticket, record);
        validate_capacity(&candidate, limits)?;
        *self.resource_mut::<RuntimeJobs>().unwrap() = candidate;
        Ok(JobHandle {
            scene_id: self.scene_id.clone(),
            ticket,
            input_revision: options.input_revision,
            marker: PhantomData,
        })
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
        validate_options(options, self.tick)?;
        let (_, binding) = binding::<J>(&self.registry)?;
        let limits = &self.registry.runtime_jobs.as_ref().unwrap().limits;
        let record = Record {
            kind: old.kind.clone(),
            owner: old.owner.clone(),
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
    pub fn job_observation<J: RuntimeJob>(
        &self,
        handle: &JobHandle<J>,
    ) -> Result<Option<TypedJobObservation<J>>, String> {
        let Some(record) = self.job_record(handle)? else {
            return Ok(None);
        };
        let status = match &record.state {
            State::Running => JobStatus::Running {
                progress: decode(&record.progress)?,
                work_units: record.work_units,
            },
            State::Pending { .. } => JobStatus::Pending {
                progress: decode(&record.progress)?,
                work_units: record.work_units,
            },
            State::Completed { output, .. } => JobStatus::Completed {
                progress: decode(&record.progress)?,
                work_units: record.work_units,
                output: decode(output)?,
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
                output: decode(output)?,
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
        let Some(queue) = self.resource_mut::<RuntimeJobs>() else {
            return 0;
        };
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
pub(crate) fn advance(world: &mut EngineWorld) -> Result<(), String> {
    validate_world(world)?;
    let registry = world.registry.runtime_jobs.as_ref().unwrap();
    if world.resource::<RuntimeJobs>().unwrap().entries.is_empty() {
        return Ok(());
    }
    let mut candidate = world.resource::<RuntimeJobs>().unwrap().clone();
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
        } else if record
            .expires_tick
            .is_some_and(|expiry| world.tick >= expiry)
        {
            record.state = State::Cancelled {
                reason: JobCancellation::DeadlineExpired,
            };
        } else if world.is_entity_active(&record.owner.entity_id)
            && let State::Pending { ready_tick, output } = &record.state
            && world.tick >= *ready_tick
        {
            record.state = State::Completed {
                ready_tick: *ready_tick,
                published_tick: world.tick,
                output: output.clone(),
            };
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
    for _ in 0..registry.limits.work_units_per_tick {
        let Some(ticket) = eligible
            .range((
                std::ops::Bound::Excluded(candidate.cursor),
                std::ops::Bound::Unbounded,
            ))
            .next()
            .or_else(|| eligible.first())
            .copied()
        else {
            break;
        };
        let record = candidate.entries.get_mut(&ticket).unwrap();
        let binding = &registry.bindings[&record.kind];
        let next = (binding.step)(&record.input, &record.progress)
            .map_err(|error| format!("Runtime job {} step: {error}", record.kind))?;
        record.progress = next.progress;
        record.work_units = record
            .work_units
            .checked_add(1)
            .filter(|units| *units <= MAX_TICK)
            .ok_or("Runtime job work counter exhausted")?;
        if let Some(output) = next.output {
            record.state = State::Pending {
                ready_tick: world
                    .tick
                    .checked_add(1)
                    .filter(|tick| *tick <= MAX_TICK)
                    .ok_or("Runtime job completion tick exhausted")?,
                output,
            };
            eligible.remove(&ticket);
        }
        validate_record(record, &registry.limits, binding)?;
        candidate.cursor = ticket;
        // Enforce total capacity before another callback can observe the next unit.
        validate_capacity(&candidate, &registry.limits)?;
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
    }
}
