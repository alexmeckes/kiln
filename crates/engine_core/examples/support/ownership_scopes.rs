//! Engine-only, bounded composition proof for two actions owned by one actor.
use engine_core::{
    Engine, EngineBuilder, EngineWorld, EntityBatch, InputState, Transform,
    deferred_commands::{DeferredCommandId, DeferredCommandsPlugin},
    jobs::{JobHandle, JobLimits, JobOptions, JobStatus, JobStep, RuntimeJob, RuntimeJobsPlugin},
    messages::{Message, SubscriptionId},
    scopes::{OWNERSHIP_SCOPES, OwnershipScopesPlugin, ScopeCancellation, ScopeId, ScopeStatus},
    time::{PausePolicy, TimeDomain, TimePlugin, TimerId, TimerOutcome},
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const ACTOR: &str = "5c0f0000-0000-4000-8000-000000000001";
const OTHER: &str = "5c0f0000-0000-4000-8000-000000000002";
const SPAWNS: [&str; 3] = [
    "5c0f0000-0000-4000-8000-000000000010",
    "5c0f0000-0000-4000-8000-000000000011",
    "5c0f0000-0000-4000-8000-000000000012",
];
const CASES: [&str; 8] = [
    "action_cancel",
    "child_cancel",
    "accrued_firing",
    "pending_completion",
    "owner_reuse",
    "paused_expiry",
    "queued_spawns",
    "capacity_release",
];
const TICKS: usize = 8;

#[derive(Clone, Serialize, Deserialize)]
struct Notice {
    value: u8,
}
impl Message for Notice {
    const NAME: &'static str = "fixture.scope_notice@1";
    fn validate(&self) -> Result<(), String> {
        if self.value <= 10 {
            Ok(())
        } else {
            Err("Notice bound".into())
        }
    }
}
struct Counter;
impl RuntimeJob for Counter {
    type Input = u32;
    type Progress = u32;
    type Output = u32;
    fn validate_input(input: &u32) -> Result<(), String> {
        if (1..=4).contains(input) {
            Ok(())
        } else {
            Err("Counter input bound".into())
        }
    }
    fn validate_progress(input: &u32, progress: &u32) -> Result<(), String> {
        if progress <= input {
            Ok(())
        } else {
            Err("Counter progress bound".into())
        }
    }
    fn validate_output(input: &u32, progress: &u32, output: &u32) -> Result<(), String> {
        if input == progress && input == output {
            Ok(())
        } else {
            Err("Counter output differs".into())
        }
    }
    fn step(input: &u32, progress: &u32) -> Result<JobStep<u32, u32>, String> {
        let next = progress + 1;
        if next == *input {
            Ok(JobStep::Complete {
                progress: next,
                output: next,
            })
        } else {
            Ok(JobStep::Continue(next))
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Handles {
    a: ScopeId,
    child: ScopeId,
    b: ScopeId,
    timers: [TimerId; 4],
    subscriptions: [SubscriptionId; 4],
    jobs: [JobHandle<Counter>; 3],
    commands: Vec<DeferredCommandId>,
}
fn entity() -> EntityDef {
    EntityDef {
        label: "Scope fixture actor".into(),
        parent: None,
        components: BTreeMap::from([(engine_model::TRANSFORM.into(), json!(Transform::default()))]),
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "5c0f0000-0000-4000-8000-000000000000".into(),
        label: "Independent owned action scopes".into(),
        entities: BTreeMap::from([(ACTOR.into(), entity()), (OTHER.into(), entity())]),
    }
}
fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.enable_player_controls("fixture.pause")?;
    builder.add_plugin(DeferredCommandsPlugin)?;
    builder.add_plugin(TimePlugin {
        domains: vec![
            TimeDomain {
                name: "game".into(),
                pause_policy: PausePolicy::FollowPlayer,
                scale: 1024,
            },
            TimeDomain {
                name: "independent".into(),
                pause_policy: PausePolicy::Independent,
                scale: 1024,
            },
        ],
    })?;
    builder.add_plugin(RuntimeJobsPlugin {
        limits: JobLimits {
            max_jobs: 8,
            work_units_per_tick: 2,
            ..Default::default()
        },
    })?;
    builder.register_message::<Notice>()?;
    builder.register_job::<Counter>(
        "fixture.scope_counter@1",
        json!({"version":1,"work_unit":"one_increment","maximum_units":4}),
    )?;
    builder.add_plugin(OwnershipScopesPlugin)?;
    Ok(builder)
}
fn edit(
    run: &mut Engine,
    change: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
) -> Result<(), String> {
    *run = run.edited_candidate(change)?;
    Ok(())
}
fn setup(run: &mut Engine, spawn: bool) -> Result<Handles, String> {
    let mut handles = None;
    edit(run, |world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        let a = world.create_scope(&owner, None)?;
        let child = world.create_scope(&owner, Some(&a))?;
        let b = world.create_scope(&owner, None)?;
        let timers = [
            world.start_scoped_timer("game", 1, Some(1), &a)?,
            world.start_scoped_timer("independent", 1, Some(1), &child)?,
            world.start_scoped_timer("independent", 1, Some(1), &b)?,
            world.start_timer("independent", 1, Some(1), None)?,
        ];
        let subscriptions = [
            world.subscribe_scoped_messages::<Notice>(&a)?,
            world.subscribe_scoped_messages::<Notice>(&child)?,
            world.subscribe_scoped_messages::<Notice>(&b)?,
            world.subscribe_messages::<Notice>(None)?,
        ];
        world.publish_message(Notice { value: 7 })?;
        let jobs = [
            world.submit_scoped_job::<Counter>(&a, 2, 0, JobOptions::default())?,
            world.submit_scoped_job::<Counter>(&child, 2, 0, JobOptions::default())?,
            world.submit_scoped_job::<Counter>(&b, 2, 0, JobOptions::default())?,
        ];
        let mut commands = Vec::new();
        if spawn {
            for (scope, id) in [(&a, SPAWNS[0]), (&child, SPAWNS[1]), (&b, SPAWNS[2])] {
                commands.push(world.defer_scoped_entity_batch(
                    scope,
                    EntityBatch {
                        spawn: BTreeMap::from([(id.into(), entity())]),
                        ..Default::default()
                    },
                )?);
            }
        }
        handles = Some(Handles {
            a,
            child,
            b,
            timers,
            subscriptions,
            jobs,
            commands,
        });
        Ok(())
    })?;
    Ok(handles.unwrap())
}
fn observe(run: &Engine, handles: &Handles) -> Result<Value, String> {
    let world = run.world();
    let mut subscriptions = Vec::new();
    for id in handles.subscriptions {
        subscriptions.push(match world.read_messages::<Notice>(id, 8) {
            Ok(messages) => json!({"messages":messages}),
            Err(_) => json!({"unavailable":true}),
        });
    }
    Ok(json!({
        "snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?,
        "scope_ledger":world.resource_json(OWNERSHIP_SCOPES)?,
        "scopes":[world.scope_observation(&handles.a)?,world.scope_observation(&handles.child)?,world.scope_observation(&handles.b)?],
        "timers":handles.timers.iter().map(|id|world.timer(*id)).collect::<Vec<_>>(),
        "jobs":handles.jobs.iter().map(|handle|world.job_observation::<Counter>(handle)).collect::<Result<Vec<_>,_>>()?,
        "subscriptions":subscriptions,
        "commands":handles.commands.iter().map(|id|world.deferred_receipt(*id)).collect::<Vec<_>>()
    }))
}
fn cancelled(world: &EngineWorld, id: &ScopeId, reason: ScopeCancellation) -> Result<(), String> {
    if !matches!(world.scope_observation(id)?.ok_or("Missing scope")?.status,ScopeStatus::Cancelled{reason:actual} if actual==reason)
    {
        return Err("Scope cancellation status differs".into());
    }
    Ok(())
}
fn capacity(run: &mut Engine, handles: &Handles) -> Result<(), String> {
    let mut extra = Vec::new();
    edit(run, |world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        for _ in 0..125 {
            extra.push(world.create_scope(&owner, None)?);
        }
        Ok(())
    })?;
    let before = run.checkpoint()?;
    let candidate = run.edited_candidate(|world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        if world.create_scope(&owner, None).is_ok() {
            return Err("Scope capacity failed to reject".into());
        }
        Ok(())
    })?;
    if candidate.checkpoint()? != before {
        return Err("Scope capacity rejection changed complete state".into());
    }
    let stale = extra[0].clone();
    edit(run, |world| {
        for scope in &extra {
            world.cancel_scope(scope)?;
            if !world.release_scope(scope)? {
                return Err("Empty cancelled scope did not release".into());
            }
        }
        Ok(())
    })?;
    let before = run.checkpoint()?;
    let candidate = run.edited_candidate(|world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        let other = world.entity_lifetime(OTHER).unwrap();
        if world.create_scope(&other, Some(&handles.a)).is_ok()
            || world.start_scoped_timer("game", 1, None, &stale).is_ok()
            || world
                .submit_scoped_job::<Counter>(&stale, 1, 0, JobOptions::default())
                .is_ok()
            || world.subscribe_scoped_messages::<Notice>(&stale).is_ok()
        {
            return Err("Mismatched owner or stale scope accepted scoped work".into());
        }
        if world.create_scope(&owner, Some(&stale)).is_ok() {
            return Err("Stale parent scope accepted child".into());
        }
        Ok(())
    })?;
    if candidate.checkpoint()? != before {
        return Err("Stale scoped admission mutated complete state".into());
    }
    let mut chain = Vec::new();
    edit(run, |world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        chain.push(world.create_scope(&owner, None)?);
        for _ in 1..16 {
            chain.push(world.create_scope(&owner, chain.last())?);
        }
        if chain[0] == stale {
            return Err("Scope serial reused a released handle".into());
        }
        Ok(())
    })?;
    let before = run.checkpoint()?;
    let candidate = run.edited_candidate(|world| {
        let owner = world.entity_lifetime(ACTOR).unwrap();
        if world.create_scope(&owner, chain.last()).is_ok() {
            return Err("Scope depth17 accepted".into());
        }
        Ok(())
    })?;
    if candidate.checkpoint()? != before {
        return Err("Depth rejection mutated complete state".into());
    }
    edit(run, |world| {
        world.cancel_scope(&chain[0])?;
        world.release_scope(&chain[0])?;
        Ok(())
    })?;
    Ok(())
}

