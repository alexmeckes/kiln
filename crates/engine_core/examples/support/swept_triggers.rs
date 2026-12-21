//! Engine-only swept interval, historical baseline and pending delivery proof.
#![allow(dead_code)]
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor, Transform,
    messages::{Message, SubscriptionId},
    spatial::{SpatialDimensions, SpatialFilter},
    spatial_volumes::{SPATIAL_VOLUME, SpatialVolume, SpatialVolumePlugin, SpatialVolumeShape},
    swept_triggers::{
        SWEPT_TRIGGERS, SweptTriggerEvent, SweptTriggerId, SweptTriggerPlugin, SweptTriggerQuery,
        SweptTriggerShape,
    },
    time::{PausePolicy, TimeDomain, TimePlugin},
};
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const OWNER: &str = "ed000000-0000-4000-8000-000000000001";
pub const TARGET: &str = "ed000000-0000-4000-8000-000000000002";
pub fn entity(x: f32) -> EntityDef {
    EntityDef {
        label: "Swept probe".into(),
        parent: None,
        components: BTreeMap::from([(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [x, 0., 0.],
                ..Default::default()
            }),
        )]),
    }
}
pub fn target(x: f32) -> EntityDef {
    let mut e = entity(x);
    e.components.insert(
        SPATIAL_VOLUME.into(),
        json!(SpatialVolume {
            offset: [0.; 3],
            shape: SpatialVolumeShape::Box {
                half_extents: [0.05, 2., 2.]
            },
            layers: 1,
        }),
    );
    e
}
pub fn scene() -> Scene {
    let mut s = engine_legacy::sample_scene();
    s.id = "ed000000-0000-4000-8000-000000000000".into();
    s.entities = BTreeMap::from([(OWNER.into(), entity(-10.)), (TARGET.into(), target(0.))]);
    s
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.enable_player_controls("pause")?;
    b.add_plugin(SpatialVolumePlugin)?;
    b.add_plugin(TimePlugin {
        domains: vec![TimeDomain {
            name: "independent".into(),
            pause_policy: PausePolicy::Independent,
            scale: 1024,
        }],
    })?;
    b.add_plugin(SweptTriggerPlugin::new(SystemDescriptor::new(
        "fixture.sweeps",
    )))?;
    Ok(b)
}
pub fn engine() -> Engine {
    builder().unwrap().build(scene(), 7).unwrap()
}
pub fn edit(e: &mut Engine, f: impl FnOnce(&mut EngineWorld) -> Result<(), String>) {
    *e = e.edited_candidate(f).unwrap();
}
pub fn step(e: &mut Engine) {
    e.step(InputState::default()).unwrap();
}
pub fn subscribe(e: &mut Engine) -> SubscriptionId {
    let mut id = None;
    edit(e, |w| {
        id = Some(w.subscribe_messages::<SweptTriggerEvent>(None)?);
        Ok(())
    });
    id.unwrap()
}
pub fn watch(e: &mut Engine, shape: SweptTriggerShape) -> SweptTriggerId {
    let mut id = None;
    edit(e, |w| {
        id = Some(w.watch_swept_trigger(
            &w.entity_lifetime(OWNER).unwrap(),
            SpatialDimensions::Xyz,
            SweptTriggerQuery {
                offset: [0.; 3],
                shape,
            },
            SpatialFilter::default(),
        )?);
        Ok(())
    });
    id.unwrap()
}
pub fn move_to(e: &mut Engine, id: &str, x: f32) {
    edit(e, |w| {
        w.get_mut::<Transform>(id).unwrap().translation[0] = x;
        Ok(())
    });
}
pub fn events(e: &Engine, r: SubscriptionId) -> Vec<SweptTriggerEvent> {
    e.world()
        .read_messages::<SweptTriggerEvent>(r, 128)
        .unwrap()
        .into_iter()
        .map(|d| d.payload)
        .collect()
}
pub fn acknowledge(e: &mut Engine, r: SubscriptionId) {
    edit(e, |w| {
        if let Some(last) = w.read_messages::<SweptTriggerEvent>(r, 128)?.last() {
            w.acknowledge_messages::<SweptTriggerEvent>(r, last.sequence)?;
        }
        Ok(())
    });
}
fn observe(e: &Engine, readers: [SubscriptionId; 2]) -> Value {
    json!({"state":e.world().resource_json(SWEPT_TRIGGERS).unwrap(),"channel":e.world().resource_json(SweptTriggerEvent::NAME).unwrap(),"readers":[events(e,readers[0]),events(e,readers[1])]})
}
fn record(
    e: &mut Engine,
    readers: [SubscriptionId; 2],
    label: &str,
    tape: &mut Vec<Value>,
) -> Result<(), String> {
    let checkpoint = e.checkpoint()?;
    let snapshot = e.snapshot()?;
    let observation = observe(e, readers);
    let mut restored = builder()?.restore_checkpoint(
        scene(),
        serde_json::from_value(json!(checkpoint)).map_err(|e| e.to_string())?,
    )?;
    assert_eq!(checkpoint, restored.checkpoint()?);
    assert_eq!(observation, observe(&restored, readers));
    let mut continuation = vec![];
    for _ in 0..3 {
        e.step(InputState::default())?;
        restored.step(InputState::default())?;
        assert_eq!(e.checkpoint()?, restored.checkpoint()?);
        assert_eq!(e.snapshot()?, restored.snapshot()?);
        continuation.push(json!({"checkpoint":e.checkpoint()?,"snapshot":e.snapshot()?,"observation":observe(e,readers)}));
    }
    tape.push(json!({"label":label,"checkpoint":checkpoint,"snapshot":snapshot,"observation":observation,"continuation":continuation}));
    e.restore(checkpoint)?;
    Ok(())
}
pub fn run() -> Result<Value, String> {
    let mut e = engine();
    let readers = [subscribe(&mut e), subscribe(&mut e)];
    let id = watch(&mut e, SweptTriggerShape::Sphere { radius: 0.25 });
    let mut tape = vec![];
    record(&mut e, readers, "registered", &mut tape)?;
    step(&mut e);
    move_to(&mut e, OWNER, 10.);
    record(&mut e, readers, "stale_saved_baseline", &mut tape)?;
    step(&mut e);
    assert!(events(&e, readers[0]).is_empty());
    record(&mut e, readers, "crossing_pending_delivery", &mut tape)?;
    e.set_player_paused(true)?;
    let frozen = e.world().resource_json(SWEPT_TRIGGERS)?;
    step(&mut e);
    assert_eq!(frozen, e.world().resource_json(SWEPT_TRIGGERS)?);
    assert_eq!(events(&e, readers[0]).len(), 1);
    let hit = &events(&e, readers[0])[0];
    assert!(hit.enter_fraction > 0. && hit.exit_fraction < 1.);
    assert!(!hit.started_inside && !hit.ended_inside);
    record(&mut e, readers, "paused_delivered_crossing", &mut tape)?;
    acknowledge(&mut e, readers[0]);
    record(&mut e, readers, "independent_reader_cursors", &mut tape)?;
    e.set_player_paused(false)?;
    move_to(&mut e, OWNER, -10.);
    edit(&mut e, |w| w.reset_swept_trigger(id));
    record(&mut e, readers, "explicit_reset_no_bridge", &mut tape)?;
    step(&mut e);
    step(&mut e);
    assert!(events(&e, readers[0]).is_empty());
    edit(&mut e, |w| {
        w.despawn(TARGET)?;
        w.spawn(TARGET, target(10.))?;
        Ok(())
    });
    record(&mut e, readers, "recreated_target_no_bridge", &mut tape)?;
    edit(&mut e, |w| {
        assert!(w.cancel_swept_trigger(id));
        Ok(())
    });
    record(&mut e, readers, "pending_cancel", &mut tape)?;
    step(&mut e);
    record(&mut e, readers, "cancelled", &mut tape)?;
    // A second two-entity run pins capsule and relative-motion arithmetic in
    // complete native/Wasm state as well as the focused geometry tests.
    let mut e = engine();
    let readers = [subscribe(&mut e), subscribe(&mut e)];
    watch(
        &mut e,
        SweptTriggerShape::Capsule {
            radius: 0.25,
            half_height: 0.75,
        },
    );
    step(&mut e);
    move_to(&mut e, OWNER, 10.);
    step(&mut e);
    record(&mut e, readers, "capsule_pending_crossing", &mut tape)?;
    move_to(&mut e, TARGET, 20.);
    step(&mut e);
    record(
        &mut e,
        readers,
        "moving_target_stationary_capsule",
        &mut tape,
    )?;
    move_to(&mut e, OWNER, -10.);
    move_to(&mut e, TARGET, -20.);
    step(&mut e);
    record(&mut e, readers, "both_moving_relative_crossing", &mut tape)?;
    step(&mut e);
    assert_eq!(events(&e, readers[0]).len(), 3);
    Ok(
        json!({"passed":true,"exact_saved_baseline":true,"next_boundary_delivery":true,"incarnation_safe":true,"tape":tape}),
    )
}
