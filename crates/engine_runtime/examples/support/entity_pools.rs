//! Reuses the lifecycle prefab; no game, device, assets or private build cache.
#[allow(dead_code)]
#[path = "entity_lifecycle.rs"]
pub mod lifecycle;
use engine_core::{
    Engine, EngineBuilder, EntityBatch, InputState, SystemDescriptor, Transform,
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
    let mut b = lifecycle::builder()?;
    b.add_plugin(EntityPoolsPlugin)?;
    b.add_plugin(OwnershipScopesPlugin)?;
    b.add_plugin(DeferredCommandsPlugin)?;
    b.add_plugin(TimePlugin {
        domains: vec![TimeDomain {
            name: "game".into(),
            pause_policy: PausePolicy::FollowPlayer,
            scale: 1024,
        }],
    })?;
    b.register_resource("fixture.pool_handles@1", Handles::default(), |_| Ok(()))?;
    for a in [
        "pool_prewarm",
        "pool_acquire",
        "pool_recycle",
        "pool_return",
    ] {
        b.register_action(a, a, 0., 1.)?;
    }
    b.add_system(
        SystemDescriptor::new("fixture.entity_pools")
            .before("physics.step")
            .before("physics2d.step"),
        |w, c| {
            let mut h = w.resource::<Handles>().unwrap().clone();
            if c.input.action("pool_prewarm") > 0. {
                let p = w.resource::<PrefabExpansion>().unwrap().clone();
                h.pool = Some(w.create_entity_pool(vec![p.entities])?);
            }
            if c.input.action("pool_acquire") > 0. {
                h.lease = w.acquire_entity_pool(h.pool.as_ref().unwrap())?;
                assert!(w.acquire_entity_pool(h.pool.as_ref().unwrap())?.is_none());
            }
            if c.input.action("pool_recycle") > 0. {
                let old = h.lease.take().unwrap();
                let owner = old
                    .members
                    .iter()
                    .find(|m| m.entity_id == lifecycle::ROOT)
                    .unwrap();
                let scope = w.create_scope(owner, None)?;
                h.timer = Some(w.start_scoped_timer("game", 100, None, &scope)?);
                h.command = Some(w.defer_scoped_entity_batch(
                    &scope,
                    EntityBatch {
                        despawn: BTreeSet::from([lifecycle::ROOT.into()]),
                        ..Default::default()
                    },
                )?);
                let p = w.resource::<PrefabExpansion>().unwrap();
                assert_ne!(
                    w.get::<engine_physics2d::RigidBody2d>(&p.entity_map[lifecycle::TWO])
                        .unwrap()
                        .velocity,
                    [0.; 2]
                );
                assert_ne!(
                    w.get::<engine_physics::RigidBody>(&p.entity_map[lifecycle::THREE])
                        .unwrap()
                        .velocity,
                    [0.; 3]
                );
                w.return_entity_pool(&old)?;
                h.lease = w.acquire_entity_pool(h.pool.as_ref().unwrap())?;
                assert!(
                    h.lease.as_ref().unwrap().members[0].generation > old.members[0].generation
                );
                assert!(w.return_entity_pool(&old).is_err());
                // Exact authored reset before solver consumption, including both velocities.
                let p = w.resource::<PrefabExpansion>().unwrap();
                for local in [lifecycle::TWO, lifecycle::THREE] {
                    assert_eq!(
                        w.get::<Transform>(&p.entity_map[local])
                            .unwrap()
                            .translation,
                        [0.; 3]
                    );
                }
                assert_eq!(
                    w.get::<engine_physics2d::RigidBody2d>(&p.entity_map[lifecycle::TWO])
                        .unwrap()
                        .velocity,
                    [0.; 2]
                );
                assert_eq!(
                    w.get::<engine_physics::RigidBody>(&p.entity_map[lifecycle::THREE])
                        .unwrap()
                        .velocity,
                    [0.; 3]
                );
                h.old = Some(old);
            }
            if c.input.action("pool_return") > 0. {
                w.return_entity_pool(&h.lease.take().unwrap())?;
            }
            *w.resource_mut::<Handles>().unwrap() = h;
            Ok(())
        },
    )?;
    Ok(b)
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
fn observe(e: &Engine) -> Result<Value, String> {
    Ok(
        json!({"snapshot": e.snapshot()?, "checkpoint": e.checkpoint()?, "presentation": e.presentation()}),
    )
}
fn body_handles(e: &Engine) -> Result<Value, String> {
    let p = e.world().resource::<PrefabExpansion>().unwrap();
    Ok(json!([
        e.world().resource_json(engine_physics2d::PHYSICS2D_STATE)?["links"]
            [&p.entity_map[lifecycle::TWO]]["body"],
        e.world().resource_json(engine_physics::PHYSICS_STATE)?["links"]
            [&p.entity_map[lifecycle::THREE]]["body"]
    ]))
}
pub fn run() -> Result<Value, String> {
    let mut e = builder()?.build(lifecycle::scene(), 71)?;
    let mut tape = Vec::new();
    let mut restored = builder()?.restore_checkpoint(lifecycle::scene(), e.checkpoint()?)?;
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
            Some(body_handles(&e)?)
        } else {
            None
        };
        e.step(input(action))?;
        if let Some(old) = old_bodies {
            let new = body_handles(&e)?;
            for i in 0..2 {
                assert_ne!(old[i], new[i]);
            }
        }
        restored.step(input(action))?;
        let observation = observe(&e)?;
        assert_eq!(
            observe(&restored)?,
            observation,
            "saved continuation at {action}"
        );
        let h = e.world().resource::<Handles>().unwrap();
        if h.lease.is_none() {
            assert_eq!(e.world().ids().len(), 1);
            assert_eq!(e.presentation().len(), 1);
            for name in [
                engine_physics::PHYSICS_STATE,
                engine_physics2d::PHYSICS2D_STATE,
            ] {
                assert!(
                    e.world().resource_json(name)?["links"]
                        .as_object()
                        .unwrap()
                        .is_empty()
                );
            }
        } else {
            assert_eq!(e.world().ids().len(), 4);
        }
        if action.is_empty() && h.old.is_some() {
            assert!(matches!(
                e.world()
                    .deferred_receipt(h.command.unwrap())
                    .unwrap()
                    .outcome,
                DeferredOutcome::Cancelled { .. }
            ));
            assert!(matches!(
                e.world().timer(h.timer.unwrap()).unwrap().outcome,
                TimerOutcome::Cancelled { .. }
            ));
            assert_eq!(
                e.world().timer(h.timer.unwrap()).unwrap().pending_firings,
                0
            );
        }
        tape.push(json!({"action":action,"observation":observation}));
        // Round-trip every boundary, including idle, active and stale pending work.
        let cp = serde_json::from_str(
            &serde_json::to_string(&e.checkpoint()?).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        restored = builder()?.restore_checkpoint(lifecycle::scene(), cp)?;
        assert_eq!(observe(&restored)?, observation);
    }
    Ok(
        json!({"passed":true,"tape":tape,"assertions":["closed_prefab_prewarm","idle_absent_from_queries_physics_and_presentation","explicit_exhaustion","fresh_generations","full_component_and_velocity_reset","stale_return_rejected","old_scoped_command_and_timer_cancelled","complete_save_restore_at_every_boundary"]}),
    )
}
