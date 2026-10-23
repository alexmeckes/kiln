//! Mechanic policy layered over shared input, time, scope and atomic primitives.
//! An open lasts six admitted gameplay boundaries: five timer ticks, then one
//! deferred publication boundary. Cancellation intentionally leaves it open.
use super::{ACTOR, TARGET, builder, edit, scene};
use engine_core::atomic_commands::AtomicCommandBatch;
use engine_core::deferred_commands::{
    DeferredCancellation, DeferredCommandId, DeferredOutcome, DeferredReceipt, EntityLifetime,
};
use engine_core::input_contexts::{InputContext, InputContextsPlugin};
use engine_core::scopes::{ScopeCancellation, ScopeId, ScopeObservation, ScopeStatus};
use engine_core::time::{
    PausePolicy, TimeDomain, TimePlugin, TimerCancellation, TimerId, TimerObservation, TimerOutcome,
};
use engine_core::{Component, Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SWITCH: &str = "fixture.timed_switch@1";
const GATE: &str = "fixture.timed_gate@1";
const ACTIVATE: &str = "fixture.activate";
const OPEN_TICKS: u64 = 6;

#[cfg(test)]
mod reuse_regressions {
    use super::*;

    #[test]
    fn repeated_refresh_keeps_the_mechanic_usable() {
        let mut engine = factory().unwrap().build(source(), 73).unwrap();
        for activation in 1..=300 {
            let input = InputState {
                actions: BTreeMap::from([(ACTIVATE.into(), 1.)]),
                ..Default::default()
            };
            engine
                .step(input)
                .unwrap_or_else(|error| panic!("Activation {activation} failed: {error}"));
            engine.step(InputState::default()).unwrap();
            assert!(engine.world().get::<TimedGate>(TARGET).unwrap().open);
        }
    }
}

#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Switch {
    activations: u32,
}
#[derive(Component, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TimedGate {
    open: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    activation: u32,
    scope: ScopeId,
    timer: TimerId,
    target: EntityLifetime,
    close: Option<DeferredCommandId>,
    consumed: Option<TimerObservation>,
}
/// Historical handles are provenance only: all adapter records have been taken
/// and the scope released before a summary enters this bounded ring.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Retired {
    action: Action,
    timer: Option<TimerObservation>,
    scope: ScopeObservation,
    receipt: Option<DeferredReceipt>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Mechanic {
    activations: u32,
    retired: u32,
    published_closes: u32,
    gate_open_before_input: Option<bool>,
    live: Option<Action>,
    history: Vec<Retired>,
}

fn retire(w: &mut EngineWorld, refresh: bool) -> Result<(), String> {
    let Some(action) = w.resource::<Mechanic>().unwrap().live.clone() else {
        return Ok(());
    };
    let scope = w
        .scope_observation(&action.scope)?
        .ok_or("Lost timed gate scope")?;
    let receipt = action.close.and_then(|id| w.deferred_receipt(id));
    let terminal = scope.status != ScopeStatus::Active
        || receipt.is_some()
        || (action.consumed.is_some() && action.close.is_none())
        || w.timer(action.timer)
            .is_some_and(|t| matches!(t.outcome, TimerOutcome::Cancelled { .. }));
    if !refresh && !terminal {
        return Ok(());
    }
    w.cancel_scope(&action.scope)?;
    let scope = w.scope_observation(&action.scope)?.unwrap();
    let timer = w
        .take_timer_observation(action.timer)
        .or_else(|| action.consumed.clone());
    let receipt = action.close.and_then(|id| w.take_deferred_receipt(id));
    if action.close.is_some() && receipt.is_none() {
        return Err("Retirement lost close receipt".into());
    }
    w.release_scope(&action.scope)?;
    let state = w.resource_mut::<Mechanic>().unwrap();
    state.live = None;
    state.retired = state
        .retired
        .checked_add(1)
        .ok_or("Retirement counter exhausted")?;
    if receipt
        .as_ref()
        .is_some_and(|r| r.outcome == DeferredOutcome::Applied)
    {
        state.published_closes = state
            .published_closes
            .checked_add(1)
            .ok_or("Close counter exhausted")?;
    }
    if state.history.len() == 8 {
        state.history.remove(0);
    }
    state.history.push(Retired {
        action,
        timer,
        scope,
        receipt,
    });
    Ok(())
}

