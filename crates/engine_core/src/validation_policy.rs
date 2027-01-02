//! Release validation policy (`docs/validation-policy.md`).
//!
//! `Full` (the default of every engine) runs complete-world validation and every restore
//! validator at the end of every step. `Periodic { every }` runs them only at the forced
//! points of `docs/validation-policy.md` and, on every other step, the component-local
//! checks of the values written since the previous step boundary (`tick_dirty`). Those
//! checks call exactly the functions Full calls for each value, so a Periodic fault at a
//! step implies a Full fault at that step.
//!
//! The policy is host configuration. It never enters the catalog, a checkpoint, a
//! snapshot, a save, `state_hash` or any identity, and neither do the watermarks or the
//! receipt. Every engine built from another one (restore, candidates, pause toggles)
//! inherits its policy and watermarks and resets only the schedule state.
use crate::EngineWorld;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Upper bound of `Periodic { every }` (10 s of simulation at 60 Hz).
pub const MAX_VALIDATION_EVERY: u32 = 600;
/// `ValidationPolicy::for_build()` in a build without `debug_assertions` (5 s at 60 Hz).
pub const RELEASE_VALIDATION_EVERY: u32 = 300;
/// At most this many validation watermarks per engine.
pub const MAX_VALIDATION_WATERMARKS: usize = 4;

/// O(1), allocation-free, non-serializing read of outbound state. A step on which any
/// registered watermark differs from its value at the end of the previous step runs Full.
pub type ValidationWatermark = fn(&EngineWorld) -> [u64; 3];

/// Which steps run complete-world validation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "PolicyWire", into = "PolicyWire")]
pub enum ValidationPolicy {
    /// Every step (the default of every engine, tool, test and replay).
    #[default]
    Full,
    /// Full at the forced points, component-local checks between them.
    Periodic { every: u32 },
}

/// Wire form: `"full"` or `{"periodic": N}`.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PolicyWire {
    Full,
    Periodic(u32),
}
impl TryFrom<PolicyWire> for ValidationPolicy {
    type Error = String;
    fn try_from(wire: PolicyWire) -> Result<Self, String> {
        let policy = match wire {
            PolicyWire::Full => Self::Full,
            PolicyWire::Periodic(every) => Self::Periodic { every },
        };
        policy.check()?;
        Ok(policy)
    }
}
impl From<ValidationPolicy> for PolicyWire {
    fn from(policy: ValidationPolicy) -> Self {
        match policy {
            ValidationPolicy::Full => Self::Full,
            ValidationPolicy::Periodic { every } => Self::Periodic(every),
        }
    }
}

impl ValidationPolicy {
    /// `Full` when built with `debug_assertions`, else `Periodic { every: 300 }`. Only a
    /// release player calls this; tools and tests keep the `Full` default.
    pub fn for_build() -> Self {
        if cfg!(debug_assertions) {
            Self::Full
        } else {
            Self::Periodic {
                every: RELEASE_VALIDATION_EVERY,
            }
        }
    }
    /// `every` must be in `1..=600`.
    pub fn check(&self) -> Result<(), String> {
        match self {
            Self::Periodic { every } if !(1..=MAX_VALIDATION_EVERY).contains(every) => Err(
                format!("Periodic validation requires every in 1..={MAX_VALIDATION_EVERY}"),
            ),
            _ => Ok(()),
        }
    }
    /// Parse the development override text: `full` or `periodic:N`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let policy = match text.trim() {
            "full" => Self::Full,
            other => {
                let every = other
                    .strip_prefix("periodic:")
                    .and_then(|n| n.parse::<u32>().ok())
                    .ok_or_else(|| {
                        format!("Validation policy must be full or periodic:N, not {other:?}")
                    })?;
                Self::Periodic { every }
            }
        };
        policy.check()?;
        Ok(policy)
    }
}
impl fmt::Display for ValidationPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full => f.write_str("full"),
            Self::Periodic { every } => write!(f, "periodic:{every}"),
        }
    }
}

