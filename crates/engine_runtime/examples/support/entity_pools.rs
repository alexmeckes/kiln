//! Reuses the lifecycle prefab; no game, device, assets or private build cache.
#[allow(dead_code)]
#[path = "entity_lifecycle.rs"]
pub mod lifecycle;
use engine_core::{
    Engine, EngineBuilder, EngineWorld, EntityBatch, InputState, SystemDescriptor, TickContext,
    Transform,
    deferred_commands::{DeferredCommandId, DeferredCommandsPlugin, DeferredOutcome},
    entity_pools::*,
    scopes::OwnershipScopesPlugin,
    time::{PausePolicy, TimeDomain, TimePlugin, TimerId, TimerOutcome},
};
use engine_features::PrefabExpansion;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Handles {
    pub pool: Option<EntityPoolId>,
    pub lease: Option<EntityPoolLease>,
    pub old: Option<EntityPoolLease>,
    pub command: Option<DeferredCommandId>,
    pub timer: Option<TimerId>,
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = lifecycle::builder()?;
    builder.add_plugin(EntityPoolsPlugin)?;
    builder.add_plugin(OwnershipScopesPlugin)?;
    builder.add_plugin(DeferredCommandsPlugin)?;
    builder.add_plugin(TimePlugin {
        domains: vec![TimeDomain {
            name: "game".into(),
            pause_policy: PausePolicy::FollowPlayer,
            scale: 1024,
        }],
    })?;
    builder.register_resource("fixture.pool_handles@1", Handles::default(), |_| Ok(()))?;
    for action in [
        "pool_prewarm",
        "pool_acquire",
        "pool_recycle",
        "pool_return",
    ] {
        builder.register_action(action, action, 0., 1.)?;
    }
    builder.add_system(
        SystemDescriptor::new("fixture.entity_pools")
            .before("physics.step")
            .before("physics2d.step"),
        step_fixture,
    )?;
    Ok(builder)
}
/// Preserve action order before both physics backends consume changes.
fn step_fixture(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let mut handles = world.resource::<Handles>().unwrap().clone();
    if context.input.action("pool_prewarm") > 0. {
        let prefab = world.resource::<PrefabExpansion>().unwrap().clone();
        handles.pool = Some(world.create_entity_pool(vec![prefab.entities])?);
    }
    if context.input.action("pool_acquire") > 0. {
        handles.lease = world.acquire_entity_pool(handles.pool.as_ref().unwrap())?;
        assert!(
            world
                .acquire_entity_pool(handles.pool.as_ref().unwrap())?
                .is_none()
        );
    }
    if context.input.action("pool_recycle") > 0. {
        recycle_lease(world, &mut handles)?;
    }
    if context.input.action("pool_return") > 0. {
        world.return_entity_pool(&handles.lease.take().unwrap())?;
    }
    *world.resource_mut::<Handles>().unwrap() = handles;
    Ok(())
}

/// Arm old-incarnation work, then reuse the slot before the next delivery boundary.
fn recycle_lease(world: &mut EngineWorld, handles: &mut Handles) -> Result<(), String> {
    let old = handles.lease.take().unwrap();
    let owner = old
        .members
        .iter()
        .find(|m| m.entity_id == lifecycle::ROOT)
        .unwrap();
    let scope = world.create_scope(owner, None)?;
    handles.timer = Some(world.start_scoped_timer("game", 100, None, &scope)?);
    handles.command = Some(world.defer_scoped_entity_batch(
        &scope,
        EntityBatch {
            despawn: BTreeSet::from([lifecycle::ROOT.into()]),
            ..Default::default()
        },
    )?);
    let prefab = world.resource::<PrefabExpansion>().unwrap();
    assert_ne!(
        world
            .get::<engine_physics2d::RigidBody2d>(&prefab.entity_map[lifecycle::TWO])
            .unwrap()
            .velocity,
        [0.; 2]
    );
    assert_ne!(
        world
            .get::<engine_physics::RigidBody>(&prefab.entity_map[lifecycle::THREE])
            .unwrap()
            .velocity,
        [0.; 3]
    );
    world.return_entity_pool(&old)?;
    handles.lease = world.acquire_entity_pool(handles.pool.as_ref().unwrap())?;
    assert!(handles.lease.as_ref().unwrap().members[0].generation > old.members[0].generation);
    assert!(world.return_entity_pool(&old).is_err());
    // Exact authored reset before solver consumption, including both velocities.
    let prefab = world.resource::<PrefabExpansion>().unwrap();
    for local in [lifecycle::TWO, lifecycle::THREE] {
        assert_eq!(
            world
                .get::<Transform>(&prefab.entity_map[local])
                .unwrap()
                .translation,
            [0.; 3]
        );
    }
    assert_eq!(
        world
            .get::<engine_physics2d::RigidBody2d>(&prefab.entity_map[lifecycle::TWO])
            .unwrap()
            .velocity,
        [0.; 2]
    );
    assert_eq!(
        world
            .get::<engine_physics::RigidBody>(&prefab.entity_map[lifecycle::THREE])
            .unwrap()
            .velocity,
        [0.; 3]
    );
    handles.old = Some(old);
    Ok(())
}