fn source() -> engine_model::Scene {
    let mut source = scene();
    source
        .entities
        .get_mut(ACTOR)
        .unwrap()
        .components
        .insert(SWITCH.into(), json!(Switch { activations: 0 }));
    source
        .entities
        .get_mut(TARGET)
        .unwrap()
        .components
        .insert(GATE.into(), json!(TimedGate { open: false }));
    source
}
fn factory() -> Result<EngineBuilder, String> {
    let mut b = builder()?;
    b.register_component::<Switch>(SWITCH, json!({"fields":{"activations":"u32"}}), |_| Ok(()))?;
    b.register_component::<TimedGate>(GATE, json!({"fields":{"open":"bool"}}), |_| Ok(()))?;
    b.enable_atomic_component::<Switch>()?;
    b.enable_atomic_component::<TimedGate>()?;
    b.register_resource("fixture.timed_gate_actions@1", Mechanic::default(), |s| {
        if s.history.len() <= 8 && s.retired <= s.activations {
            Ok(())
        } else {
            Err("Invalid timed gate history".into())
        }
    })?;
    b.register_action(ACTIVATE, "Activate or refresh the timed gate", 0., 1.)?;
    b.add_plugin(InputContextsPlugin {
        default_context: "game".into(),
        contexts: vec![InputContext {
            name: "game".into(),
            actions: [ACTIVATE.into()].into(),
            modal: false,
            buffer_samples: 0,
        }],
    })?;
    b.add_plugin(TimePlugin {
        domains: vec![TimeDomain {
            name: "game".into(),
            pause_policy: PausePolicy::FollowPlayer,
            scale: 1024,
        }],
    })?;
    b.add_system(SystemDescriptor::new("fixture.timed_gate"), |w, _| {
        let open = w.get::<TimedGate>(TARGET).map(|g| g.open);
        w.resource_mut::<Mechanic>().unwrap().gate_open_before_input = open;
        retire(w, false)?;
        // Handle refresh before consuming an old timer's same-boundary firing.
        let pressed = w.action_state("game", ACTIVATE).unwrap().just_pressed;
        if pressed && w.get::<Switch>(ACTOR).is_some() && w.get::<TimedGate>(TARGET).is_some() {
            let activation = w
                .resource::<Mechanic>()
                .unwrap()
                .activations
                .checked_add(1)
                .ok_or("Activation counter exhausted")?;
            let switch_activation = w
                .get::<Switch>(ACTOR)
                .unwrap()
                .activations
                .checked_add(1)
                .ok_or("Switch counter exhausted")?;
            retire(w, true)?;
            let owner = w.entity_lifetime(ACTOR).unwrap();
            let target = w.entity_lifetime(TARGET).unwrap();
            let scope = w.create_scope(&owner, None)?;
            let timer = w.start_scoped_timer("game", OPEN_TICKS - 1, None, &scope)?;
            w.get_mut::<Switch>(ACTOR).unwrap().activations = switch_activation;
            w.get_mut::<TimedGate>(TARGET).unwrap().open = true;
            w.resource_mut::<Mechanic>().unwrap().activations = activation;
            w.resource_mut::<Mechanic>().unwrap().live = Some(Action {
                activation,
                scope,
                timer,
                target,
                close: None,
                consumed: None,
            });
        }
        let Some(action) = w.resource::<Mechanic>().unwrap().live.clone() else {
            return Ok(());
        };
        if action.close.is_some() || action.consumed.is_some() {
            return Ok(());
        }
        // Cancellation can retain already produced firings: require Completed,
        // not merely pending_firings > 0, and require the action's live scope.
        let Some(timer) = w.timer(action.timer) else {
            return Err("Lost timed gate timer".into());
        };
        if timer.outcome != TimerOutcome::Completed {
            return Ok(());
        }
        if !w
            .scope_observation(&action.scope)?
            .is_some_and(|s| s.status == ScopeStatus::Active)
        {
            return Ok(());
        }
        let consumed = w.take_timer_observation(action.timer).unwrap();
        let close = if w.entity_lifetime(TARGET).as_ref() == Some(&action.target) {
            let switch = w.entity_lifetime(ACTOR).ok_or("Lost timed switch owner")?;
            let mut batch = AtomicCommandBatch::default();
            batch.guard_component(w, &w.observe_atomic_component::<Switch>(&switch)?)?;
            batch.replace_component(
                w,
                &w.observe_atomic_component::<TimedGate>(&action.target)?,
                TimedGate { open: false },
            )?;
            Some(w.defer_scoped_atomic_batch(&action.scope, batch)?)
        } else {
            None
        };
        let latest = w.resource_mut::<Mechanic>().unwrap().live.as_mut().unwrap();
        latest.consumed = Some(consumed);
        latest.close = close;
        retire(w, false)?;
        Ok(())
    })?;
    Ok(b)
}