/// Why the latest complete-world validation ran.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForcedValidation {
    /// The policy is `Full` (F1).
    Policy,
    /// The absolute-tick schedule or the step-call bound (F2).
    Schedule,
    /// The step carried a message on a registered host channel (F3).
    HostMessage,
    /// A registered watermark changed during the step (F4).
    Watermark(String),
    /// World transition or layer admission (F5).
    Admission,
    /// Engine construction and startup.
    Startup,
    /// Restore, a candidate (edit, pause toggle) or a resource replacement (F6).
    Restore,
    /// `Engine::validate_full`, before a save (F7).
    Explicit,
}

/// Host-visible account of the schedule. Never state, never hashed or checkpointed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationReceipt {
    pub policy: ValidationPolicy,
    /// The world tick after the latest complete-world validation.
    pub last_full_tick: u64,
    /// Step calls that ran complete-world validation (cumulative across candidates).
    pub full_steps: u64,
    /// Step calls that ran only the component-local checks (cumulative across candidates).
    pub partial_steps: u64,
    /// Consecutive step calls since the latest Full step or schedule reset; at most
    /// `every - 1` on any step call, admitted or paused.
    pub skipped_since_full: u32,
    pub last_reason: ForcedValidation,
}

/// Per-engine policy, watermark registry and schedule state.
#[derive(Clone)]
pub(crate) struct ValidationSchedule {
    policy: ValidationPolicy,
    watermarks: Vec<(String, ValidationWatermark)>,
    /// Watermark values at the end of the previous step (or engine construction).
    marks: [[u64; 3]; MAX_VALIDATION_WATERMARKS],
    /// Reusable inline scratch populated on each step (zero heap allocation).
    scratch_marks: [[u64; 3]; MAX_VALIDATION_WATERMARKS],
    last_full_tick: u64,
    full_steps: u64,
    partial_steps: u64,
    skipped_since_full: u32,
    last_reason: ForcedValidation,
    // Tick equality cannot prove freshness. Paused calls can write at the same tick.
    partial_pending: bool,
}

