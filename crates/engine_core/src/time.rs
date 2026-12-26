//! Deterministic, scene-local clocks and owned timers. These clocks do not change
//! the simulation timestep or run systems while player controls pause gameplay.
use super::*;
use crate::deferred_commands::EntityLifetime;

pub const TIME_DOMAINS: &str = "engine.time_domains@1";
pub const SUBTICKS_PER_TICK: u64 = 1024;
pub const MAX_TIME_DOMAINS: usize = 16;
pub const MAX_TIMERS: usize = 256;
pub const MAX_TIME_SCALE: u16 = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PausePolicy {
    FollowPlayer,
    Independent,
}

/// Scale is an integer number of subticks per accepted step: 1024 is normal
/// speed, 512 is half speed, and zero freezes this domain without losing phase.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeDomain {
    pub name: String,
    pub pause_policy: PausePolicy,
    pub scale: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainClock {
    pub elapsed_subticks: u64,
    pub scale: u16,
    pub paused: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TimerId(u64);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimerCancellation {
    Explicit,
    OwnerExpired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum TimerOutcome {
    Active,
    Completed,
    Cancelled { reason: TimerCancellation },
}

/// Firings accumulate exactly, rather than entering the lossy diagnostic ring.
/// Cancelling does not erase firings already produced before cancellation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimerObservation {
    pub id: TimerId,
    pub domain: String,
    /// Historical provenance once the owner expires.
    pub owner: Option<EntityLifetime>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<crate::scopes::ScopeId>,
    pub deadline_subticks: u64,
    pub period_subticks: Option<u64>,
    pub pending_firings: u64,
    pub outcome: TimerOutcome,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TimeState {
    serial: u64,
    clocks: BTreeMap<String, DomainClock>,
    timers: BTreeMap<TimerId, TimerObservation>,
}

struct TimeDefinitions(BTreeMap<String, TimeDomain>);

/// Domain names and pause policies are registered contracts, not mutable save
/// data. All clocks/timers stay scene scoped, including during world travel.
pub struct TimePlugin {
    pub domains: Vec<TimeDomain>,
}
impl Plugin for TimePlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if self.domains.is_empty() || self.domains.len() > MAX_TIME_DOMAINS {
            return Err("Time domains require 1..=16 declarations".into());
        }
        let mut definitions = BTreeMap::new();
        let mut state = TimeState::default();
        for domain in &self.domains {
            if domain.name.is_empty()
                || domain.name.len() > 64
                || !domain
                    .name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                || domain.scale > MAX_TIME_SCALE
                || definitions
                    .insert(domain.name.clone(), domain.clone())
                    .is_some()
            {
                return Err("Invalid or duplicate time domain".into());
            }
            state.clocks.insert(
                domain.name.clone(),
                DomainClock {
                    elapsed_subticks: 0,
                    scale: domain.scale,
                    paused: false,
                },
            );
        }
        builder.register_extension(
            TIME_DOMAINS,
            serde_json::json!({
                "version": 1, "subticks_per_tick": SUBTICKS_PER_TICK,
                "domains": definitions,
            }),
            TimeDefinitions(definitions),
        )?;
        builder.register_resource(TIME_DOMAINS, state, validate_state)?;
        builder
            .enable_runtime_resource_hash::<TimeState>(TIME_DOMAINS, time_state_hash_eligible)?;
        builder.add_resource_gated_restore_validator::<TimeState>(validate_world);
        Ok(())
    }
}

fn time_state_hash_eligible(state: &TimeState) -> bool {
    state.serial <= MAX_TICK
        && state
            .clocks
            .values()
            .all(|clock| clock.elapsed_subticks <= MAX_TICK)
        && state.timers.iter().all(|(id, timer)| {
            id.0 <= MAX_TICK
                && timer.id.0 <= MAX_TICK
                && timer.deadline_subticks <= MAX_TICK
                && timer.period_subticks.is_none_or(|p| p <= MAX_TICK)
                && timer.pending_firings <= MAX_TICK
                && timer
                    .owner
                    .as_ref()
                    .is_none_or(|owner| owner.generation <= MAX_TICK)
                && timer.scope.is_none()
        })
}