fn restore(run: &Engine) -> Result<Engine, String> {
    let bytes = serde_json::to_string(&run.checkpoint()?).map_err(|e| e.to_string())?;
    factory()?.restore_checkpoint(
        source(),
        serde_json::from_str(&bytes).map_err(|e| e.to_string())?,
    )
}
fn observation(run: &Engine) -> Result<Value, String> {
    let w = run.world();
    let actions = w.resource::<Mechanic>().unwrap();
    let mut work = vec![];
    if let Some(a) = &actions.live {
        work.push(json!({"action":a,"scope":w.scope_observation(&a.scope)?,"timer":w.timer(a.timer),"receipt":a.close.and_then(|id| w.deferred_receipt(id))}));
    }
    for retired in &actions.history {
        work.push(json!({"retired":retired}));
    }
    Ok(
        json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?,"clock":w.domain_clock("game"),"edge":w.action_state("game",ACTIVATE),"work":work,"pending":w.pending_deferred_commands()}),
    )
}
struct Pair {
    original: Engine,
    restored: Engine,
    samples: Vec<Value>,
}
impl Pair {
    fn new() -> Result<Self, String> {
        let original = factory()?.build(source(), 73)?;
        let restored = restore(&original)?;
        let mut pair = Self {
            original,
            restored,
            samples: vec![],
        };
        pair.record("initial", false, 0, 0)?;
        Ok(pair)
    }
    fn record(
        &mut self,
        label: &str,
        open: bool,
        activations: usize,
        pending: usize,
    ) -> Result<(), String> {
        let w = self.original.world();
        if w.get::<TimedGate>(TARGET).unwrap().open != open
            || w.resource::<Mechanic>().unwrap().activations as usize != activations
            || w.pending_deferred_commands().len() != pending
        {
            return Err(format!(
                "Timed gate oracle failed at {label}: expected open={open}, activations={activations}, pending={pending}; observed {}",
                observation(&self.original)?
            ));
        }
        let observed = observation(&self.original)?;
        if observed != observation(&self.restored)? {
            return Err(format!(
                "Timed gate complete restored continuation differs at {label}"
            ));
        }
        // Original stays uninterrupted. Its peer is JSON restored at every
        // recorded boundary, including halfway, pending, stale and terminal work.
        self.restored = restore(&self.restored)?;
        if observed != observation(&self.restored)? {
            return Err(format!("Timed gate static JSON restore changed {label}"));
        }
        self.samples.push(json!({"label":label,"state":observed}));
        Ok(())
    }
    fn step(
        &mut self,
        label: &str,
        activate: bool,
        pause: bool,
        open: bool,
        n: usize,
        pending: usize,
    ) -> Result<(), String> {
        let input = InputState {
            actions: BTreeMap::from([
                (ACTIVATE.into(), if activate { 1. } else { 0. }),
                ("fixture.pause".into(), if pause { 1. } else { 0. }),
            ]),
            ..Default::default()
        };
        self.original.step(input.clone())?;
        self.restored.step(input)?;
        self.record(label, open, n, pending)
    }
    fn edit(
        &mut self,
        label: &str,
        change: fn(&mut EngineWorld) -> Result<(), String>,
        open: bool,
        n: usize,
        pending: usize,
    ) -> Result<(), String> {
        edit(&mut self.original, change)?;
        edit(&mut self.restored, change)?;
        self.record(label, open, n, pending)
    }
    fn action(&self, index: usize) -> &Action {
        let state = self.original.world().resource::<Mechanic>().unwrap();
        state
            .live
            .as_ref()
            .filter(|a| a.activation as usize == index + 1)
            .or_else(|| {
                state
                    .history
                    .iter()
                    .find(|r| r.action.activation as usize == index + 1)
                    .map(|r| &r.action)
            })
            .unwrap()
    }
    fn retired(&self, index: usize) -> Option<&Retired> {
        self.original
            .world()
            .resource::<Mechanic>()
            .unwrap()
            .history
            .iter()
            .find(|r| r.action.activation as usize == index + 1)
    }
    fn timer(&self, index: usize) -> &TimerObservation {
        self.original
            .world()
            .timer(self.action(index).timer)
            .or_else(|| self.retired(index).and_then(|r| r.timer.as_ref()))
            .unwrap()
    }
    fn scope(&self, index: usize) -> Result<ScopeObservation, String> {
        Ok(self
            .original
            .world()
            .scope_observation(&self.action(index).scope)?
            .or_else(|| self.retired(index).map(|r| r.scope.clone()))
            .unwrap())
    }
    fn receipt(&self, index: usize) -> &DeferredReceipt {
        self.original
            .world()
            .deferred_receipt(self.action(index).close.unwrap())
            .or_else(|| self.retired(index).and_then(|r| r.receipt.as_ref()))
            .unwrap()
    }
    fn remaining(&self) -> u64 {
        let w = self.original.world();
        let Some(a) = w.resource::<Mechanic>().unwrap().live.as_ref() else {
            return 0;
        };
        w.timer(a.timer).map_or(
            if a.close.is_some_and(|id| w.deferred_receipt(id).is_none()) {
                1
            } else {
                0
            },
            |t| (t.deadline_subticks - w.domain_clock("game").unwrap().elapsed_subticks) / 1024 + 1,
        )
    }
    fn queued(&mut self) -> Result<(), String> {
        self.step("activate", true, false, true, 1, 0)?;
        for i in 1..=5 {
            self.step(
                &format!("countdown_{i}"),
                false,
                false,
                true,
                1,
                usize::from(i == 5),
            )?;
        }
        let a = self.action(0);
        if a.consumed
            .as_ref()
            .is_none_or(|t| t.outcome != TimerOutcome::Completed || t.pending_firings != 1)
        {
            return Err("Expiry lost exactly one timer firing".into());
        }
        Ok(())
    }
    fn finish(self, kind: &str) -> Value {
        json!({"kind":kind,"samples":self.samples})
    }
    fn compact(
        &mut self,
        hashes: &mut Vec<Value>,
        selected: &mut Vec<Value>,
        keep: bool,
    ) -> Result<(), String> {
        let sample = self.samples.pop().ok_or("Missing stress boundary")?;
        hashes.push(json!({"label":sample["label"],"checkpoint_hash":engine_core::canonical_hash(&sample["state"]["checkpoint"])?,"snapshot_hash":engine_core::canonical_hash(&sample["state"]["snapshot"])?}));
        if keep {
            selected.push(sample);
        }
        let w = self.original.world();
        let state = w.resource::<Mechanic>().unwrap();
        if state.history.len() > 8 || w.deferred_receipts().count() != 0 {
            return Err("Stress retained excess history or terminal command receipts".into());
        }
        for old in &state.history {
            if w.scope_observation(&old.action.scope)?.is_some()
                || w.timer(old.action.timer).is_some()
                || old
                    .action
                    .close
                    .is_some_and(|id| w.deferred_receipt(id).is_some())
            {
                return Err("Retired work still occupies adapter capacity".into());
            }
        }
        Ok(())
    }
}