impl ValidationSchedule {
    /// A freshly built engine: `Full`, just validated at startup.
    pub(crate) fn new(watermarks: Vec<(String, ValidationWatermark)>) -> Self {
        debug_assert!(watermarks.len() <= MAX_VALIDATION_WATERMARKS);
        Self {
            policy: ValidationPolicy::Full,
            watermarks,
            marks: [[0; 3]; MAX_VALIDATION_WATERMARKS],
            scratch_marks: [[0; 3]; MAX_VALIDATION_WATERMARKS],
            last_full_tick: 0,
            full_steps: 0,
            partial_steps: 0,
            skipped_since_full: 0,
            last_reason: ForcedValidation::Startup,
            partial_pending: false,
        }
    }
    /// Record a complete validation outside a step (startup, restore, candidates,
    /// resource replacement): the world was just validated, so the step-call counter
    /// restarts and the watermark baseline is this world.
    pub(crate) fn reset(&mut self, world: &EngineWorld, reason: ForcedValidation) {
        self.read_marks_into_scratch(world);
        self.marks = self.scratch_marks;
        self.last_full_tick = world.tick();
        self.skipped_since_full = 0;
        self.last_reason = reason;
        self.partial_pending = false;
    }
    /// The schedule a replacement engine starts with: the same policy and watermarks,
    /// cumulative counters, a reset schedule state.
    pub(crate) fn inherit(&self, world: &EngineWorld) -> Self {
        let mut next = self.clone();
        next.reset(world, ForcedValidation::Restore);
        next
    }
    pub(crate) fn policy(&self) -> ValidationPolicy {
        self.policy
    }
    pub(crate) fn set_policy(&mut self, policy: ValidationPolicy, world: &EngineWorld) {
        self.policy = policy;
        self.read_marks_into_scratch(world);
        self.marks = self.scratch_marks;
    }
    pub(crate) fn is_periodic(&self) -> bool {
        matches!(self.policy, ValidationPolicy::Periodic { .. })
    }
    /// Read every step under either policy into inline scratch so a policy switch never
    /// compares against a stale baseline and steady-state steps never allocate.
    pub(crate) fn read_marks_into_scratch(&mut self, world: &EngineWorld) {
        for (slot, (_, read)) in self.scratch_marks.iter_mut().zip(&self.watermarks) {
            *slot = read(world);
        }
    }
    /// Which forced point, if any, makes this step Full. `tick` is the world tick before
    /// the increment; compares `scratch_marks` (from `read_marks_into_scratch`) against `marks`.
    pub(crate) fn decide_from_scratch(
        &self,
        tick: u64,
        gameplay_admitted: bool,
        host_message: bool,
    ) -> Option<ForcedValidation> {
        let ValidationPolicy::Periodic { every } = self.policy else {
            return Some(ForcedValidation::Policy);
        };
        let count = self.watermarks.len();
        for (((name, _), now), before) in self
            .watermarks
            .iter()
            .zip(&self.scratch_marks[..count])
            .zip(&self.marks[..count])
        {
            if now != before {
                return Some(ForcedValidation::Watermark(name.clone()));
            }
        }
        if host_message {
            return Some(ForcedValidation::HostMessage);
        }
        // F2a uses the absolute tick after the increment, so a restored session keeps
        // its schedule. F2b bounds paused step calls, which may also write.
        if (gameplay_admitted && (tick + 1).is_multiple_of(u64::from(every)))
            || self.skipped_since_full >= every - 1
        {
            return Some(ForcedValidation::Schedule);
        }
        None
    }
    /// A Full step begins; recorded before validation so a failing step names its reason.
    pub(crate) fn begin_full(&mut self, reason: ForcedValidation, tick_after: u64) {
        self.full_steps += 1;
        self.skipped_since_full = 0;
        self.last_full_tick = tick_after;
        self.last_reason = reason;
        self.partial_pending = false;
    }
    pub(crate) fn begin_partial(&mut self) {
        self.partial_pending = true;
        self.partial_steps += 1;
        self.skipped_since_full += 1;
    }
    /// Upgrade the latest partial step in place, including a failing admission.
    pub(crate) fn begin_admission(&mut self, tick: u64) -> bool {
        if !self.partial_pending {
            return false;
        }
        self.partial_steps -= 1;
        self.begin_full(ForcedValidation::Admission, tick);
        true
    }
    /// The step completed: swap inline scratch into baseline marks with zero allocation.
    pub(crate) fn finish_step(&mut self) {
        std::mem::swap(&mut self.marks, &mut self.scratch_marks);
    }
    /// `Engine::validate_full` succeeded. The step-call counter is left alone, so the
    /// schedule stays a function of the step sequence and never of host save timing.
    pub(crate) fn explicit(&mut self, tick: u64) {
        self.last_full_tick = tick;
        self.last_reason = ForcedValidation::Explicit;
        self.partial_pending = false;
    }
    pub(crate) fn receipt(&self) -> ValidationReceipt {
        ValidationReceipt {
            policy: self.policy,
            last_full_tick: self.last_full_tick,
            full_steps: self.full_steps,
            partial_steps: self.partial_steps,
            skipped_since_full: self.skipped_since_full,
            last_reason: self.last_reason.clone(),
        }
    }
}

/// Watermark names follow presentation-modifier names: 1..128 printable bytes, unique.
pub(crate) fn check_watermark(
    registered: &[(String, ValidationWatermark)],
    name: &str,
) -> Result<(), String> {
    if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return Err("Validation watermark names must contain 1..128 printable bytes".into());
    }
    if registered.iter().any(|(existing, _)| existing == name) {
        return Err(format!("Duplicate validation watermark {name}"));
    }
    if registered.len() >= MAX_VALIDATION_WATERMARKS {
        return Err(format!(
            "At most {MAX_VALIDATION_WATERMARKS} validation watermarks can be registered"
        ));
    }
    Ok(())
}
