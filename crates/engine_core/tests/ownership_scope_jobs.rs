use engine_core::{
    Engine, EngineBuilder, EntityBatch, InputState, Plugin, SystemDescriptor, Transform,
    deferred_commands::{DeferredCommandsPlugin, EntityLifetime},
    jobs::*,
    scopes::{OWNERSHIP_SCOPES, OwnershipScopesPlugin, ScopeId, ScopeStatus},
    system_access::{COMMANDS, ENTITIES, JOBS, SCOPES},
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

const SCENE: &str = "fa510000-0000-4000-8000-000000000000";
const OWNER: &str = "fa510000-0000-4000-8000-000000000001";
const OTHER: &str = "fa510000-0000-4000-8000-000000000002";

struct Count;
impl RuntimeJob for Count {
    type Input = u32;
    type Progress = u32;
    type Output = u32;
    fn validate_input(input: &u32) -> Result<(), String> {
        if !(1..=100).contains(input) {
            return Err("Bad count input".into());
        }
        Ok(())
    }
    fn validate_progress(input: &u32, progress: &u32) -> Result<(), String> {
        if progress > input {
            return Err("Bad count progress".into());
        }
        Ok(())
    }
    fn validate_output(input: &u32, progress: &u32, output: &u32) -> Result<(), String> {
        if progress != input || output != input {
            return Err("Bad count output".into());
        }
        Ok(())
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
struct Reserved;
impl RuntimeJob for Reserved {
    type Input = u32;
    type Progress = u32;
    type Output = u32;
    fn reserved_bytes(_: &u32) -> Result<usize, String> {
        Ok(1024)
    }
    fn validate_input(input: &u32) -> Result<(), String> {
        Count::validate_input(input)
    }
    fn validate_progress(input: &u32, progress: &u32) -> Result<(), String> {
        Count::validate_progress(input, progress)
    }
    fn validate_output(input: &u32, progress: &u32, output: &u32) -> Result<(), String> {
        Count::validate_output(input, progress, output)
    }
    fn step(input: &u32, progress: &u32) -> Result<JobStep<u32, u32>, String> {
        Count::step(input, progress)
    }
}
fn entity() -> EntityDef {
    EntityDef {
        label: "Scoped job owner".into(),
        parent: None,
        components: BTreeMap::from([(engine_model::TRANSFORM.into(), json!(Transform::default()))]),
    }
}
fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: SCENE.into(),
        label: "Ownership scope jobs".into(),
        entities: BTreeMap::from([(OWNER.into(), entity()), (OTHER.into(), entity())]),
    }
}
fn builder(scoped: bool, limits: JobLimits) -> EngineBuilder {
    let mut builder = EngineBuilder::new();
    if scoped {
        OwnershipScopesPlugin.build(&mut builder).unwrap();
    }
    RuntimeJobsPlugin { limits }.build(&mut builder).unwrap();
    builder
        .register_job::<Count>(
            "test.scope_count@1",
            json!({"version":1,"unit":"increment"}),
        )
        .unwrap();
    builder
        .register_job::<Reserved>(
            "test.scope_reserved@1",
            json!({"version":1,"unit":"increment","reservation":1024}),
        )
        .unwrap();
    builder.enable_player_controls("pause").unwrap();
    builder
}
fn limits() -> JobLimits {
    JobLimits {
        work_units_per_tick: 1,
        ..Default::default()
    }
}
fn engine() -> Engine {
    builder(true, limits()).build(scene(), 7).unwrap()
}
fn edit(
    engine: &mut Engine,
    edit: impl FnOnce(&mut engine_core::EngineWorld) -> Result<(), String>,
) {
    *engine = engine.edited_candidate(edit).unwrap();
}
fn rehash(checkpoint: &mut engine_core::Checkpoint) {
    checkpoint.checksum = engine_core::canonical_hash(&(
        checkpoint.format,
        &checkpoint.engine,
        &checkpoint.catalog_hash,
        &checkpoint.scene_revision,
        checkpoint.tick,
        checkpoint.seed,
        &checkpoint.scene,
        &checkpoint.resources,
        &checkpoint.events,
    ))
    .unwrap();
}
fn setup(engine: &mut Engine, target: u32) -> (ScopeId, ScopeId, JobHandle<Count>) {
    let mut setup = None;
    edit(engine, |world| {
        let owner = world.entity_lifetime(OWNER).unwrap();
        let parent = world.create_scope(&owner, None)?;
        let child = world.create_scope(&owner, Some(&parent))?;
        let handle = world.submit_scoped_job::<Count>(&child, target, 0, JobOptions::default())?;
        setup = Some((parent, child, handle));
        Ok(())
    });
    setup.unwrap()
}

#[test]
fn parent_cancellation_discards_pending_output_and_retains_release_blocking_receipt() {
    let mut engine = engine();
    let (parent, child, handle) = setup(&mut engine, 1);
    engine.step(InputState::default()).unwrap();
    assert!(matches!(
        engine
            .world()
            .job_observation(&handle)
            .unwrap()
            .unwrap()
            .status,
        JobStatus::Pending { .. }
    ));
    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    for engine in [&mut engine, &mut restored] {
        edit(engine, |world| {
            assert!(world.cancel_scope(&parent)?);
            assert!(!world.cancel_scope(&parent)?);
            assert!(matches!(
                world.scope_observation(&child)?.unwrap().status,
                ScopeStatus::Cancelled { .. }
            ));
            assert!(world.release_scope(&parent).is_err());
            assert!(
                world
                    .replace_job(
                        &handle,
                        2,
                        0,
                        JobOptions {
                            input_revision: 1,
                            expires_tick: None
                        }
                    )
                    .is_err()
            );
            assert!(
                world
                    .submit_scoped_job::<Count>(&child, 1, 0, JobOptions::default())
                    .is_err()
            );
            Ok(())
        });
        engine.set_player_paused(true).unwrap();
        engine.step(InputState::default()).unwrap();
        assert!(matches!(
            engine
                .world()
                .job_observation(&handle)
                .unwrap()
                .unwrap()
                .status,
            JobStatus::Cancelled {
                reason: JobCancellation::Explicit
            }
        ));
        edit(engine, |world| {
            let receipt = world.take_job_receipt(&handle)?.unwrap();
            assert!(matches!(
                receipt.outcome,
                JobOutcome::Cancelled {
                    reason: JobCancellation::Explicit
                }
            ));
            assert!(world.release_scope(&parent)?);
            assert!(!world.release_scope(&parent)?);
            assert!(world.scope_observation(&child)?.is_none());
            Ok(())
        });
    }
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
}

#[test]
fn scoped_replacement_preserves_binding_and_serialized_continuation() {
    let mut engine = engine();
    let (parent, _, old) = setup(&mut engine, 10);
    engine.step(InputState::default()).unwrap();
    let mut replaced = None;
    edit(&mut engine, |world| {
        replaced = Some(world.replace_job(
            &old,
            1,
            0,
            JobOptions {
                input_revision: 1,
                expires_tick: None,
            },
        )?);
        assert!(world.job_observation(&old)?.is_none());
        Ok(())
    });
    let replaced = replaced.unwrap();
    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    for engine in [&mut engine, &mut restored] {
        engine.step(InputState::default()).unwrap();
        edit(engine, |world| {
            world.cancel_scope(&parent)?;
            Ok(())
        });
        engine.step(InputState::default()).unwrap();
        assert!(matches!(
            engine
                .world()
                .job_observation(&replaced)
                .unwrap()
                .unwrap()
                .status,
            JobStatus::Cancelled {
                reason: JobCancellation::Explicit
            }
        ));
    }
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
}

#[test]
fn owner_expiry_cancels_scoped_jobs_during_pause_without_advancing_unscoped_jobs() {
    let mut engine = engine();
    let (_, _, scoped) = setup(&mut engine, 1);
    let mut unscoped = None;
    edit(&mut engine, |world| {
        let owner = world.entity_lifetime(OWNER).unwrap();
        unscoped = Some(world.submit_job::<Count>(&owner, 1, 0, JobOptions::default())?);
        Ok(())
    });
    let unscoped = unscoped.unwrap();
    engine.step(InputState::default()).unwrap();
    edit(&mut engine, |world| {
        world.despawn(OWNER)?;
        world.spawn(OWNER, entity())?;
        Ok(())
    });
    // An open scope whose owner expired is valid saved history until a boundary.
    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    for engine in [&mut engine, &mut restored] {
        engine.set_player_paused(true).unwrap();
        let tick = engine.tick();
        engine.step(InputState::default()).unwrap();
        assert_eq!(engine.tick(), tick);
        assert!(matches!(
            engine
                .world()
                .job_observation(&scoped)
                .unwrap()
                .unwrap()
                .status,
            JobStatus::Cancelled {
                reason: JobCancellation::OwnerExpired
            }
        ));
        assert!(matches!(
            engine
                .world()
                .job_observation(&unscoped)
                .unwrap()
                .unwrap()
                .status,
            JobStatus::Running {
                progress: 0,
                work_units: 0
            }
        ));
        engine.set_player_paused(false).unwrap();
        engine.step(InputState::default()).unwrap();
        assert!(matches!(
            engine
                .world()
                .job_observation(&unscoped)
                .unwrap()
                .unwrap()
                .status,
            JobStatus::Cancelled {
                reason: JobCancellation::OwnerExpired
            }
        ));
    }
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
}

#[test]
fn published_output_survives_scope_cancellation_and_retains_its_binding_until_taken() {
    let mut engine = engine();
    let (parent, _, handle) = setup(&mut engine, 1);
    engine.advance(2, InputState::default()).unwrap();
    edit(&mut engine, |world| {
        assert!(world.cancel_scope(&parent)?);
        assert!(matches!(
            world.job_observation(&handle)?.unwrap().status,
            JobStatus::Completed { output: 1, .. }
        ));
        assert!(world.release_scope(&parent).is_err());
        Ok(())
    });
    let mut restored = engine
        .restored_candidate(engine.checkpoint().unwrap())
        .unwrap();
    for engine in [&mut engine, &mut restored] {
        edit(engine, |world| {
            assert!(matches!(
                world.take_job_receipt(&handle)?.unwrap().outcome,
                JobOutcome::Completed { output: 1 }
            ));
            assert!(world.release_scope(&parent)?);
            Ok(())
        });
    }
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
}

#[test]
fn scoped_capacity_checks_include_metadata_and_failed_admission_never_consumes_ticket() {
    let mut engine = builder(
        true,
        JobLimits {
            max_jobs: 1,
            max_job_bytes: 1024,
            max_total_bytes: 4096,
            ..limits()
        },
    )
    .build(scene(), 7)
    .unwrap();
    let mut handle = None;
    edit(&mut engine, |world| {
        let owner = world.entity_lifetime(OWNER).unwrap();
        let scope = world.create_scope(&owner, None)?;
        let before = world.resource_json(RUNTIME_JOBS)?;
        // The scoped envelope needs more than the exact 1024-byte reservation.
        assert!(
            world
                .try_submit_scoped_job::<Reserved>(&scope, 1, 0, JobOptions::default())
                .is_err()
        );
        assert_eq!(world.resource_json(RUNTIME_JOBS)?, before);
        let submitted = world.submit_scoped_job::<Count>(&scope, 10, 0, JobOptions::default())?;
        assert_eq!(submitted.ticket(), 1);
        assert!(matches!(
            world.try_submit_scoped_job::<Count>(&scope, 10, 0, JobOptions::default())?,
            JobAdmission::AtCapacity
        ));
        assert!(world.cancel_scope(&scope)?);
        assert!(
            world
                .try_submit_scoped_job::<Count>(&scope, 0, 0, JobOptions::default())
                .is_err()
        );
        world.take_job_receipt(&submitted)?;
        assert!(world.release_scope(&scope)?);
        let fresh = world.create_scope(&owner, None)?;
        let submitted = world.submit_scoped_job::<Count>(&fresh, 1, 0, JobOptions::default())?;
        assert_eq!(submitted.ticket(), 2);
        handle = Some(submitted);
        Ok(())
    });
    assert!(
        engine
            .world()
            .job_observation(&handle.unwrap())
            .unwrap()
            .is_some()
    );
}

#[test]
fn scope_binding_restore_rejects_missing_cross_scene_wrong_owner_and_closed_active_records() {
    let mut engine = engine();
    let (_, child, handle) = setup(&mut engine, 10);
    let saved = engine.checkpoint().unwrap();
    let before = engine.snapshot().unwrap();
    let mut missing = serde_json::to_value(&child).unwrap();
    missing["serial"] = json!(999);
    let mut cross_scene = serde_json::to_value(&child).unwrap();
    cross_scene["scene_id"] = json!("fa520000-0000-4000-8000-000000000000");
    for scope in [missing, cross_scene] {
        let mut invalid = saved.clone();
        invalid.resources.get_mut(RUNTIME_JOBS).unwrap()["entries"][handle.ticket().to_string()]
            ["scope"] = scope;
        rehash(&mut invalid);
        assert!(engine.restore(invalid).is_err());
        assert_eq!(engine.snapshot().unwrap(), before);
    }
    let mut invalid = saved.clone();
    invalid.resources.get_mut(RUNTIME_JOBS).unwrap()["entries"][handle.ticket().to_string()]["owner"] =
        json!(engine.world().entity_lifetime(OTHER).unwrap());
    rehash(&mut invalid);
    assert!(engine.restore(invalid).is_err());
    assert_eq!(engine.snapshot().unwrap(), before);
    let mut invalid = saved;
    let serial = serde_json::to_value(&child).unwrap()["serial"]
        .as_u64()
        .unwrap()
        .to_string();
    invalid.resources.get_mut(OWNERSHIP_SCOPES).unwrap()["entries"][serial]["status"] =
        json!({"status":"cancelled","reason":"explicit"});
    rehash(&mut invalid);
    assert!(engine.restore(invalid).is_err());
    assert_eq!(engine.snapshot().unwrap(), before);
}

#[test]
fn ordinary_job_wire_and_catalog_remain_unchanged_without_scope_plugin() {
    let mut engine = builder(false, limits()).build(scene(), 7).unwrap();
    edit(&mut engine, |world| {
        let owner = world.entity_lifetime(OWNER).unwrap();
        world.submit_job::<Count>(&owner, 2, 0, JobOptions::default())?;
        Ok(())
    });
    let saved = engine.checkpoint().unwrap();
    assert!(!saved.resources.contains_key(OWNERSHIP_SCOPES));
    for record in saved.resources[RUNTIME_JOBS]["entries"]
        .as_object()
        .unwrap()
        .values()
    {
        assert!(record.get("scope").is_none());
    }
    let restored = engine.restored_candidate(saved).unwrap();
    assert_eq!(engine.checkpoint().unwrap(), restored.checkpoint().unwrap());
}

const ACCESS_STATE: &str = "test.scope_access@1";
#[derive(Clone, Default, Serialize, Deserialize)]
struct AccessState {
    seed_job: bool,
    scoped_job: bool,
    scope: Option<ScopeId>,
    handle: Option<JobHandle<Count>>,
}
fn checked_builder(seed_job: bool, scoped_job: bool) -> EngineBuilder {
    let mut builder = builder(true, limits());
    DeferredCommandsPlugin.build(&mut builder).unwrap();
    builder
        .register_resource(
            ACCESS_STATE,
            AccessState {
                seed_job,
                scoped_job,
                ..Default::default()
            },
            |_| Ok(()),
        )
        .unwrap();
    builder
        .add_startup_system(SystemDescriptor::new("scope.seed"), |world, _| {
            let owner = world.entity_lifetime(OWNER).unwrap();
            let scope = world.create_scope(&owner, None)?;
            let initial = world.resource::<AccessState>().unwrap();
            let handle = if initial.seed_job {
                Some(if initial.scoped_job {
                    world.submit_scoped_job::<Count>(&scope, 10, 0, JobOptions::default())?
                } else {
                    world.submit_job::<Count>(&owner, 10, 0, JobOptions::default())?
                })
            } else {
                None
            };
            let state = world.resource_mut::<AccessState>().unwrap();
            state.scope = Some(scope);
            state.handle = handle;
            Ok(())
        })
        .unwrap();
    builder
}

#[test]
fn checked_scoped_submission_requires_each_capability_and_latches_ignored_denials() {
    for missing in [JOBS, SCOPES, ENTITIES] {
        let mut builder = checked_builder(false, true);
        let mut descriptor = SystemDescriptor::new("scope.denied.submit")
            .after("scope.seed")
            .reads(ACCESS_STATE);
        if missing != JOBS {
            descriptor = descriptor.writes(JOBS);
        }
        if missing != SCOPES {
            descriptor = descriptor.reads(SCOPES);
        }
        if missing != ENTITIES {
            descriptor = descriptor.reads(ENTITIES);
        }
        builder
            .add_checked_startup_system(descriptor, |world, _| {
                let scope = world
                    .resource::<AccessState>()?
                    .unwrap()
                    .scope
                    .clone()
                    .unwrap();
                let _ = world.try_submit_scoped_job::<Count>(&scope, 2, 0, JobOptions::default());
                Ok(())
            })
            .unwrap();
        let error = builder.build(scene(), 7).err().unwrap();
        assert!(
            error.contains("access violation") && error.contains(missing),
            "{error}"
        );
    }
}

#[test]
fn checked_scope_creation_observation_and_deferred_submission_enforce_permissions() {
    let mut missing_plugin = builder(false, limits());
    missing_plugin
        .add_checked_startup_system(
            SystemDescriptor::new("missing.scopes").reads(SCOPES),
            |_, _| Ok(()),
        )
        .unwrap();
    assert!(
        missing_plugin
            .build(scene(), 7)
            .err()
            .unwrap()
            .contains("OwnershipScopesPlugin")
    );

    let mut creation = checked_builder(false, true);
    creation
        .add_checked_startup_system(
            SystemDescriptor::new("scope.denied.create")
                .after("scope.seed")
                .writes(SCOPES),
            |world, _| {
                let _ = world.create_scope(
                    &EntityLifetime {
                        entity_id: OWNER.into(),
                        generation: 0,
                    },
                    None,
                );
                Ok(())
            },
        )
        .unwrap();
    assert!(creation.build(scene(), 7).err().unwrap().contains(ENTITIES));

    let mut observation = checked_builder(false, true);
    observation
        .add_checked_startup_system(
            SystemDescriptor::new("scope.denied.observe")
                .after("scope.seed")
                .reads(ACCESS_STATE),
            |world, _| {
                let scope = world
                    .resource::<AccessState>()?
                    .unwrap()
                    .scope
                    .clone()
                    .unwrap();
                let _ = world.scope_observation(&scope);
                Ok(())
            },
        )
        .unwrap();
    assert!(
        observation
            .build(scene(), 7)
            .err()
            .unwrap()
            .contains(SCOPES)
    );

    let mut deferred = checked_builder(false, true);
    deferred
        .add_checked_startup_system(
            SystemDescriptor::new("scope.denied.defer")
                .after("scope.seed")
                .reads(ACCESS_STATE)
                .reads(ENTITIES)
                .writes(COMMANDS),
            |world, _| {
                let scope = world
                    .resource::<AccessState>()?
                    .unwrap()
                    .scope
                    .clone()
                    .unwrap();
                let _ = world.defer_scoped_entity_batch(&scope, EntityBatch::default());
                Ok(())
            },
        )
        .unwrap();
    assert!(deferred.build(scene(), 7).err().unwrap().contains(SCOPES));
}

#[test]
fn checked_replace_requires_scope_reads_only_for_scoped_records() {
    for scoped in [false, true] {
        let mut builder = checked_builder(true, scoped);
        builder
            .add_checked_startup_system(
                SystemDescriptor::new("scope.denied.replace")
                    .after("scope.seed")
                    .reads(ACCESS_STATE)
                    .reads(ENTITIES)
                    .writes(JOBS),
                |world, _| {
                    let handle = world
                        .resource::<AccessState>()?
                        .unwrap()
                        .handle
                        .clone()
                        .unwrap();
                    let _ = world.replace_job(
                        &handle,
                        1,
                        0,
                        JobOptions {
                            input_revision: 1,
                            expires_tick: None,
                        },
                    );
                    Ok(())
                },
            )
            .unwrap();
        match builder.build(scene(), 7) {
            Ok(engine) => {
                assert!(!scoped);
                let checkpoint = engine.checkpoint().unwrap();
                assert_eq!(
                    checkpoint.resources[RUNTIME_JOBS]["entries"]["1"]["input_revision"],
                    json!(1)
                );
                assert!(
                    checkpoint.resources[RUNTIME_JOBS]["entries"]["1"]
                        .get("scope")
                        .is_none()
                );
            }
            Err(error) => {
                assert!(
                    scoped && error.contains("access violation") && error.contains(SCOPES),
                    "{error}"
                );
            }
        }
    }
}

#[test]
fn checked_scope_writer_can_cancel_cross_subsystem_work_without_other_queue_writes() {
    let mut builder = checked_builder(false, true);
    builder
        .add_checked_startup_system(
            SystemDescriptor::new("scope.checked.submit")
                .after("scope.seed")
                .reads(ENTITIES)
                .writes(SCOPES)
                .writes(JOBS)
                .writes(COMMANDS)
                .writes(ACCESS_STATE),
            |world, _| {
                let owner = world.entity_lifetime(OWNER)?.unwrap();
                let parent = world
                    .resource::<AccessState>()?
                    .unwrap()
                    .scope
                    .clone()
                    .unwrap();
                let scope = world.create_scope(&owner, Some(&parent))?;
                let handle =
                    world.submit_scoped_job::<Count>(&scope, 10, 0, JobOptions::default())?;
                world.defer_scoped_entity_batch(
                    &scope,
                    EntityBatch {
                        spawn: BTreeMap::from([(
                            "fa510000-0000-4000-8000-000000000003".into(),
                            entity(),
                        )]),
                        ..Default::default()
                    },
                )?;
                let state = world.resource_mut::<AccessState>()?.unwrap();
                state.scope = Some(scope);
                state.handle = Some(handle);
                Ok(())
            },
        )
        .unwrap();
    builder
        .add_checked_startup_system(
            SystemDescriptor::new("scope.checked.cancel")
                .after("scope.checked.submit")
                .reads(ACCESS_STATE)
                .writes(SCOPES),
            |world, _| {
                let scope = world
                    .resource::<AccessState>()?
                    .unwrap()
                    .scope
                    .clone()
                    .unwrap();
                assert!(world.scope_observation(&scope)?.is_some());
                assert!(world.cancel_scope(&scope)?);
                assert!(world.release_scope(&scope).is_err());
                Ok(())
            },
        )
        .unwrap();
    let mut engine = builder.build(scene(), 7).unwrap();
    let handle = engine
        .world()
        .resource::<AccessState>()
        .unwrap()
        .handle
        .clone()
        .unwrap();
    assert!(matches!(
        engine
            .world()
            .job_observation(&handle)
            .unwrap()
            .unwrap()
            .status,
        JobStatus::Cancelled {
            reason: JobCancellation::Explicit
        }
    ));
    assert!(engine.world().pending_deferred_commands().is_empty());
    assert!(
        !engine
            .world()
            .contains("fa510000-0000-4000-8000-000000000003")
    );
    engine.step(InputState::default()).unwrap();
    assert!(
        !engine
            .world()
            .contains("fa510000-0000-4000-8000-000000000003")
    );
}