fn edge_trials() -> Result<Vec<Value>, String> {
    let mut trials = vec![];
    let mut p = Pair::new()?;
    p.queued()?;
    p.step(
        "refresh_at_queued_close_commit_boundary",
        true,
        false,
        true,
        2,
        0,
    )?;
    // Flush precedes input: the prior close was already published. Refresh
    // opens again in the system; cancelling the old scope cannot retract it.
    if p.receipt(0).outcome != DeferredOutcome::Applied
        || p.original
            .world()
            .resource::<Mechanic>()
            .unwrap()
            .gate_open_before_input
            != Some(false)
        || p.original
            .world()
            .resource::<Mechanic>()
            .unwrap()
            .published_closes
            != 1
    {
        return Err("Commit-boundary refresh retracted or skipped published close".into());
    }
    p.step("held_refresh_does_not_repeat", true, false, true, 2, 0)?;
    for i in 2..=5 {
        p.step(
            &format!("new_duration_{i}"),
            false,
            false,
            true,
            2,
            usize::from(i == 5),
        )?;
    }
    p.step("new_duration_close", false, false, false, 2, 0)?;
    trials.push(p.finish("refresh_after_old_close_publication"));

    let mut p = Pair::new()?;
    p.step("activate", true, false, true, 1, 0)?;
    p.step("held", true, false, true, 1, 0)?;
    p.step("pause_while_held", true, true, true, 1, 0)?;
    p.step("release_pause_control_only", true, false, true, 1, 0)?;
    p.step("resume_with_activation_still_held", true, true, true, 1, 0)?;
    let edge = p.original.world().action_state("game", ACTIVATE).unwrap();
    if edge.just_pressed || !edge.awaiting_release {
        return Err("Held resume regenerated activation edge".into());
    }
    p.step("held_after_resume", true, false, true, 1, 0)?;
    p.step("release_activation", false, false, true, 1, 0)?;
    p.step("fresh_press_after_resume", true, false, true, 2, 0)?;
    for i in 1..=5 {
        p.step(
            &format!("refreshed_duration_{i}"),
            false,
            false,
            true,
            2,
            usize::from(i == 5),
        )?;
    }
    p.step("refreshed_close", false, false, false, 2, 0)?;
    trials.push(p.finish("held_resume_requires_release"));
    Ok(trials)
}

