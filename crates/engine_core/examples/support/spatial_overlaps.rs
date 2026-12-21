//! Engine-only overlap membership and reliable next-boundary delivery proof.
#![allow(dead_code)]
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor, Transform,
    activation::ActivationPlugin,
    messages::{Message, SubscriptionId},
    spatial::{SpatialDimensions, SpatialFilter},
    spatial_overlaps::{
        SPATIAL_OVERLAPS, SpatialOverlapEvent, SpatialOverlapId, SpatialOverlapKind,
        SpatialOverlapPlugin,
    },
    spatial_volumes::{SPATIAL_VOLUME, SpatialVolume, SpatialVolumePlugin, SpatialVolumeShape},
    time::{PausePolicy, TimeDomain, TimePlugin},
};
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const OWNER: &str = "ec000000-0000-4000-8000-000000000001";
pub const TARGET: &str = "ec000000-0000-4000-8000-000000000002";
pub const OTHER: &str = "ec000000-0000-4000-8000-000000000003";
pub const GROUP: &str = "ec000000-0000-4000-8000-000000000004";

pub fn entity(x: f32, radius: f32) -> EntityDef {
    EntityDef {
        label: "Collider-free overlap probe".into(),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: [x, 0., 0.],
                    ..Default::default()
                }),
            ),
            (
                SPATIAL_VOLUME.into(),
                json!(SpatialVolume {
                    offset: [0.; 3],
                    shape: SpatialVolumeShape::Sphere { radius },
                    layers: 1,
                }),
            ),
        ]),
    }
}
pub fn scene() -> Scene {
    let mut scene = engine_legacy::sample_scene();
    scene.id = "ec000000-0000-4000-8000-000000000000".into();
    let mut target = entity(1.5, 0.5);
    target.parent = Some(GROUP.into());
    let mut group = entity(0., 0.);
    group.components.remove(SPATIAL_VOLUME);
    scene.entities = BTreeMap::from([
        (OWNER.into(), entity(0., 1.)),
        (TARGET.into(), target),
        (OTHER.into(), entity(10., 0.5)),
        (GROUP.into(), group),
    ]);
    scene
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.enable_player_controls("pause")?;
    builder.add_plugin(ActivationPlugin)?;
    builder.add_plugin(SpatialVolumePlugin)?;
    builder.add_plugin(TimePlugin {
        domains: vec![TimeDomain {
            name: "independent".into(),
            pause_policy: PausePolicy::Independent,
            scale: 1024,
        }],
    })?;
    builder.add_plugin(SpatialOverlapPlugin::new(SystemDescriptor::new(
        "fixture.overlaps",
    )))?;
    Ok(builder)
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
    edit(e, |world| {
        id = Some(world.subscribe_messages::<SpatialOverlapEvent>(None)?);
        Ok(())
    });
    id.unwrap()
}
pub fn watch(e: &mut Engine, limit: usize) -> SpatialOverlapId {
    let mut id = None;
    edit(e, |world| {
        id = Some(world.watch_spatial_overlaps(
            &world.entity_lifetime(OWNER).unwrap(),
            SpatialDimensions::Xyz,
            SpatialFilter::default(),
            limit,
        )?);
        Ok(())
    });
    id.unwrap()
}
pub fn events(e: &Engine, reader: SubscriptionId) -> Vec<SpatialOverlapEvent> {
    e.world()
        .read_messages::<SpatialOverlapEvent>(reader, 128)
        .unwrap()
        .into_iter()
        .map(|delivery| delivery.payload)
        .collect()
}
pub fn acknowledge(e: &mut Engine, reader: SubscriptionId) {
    edit(e, |world| {
        if let Some(last) = world
            .read_messages::<SpatialOverlapEvent>(reader, 128)?
            .last()
        {
            world.acknowledge_messages::<SpatialOverlapEvent>(reader, last.sequence)?;
        }
        Ok(())
    });
}
fn observe(e: &Engine, watch: SpatialOverlapId, readers: [SubscriptionId; 2]) -> Value {
    json!({
        "membership":e.world().spatial_overlap_members(watch).ok(),
        "watches":e.world().resource_json(SPATIAL_OVERLAPS).unwrap(),
        "channel":e.world().resource_json(SpatialOverlapEvent::NAME).unwrap(),
        "readers":[events(e,readers[0]),events(e,readers[1])],
    })
}
fn record(
    e: &mut Engine,
    watch: SpatialOverlapId,
    readers: [SubscriptionId; 2],
    label: &str,
    tape: &mut Vec<Value>,
) -> Result<(), String> {
    let checkpoint = e.checkpoint()?;
    let snapshot = e.snapshot()?;
    let observation = observe(e, watch, readers);
    let mut restored = builder()?.restore_checkpoint(
        scene(),
        serde_json::from_value(json!(checkpoint)).map_err(|e| e.to_string())?,
    )?;
    assert_eq!(checkpoint, restored.checkpoint()?);
    assert_eq!(snapshot, restored.snapshot()?);
    assert_eq!(observation, observe(&restored, watch, readers));
    let mut continuation = vec![];
    for _ in 0..4 {
        e.step(InputState::default())?;
        restored.step(InputState::default())?;
        assert_eq!(e.checkpoint()?, restored.checkpoint()?);
        assert_eq!(e.snapshot()?, restored.snapshot()?);
        assert_eq!(
            observe(e, watch, readers),
            observe(&restored, watch, readers)
        );
        continuation.push(json!({
            "checkpoint":e.checkpoint()?, "snapshot":e.snapshot()?,
            "observation":observe(e,watch,readers),
        }));
    }
    tape.push(
        json!({"label":label,"checkpoint":checkpoint,"snapshot":snapshot,
        "observation":observation,"continuation":continuation}),
    );
    e.restore(checkpoint)?;
    Ok(())
}
pub fn run() -> Result<Value, String> {
    let mut e = engine();
    let readers = [subscribe(&mut e), subscribe(&mut e)];
    let watch = watch(&mut e, 8);
    let mut tape = vec![];
    record(
        &mut e,
        watch,
        readers,
        "registered_without_sampling",
        &mut tape,
    )?;
    step(&mut e);
    assert!(events(&e, readers[0]).is_empty());
    assert_eq!(e.world().spatial_overlap_members(watch)?.len(), 1);
    record(
        &mut e,
        watch,
        readers,
        "member_and_pending_enter",
        &mut tape,
    )?;
    step(&mut e);
    assert!(matches!(
        events(&e, readers[0])[0].kind,
        SpatialOverlapKind::Enter
    ));
    acknowledge(&mut e, readers[0]);
    record(
        &mut e,
        watch,
        readers,
        "independent_reader_cursors",
        &mut tape,
    )?;
    // The saved membership deliberately differs from current geometry until a
    // real sample. Restore must retain it instead of manufacturing new enters.
    edit(&mut e, |w| {
        w.get_mut::<Transform>(TARGET).unwrap().translation[0] = 6.;
        Ok(())
    });
    record(
        &mut e,
        watch,
        readers,
        "edited_geometry_saved_old_baseline",
        &mut tape,
    )?;
    e.set_player_paused(true)?;
    let frozen = e.world().resource_json(SPATIAL_OVERLAPS)?;
    let tick = e.tick();
    step(&mut e);
    assert_eq!(tick, e.tick());
    assert_eq!(frozen, e.world().resource_json(SPATIAL_OVERLAPS)?);
    record(
        &mut e,
        watch,
        readers,
        "paused_independent_message_boundaries",
        &mut tape,
    )?;
    e.set_player_paused(false)?;
    step(&mut e);
    assert!(e.world().spatial_overlap_members(watch)?.is_empty());
    record(&mut e, watch, readers, "pending_exit", &mut tape)?;
    step(&mut e);
    let old = e.world().entity_lifetime(TARGET).unwrap();
    edit(&mut e, |w| {
        w.despawn(TARGET)?;
        w.spawn(TARGET, entity(1., 0.5))?;
        Ok(())
    });
    step(&mut e);
    assert_ne!(e.world().spatial_overlap_members(watch)?[0], old);
    record(
        &mut e,
        watch,
        readers,
        "recycled_target_new_incarnation",
        &mut tape,
    )?;
    let owner = e.world().entity_lifetime(OWNER).unwrap();
    edit(&mut e, |w| {
        w.despawn(OWNER)?;
        w.spawn(OWNER, entity(0., 1.))?;
        Ok(())
    });
    assert_ne!(e.world().entity_lifetime(OWNER).unwrap(), owner);
    record(
        &mut e,
        watch,
        readers,
        "expired_owner_pending_final_exit",
        &mut tape,
    )?;
    step(&mut e);
    assert!(e.world().spatial_overlap_members(watch).is_err());
    record(&mut e, watch, readers, "expired_owner_cancelled", &mut tape)?;
    Ok(json!({"passed":true,"exact_saved_membership":true,
        "next_boundary_delivery":true,"incarnation_safe":true,"tape":tape}))
}
