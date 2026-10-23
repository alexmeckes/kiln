use engine_core::{
    Engine, EngineBuilder, EntityBatch, InputState, SystemDescriptor, Transform,
    deferred_commands::{DeferredCommandsPlugin, EntityLifetime},
    jobs::*,
    system_access::{ENTITIES, JOBS, SystemWorld},
    time::{PausePolicy, TimeDomain, TimePlugin},
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const OWNER: &str = "fa000000-0000-4000-8000-000000000001";
const OTHER: &str = "fa000000-0000-4000-8000-000000000002";
// Deliberately neither Serialize nor Clone: handles must not require marker traits.
struct Counter;
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    target: u32,
    behavior: u8,
    padding: String,
}
impl RuntimeJob for Counter {
    type Input = Task;
    type Progress = u32;
    type Output = String;
    fn validate_input(input: &Task) -> Result<(), String> {
        if input.target == 0
            || input.target > 100
            || input.behavior > 5
            || input.padding.len() > MAX_JOB_BYTES
        {
            return Err("Invalid counter input".into());
        }
        Ok(())
    }
    fn validate_progress(input: &Task, progress: &u32) -> Result<(), String> {
        if *progress > input.target {
            return Err("Invalid counter progress".into());
        }
        Ok(())
    }
    fn validate_output(input: &Task, progress: &u32, output: &String) -> Result<(), String> {
        if *progress != input.target || output != &input.target.to_string() {
            return Err("Invalid counter output".into());
        }
        Ok(())
    }
    fn step(input: &Task, progress: &u32) -> Result<JobStep<u32, String>, String> {
        match input.behavior {
            1 => return Err("Counter callback failure".into()),
            2 => return Ok(JobStep::Continue(input.target + 1)),
            3 => {
                return Ok(JobStep::Complete {
                    progress: input.target,
                    output: "wrong".into(),
                });
            }
            4 => {
                return Ok(JobStep::Complete {
                    progress: input.target,
                    output: "x".repeat(MAX_JOB_BYTES),
                });
            }
            5 => panic!("Preview/admission executed a computation callback"),
            _ => {}
        }
        let progress = progress + 1;
        if progress == input.target {
            Ok(JobStep::Complete {
                progress,
                output: progress.to_string(),
            })
        } else {
            Ok(JobStep::Continue(progress))
        }
    }
}
fn task(target: u32) -> Task {
    Task {
        target,
        behavior: 0,
        padding: String::new(),
    }
}
fn entity() -> EntityDef {
    EntityDef {
        label: "Job owner".into(),
        parent: None,
        components: BTreeMap::from([("engine.transform3d@1".into(), json!(Transform::default()))]),
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "fa000000-0000-4000-8000-000000000000".into(),
        label: "Jobs".into(),
        entities: BTreeMap::from([(OWNER.into(), entity()), (OTHER.into(), entity())]),
    }
}
fn builder_with(limits: JobLimits) -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(engine_core::activation::ActivationPlugin)
        .unwrap();
    b.add_plugin(RuntimeJobsPlugin { limits }).unwrap();
    b.register_job::<Counter>("test.counter@1", json!({"version":1,"unit":"increment_once","input":"bounded_target","progress":"completed_count","output":"count_text"})).unwrap();
    b.enable_player_controls("pause").unwrap();
    b
}
fn builder() -> EngineBuilder {
    builder_with(JobLimits {
        work_units_per_tick: 1,
        ..JobLimits::default()
    })
}
fn engine() -> Engine {
    builder().build(scene(), 7).unwrap()
}
fn edit(e: &mut Engine, run: impl FnOnce(&mut engine_core::EngineWorld) -> Result<(), String>) {
    *e = e.edited_candidate(run).unwrap();
}
fn step(e: &mut Engine) {
    e.step(InputState::default()).unwrap();
}
fn submit(e: &mut Engine, target: u32) -> JobHandle<Counter> {
    let mut handle = None;
    edit(e, |w| {
        handle = Some(w.submit_job::<Counter>(
            &w.entity_lifetime(OWNER).unwrap(),
            task(target),
            0,
            JobOptions::default(),
        )?);
        Ok(())
    });
    handle.unwrap()
}
fn status(e: &Engine, h: &JobHandle<Counter>) -> JobStatus<u32, String> {
    e.world().job_observation(h).unwrap().unwrap().status
}
fn work(e: &Engine, h: &JobHandle<Counter>) -> u64 {
    match status(e, h) {
        JobStatus::Running { work_units, .. }
        | JobStatus::Pending { work_units, .. }
        | JobStatus::Completed { work_units, .. } => work_units,
        _ => 0,
    }
}
#[test]
fn bounded_units_next_boundary_publication_and_exact_all_phase_continuation() {
    let mut e = engine();
    let h = submit(&mut e, 3);
    for expected in [0, 1, 2, 3, 3] {
        assert_eq!(work(&e, &h), expected);
        let cp = e.checkpoint().unwrap();
        let saved = serde_json::to_value(&h).unwrap();
        let saved: JobHandle<Counter> = serde_json::from_value(saved).unwrap();
        assert_eq!(h, saved);
        let mut restored = builder().restore_checkpoint(scene(), cp.clone()).unwrap();
        assert_eq!(restored.checkpoint().unwrap(), cp);
        for _ in 0..2 {
            step(&mut restored);
        }
        let mut continued = e.restored_candidate(cp).unwrap();
        for _ in 0..2 {
            step(&mut continued);
        }
        assert_eq!(
            restored.checkpoint().unwrap(),
            continued.checkpoint().unwrap()
        );
        if expected == 3 && e.tick() == 3 {
            assert!(matches!(status(&e, &h), JobStatus::Pending { .. }));
            edit(&mut e, |w| {
                assert!(w.take_job_receipt(&h)?.is_none());
                Ok(())
            });
        }
        step(&mut e);
    }
    assert!(matches!(status(&e,&h), JobStatus::Completed { output, .. } if output == "3"));
    edit(&mut e, |w| {
        assert_eq!(
            w.take_job_receipt(&h)?.unwrap().outcome,
            JobOutcome::Completed { output: "3".into() }
        );
        assert!(w.take_job_receipt(&h)?.is_none());
        Ok(())
    });
    assert!(e.world().job_observation(&h).unwrap().is_none());
}
#[test]
fn checkpointed_cursor_is_fair_under_backlog_and_new_arrivals() {
    let mut e = builder_with(JobLimits {
        work_units_per_tick: 2,
        ..Default::default()
    })
    .build(scene(), 7)
    .unwrap();
    let handles: Vec<_> = (0..5).map(|_| submit(&mut e, 100)).collect();
    for _ in 0..5 {
        let before: u64 = handles.iter().map(|h| work(&e, h)).sum();
        step(&mut e);
        assert_eq!(handles.iter().map(|h| work(&e, h)).sum::<u64>() - before, 2);
    }
    for h in &handles {
        assert_eq!(work(&e, h), 2);
    }
    // Restoring the cursor must not favor the lowest ticket again.
    let cp = e.checkpoint().unwrap();
    let mut restored = builder_with(JobLimits {
        work_units_per_tick: 2,
        ..Default::default()
    })
    .restore_checkpoint(scene(), cp)
    .unwrap();
    let later = submit(&mut e, 100);
    let later_restored = submit(&mut restored, 100);
    for _ in 0..3 {
        step(&mut e);
        step(&mut restored);
    }
    assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert_eq!(work(&e, &later), 1);
    assert_eq!(work(&restored, &later_restored), 1);
}
#[test]
fn replacement_revision_discards_pending_output_and_old_handles_are_harmless() {
    let mut e = engine();
    let old = submit(&mut e, 1);
    step(&mut e);
    assert!(matches!(status(&e, &old), JobStatus::Pending { .. }));
    let mut replacement = None;
    edit(&mut e, |w| {
        let before = w.resource_json(RUNTIME_JOBS)?;
        assert!(
            w.replace_job(&old, task(2), 0, JobOptions::default())
                .is_err()
        );
        assert!(
            w.replace_job(
                &old,
                task(0),
                0,
                JobOptions {
                    input_revision: 1,
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert_eq!(w.resource_json(RUNTIME_JOBS)?, before);
        replacement = Some(w.replace_job(
            &old,
            task(2),
            0,
            JobOptions {
                input_revision: 1,
                ..Default::default()
            },
        )?);
        assert!(!w.cancel_job(&old)?);
        assert!(w.take_job_receipt(&old)?.is_none());
        assert!(w.job_observation(&old)?.is_none());
        Ok(())
    });
    let replacement = replacement.unwrap();
    for _ in 0..3 {
        step(&mut e);
    }
    assert!(matches!(status(&e,&replacement),JobStatus::Completed{output,..} if output == "2"));
}
#[test]
fn owner_recycle_before_pending_publication_cancels_and_retained_results_are_historical() {
    let mut e = engine();
    let old = e.world().entity_lifetime(OWNER).unwrap();
    let h = submit(&mut e, 1);
    step(&mut e);
    edit(&mut e, |w| {
        w.despawn(OWNER)?;
        w.spawn(OWNER, entity())?;
        assert!(
            w.submit_job::<Counter>(&old, task(1), 0, JobOptions::default())
                .is_err()
        );
        assert_eq!(w.cancel_jobs_owned(&w.entity_lifetime(OWNER).unwrap()), 0);
        Ok(())
    });
    let mut restored = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    step(&mut e);
    step(&mut restored);
    assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert_eq!(
        status(&e, &h),
        JobStatus::Cancelled {
            reason: JobCancellation::OwnerExpired
        }
    );
    let published = submit(&mut e, 1);
    step(&mut e);
    step(&mut e);
    edit(&mut e, |w| w.despawn(OWNER).map(|_| ()));
    assert!(matches!(
        status(&e, &published),
        JobStatus::Completed { .. }
    ));
    step(&mut e);
    assert!(matches!(
        status(&e, &published),
        JobStatus::Completed { .. }
    ));
}
#[test]
fn deferred_owner_removal_precedes_job_publication() {
    let mut b = builder();
    b.add_plugin(DeferredCommandsPlugin).unwrap();
    let mut e = b.build(scene(), 7).unwrap();
    let h = submit(&mut e, 1);
    step(&mut e);
    edit(&mut e, |w| {
        w.defer_entity_batch(
            &w.entity_lifetime(OTHER).unwrap(),
            EntityBatch {
                despawn: BTreeSet::from([OWNER.into()]),
                ..Default::default()
            },
        )?;
        Ok(())
    });
    step(&mut e);
    assert_eq!(
        status(&e, &h),
        JobStatus::Cancelled {
            reason: JobCancellation::OwnerExpired
        }
    );
}
#[test]
fn deadline_wins_over_pending_publication_even_for_inactive_owner() {
    let mut e = engine();
    let mut h = None;
    edit(&mut e, |w| {
        h = Some(w.submit_job::<Counter>(
            &w.entity_lifetime(OWNER).unwrap(),
            task(1),
            0,
            JobOptions {
                input_revision: 0,
                expires_tick: Some(1),
            },
        )?);
        Ok(())
    });
    let h = h.unwrap();
    step(&mut e);
    edit(&mut e, |w| w.set_entity_active(OWNER, false));
    step(&mut e);
    assert_eq!(
        status(&e, &h),
        JobStatus::Cancelled {
            reason: JobCancellation::DeadlineExpired
        }
    );
}
#[test]
fn explicit_cancellation_is_idempotent_and_incarnation_owned() {
    let mut e = engine();
    let a = submit(&mut e, 1);
    let b = submit(&mut e, 2);
    step(&mut e);
    edit(&mut e, |w| {
        assert!(w.cancel_job(&a)?);
        assert!(!w.cancel_job(&a)?);
        assert_eq!(
            w.cancel_jobs_owned(&EntityLifetime {
                entity_id: OWNER.into(),
                generation: 99
            }),
            0
        );
        assert_eq!(w.cancel_jobs_owned(&w.entity_lifetime(OWNER).unwrap()), 1);
        assert_eq!(w.cancel_jobs_owned(&w.entity_lifetime(OWNER).unwrap()), 0);
        Ok(())
    });
    step(&mut e);
    for h in [&a, &b] {
        assert_eq!(
            status(&e, h),
            JobStatus::Cancelled {
                reason: JobCancellation::Explicit
            }
        );
    }
}
#[test]
fn global_pause_independent_pumps_zero_time_edits_and_restore_never_work_or_publish() {
    let mut b = builder();
    b.add_plugin(TimePlugin {
        domains: vec![TimeDomain {
            name: "independent".into(),
            pause_policy: PausePolicy::Independent,
            scale: 1024,
        }],
    })
    .unwrap();
    let mut e = b.build(scene(), 7).unwrap();
    let h = submit(&mut e, 1);
    step(&mut e);
    e.set_player_paused(true).unwrap();
    let queue = e.world().resource_json(RUNTIME_JOBS).unwrap();
    for _ in 0..3 {
        step(&mut e);
    }
    edit(&mut e, |_| Ok(()));
    e.restore(e.checkpoint().unwrap()).unwrap();
    assert_eq!(e.world().resource_json(RUNTIME_JOBS).unwrap(), queue);
    assert!(matches!(status(&e, &h), JobStatus::Pending { .. }));
    e.set_player_paused(false).unwrap();
    step(&mut e);
    assert!(matches!(status(&e, &h), JobStatus::Completed { .. }));
}
#[test]
fn inherited_inactivation_freezes_work_and_publication_but_not_owner_expiry() {
    let mut e = engine();
    edit(&mut e, |w| {
        let mut child = entity();
        child.parent = Some(OTHER.into());
        w.apply_entity_batch(EntityBatch {
            replace: BTreeMap::from([(OWNER.into(), child)]),
            ..Default::default()
        })?;
        Ok(())
    });
    let h = submit(&mut e, 1);
    edit(&mut e, |w| w.set_entity_active(OTHER, false));
    step(&mut e);
    assert_eq!(work(&e, &h), 0);
    edit(&mut e, |w| w.set_entity_active(OTHER, true));
    step(&mut e);
    assert!(matches!(status(&e, &h), JobStatus::Pending { .. }));
    edit(&mut e, |w| w.set_entity_active(OTHER, false));
    step(&mut e);
    assert!(matches!(status(&e, &h), JobStatus::Pending { .. }));
    edit(&mut e, |w| w.despawn(OWNER).map(|_| ()));
    step(&mut e);
    assert_eq!(
        status(&e, &h),
        JobStatus::Cancelled {
            reason: JobCancellation::OwnerExpired
        }
    );
}
#[test]
fn slot_capacity_counts_receipts_and_failed_admission_consumes_no_ticket() {
    let mut e = builder_with(JobLimits {
        max_jobs: 2,
        work_units_per_tick: 2,
        ..Default::default()
    })
    .build(scene(), 7)
    .unwrap();
    let a = submit(&mut e, 1);
    let b = submit(&mut e, 1);
    step(&mut e);
    step(&mut e);
    edit(&mut e, |w| {
        let before = w.resource_json(RUNTIME_JOBS)?;
        assert!(
            w.submit_job::<Counter>(
                &w.entity_lifetime(OWNER).unwrap(),
                task(1),
                0,
                JobOptions::default()
            )
            .is_err()
        );
        assert_eq!(w.resource_json(RUNTIME_JOBS)?, before);
        w.take_job_receipt(&a)?.unwrap();
        let next = w.submit_job::<Counter>(
            &w.entity_lifetime(OWNER).unwrap(),
            task(1),
            0,
            JobOptions::default(),
        )?;
        assert!(next.ticket() > b.ticket());
        assert!(!w.cancel_job(&a)?);
        Ok(())
    });
}
#[test]
fn aggregate_bytes_and_replacement_byte_failure_are_atomic() {
    let mut e = builder_with(JobLimits {
        max_job_bytes: 3000,
        max_total_bytes: 4000,
        ..Default::default()
    })
    .build(scene(), 7)
    .unwrap();
    let h = submit(&mut e, 1);
    edit(&mut e, |w| {
        let mut padded = task(1);
        padded.padding = "x".repeat(2200);
        w.submit_job::<Counter>(
            &w.entity_lifetime(OWNER).unwrap(),
            padded,
            0,
            JobOptions::default(),
        )?;
        let before = w.resource_json(RUNTIME_JOBS)?;
        let mut padded = task(1);
        padded.padding = "x".repeat(2200);
        assert!(
            w.replace_job(
                &h,
                padded,
                0,
                JobOptions {
                    input_revision: 1,
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert_eq!(w.resource_json(RUNTIME_JOBS)?, before);
        let mut huge = task(1);
        huge.padding = "x".repeat(3000);
        assert!(
            w.replace_job(
                &h,
                huge,
                0,
                JobOptions {
                    input_revision: 1,
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert_eq!(w.resource_json(RUNTIME_JOBS)?, before);
        Ok(())
    });
}
#[test]
fn callback_errors_bad_progress_bad_output_and_oversize_outputs_quarantine() {
    for behavior in 1..=4 {
        let mut e = engine();
        edit(&mut e, |w| {
            let mut input = task(1);
            input.behavior = behavior;
            w.submit_job::<Counter>(
                &w.entity_lifetime(OWNER).unwrap(),
                input,
                0,
                JobOptions::default(),
            )?;
            Ok(())
        });
        let before = e.world().resource_json(RUNTIME_JOBS).unwrap();
        assert!(
            e.step(InputState::default()).is_err(),
            "behavior {behavior}"
        );
        assert_eq!(e.world().resource_json(RUNTIME_JOBS).unwrap(), before);
        assert!(e.checkpoint().is_err());
        assert!(
            e.step(InputState::default())
                .unwrap_err()
                .contains("faulted")
        );
    }
}
#[test]
fn malformed_saved_inputs_progress_results_owners_and_boundaries_fail_atomically() {
    let mut e = engine();
    let h = submit(&mut e, 1);
    step(&mut e);
    let cp = e.checkpoint().unwrap();
    for (pointer, bad) in [
        ("/serial", json!(0)),
        ("/cursor", json!(2)),
        ("/entries/1/kind", json!("missing")),
        ("/entries/1/input/target", json!(0)),
        ("/entries/1/progress", json!(2)),
        (
            "/entries/1/input_revision",
            json!(engine_core::MAX_TICK + 1),
        ),
        ("/entries/1/owner/generation", json!(1)),
        ("/entries/1/owner/entity_id", json!("bad")),
        ("/entries/1/submitted_tick", json!(2)),
        ("/entries/1/expires_tick", json!(0)),
        ("/entries/1/work_units", json!(0)),
        ("/entries/1/state/ready_tick", json!(99)),
        ("/entries/1/state/output", json!("wrong")),
    ] {
        let mut state = cp.resources[RUNTIME_JOBS].clone();
        *state.pointer_mut(pointer).unwrap() = bad;
        assert!(
            e.replace_resources(BTreeMap::from([(RUNTIME_JOBS.into(), state)]))
                .is_err(),
            "{pointer}"
        );
        assert_eq!(e.checkpoint().unwrap(), cp);
    }
    step(&mut e);
    let cp = e.checkpoint().unwrap();
    let mut bad = cp.resources[RUNTIME_JOBS].clone();
    bad["entries"]["1"]["state"]["published_tick"] = json!(0);
    assert!(
        e.replace_resources(BTreeMap::from([(RUNTIME_JOBS.into(), bad)]))
            .is_err()
    );
    assert_eq!(e.checkpoint().unwrap(), cp);
    assert!(matches!(status(&e, &h), JobStatus::Completed { .. }));
}
#[test]
fn registration_limits_descriptors_and_execution_mode_bind_catalog_and_checkpoint() {
    let legacy = EngineBuilder::new();
    assert!(legacy.catalog().get("runtime_jobs").is_none());
    let mut b = builder();
    let before = b.catalog();
    assert!(b.register_job::<Counter>("duplicate", json!({})).is_err());
    assert!(b.add_plugin(RuntimeJobsPlugin::default()).is_err());
    assert_eq!(b.catalog(), before);
    assert!(
        EngineBuilder::new()
            .register_job::<Counter>("counter", json!({}))
            .is_err()
    );
    for limits in [
        JobLimits {
            max_jobs: 0,
            ..Default::default()
        },
        JobLimits {
            work_units_per_tick: 0,
            ..Default::default()
        },
        JobLimits {
            max_total_bytes: 1,
            ..Default::default()
        },
    ] {
        assert!(
            EngineBuilder::new()
                .add_plugin(RuntimeJobsPlugin { limits })
                .is_err()
        );
    }
    let mut e = b.clone().build(scene(), 7).unwrap();
    submit(&mut e, 1);
    let cp = e.checkpoint().unwrap();
    assert!(
        builder_with(JobLimits::default())
            .restore_checkpoint(scene(), cp.clone())
            .is_err()
    );
    let mut changed = EngineBuilder::new();
    changed
        .add_plugin(engine_core::activation::ActivationPlugin)
        .unwrap();
    changed
        .add_plugin(RuntimeJobsPlugin {
            limits: JobLimits {
                work_units_per_tick: 1,
                ..Default::default()
            },
        })
        .unwrap();
    changed
        .register_job::<Counter>("test.counter@1", json!({"version":2}))
        .unwrap();
    changed.enable_player_controls("pause").unwrap();
    assert!(changed.restore_checkpoint(scene(), cp.clone()).is_err());
    assert!(
        b.clone()
            .for_preview()
            .restore_checkpoint(scene(), cp)
            .is_err()
    );
    assert_eq!(b.catalog()["runtime_jobs"]["execution_enabled"], true);
    assert_eq!(
        b.for_preview().catalog()["runtime_jobs"]["execution_enabled"],
        false
    );
}
#[test]
fn preview_startup_checkpoint_inspection_and_zero_time_admission_execute_no_steps() {
    let mut e = builder().for_preview().build(scene(), 7).unwrap();
    edit(&mut e, |w| {
        let mut input = task(1);
        input.behavior = 5;
        w.submit_job::<Counter>(
            &w.entity_lifetime(OWNER).unwrap(),
            input,
            0,
            JobOptions::default(),
        )?;
        Ok(())
    });
    let state = e.world().resource_json(RUNTIME_JOBS).unwrap();
    step(&mut e);
    step(&mut e);
    assert_eq!(e.world().resource_json(RUNTIME_JOBS).unwrap(), state);
    e.restore(e.checkpoint().unwrap()).unwrap();
    edit(&mut e, |_| Ok(()));
    assert_eq!(e.world().resource_json(RUNTIME_JOBS).unwrap(), state);
}
#[test]
fn handles_serialize_in_game_resources_without_marker_serde_and_cross_scene_handles_do_not_alias() {
    #[derive(Clone, Serialize, Deserialize)]
    struct Saved {
        handle: Option<JobHandle<Counter>>,
    }
    let mut b = builder();
    b.register_resource("test.saved@1", Saved { handle: None }, |_| Ok(()))
        .unwrap();
    let mut e = b.build(scene(), 7).unwrap();
    let h = submit(&mut e, 2);
    edit(&mut e, |w| {
        w.resource_mut::<Saved>().unwrap().handle = Some(h.clone());
        Ok(())
    });
    let mut restored = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    step(&mut restored);
    let saved = restored
        .world()
        .resource::<Saved>()
        .unwrap()
        .handle
        .as_ref()
        .unwrap();
    assert_eq!(saved, &h);
    let mut other_scene = scene();
    other_scene.id = "fa000000-0000-4000-8000-000000000099".into();
    let mut other = builder().build(other_scene, 7).unwrap();
    submit(&mut other, 2);
    edit(&mut other, |w| {
        assert!(w.job_observation(&h)?.is_none());
        assert!(!w.cancel_job(&h)?);
        Ok(())
    });
}
fn checked_submit(w: &mut SystemWorld<'_>, _: &engine_core::TickContext) -> Result<(), String> {
    let owner = EntityLifetime {
        entity_id: OWNER.into(),
        generation: 0,
    };
    // Ignore errors deliberately: access violations must latch.
    let _ = w.submit_job::<Counter>(&owner, task(1), 0, JobOptions::default());
    Ok(())
}
#[test]
fn checked_jobs_capability_requires_plugin_and_both_submission_permissions() {
    let mut no_plugin = EngineBuilder::new();
    no_plugin
        .add_checked_system(SystemDescriptor::new("submit").writes(JOBS), checked_submit)
        .unwrap();
    assert!(no_plugin.build(scene(), 7).is_err());
    for descriptor in [
        SystemDescriptor::new("submit").reads(JOBS).reads(ENTITIES),
        SystemDescriptor::new("submit").writes(JOBS),
    ] {
        let mut b = builder();
        b.add_checked_system(descriptor, checked_submit).unwrap();
        let mut e = b.build(scene(), 7).unwrap();
        assert!(
            e.step(InputState::default())
                .unwrap_err()
                .contains("access violation")
        );
    }
    let mut b = builder();
    b.add_checked_system(
        SystemDescriptor::new("submit").reads(ENTITIES).writes(JOBS),
        checked_submit,
    )
    .unwrap();
    let mut e = b.build(scene(), 7).unwrap();
    step(&mut e);
    assert_eq!(
        e.world().resource_json(RUNTIME_JOBS).unwrap()["entries"]["1"]["work_units"],
        0
    );
    step(&mut e);
    assert_eq!(
        e.world().resource_json(RUNTIME_JOBS).unwrap()["entries"]["1"]["state"]["status"],
        "pending"
    );
}
#[test]
fn checked_conflicts_include_jobs_and_read_only_access_cannot_cancel() {
    fn ignore_cancel(w: &mut SystemWorld<'_>, _: &engine_core::TickContext) -> Result<(), String> {
        let owner = EntityLifetime {
            entity_id: OWNER.into(),
            generation: 0,
        };
        let _ = w.cancel_jobs_owned(&owner);
        Ok(())
    }
    let mut b = builder();
    b.add_checked_system(
        SystemDescriptor::new("write").reads(ENTITIES).writes(JOBS),
        checked_submit,
    )
    .unwrap();
    b.add_checked_system(SystemDescriptor::new("read").reads(JOBS), ignore_cancel)
        .unwrap();
    let plan = b.system_access_plan().unwrap();
    assert!(
        plan["tick"]["declared_conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["targets"] == json!([JOBS]))
    );
    let mut e = b.build(scene(), 7).unwrap();
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("access violation")
    );
}

#[test]
fn exact_pending_byte_envelope_reserves_terminal_metadata_for_publication_and_cancellation() {
    // Measure real transport bytes, including queue headers. Reserve policy is
    // intentionally exercised at equality, rather than with roomy defaults.
    let mut probe = engine();
    submit(&mut probe, 1);
    step(&mut probe);
    let state = probe.world().resource_json(RUNTIME_JOBS).unwrap();
    let limits = JobLimits {
        work_units_per_tick: 1,
        max_job_bytes: serde_json::to_vec(&state["entries"]["1"]).unwrap().len() + 128,
        max_total_bytes: serde_json::to_vec(&state).unwrap().len() + 128,
        ..Default::default()
    };
    for finish in ["published", "explicit", "owner", "deadline"] {
        let mut e = builder_with(limits.clone()).build(scene(), 7).unwrap();
        let mut h = None;
        edit(&mut e, |w| {
            h = Some(w.submit_job::<Counter>(
                &w.entity_lifetime(OWNER).unwrap(),
                task(1),
                0,
                // This replaces null with the shorter one-digit deadline.
                JobOptions {
                    input_revision: 0,
                    expires_tick: (finish == "deadline").then_some(1),
                },
            )?);
            Ok(())
        });
        let h = h.unwrap();
        step(&mut e);
        edit(&mut e, |w| {
            if finish == "explicit" {
                assert!(w.cancel_job(&h)?);
            }
            if finish == "owner" {
                w.despawn(OWNER)?;
            }
            Ok(())
        });
        step(&mut e);
        let cp = e.checkpoint().unwrap();
        assert!(
            serde_json::to_vec(&cp.resources[RUNTIME_JOBS])
                .unwrap()
                .len()
                <= limits.max_total_bytes
        );
        assert!(
            serde_json::to_vec(&cp.resources[RUNTIME_JOBS]["entries"]["1"])
                .unwrap()
                .len()
                <= limits.max_job_bytes
        );
        if finish == "published" {
            assert!(matches!(status(&e, &h), JobStatus::Completed { .. }));
        } else {
            assert!(matches!(status(&e, &h), JobStatus::Cancelled { .. }));
        }
    }
}

#[test]
fn unsafe_transport_numbers_are_rejected_on_input_progress_and_callback_output() {
    struct Numbers;
    impl RuntimeJob for Numbers {
        type Input = u64;
        type Progress = u64;
        type Output = u64;
        fn validate_input(_: &u64) -> Result<(), String> {
            Ok(())
        }
        fn validate_progress(_: &u64, _: &u64) -> Result<(), String> {
            Ok(())
        }
        fn validate_output(_: &u64, _: &u64, _: &u64) -> Result<(), String> {
            Ok(())
        }
        fn step(_: &u64, _: &u64) -> Result<JobStep<u64, u64>, String> {
            Ok(JobStep::Complete {
                progress: 1,
                output: u64::MAX,
            })
        }
    }
    let mut b = builder();
    b.register_job::<Numbers>("test.numbers@1", json!({"version":1}))
        .unwrap();
    let mut e = b.build(scene(), 7).unwrap();
    edit(&mut e, |w| {
        let owner = w.entity_lifetime(OWNER).unwrap();
        let before = w.resource_json(RUNTIME_JOBS)?;
        assert!(
            w.submit_job::<Numbers>(&owner, u64::MAX, 0, JobOptions::default())
                .is_err()
        );
        assert!(
            w.submit_job::<Numbers>(&owner, 0, u64::MAX, JobOptions::default())
                .is_err()
        );
        assert_eq!(w.resource_json(RUNTIME_JOBS)?, before);
        w.submit_job::<Numbers>(&owner, 0, 0, JobOptions::default())?;
        Ok(())
    });
    let before = e.world().resource_json(RUNTIME_JOBS).unwrap();
    assert!(
        e.step(InputState::default())
            .unwrap_err()
            .contains("JavaScript safe range")
    );
    assert_eq!(e.world().resource_json(RUNTIME_JOBS).unwrap(), before);
    assert!(e.checkpoint().is_err());
}

#[test]
fn dormant_scene_rebases_job_boundaries_and_deadlines_without_computation() {
    let mut e = engine();
    let mut h = None;
    edit(&mut e, |w| {
        h = Some(w.submit_job::<Counter>(
            &w.entity_lifetime(OWNER).unwrap(),
            task(1),
            0,
            JobOptions {
                input_revision: 0,
                expires_tick: Some(3),
            },
        )?);
        Ok(())
    });
    let h = h.unwrap();
    step(&mut e);
    let mut resumed = e.dormant_candidate(101).unwrap();
    assert!(matches!(
        status(&resumed, &h),
        JobStatus::Pending { work_units: 1, .. }
    ));
    let state = resumed.world().resource_json(RUNTIME_JOBS).unwrap();
    assert_eq!(state["entries"]["1"]["submitted_tick"], 100);
    assert_eq!(state["entries"]["1"]["expires_tick"], 103);
    assert_eq!(state["entries"]["1"]["state"]["ready_tick"], 101);
    step(&mut resumed);
    assert!(matches!(
        status(&resumed, &h),
        JobStatus::Completed { work_units: 1, .. }
    ));
    let archived_result = resumed.dormant_candidate(202).unwrap();
    let state = archived_result.world().resource_json(RUNTIME_JOBS).unwrap();
    assert_eq!(state["entries"]["1"]["state"]["published_tick"], 201);
    assert!(matches!(
        status(&archived_result, &h),
        JobStatus::Completed { work_units: 1, .. }
    ));
}

struct ReservedCounter;
impl RuntimeJob for ReservedCounter {
    type Input = Task;
    type Progress = u32;
    type Output = String;
    fn reserved_bytes(_: &Task) -> Result<usize, String> {
        Ok(2048)
    }
    fn validate_input(i: &Task) -> Result<(), String> {
        Counter::validate_input(i)
    }
    fn validate_progress(i: &Task, p: &u32) -> Result<(), String> {
        Counter::validate_progress(i, p)
    }
    fn validate_output(i: &Task, p: &u32, o: &String) -> Result<(), String> {
        Counter::validate_output(i, p, o)
    }
    fn step(i: &Task, p: &u32) -> Result<JobStep<u32, String>, String> {
        Counter::step(i, p)
    }
}
fn reserved_builder() -> EngineBuilder {
    let mut b = builder_with(JobLimits {
        max_job_bytes: 2048,
        max_total_bytes: 4096,
        ..JobLimits::default()
    });
    b.register_job::<ReservedCounter>("test.reserved@1", json!({"reservation":2048}))
        .unwrap();
    b
}
#[test]
fn reservations_backpressure_without_consuming_identity_and_restore_exactly() {
    assert_eq!(JobLimits::default().max_job_bytes, 64 * 1024);
    assert_eq!(JobLimits::default().max_total_bytes, 512 * 1024);
    let mut e = reserved_builder().build(scene(), 7).unwrap();
    let mut handle = None;
    edit(&mut e, |w| {
        let owner = w.entity_lifetime(OWNER).unwrap();
        let JobAdmission::Submitted(h) =
            w.try_submit_job::<ReservedCounter>(&owner, task(1), 0, JobOptions::default())?
        else {
            panic!("first job must fit");
        };
        assert_eq!(w.job_input(&h)?.unwrap().target, 1);
        let before = w.resource_json(RUNTIME_JOBS)?;
        assert!(matches!(
            w.try_submit_job::<ReservedCounter>(&owner, task(1), 0, JobOptions::default())?,
            JobAdmission::AtCapacity
        ));
        assert_eq!(w.resource_json(RUNTIME_JOBS)?, before);
        handle = Some(h);
        Ok(())
    });
    let h = handle.unwrap();
    let cp = e.checkpoint().unwrap();
    let mut restored = reserved_builder()
        .restore_checkpoint(scene(), cp.clone())
        .unwrap();
    for _ in 0..3 {
        step(&mut e);
        step(&mut restored);
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    edit(&mut e, |w| {
        // Completed receipts still reserve their declared space until acknowledged.
        let owner = w.entity_lifetime(OWNER).unwrap();
        assert!(matches!(
            w.try_submit_job::<ReservedCounter>(&owner, task(1), 0, JobOptions::default())?,
            JobAdmission::AtCapacity
        ));
        assert!(w.take_job_receipt(&h)?.is_some());
        assert!(w.job_input(&h)?.is_none());
        assert!(matches!(
            w.try_submit_job::<ReservedCounter>(&owner, task(1), 0, JobOptions::default())?,
            JobAdmission::Submitted(_)
        ));
        Ok(())
    });
    let mut source = reserved_builder()
        .restore_checkpoint(scene(), cp.clone())
        .unwrap();
    let before = source.world().job_input_identity(&h).unwrap().unwrap();
    let restored = reserved_builder()
        .restore_checkpoint(scene(), cp.clone())
        .unwrap();
    assert_ne!(
        before,
        restored.world().job_input_identity(&h).unwrap().unwrap()
    );
    step(&mut source);
    assert_eq!(
        before,
        source.world().job_input_identity(&h).unwrap().unwrap()
    );
    let mut corrupt = cp.resources[RUNTIME_JOBS].clone();
    corrupt["entries"]["1"]["reserved_bytes"] = json!(2047);
    assert!(
        source
            .replace_resources(BTreeMap::from([(RUNTIME_JOBS.into(), corrupt)]))
            .err()
            .unwrap()
            .contains("reservation")
    );
}
#[test]
fn impossible_reservation_is_error_not_retryable_backpressure() {
    let mut b = builder_with(JobLimits {
        max_job_bytes: 1024,
        max_total_bytes: 4096,
        ..Default::default()
    });
    b.register_job::<ReservedCounter>("test.reserved@1", json!({}))
        .unwrap();
    let mut e = b.build(scene(), 7).unwrap();
    edit(&mut e, |w| {
        let before = w.resource_json(RUNTIME_JOBS)?;
        assert!(
            w.try_submit_job::<ReservedCounter>(
                &w.entity_lifetime(OWNER).unwrap(),
                task(1),
                0,
                JobOptions::default()
            )
            .err()
            .unwrap()
            .contains("max_job_bytes")
        );
        assert_eq!(w.resource_json(RUNTIME_JOBS)?, before);
        Ok(())
    });
}

#[test]
fn cached_payload_validation_never_survives_resource_decoding_or_bad_step_output() {
    let mut e = builder_with(JobLimits {
        work_units_per_tick: 1,
        ..Default::default()
    })
    .build(scene(), 7)
    .unwrap();
    let h = submit(&mut e, 2);
    for phase in 0..4 {
        let before = e.checkpoint().unwrap();
        let mut invalid = before.resources[RUNTIME_JOBS].clone();
        if phase < 2 {
            invalid["entries"]["1"]["progress"] = json!(3);
        } else {
            invalid["entries"]["1"]["state"]["output"] = json!("wrong");
        }
        let error = e
            .replace_resources(BTreeMap::from([(RUNTIME_JOBS.into(), invalid)]))
            .expect_err("Decoded payload must be validated again");
        assert!(error.contains("counter"), "{error}");
        assert_eq!(e.checkpoint().unwrap(), before);
        if phase < 3 {
            step(&mut e);
        }
    }
    let mut invalid_step = task(2);
    invalid_step.behavior = 2;
    edit(&mut e, |world| {
        world.replace_job(
            &h,
            invalid_step.clone(),
            0,
            JobOptions {
                input_revision: 1,
                expires_tick: None,
            },
        )?;
        Ok(())
    });
    let error = e
        .step(InputState::default())
        .expect_err("New progress must invalidate its old certificate");
    assert!(error.contains("Invalid counter progress"), "{error}");
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LossyJobNumber(u32);
impl Serialize for LossyJobNumber {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(self.0 % 10)
    }
}
impl<'de> Deserialize<'de> for LossyJobNumber {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        u32::deserialize(deserializer).map(Self)
    }
}
struct LossyWireJob;
impl RuntimeJob for LossyWireJob {
    type Input = LossyJobNumber;
    type Progress = LossyJobNumber;
    type Output = LossyJobNumber;
    fn validate_input(input: &Self::Input) -> Result<(), String> {
        if !(1..10).contains(&input.0) {
            return Err("Lossy input was not decoded from its wire value".into());
        }
        Ok(())
    }
    fn validate_progress(input: &Self::Input, progress: &Self::Progress) -> Result<(), String> {
        if progress.0 > input.0 {
            return Err("Lossy progress was not decoded from its wire value".into());
        }
        Ok(())
    }
    fn validate_output(
        input: &Self::Input,
        progress: &Self::Progress,
        output: &Self::Output,
    ) -> Result<(), String> {
        if progress != input || output != input {
            return Err("Lossy result was not decoded from its wire value".into());
        }
        Ok(())
    }
    fn step(
        input: &Self::Input,
        progress: &Self::Progress,
    ) -> Result<JobStep<Self::Progress, Self::Output>, String> {
        let next = progress.0 + 1;
        if next == input.0 {
            Ok(JobStep::Complete {
                progress: LossyJobNumber(next + 10),
                output: LossyJobNumber(next + 20),
            })
        } else {
            Ok(JobStep::Continue(LossyJobNumber(next + 10)))
        }
    }
}
fn lossy_builder() -> EngineBuilder {
    let mut builder = builder_with(JobLimits {
        work_units_per_tick: 1,
        ..Default::default()
    });
    builder
        .register_job::<LossyWireJob>("test.lossy_wire@1", json!({"wire":"modulo_ten"}))
        .unwrap();
    builder
}
#[test]
fn typed_payload_caches_use_wire_decoding_for_submission_steps_and_restore() {
    let mut engine = lossy_builder().build(scene(), 7).unwrap();
    let mut handle = None;
    edit(&mut engine, |world| {
        handle = Some(world.submit_job::<LossyWireJob>(
            &world.entity_lifetime(OWNER).unwrap(),
            LossyJobNumber(42),
            LossyJobNumber(100),
            JobOptions::default(),
        )?);
        Ok(())
    });
    let mut handle = handle.unwrap();
    assert_eq!(
        engine.world().job_input(&handle).unwrap(),
        Some(LossyJobNumber(2))
    );
    for _ in 0..3 {
        let checkpoint = engine.checkpoint().unwrap();
        let mut restored = lossy_builder()
            .restore_checkpoint(scene(), checkpoint)
            .unwrap();
        step(&mut engine);
        step(&mut restored);
        assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert!(matches!(
        engine
            .world()
            .job_observation(&handle)
            .unwrap()
            .unwrap()
            .status,
        JobStatus::Completed {
            progress: LossyJobNumber(2),
            output: LossyJobNumber(2),
            ..
        }
    ));
    edit(&mut engine, |world| {
        handle = world.replace_job(
            &handle,
            LossyJobNumber(43),
            LossyJobNumber(100),
            JobOptions {
                input_revision: 1,
                expires_tick: None,
            },
        )?;
        assert_eq!(world.job_input(&handle)?, Some(LossyJobNumber(3)));
        Ok(())
    });
    let checkpoint = engine.checkpoint().unwrap();
    let mut restored = lossy_builder()
        .restore_checkpoint(scene(), checkpoint)
        .unwrap();
    for _ in 0..4 {
        step(&mut engine);
        step(&mut restored);
        assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    edit(&mut engine, |world| {
        let receipt = world.take_job_receipt(&handle)?.unwrap();
        assert_eq!(
            receipt.outcome,
            JobOutcome::Completed {
                output: LossyJobNumber(3)
            }
        );
        Ok(())
    });
}