fn stress(completed_cycles: bool) -> Result<Value, String> {
    let mut p = Pair::new()?;
    let mut hashes = vec![];
    let mut selected = vec![];
    p.compact(&mut hashes, &mut selected, true)?;
    for cycle in 1..=300 {
        let keep = [1, 128, 256, 300].contains(&cycle);
        p.step(&format!("activation_{cycle}"), true, false, true, cycle, 0)?;
        p.compact(&mut hashes, &mut selected, keep)?;
        p.step(&format!("held_{cycle}"), true, false, true, cycle, 0)?;
        p.compact(&mut hashes, &mut selected, false)?;
        p.step(&format!("release_{cycle}"), false, false, true, cycle, 0)?;
        p.compact(&mut hashes, &mut selected, false)?;
        if completed_cycles {
            for age in 3..=6 {
                p.step(
                    &format!("cycle_{cycle}_age_{age}"),
                    false,
                    false,
                    age < 6,
                    cycle,
                    usize::from(age == 5),
                )?;
                p.compact(&mut hashes, &mut selected, keep && age == 6)?;
            }
            let state = p.original.world().resource::<Mechanic>().unwrap();
            if state.live.is_some()
                || state.retired as usize != cycle
                || state.published_closes as usize != cycle
            {
                return Err("Completed cycle did not retire exactly one action/close".into());
            }
        } else {
            let state = p.original.world().resource::<Mechanic>().unwrap();
            if state.live.is_none()
                || state.retired as usize != cycle - 1
                || state.published_closes != 0
            {
                return Err("Repeated refresh leaked work or closed early".into());
            }
        }
    }
    if !completed_cycles {
        for age in 3..=6 {
            p.step(
                &format!("final_age_{age}"),
                false,
                false,
                age < 6,
                300,
                usize::from(age == 5),
            )?;
            p.compact(&mut hashes, &mut selected, true)?;
        }
    }
    let state = p.original.world().resource::<Mechanic>().unwrap();
    if state.live.is_some()
        || state.retired != 300
        || state.history.len() != 8
        || state.published_closes != if completed_cycles { 300 } else { 1 }
    {
        return Err("Stress final lifecycle totals differ".into());
    }
    Ok(
        json!({"kind":if completed_cycles {"completed_cycles"} else {"repeated_refresh"},"passed":true,"activations":300,"scopes_retired":state.retired,"timers_retired":state.retired,"command_receipts_acknowledged":state.published_closes,"history_entries":state.history.len(),"boundary_hashes":hashes,"selected_full_states":selected}),
    )
}