pub fn input(action: &str) -> InputState {
    InputState {
        actions: if action.is_empty() {
            BTreeMap::new()
        } else {
            BTreeMap::from([(action.into(), 1.)])
        },
        ..Default::default()
    }
}
fn observe(engine: &Engine) -> Result<Value, String> {
    Ok(
        json!({"snapshot": engine.snapshot()?, "checkpoint": engine.checkpoint()?, "presentation": engine.presentation()}),
    )
}
fn body_handles(engine: &Engine) -> Result<Value, String> {
    let prefab = engine.world().resource::<PrefabExpansion>().unwrap();
    Ok(json!([
        engine
            .world()
            .resource_json(engine_physics2d::PHYSICS2D_STATE)?["links"]
            [&prefab.entity_map[lifecycle::TWO]]["body"],
        engine
            .world()
            .resource_json(engine_physics::PHYSICS_STATE)?["links"]
            [&prefab.entity_map[lifecycle::THREE]]["body"]
    ]))
}
pub fn run() -> Result<Value, String> {
    let mut engine = builder()?.build(lifecycle::scene(), 71)?;
    let mut tape = Vec::new();
    let mut restored = builder()?.restore_checkpoint(lifecycle::scene(), engine.checkpoint()?)?;
    for action in [
        "pool_prewarm",
        "pool_acquire",
        "",
        "",
        "",
        "pool_recycle",
        "",
        "pool_return",
        "",
        "pool_acquire",
        "",
    ] {
        let old_bodies = if action == "pool_recycle" {
            Some(body_handles(&engine)?)
        } else {
            None
        };
        engine.step(input(action))?;
        if let Some(old) = old_bodies {
            let new = body_handles(&engine)?;
            for i in 0..2 {
                assert_ne!(old[i], new[i]);
            }
        }
        restored.step(input(action))?;
        let observation = observe(&engine)?;
        assert_eq!(
            observe(&restored)?,
            observation,
            "saved continuation at {action}"
        );
        let handles = engine.world().resource::<Handles>().unwrap();
        if handles.lease.is_none() {
            assert_eq!(engine.world().ids().len(), 1);
            assert_eq!(engine.presentation().len(), 1);
            for name in [
                engine_physics::PHYSICS_STATE,
                engine_physics2d::PHYSICS2D_STATE,
            ] {
                assert!(
                    engine.world().resource_json(name)?["links"]
                        .as_object()
                        .unwrap()
                        .is_empty()
                );
            }
        } else {
            assert_eq!(engine.world().ids().len(), 4);
        }
        if action.is_empty() && handles.old.is_some() {
            assert!(matches!(
                engine
                    .world()
                    .deferred_receipt(handles.command.unwrap())
                    .unwrap()
                    .outcome,
                DeferredOutcome::Cancelled { .. }
            ));
            assert!(matches!(
                engine
                    .world()
                    .timer(handles.timer.unwrap())
                    .unwrap()
                    .outcome,
                TimerOutcome::Cancelled { .. }
            ));
            assert_eq!(
                engine
                    .world()
                    .timer(handles.timer.unwrap())
                    .unwrap()
                    .pending_firings,
                0
            );
        }
        tape.push(json!({"action":action,"observation":observation}));
        // Round-trip every boundary, including idle, active and stale pending work.
        let checkpoint = serde_json::from_str(
            &serde_json::to_string(&engine.checkpoint()?).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        restored = builder()?.restore_checkpoint(lifecycle::scene(), checkpoint)?;
        assert_eq!(observe(&restored)?, observation);
    }
    Ok(json!({
        "passed": true,
        "tape": tape,
        "assertions": [
            "closed_prefab_prewarm",
            "idle_absent_from_queries_physics_and_presentation",
            "explicit_exhaustion",
            "fresh_generations",
            "full_component_and_velocity_reset",
            "stale_return_rejected",
            "old_scoped_command_and_timer_cancelled",
            "complete_save_restore_at_every_boundary"
        ]
    }))
}