fn validate_state(state: &TimeState) -> Result<(), String> {
    if state.serial > MAX_TICK
        || state.clocks.len() > MAX_TIME_DOMAINS
        || state.timers.len() > MAX_TIMERS
        || state
            .clocks
            .values()
            .any(|c| c.scale > MAX_TIME_SCALE || c.elapsed_subticks > MAX_TICK)
    {
        return Err("Invalid time capacity or clock".into());
    }
    for (id, timer) in &state.timers {
        let clock = state
            .clocks
            .get(&timer.domain)
            .ok_or("Unknown timer domain")?;
        if id != &timer.id
            || id.0 == 0
            || id.0 > state.serial
            || timer.deadline_subticks == 0
            || timer.deadline_subticks > MAX_TICK
            || timer
                .period_subticks
                .is_some_and(|p| p == 0 || p > MAX_TICK || p % SUBTICKS_PER_TICK != 0)
            || timer.pending_firings > MAX_TICK
            || (timer.period_subticks.is_none()
                && (timer.pending_firings > 1
                    || (timer.outcome == TimerOutcome::Active && timer.pending_firings != 0)))
            || (matches!(
                timer.outcome,
                TimerOutcome::Cancelled {
                    reason: TimerCancellation::OwnerExpired
                }
            ) && timer.owner.is_none())
            || (timer.outcome == TimerOutcome::Active
                && timer.deadline_subticks <= clock.elapsed_subticks)
            || (timer.outcome == TimerOutcome::Completed
                && (timer.period_subticks.is_some()
                    || timer.pending_firings != 1
                    || timer.deadline_subticks > clock.elapsed_subticks))
            || (timer.scope.is_some() && timer.owner.is_none())
            || timer.owner.as_ref().is_some_and(|owner| {
                owner.generation > MAX_TICK || !engine_model::is_canonical_uuid(&owner.entity_id)
            })
        {
            return Err("Invalid timer identity, deadline or outcome".into());
        }
    }
    Ok(())
}

fn validate_world(world: &EngineWorld) -> Result<(), String> {
    let state = world.resource::<TimeState>().ok_or("Missing time state")?;
    validate_state(state)?;
    let definitions = world
        .extension::<TimeDefinitions>()
        .ok_or("Missing time definitions")?;
    if !state.clocks.keys().eq(definitions.0.keys()) {
        return Err("Saved time domains differ from registered domains".into());
    }
    let serial = world
        .resource::<entity_lifecycle::EntityLifecycle>()
        .unwrap()
        .serial;
    if state
        .timers
        .values()
        .any(|t| t.owner.as_ref().is_some_and(|o| o.generation > serial))
    {
        return Err("Timer owner generation exceeds lifecycle history".into());
    }
    for timer in state.timers.values() {
        if let Some(scope) = &timer.scope {
            crate::scopes::validate_scope_binding(
                world,
                scope,
                timer.owner.as_ref().ok_or("Scoped timer needs an owner")?,
            )?;
            if timer.outcome == TimerOutcome::Active
                && !crate::scopes::scope_is_active(world, scope)
            {
                return Err("Active timer belongs to a closed ownership scope".into());
            }
        }
    }
    Ok(())
}

fn duration(ticks: u64) -> Result<u64, String> {
    ticks
        .checked_mul(SUBTICKS_PER_TICK)
        .filter(|n| *n > 0 && *n <= MAX_TICK)
        .ok_or_else(|| "Timer duration must be positive and within clock bounds".into())
}
fn add_time(a: u64, b: u64) -> Result<u64, String> {
    a.checked_add(b)
        .filter(|n| *n <= MAX_TICK)
        .ok_or_else(|| "Time domain limit reached".into())
}

