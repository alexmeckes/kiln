//! Small engine-only lifecycle proof: no game project, assets or export cache.
use engine_core::{
    Component, Engine, EngineBuilder, EntityBatch, InputState, SystemDescriptor, Transform,
};
use engine_features::{
    FeaturesPlugin, PrefabExpansion, PrefabInstance, PrefabTemplate, expand_prefab,
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
const WATCH: &str = "ed100000-0000-4000-8000-000000000001";
pub const TWO: &str = "ed100000-0000-4000-8000-000000000002";
pub const THREE: &str = "ed100000-0000-4000-8000-000000000003";
pub const ROOT: &str = "ed100000-0000-4000-8000-000000000004";
const LINKS: &str = "fixture.lifecycle_links@1";
#[derive(Component, Clone, Serialize, Deserialize)]
struct Links {
    targets: BTreeMap<String, Option<String>>,
    history: String,
}
fn entity() -> EntityDef {
    EntityDef {
        label: "Lifecycle probe".into(),
        parent: None,
        components: BTreeMap::from([
            ("engine.transform3d@1".into(), json!(Transform::default())),
            (
                "engine.shape@1".into(),
                json!({"kind":"box", "color":[1.,0.5,0.2]}),
            ),
        ]),
    }
}
pub fn scene() -> Scene {
    let mut watcher = entity();
    watcher.components.insert(
        LINKS.into(),
        json!({"targets":{"target":null},"history":TWO}),
    );
    Scene {
        schema_version: 1,
        id: "ed100000-0000-4000-8000-000000000000".into(),
        label: "Entity lifecycle fixture".into(),
        entities: BTreeMap::from([(WATCH.into(), watcher)]),
    }
}
pub fn expansion(builder: &EngineBuilder) -> Result<PrefabExpansion, String> {
    let mut two = entity();
    two.components.insert(
        engine_physics2d::RIGID_BODY2D.into(),
        json!(engine_physics2d::RigidBody2d::default()),
    );
    two.components.insert(
        engine_physics2d::COLLIDER2D.into(),
        json!(engine_physics2d::Collider2d::default()),
    );
    two.components.insert(
        LINKS.into(),
        json!({"targets":{"peer":THREE},"history":THREE}),
    );
    let mut three = entity();
    three.components.insert(
        engine_physics::RIGID_BODY.into(),
        json!(engine_physics::RigidBody::default()),
    );
    three.components.insert(
        engine_physics::COLLIDER.into(),
        json!({"shape":"box","sensor":false}),
    );
    expand_prefab(
        &PrefabTemplate {
            schema_version: 1,
            id: "ed100000-0000-4000-8000-000000000005".into(),
            label: "Lifecycle pair".into(),
            entities: BTreeMap::from([(TWO.into(), two), (THREE.into(), three)]),
        },
        &PrefabInstance {
            id: ROOT.into(),
            template_id: "ed100000-0000-4000-8000-000000000005".into(),
            parent: None,
            transform: Transform::default(),
            source: None,
            overrides: vec![],
        },
        builder.model_registry(),
    )
    .map_err(|e| serde_json::to_string(&e).unwrap())
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.register_component::<Links>(LINKS, json!({"entity_references":["/targets/*"]}), |_| {
        Ok(())
    })?;
    b.add_plugin(engine_physics::PhysicsPlugin)?;
    b.add_plugin(engine_physics2d::Physics2dPlugin)?;
    b.add_plugin(FeaturesPlugin)?;
    for action in ["spawn", "recycle", "remove", "reject"] {
        b.register_action(action, action, 0., 1.)?;
    }
    b.register_resource("fixture.prefab@1", expansion(&b)?, |_| Ok(()))?;
    b.add_system(
        SystemDescriptor::new("fixture.lifecycle")
            .before("physics.step")
            .before("physics2d.step"),
        |w, c| {
            let prefab = w.resource::<PrefabExpansion>().unwrap().clone();
            if c.input.action("spawn") > 0. {
                let mut watcher = w.scene()?.entities[WATCH].clone();
                watcher.components.get_mut(LINKS).unwrap()["targets"]["target"] =
                    json!(prefab.entity_map[TWO]);
                w.apply_entity_batch(EntityBatch {
                    spawn: prefab.entities.clone(),
                    replace: BTreeMap::from([(WATCH.into(), watcher)]),
                    ..Default::default()
                })?;
            }
            if c.input.action("recycle") > 0. {
                for local in [TWO, THREE] {
                    let id = &prefab.entity_map[local];
                    let definition = w.scene()?.entities[id].clone();
                    w.despawn(id)?;
                    w.spawn(id, definition)?;
                }
            }
            if c.input.action("reject") > 0. {
                let before = w.scene()?;
                let epoch = w.presentation_epoch();
                let metadata = w.resource_json(engine_core::ENTITY_LIFECYCLE)?;
                assert!(
                    w.apply_entity_batch(EntityBatch {
                        despawn: BTreeSet::from([ROOT.into()]),
                        ..Default::default()
                    })
                    .is_err()
                );
                assert_eq!(w.scene()?, before);
                assert_eq!(w.presentation_epoch(), epoch);
                assert_eq!(w.resource_json(engine_core::ENTITY_LIFECYCLE)?, metadata);
            }
            if c.input.action("remove") > 0. {
                let mut watcher = w.scene()?.entities[WATCH].clone();
                watcher.components.get_mut(LINKS).unwrap()["targets"]["target"] = Value::Null;
                let removed = w.apply_entity_batch(EntityBatch {
                    despawn: BTreeSet::from([ROOT.into()]),
                    replace: BTreeMap::from([(WATCH.into(), watcher)]),
                    ..Default::default()
                })?;
                assert_eq!(removed.len(), 3);
            }
            Ok(())
        },
    )?;
    Ok(b)
}
fn input(action: &str) -> InputState {
    InputState {
        actions: BTreeMap::from([(action.into(), 1.)]),
        ..Default::default()
    }
}
fn capture(engine: &Engine) -> Result<Value, String> {
    Ok(json!({"checkpoint":engine.checkpoint()?,"presentation":engine.presentation()}))
}
fn handles(engine: &Engine, p: &PrefabExpansion) -> Result<Value, String> {
    Ok(json!([
        engine
            .world()
            .resource_json(engine_physics2d::PHYSICS2D_STATE)?["links"][&p.entity_map[TWO]]["body"],
        engine
            .world()
            .resource_json(engine_physics::PHYSICS_STATE)?["links"][&p.entity_map[THREE]]["body"]
    ]))
}
pub fn run() -> Result<Value, String> {
    let b = builder()?;
    let p = expansion(&b)?;
    assert_eq!(
        p.entities[&p.entity_map[TWO]].components[LINKS]["targets"]["peer"],
        json!(p.entity_map[THREE])
    );
    assert_eq!(
        p.entities[&p.entity_map[TWO]].components[LINKS]["history"],
        json!(THREE)
    );
    let mut e = b.build(scene(), 71)?;
    e.step(input("spawn"))?;
    assert_eq!(e.world().ids().len(), 4);
    assert_eq!(e.presentation().len(), 4);
    let mut tape = vec![capture(&e)?];
    let old_handles = handles(&e, &p)?;
    e.step(input("recycle"))?;
    let new_handles = handles(&e, &p)?;
    for index in 0..2 {
        assert_ne!(old_handles[index], new_handles[index]);
    }
    let recycled_generation = e.world().entity_generation(&p.entity_map[TWO]).unwrap();
    tape.push(capture(&e)?);
    let mut restored = builder()?.restore_checkpoint(scene(), e.checkpoint()?)?;
    assert_eq!(capture(&restored)?, capture(&e)?);
    for action in ["reject", "remove", "spawn", "recycle", "remove"] {
        e.step(input(action))?;
        restored.step(input(action))?;
        assert_eq!(
            capture(&restored)?,
            capture(&e)?,
            "restored continuation: {action}"
        );
        if action == "remove" {
            assert_eq!(e.world().ids(), vec![WATCH]);
            assert_eq!(e.presentation().len(), 1);
            assert_eq!(e.world().get::<Links>(WATCH).unwrap().history, TWO);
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
            // Also restore an empty solver and reuse deterministic prefab UUIDs.
            restored = builder()?.restore_checkpoint(scene(), e.checkpoint()?)?;
            assert_eq!(capture(&restored)?, capture(&e)?);
        }
        if action == "spawn" {
            assert!(e.world().entity_generation(&p.entity_map[TWO]).unwrap() > recycled_generation);
        }
        tape.push(capture(&e)?);
    }
    Ok(
        json!({"passed":true,"scope":"prefab wildcard remapping, atomic reference cleanup, 2D/3D solver incarnation, presentation membership and exact save continuation","tape":tape,"selective_presentation":presentation_proof()?}),
    )
}

/// Same engine-only prefab/physics workload through the deferred boundary.
/// All pending work, durable results and complete solver continuations are saved.
#[allow(dead_code)] // Also compiled by the immediate-only fixture executable.
pub fn run_deferred() -> Result<Value, String> {
    use engine_core::deferred_commands::{
        DeferredCancellation, DeferredCommandsPlugin, DeferredOutcome,
    };
    fn deferred_builder() -> Result<EngineBuilder, String> {
        let mut b = builder()?;
        b.add_plugin(DeferredCommandsPlugin)?;
        b.enable_player_controls("pause")?;
        Ok(b)
    }
    fn queued(
        e: &mut Engine,
        batch: EntityBatch,
    ) -> Result<engine_core::deferred_commands::DeferredCommandId, String> {
        let mut id = None;
        *e = e.edited_candidate(|w| {
            id = Some(w.defer_entity_batch(&w.entity_lifetime(WATCH).unwrap(), batch)?);
            Ok(())
        })?;
        Ok(id.unwrap())
    }
    fn spawn_batch(e: &Engine, p: &PrefabExpansion) -> Result<EntityBatch, String> {
        let mut watcher = e.world().scene()?.entities[WATCH].clone();
        watcher.components.get_mut(LINKS).unwrap()["targets"]["target"] = json!(p.entity_map[TWO]);
        Ok(EntityBatch {
            spawn: p.entities.clone(),
            replace: BTreeMap::from([(WATCH.into(), watcher)]),
            ..Default::default()
        })
    }
    fn remove_batch(e: &Engine) -> Result<EntityBatch, String> {
        let mut watcher = e.world().scene()?.entities[WATCH].clone();
        watcher.components.get_mut(LINKS).unwrap()["targets"]["target"] = Value::Null;
        Ok(EntityBatch {
            despawn: BTreeSet::from([ROOT.into()]),
            replace: BTreeMap::from([(WATCH.into(), watcher)]),
            ..Default::default()
        })
    }
    fn continue_saved(e: &mut Engine, tape: &mut Vec<Value>) -> Result<(), String> {
        let cp =
            serde_json::from_value(json!(e.checkpoint()?)).map_err(|error| error.to_string())?;
        let mut restored = deferred_builder()?.restore_checkpoint(scene(), cp)?;
        assert_eq!(capture(e)?, capture(&restored)?);
        tape.push(capture(e)?);
        for _ in 0..2 {
            e.step(InputState::default())?;
            restored.step(InputState::default())?;
            assert_eq!(capture(e)?, capture(&restored)?);
            tape.push(capture(e)?);
        }
        Ok(())
    }
    let b = deferred_builder()?;
    let p = expansion(&b)?;
    let mut e = b.build(scene(), 71)?;
    let batch = spawn_batch(&e, &p)?;
    let spawn = queued(&mut e, batch)?;
    assert_eq!(e.world().ids(), vec![WATCH]);
    let mut tape = vec![];
    continue_saved(&mut e, &mut tape)?;
    assert_eq!(e.world().ids().len(), 4);
    assert_eq!(
        e.world().deferred_receipt(spawn).unwrap().outcome,
        DeferredOutcome::Applied
    );
    let first_generation = e.world().entity_generation(ROOT).unwrap();

    let batch = remove_batch(&e)?;
    let cancelled = queued(&mut e, batch)?;
    e = e.edited_candidate(|w| {
        assert!(w.cancel_deferred_command(cancelled));
        Ok(())
    })?;
    continue_saved(&mut e, &mut tape)?;
    assert_eq!(e.world().ids().len(), 4);
    assert_eq!(
        e.world().deferred_receipt(cancelled).unwrap().outcome,
        DeferredOutcome::Cancelled {
            reason: DeferredCancellation::Explicit
        }
    );

    let batch = remove_batch(&e)?;
    let removed = queued(&mut e, batch)?;
    // A saved pause leaves pending commands and both solvers untouched.
    e.set_player_paused(true)?;
    continue_saved(&mut e, &mut tape)?;
    assert!(e.world().deferred_receipt(removed).is_none());
    e.set_player_paused(false)?;
    continue_saved(&mut e, &mut tape)?;
    assert_eq!(e.world().ids(), vec![WATCH]);
    assert_eq!(
        e.world().deferred_receipt(removed).unwrap().outcome,
        DeferredOutcome::Applied
    );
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

    let batch = spawn_batch(&e, &p)?;
    queued(&mut e, batch)?;
    continue_saved(&mut e, &mut tape)?;
    assert!(e.world().entity_generation(ROOT).unwrap() > first_generation);
    let batch = remove_batch(&e)?;
    let stale_target = queued(&mut e, batch)?;
    e = e.edited_candidate(|w| {
        w.despawn(ROOT)?;
        w.spawn_batch(p.entities.clone())
    })?;
    continue_saved(&mut e, &mut tape)?;
    assert_eq!(
        e.world().deferred_receipt(stale_target).unwrap().outcome,
        DeferredOutcome::Cancelled {
            reason: DeferredCancellation::TargetExpired
        }
    );
    assert_eq!(e.world().ids().len(), 4);

    let batch = remove_batch(&e)?;
    let stale_owner = queued(&mut e, batch)?;
    e = e.edited_candidate(|w| {
        let watcher = w.scene()?.entities[WATCH].clone();
        w.despawn(WATCH)?;
        w.spawn(WATCH, watcher)
    })?;
    continue_saved(&mut e, &mut tape)?;
    assert_eq!(
        e.world().deferred_receipt(stale_owner).unwrap().outcome,
        DeferredOutcome::Cancelled {
            reason: DeferredCancellation::OwnerExpired
        }
    );
    assert_eq!(e.world().ids().len(), 4);
    Ok(
        json!({"passed":true,"scope":"deferred prefab spawning, repaired destruction, explicit/owner/target cancellation, pause and complete 2D/3D solver save continuation","tape":tape}),
    )
}

/// Shared native/Wasm sampling proof using the existing engine-only lifecycle
/// entities. Captures complete presentation and saves, including after restore.
fn presentation_proof() -> Result<Value, String> {
    use engine_runtime::presentation::PresentationHistory;
    fn build() -> Result<EngineBuilder, String> {
        let mut b = EngineBuilder::new();
        b.add_system(
            SystemDescriptor::new("fixture.presentation_lifecycle"),
            |world, _| {
                world.get_mut::<Transform>(WATCH).unwrap().translation[0] += 2.;
                world.get_mut::<Transform>(THREE).unwrap().translation[0] += 2.;
                match world.tick() {
                    0 => world.spawn(TWO, entity())?,
                    1 => {
                        world.despawn(TWO)?;
                    }
                    2 => {
                        world.set_parent(WATCH, Some(THREE))?;
                        world.set_parent(WATCH, None)?;
                    }
                    3 => {
                        let pose = world.get::<Transform>(WATCH).unwrap().clone();
                        world.remove_component::<Transform>(WATCH)?;
                        world.insert(WATCH, pose)?;
                    }
                    4 => {
                        world.despawn(WATCH)?;
                        let mut next = entity();
                        next.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
                            json!([40, 0, 0]);
                        world.spawn(WATCH, next)?;
                    }
                    5 => world.mark_presentation_discontinuity(),
                    _ => {}
                }
                Ok(())
            },
        )?;
        Ok(b)
    }
    let initial = Scene {
        schema_version: 1,
        id: "ed100000-0000-4000-8000-000000000099".into(),
        label: "Shared lifecycle presentation".into(),
        entities: BTreeMap::from([(WATCH.into(), entity()), (THREE.into(), entity())]),
    };
    let mut engine = build()?.build(initial.clone(), 71)?;
    let mut history = PresentationHistory::default();
    history.set_enabled(true, &engine);
    let mut tape = Vec::new();
    for tick in 0..6 {
        engine.step(InputState::default())?;
        history.observe(&engine);
        let before = engine.checkpoint()?;
        let mut views = Vec::new();
        for alpha in [0., 0.25, 0.5, 1.] {
            views.push(json!({"alpha":alpha,"entities":history.entities(&engine,alpha)?,"matrices":history.world_matrices(&engine,alpha)?.into_iter().map(|(id,m)|(id,m.to_cols_array_2d())).collect::<BTreeMap<_,_>>()}));
        }
        assert_eq!(engine.checkpoint()?, before);
        let half = history.entities(&engine, 0.5)?;
        let actual = half.iter().find(|e| e.id == THREE).unwrap().translation[0];
        assert_eq!(
            actual,
            if tick == 5 {
                12.
            } else {
                (tick + 1) as f32 * 2. - 1.
            }
        );
        tape.push(json!({"checkpoint":before,"views":views}));
    }
    let save = engine.checkpoint()?;
    let mut restored = build()?.restore_checkpoint(
        initial,
        serde_json::from_value(json!(save)).map_err(|e| e.to_string())?,
    )?;
    let mut restored_history = PresentationHistory::default();
    restored_history.set_enabled(true, &restored);
    for _ in 0..3 {
        engine.step(InputState::default())?;
        restored.step(InputState::default())?;
        history.observe(&engine);
        restored_history.observe(&restored);
        assert_eq!(engine.checkpoint()?, restored.checkpoint()?);
        for alpha in [0., 0.5, 1.] {
            assert_eq!(
                history.entities(&engine, alpha)?,
                restored_history.entities(&restored, alpha)?
            );
        }
    }
    Ok(json!({"tape":tape,"continued":engine.checkpoint()?,"exact_restore":true,"read_only":true}))
}