pub fn run() -> Result<Value, String> {
    let mut trials = vec![];
    let mut p = Pair::new()?;
    p.step("activate", true, false, true, 1, 0)?;
    p.step("held_is_not_refresh", true, false, true, 1, 0)?;
    p.step("release", false, false, true, 1, 0)?;
    p.step("halfway_save", false, false, true, 1, 0)?;
    if p.remaining() != 3 {
        return Err("Halfway timer did not preserve three remaining gameplay boundaries".into());
    }
    let clock = p.original.world().domain_clock("game").cloned();
    for (label, activate, pause) in [
        ("pause_edge", false, true),
        ("pause_held", true, true),
        ("pause_release", false, false),
    ] {
        p.step(label, activate, pause, true, 1, 0)?;
        if p.original.world().domain_clock("game").cloned() != clock || p.remaining() != 3 {
            return Err("Global pause consumed gate duration".into());
        }
    }
    p.step("resume_edge", false, true, true, 1, 0)?;
    p.step("expiry_queued", false, false, true, 1, 1)?;
    p.step(
        "close_on_sixth_gameplay_boundary",
        false,
        false,
        false,
        1,
        0,
    )?;
    p.step("closed_exactly_once", false, false, false, 1, 0)?;
    if !matches!(p.receipt(0).outcome, DeferredOutcome::Applied) {
        return Err("Timed gate did not apply close".into());
    }
    trials.push(p.finish("pause_halfway_held_and_exact_close"));

    for refresh_at in [3, 5] {
        let mut p = Pair::new()?;
        p.step("activate", true, false, true, 1, 0)?;
        for i in 1..refresh_at {
            p.step(&format!("before_refresh_{i}"), false, false, true, 1, 0)?;
        }
        p.step("fresh_edge_refresh", true, false, true, 2, 0)?;
        let old = p.timer(0);
        if refresh_at == 3 {
            if old.outcome
                != (TimerOutcome::Cancelled {
                    reason: TimerCancellation::Explicit,
                })
                || old.pending_firings != 0
            {
                return Err("Refresh did not cancel active old timer".into());
            }
        } else if old.outcome != TimerOutcome::Completed || old.pending_firings != 1 {
            return Err("Same-boundary refresh did not preserve historical old firing".into());
        }
        if p.scope(0)?.status
            != (ScopeStatus::Cancelled {
                reason: ScopeCancellation::Explicit,
            })
        {
            return Err("Refresh left old action scope active".into());
        }
        for i in 1..=5 {
            p.step(
                &format!("refreshed_countdown_{i}"),
                false,
                false,
                true,
                2,
                usize::from(i == 5),
            )?;
        }
        p.step("refreshed_close", false, false, false, 2, 0)?;
        p.step("no_stale_duplicate_close", false, false, false, 2, 0)?;
        trials.push(p.finish(if refresh_at == 3 {
            "refresh_active_timer"
        } else {
            "refresh_at_old_expiry"
        }));
    }

    for queued in [false, true] {
        let mut p = Pair::new()?;
        if queued {
            p.queued()?;
        } else {
            p.step("activate", true, false, true, 1, 0)?;
            p.step("release", false, false, true, 1, 0)?;
        }
        p.edit(
            "destroy_switch_before_boundary",
            |w| {
                w.despawn(ACTOR)?;
                Ok(())
            },
            true,
            1,
            usize::from(queued),
        )?;
        p.step("paused_owner_expiry", false, true, true, 1, 0)?;
        if p.scope(0)?.status
            != (ScopeStatus::Cancelled {
                reason: ScopeCancellation::OwnerExpired,
            })
        {
            return Err("Switch destruction did not expire action scope while paused".into());
        }
        if queued {
            if !matches!(
                p.receipt(0).outcome,
                DeferredOutcome::Cancelled {
                    reason: DeferredCancellation::OwnerExpired
                }
            ) {
                return Err("Destroyed switch's queued close was not cancelled".into());
            }
        } else if p.timer(0).outcome
            != (TimerOutcome::Cancelled {
                reason: TimerCancellation::OwnerExpired,
            })
        {
            return Err("Destroyed switch timer was not cancelled".into());
        }
        p.edit(
            "same_uuid_switch_recreated",
            |w| {
                w.spawn(ACTOR, source().entities[ACTOR].clone())?;
                Ok(())
            },
            true,
            1,
            0,
        )?;
        p.step("pause_release", false, false, true, 1, 0)?;
        p.step("resume", false, true, true, 1, 0)?;
        for i in 0..8 {
            p.step(&format!("no_cancelled_close_{i}"), false, false, true, 1, 0)?;
        }
        trials.push(p.finish(if queued {
            "destroy_switch_queued_close"
        } else {
            "destroy_switch_active_timer"
        }));
    }

    let mut p = Pair::new()?;
    p.queued()?;
    let old_target = p.action(0).target.clone();
    p.edit(
        "recycle_gate_with_identical_open_value",
        |w| {
            let mut replacement = source().entities[TARGET].clone();
            replacement
                .components
                .insert(GATE.into(), json!(TimedGate { open: true }));
            w.despawn(TARGET)?;
            w.spawn(TARGET, replacement)?;
            Ok(())
        },
        true,
        1,
        1,
    )?;
    if p.original.world().entity_lifetime(TARGET).as_ref() == Some(&old_target) {
        return Err("Gate recreation did not change incarnation".into());
    }
    p.step("stale_target_cancelled", false, false, true, 1, 0)?;
    if !matches!(
        p.receipt(0).outcome,
        DeferredOutcome::Cancelled {
            reason: DeferredCancellation::TargetExpired
        }
    ) {
        return Err("Old close was retargeted to new gate incarnation".into());
    }
    for i in 0..3 {
        p.step(&format!("new_gate_untouched_{i}"), false, false, true, 1, 0)?;
    }
    trials.push(p.finish("queued_close_gate_incarnation_reuse"));
    Ok(
        json!({"passed":true,"open_gameplay_boundaries":OPEN_TICKS,"timer_delay_ticks":OPEN_TICKS-1,"cancellation_policy":"Leave an already open gate open; cancel pending work only.","assertions":["shared_press_edges_ignore_held_input","refresh_cancels_old_action_before_timer_consumption","refresh_on_expiry_ignores_retained_old_firing","pause_freezes_remaining_duration","halfway_and_pending_complete_json_restore","destroyed_switch_cancels_timer_and_queued_close_even_paused","same_uuid_switch_does_not_revive_old_work","same_uuid_gate_rejects_incarnation_pinned_queued_close","every_recorded_boundary_complete_original_restored_equality","retirement_releases_adapter_capacity","queued_close_commit_precedes_refresh_and_is_not_retracted","held_resume_requires_release"],"trials":trials,"edge_trials":edge_trials()?,"stress":[stress(false)?,stress(true)?]}),
    )
}