impl EngineWorld {
    pub fn domain_clock(&self, name: &str) -> Option<&DomainClock> {
        self.resource::<TimeState>()?.clocks.get(name)
    }
    /// Changes speed without discarding fractional time or changing deadlines.
    pub fn set_domain_scale(&mut self, name: &str, scale: u16) -> Result<(), String> {
        if scale > MAX_TIME_SCALE {
            return Err("Time scale exceeds 8x".into());
        }
        self.resource_mut::<TimeState>()
            .and_then(|s| s.clocks.get_mut(name))
            .ok_or("Unknown time domain")?
            .scale = scale;
        Ok(())
    }
    pub fn set_domain_paused(&mut self, name: &str, paused: bool) -> Result<(), String> {
        self.resource_mut::<TimeState>()
            .and_then(|s| s.clocks.get_mut(name))
            .ok_or("Unknown time domain")?
            .paused = paused;
        Ok(())
    }
    /// Positive tick durations in the selected domain. Repetition keeps the
    /// original cadence; it never schedules relative to the consumer's poll.
    pub fn start_timer(
        &mut self,
        domain: &str,
        delay_ticks: u64,
        repeat_ticks: Option<u64>,
        owner: Option<&EntityLifetime>,
    ) -> Result<TimerId, String> {
        self.start_timer_with_scope(domain, delay_ticks, repeat_ticks, owner, None)
    }
    /// Capture the scope's exact owner before admission. Closing the scope
    /// cancels future firings while retaining occurrences already produced.
    pub fn start_scoped_timer(
        &mut self,
        domain: &str,
        delay_ticks: u64,
        repeat_ticks: Option<u64>,
        scope: &crate::scopes::ScopeId,
    ) -> Result<TimerId, String> {
        let owner = crate::scopes::require_live_scope(self, scope)?;
        self.start_timer_with_scope(domain, delay_ticks, repeat_ticks, Some(&owner), Some(scope))
    }
    fn start_timer_with_scope(
        &mut self,
        domain: &str,
        delay_ticks: u64,
        repeat_ticks: Option<u64>,
        owner: Option<&EntityLifetime>,
        scope: Option<&crate::scopes::ScopeId>,
    ) -> Result<TimerId, String> {
        let delay = duration(delay_ticks)?;
        let period = repeat_ticks.map(duration).transpose()?;
        if owner.is_some_and(|o| self.entity_lifetime(&o.entity_id).as_ref() != Some(o)) {
            return Err("Timer owner is no longer alive".into());
        }
        let state = self
            .resource_mut::<TimeState>()
            .ok_or("TimePlugin is not installed")?;
        let clock = state.clocks.get(domain).ok_or("Unknown time domain")?;
        let deadline = add_time(clock.elapsed_subticks, delay)?;
        if state.timers.len() >= MAX_TIMERS {
            return Err("Timer capacity reached; acknowledge terminal timers".into());
        }
        let id = TimerId(add_time(state.serial, 1)?);
        state.timers.insert(
            id,
            TimerObservation {
                id,
                domain: domain.into(),
                owner: owner.cloned(),
                scope: scope.cloned(),
                deadline_subticks: deadline,
                period_subticks: period,
                pending_firings: 0,
                outcome: TimerOutcome::Active,
            },
        );
        state.serial = id.0;
        Ok(id)
    }
    pub fn timer(&self, id: TimerId) -> Option<&TimerObservation> {
        self.resource::<TimeState>()?.timers.get(&id)
    }
    /// Active timers remain installed; terminal results release their slot.
    pub fn take_timer_observation(&mut self, id: TimerId) -> Option<TimerObservation> {
        let state = self.resource_mut::<TimeState>()?;
        let timer = state.timers.get_mut(&id)?;
        let observed = timer.clone();
        if timer.outcome == TimerOutcome::Active {
            timer.pending_firings = 0;
        } else {
            state.timers.remove(&id);
        }
        Some(observed)
    }
    pub fn cancel_timer(&mut self, id: TimerId) -> bool {
        let Some(timer) = self
            .resource_mut::<TimeState>()
            .and_then(|s| s.timers.get_mut(&id))
        else {
            return false;
        };
        if timer.outcome != TimerOutcome::Active {
            return false;
        }
        timer.outcome = TimerOutcome::Cancelled {
            reason: TimerCancellation::Explicit,
        };
        true
    }
    pub fn cancel_timers_owned(&mut self, owner: &EntityLifetime) -> usize {
        let Some(state) = self.resource_mut::<TimeState>() else {
            return 0;
        };
        let mut count = 0;
        for timer in state.timers.values_mut() {
            if timer.owner.as_ref() == Some(owner) && timer.outcome == TimerOutcome::Active {
                timer.outcome = TimerOutcome::Cancelled {
                    reason: TimerCancellation::Explicit,
                };
                count += 1;
            }
        }
        count
    }
}