pub fn run() -> Result<Value, String> {
    let mut trials = Vec::new();
    let mut metrics = Vec::new();
    for kind in CASES {
        let mut run = builder()?.build(scene(), 31)?;
        let handles = setup(&mut run, kind == "queued_spawns")?;
        let original_owner = run.world().entity_lifetime(ACTOR).unwrap();
        if kind == "capacity_release" {
            capacity(&mut run, &handles)?;
        }
        if kind == "accrued_firing" {
            run.step(InputState::default())?;
        }
        if kind == "pending_completion" {
            for _ in 0..8 {
                if matches!(
                    run.world()
                        .job_observation::<Counter>(&handles.jobs[0])?
                        .unwrap()
                        .status,
                    JobStatus::Pending { .. }
                ) {
                    break;
                }
                run.step(InputState::default())?;
            }
            if !matches!(
                run.world()
                    .job_observation::<Counter>(&handles.jobs[0])?
                    .unwrap()
                    .status,
                JobStatus::Pending { .. }
            ) {
                return Err("Fixture missed pending output before publication".into());
            }
        }
        if kind == "child_cancel" {
            edit(&mut run, |world| {
                world.cancel_scope(&handles.child)?;
                Ok(())
            })?;
        } else if ["owner_reuse", "paused_expiry"].contains(&kind) {
            if kind == "paused_expiry" {
                run.set_player_paused(true)?;
            }
            edit(&mut run, |world| {
                world.despawn(ACTOR)?;
                if kind == "owner_reuse" {
                    world.spawn(ACTOR, entity())?;
                }
                Ok(())
            })?;
            if run.world().scope_observation(&handles.a)?.unwrap().status != ScopeStatus::Active {
                return Err("Zero-time edit cancelled a stale owner before its boundary".into());
            }
            if kind == "owner_reuse"
                && run.world().entity_lifetime(ACTOR).as_ref() == Some(&original_owner)
            {
                return Err("Fixture failed to reuse UUID with a fresh incarnation".into());
            }
        } else {
            edit(&mut run, |world| {
                if !world.cancel_scope(&handles.a)? || world.cancel_scope(&handles.a)? {
                    return Err("Scope cancellation was not idempotent".into());
                }
                Ok(())
            })?;
        }
        let midpoint = observe(&run, &handles)?;
        let checkpoint = serde_json::from_value(midpoint["checkpoint"].clone())
            .map_err(|error| error.to_string())?;
        let restored_handles: Handles = serde_json::from_str(
            &serde_json::to_string(&handles).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        let mut restored = builder()?.restore_checkpoint(scene(), checkpoint)?;
        if observe(&restored, &restored_handles)? != midpoint {
            return Err(format!(
                "Scope {kind} restore resampled or cancelled recorded work"
            ));
        }
        let reconciled = run.edited_candidate(|_| Ok(()))?;
        if reconciled.checkpoint()? != run.checkpoint()? {
            return Err("No-op scope reconciliation changed checkpoint".into());
        }
        let retained_firings = run
            .world()
            .timer(handles.timers[0])
            .unwrap()
            .pending_firings;
        let mut samples = Vec::new();
        for _ in 0..TICKS {
            run.step(InputState::default())?;
            restored.step(InputState::default())?;
            let sample = observe(&run, &handles)?;
            if sample != observe(&restored, &restored_handles)? {
                return Err(format!(
                    "Scope {kind} complete JSON-restored continuation differs"
                ));
            }
            samples.push(sample);
        }
        let expired = ["owner_reuse", "paused_expiry"].contains(&kind);
        if expired {
            cancelled(run.world(), &handles.a, ScopeCancellation::OwnerExpired)?;
            cancelled(run.world(), &handles.child, ScopeCancellation::OwnerExpired)?;
            cancelled(run.world(), &handles.b, ScopeCancellation::OwnerExpired)?;
        } else if kind == "child_cancel" {
            cancelled(run.world(), &handles.child, ScopeCancellation::Explicit)?;
            if run.world().scope_observation(&handles.a)?.unwrap().status != ScopeStatus::Active {
                return Err("Child cancellation affected parent action".into());
            }
        } else {
            cancelled(run.world(), &handles.a, ScopeCancellation::Explicit)?;
            cancelled(run.world(), &handles.child, ScopeCancellation::Explicit)?;
        }
        if !expired
            && run.world().scope_observation(&handles.b)?.unwrap().status != ScopeStatus::Active
        {
            return Err("Action cancellation affected sibling scope on the same actor".into());
        }
        if kind != "child_cancel"
            && run
                .world()
                .timer(handles.timers[0])
                .unwrap()
                .pending_firings
                != retained_firings
        {
            return Err("Cancelled scope lost or advanced prior timer firings".into());
        }
        if !matches!(
            run.world().timer(handles.timers[1]).unwrap().outcome,
            TimerOutcome::Cancelled { .. }
        ) {
            return Err("Cancelled child scope left its independent timer active".into());
        }
        if run
            .world()
            .timer(handles.timers[3])
            .unwrap()
            .pending_firings
            < TICKS as u64
        {
            return Err("Scoped cancellation/pause stopped unrelated independent timer".into());
        }
        if run
            .world()
            .read_messages::<Notice>(handles.subscriptions[3], 8)?
            .len()
            != 1
        {
            return Err("Scoped subscription cancellation affected independent reader".into());
        }
        if !expired
            && run
                .world()
                .read_messages::<Notice>(handles.subscriptions[2], 8)?
                .len()
                != 1
        {
            return Err("Sibling action lost its message".into());
        }
        if kind == "queued_spawns"
            && (run.world().contains(SPAWNS[0])
                || run.world().contains(SPAWNS[1])
                || !run.world().contains(SPAWNS[2]))
        {
            return Err("Cancelled scoped spawn ran or sibling spawn was suppressed".into());
        }
        if kind == "pending_completion"
            && !matches!(
                run.world()
                    .job_observation::<Counter>(&handles.jobs[0])?
                    .unwrap()
                    .status,
                JobStatus::Cancelled { .. }
            )
        {
            return Err("Cancelled pending job published a success".into());
        }
        edit(&mut run, |world| {
            world.cancel_scope(&handles.a)?;
            world.cancel_scope(&handles.b)?;
            if world.release_scope(&handles.a).is_ok() {
                return Err("Scope with unread timer/job records released".into());
            }
            Ok(())
        })?;
        let before_ack = observe(&run, &handles)?;
        edit(&mut run, |world| {
            for id in handles.timers {
                world.cancel_timer(id);
                world.take_timer_observation(id);
            }
            for job in &handles.jobs {
                world.cancel_job::<Counter>(job)?;
                world.take_job_receipt::<Counter>(job)?;
            }
            for id in &handles.commands {
                world.take_deferred_receipt(*id);
            }
            if !world.release_scope(&handles.a)? || !world.release_scope(&handles.b)? {
                return Err("Acknowledged cancelled scope subtree did not release".into());
            }
            if world.scope_observation(&handles.a)?.is_some()
                || world.scope_observation(&handles.child)?.is_some()
            {
                return Err("Released scope subtree remained visible".into());
            }
            Ok(())
        })?;
        metrics.push(json!({"kind":kind,"continuation_ticks":TICKS,"retained_cancelled_firings":retained_firings,"complete_restored_continuation":true,"released_after_ack":true}));
        trials.push(json!({"kind":kind,"handles":handles,"midpoint":midpoint,"samples":samples,"before_ack":before_ack,"released":observe(&run,&handles)?}));
    }
    Ok(
        json!({"passed":true,"assertions":["two_actions_same_actor","recursive_child_cancellation","sibling_and_unscoped_isolation","timer_firings_retained","pending_job_cancel_before_publication","message_reader_isolation","scoped_spawn_suppression","same_uuid_new_incarnation","stale_owner_restore_waits_for_boundary","paused_expiry_before_independent_time","scope_capacity_depth_and_stale_admission_atomicity","cancel_idempotency","release_requires_terminal_ack","every_boundary_exact_complete_json_restore"],"metrics":metrics,"trials":trials}),
    )
}