/// Kernel boundary: deferred destruction is visible before timers, and all
/// scheduled consumers see the completed timer sample. Paused calls only sample
/// independent clocks; they never execute game callbacks or structural work.
pub(crate) fn advance(world: &mut EngineWorld, player_paused: bool) -> Result<(), String> {
    validate_world(world)?;
    let definitions = world.extension::<TimeDefinitions>().unwrap();
    let current = world.resource::<TimeState>().unwrap();
    if current.timers.is_empty() {
        // Fast zero-allocation in-place path when no timers exist: pre-verify every
        // clock increment before mutating so overflow remains strictly fail-atomic.
        let mut any_changed = false;
        for (name, clock) in &current.clocks {
            if !clock.paused
                && (!player_paused || definitions.0[name].pause_policy == PausePolicy::Independent)
            {
                let next_elapsed = add_time(clock.elapsed_subticks, u64::from(clock.scale))?;
                if next_elapsed != clock.elapsed_subticks {
                    any_changed = true;
                }
            }
        }
        if !any_changed {
            return Ok(());
        }
        let mut next_clocks = [0u64; MAX_TIME_DOMAINS];
        for (slot, (name, clock)) in next_clocks.iter_mut().zip(&current.clocks) {
            *slot = if !clock.paused
                && (!player_paused || definitions.0[name].pause_policy == PausePolicy::Independent)
            {
                clock.elapsed_subticks + u64::from(clock.scale)
            } else {
                clock.elapsed_subticks
            };
        }
        let state = world.resource_mut::<TimeState>().unwrap();
        for (elapsed, clock) in next_clocks.iter().zip(state.clocks.values_mut()) {
            clock.elapsed_subticks = *elapsed;
        }
        return Ok(());
    }
    // Stage the bounded resource so overflow cannot publish half a clock update.
    let mut next = current.clone();
    for (name, clock) in &mut next.clocks {
        if !clock.paused
            && (!player_paused || definitions.0[name].pause_policy == PausePolicy::Independent)
        {
            clock.elapsed_subticks = add_time(clock.elapsed_subticks, u64::from(clock.scale))?;
        }
    }
    for timer in next.timers.values_mut() {
        if timer.outcome != TimerOutcome::Active {
            continue;
        }
        if timer
            .owner
            .as_ref()
            .is_some_and(|o| world.entity_lifetime(&o.entity_id).as_ref() != Some(o))
        {
            timer.outcome = TimerOutcome::Cancelled {
                reason: TimerCancellation::OwnerExpired,
            };
            continue;
        }
        let now = next.clocks[&timer.domain].elapsed_subticks;
        if now < timer.deadline_subticks {
            continue;
        }
        if let Some(period) = timer.period_subticks {
            let count = (now - timer.deadline_subticks) / period + 1;
            timer.pending_firings = add_time(timer.pending_firings, count)?;
            timer.deadline_subticks = add_time(
                timer.deadline_subticks,
                count.checked_mul(period).ok_or("Timer deadline overflow")?,
            )?;
        } else {
            timer.pending_firings = 1;
            timer.outcome = TimerOutcome::Completed;
        }
    }
    validate_state(&next)?;
    *world.resource_mut::<TimeState>().unwrap() = next;
    Ok(())
}

pub(crate) fn clock_samples_into(world: &EngineWorld, out: &mut Vec<(String, u64)>) {
    let Some(state) = world.resource::<TimeState>() else {
        out.clear();
        return;
    };
    let mut written = 0usize;
    for (name, clock) in &state.clocks {
        if written < out.len() {
            let slot = &mut out[written];
            slot.0.clear();
            slot.0.push_str(name);
            slot.1 = clock.elapsed_subticks;
        } else {
            out.push((name.clone(), clock.elapsed_subticks));
        }
        written += 1;
    }
    out.truncate(written);
}
pub(crate) fn has_independent_clock(world: &EngineWorld) -> bool {
    let Some(definitions) = world.extension::<TimeDefinitions>() else {
        return false;
    };
    world.resource::<TimeState>().is_some_and(|s| {
        s.clocks.iter().any(|(n, c)| {
            !c.paused && c.scale > 0 && definitions.0[n].pause_policy == PausePolicy::Independent
        })
    })
}

/// Scope cleanup retains terminal observations and all already produced firings.
pub(crate) fn cancel_scoped(
    world: &mut EngineWorld,
    scopes: &BTreeSet<crate::scopes::ScopeId>,
    reason: &crate::scopes::ScopeCancellation,
) {
    let Some(state) = world.resource_mut::<TimeState>() else {
        return;
    };
    for timer in state.timers.values_mut() {
        if timer
            .scope
            .as_ref()
            .is_some_and(|scope| scopes.contains(scope))
            && timer.outcome == TimerOutcome::Active
        {
            timer.outcome = TimerOutcome::Cancelled {
                reason: match reason {
                    crate::scopes::ScopeCancellation::OwnerExpired => {
                        TimerCancellation::OwnerExpired
                    }
                    crate::scopes::ScopeCancellation::Explicit => TimerCancellation::Explicit,
                },
            };
        }
    }
}
pub(crate) fn has_scope_references(
    world: &EngineWorld,
    scopes: &BTreeSet<crate::scopes::ScopeId>,
) -> bool {
    world.resource::<TimeState>().is_some_and(|state| {
        state.timers.values().any(|timer| {
            timer
                .scope
                .as_ref()
                .is_some_and(|scope| scopes.contains(scope))
        })
    })
}
