//! Engine-only composition proof for checked access, mutation journals, live
//! relationships and collider-free spatial queries. No project or device state.
use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor, Transform,
    change_tracking::{ChangeKind, ChangeTrackingPlugin},
    relationships::{RELATIONSHIPS, Relationship, RelationshipConfig, RelationshipDeletePolicy},
    spatial::{
        SPATIAL_ANCHOR, SpatialAnchor, SpatialDimensions, SpatialFilter, SpatialIndex,
        SpatialPlugin,
    },
};
use engine_model::{EntityDef, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const ROOT: &str = "da000000-0000-4000-8000-000000000001";
pub const CHILD: &str = "da000000-0000-4000-8000-000000000002";
pub const OTHER: &str = "da000000-0000-4000-8000-000000000003";
pub const COUNTS: &str = "fixture.data_counts@1";
pub struct Follows;
impl Relationship for Follows {
    const NAME: &'static str = "fixture.data_follows@1";
}
pub struct Required;
impl Relationship for Required {
    const NAME: &'static str = "fixture.data_required@1";
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Counts {
    pub steps: u32,
}

pub fn entity(parent: Option<&str>, x: f32, anchor: bool) -> EntityDef {
    let mut components = BTreeMap::from([(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [x, 0., 0.],
            ..Default::default()
        }),
    )]);
    if anchor {
        components.insert(
            SPATIAL_ANCHOR.into(),
            json!(SpatialAnchor {
                offset: [1., 0., 0.],
                layers: 1
            }),
        );
    }
    EntityDef {
        label: "Data primitive probe".into(),
        parent: parent.map(str::to_owned),
        components,
    }
}
pub fn scene() -> Scene {
    Scene {
        schema_version: 1,
        id: "da000000-0000-4000-8000-000000000000".into(),
        label: "Data primitives".into(),
        entities: BTreeMap::from([
            (ROOT.into(), entity(None, 4., false)),
            (CHILD.into(), entity(Some(ROOT), 2., true)),
            (OTHER.into(), entity(None, -2., true)),
        ]),
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.add_plugin(ChangeTrackingPlugin::default())?;
    b.add_plugin(SpatialPlugin)?;
    b.register_relationship::<Follows>(RelationshipConfig::default())?;
    b.register_relationship::<Required>(RelationshipConfig {
        on_target_delete: RelationshipDeletePolicy::Reject,
        ..Default::default()
    })?;
    b.register_resource(COUNTS, Counts::default(), |c| {
        if c.steps > 4096 {
            Err("Fixture step bound exceeded".into())
        } else {
            Ok(())
        }
    })?;
    b.add_checked_system(
        SystemDescriptor::new("fixture.data_move")
            .writes("engine.transform3d@1")
            .writes(COUNTS),
        |w, _| {
            w.get_mut::<Transform>(ROOT)?
                .ok_or("Missing parent")?
                .translation[0] += 0.5;
            w.resource_mut::<Counts>()?.ok_or("Missing counts")?.steps += 1;
            Ok(())
        },
    )?;
    Ok(b)
}
pub fn edit(
    e: &mut Engine,
    f: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
) -> Result<(), String> {
    *e = e.edited_candidate(f)?;
    Ok(())
}
pub fn observe(e: &Engine) -> Result<Value, String> {
    let world = e.world();
    let child = world.entity_lifetime(CHILD).ok_or("Missing child")?;
    let index = SpatialIndex::sample(world, SpatialDimensions::Xyz)?;
    let points = index.radius([0.; 3], 100., SpatialFilter::default(), 8)?;
    let nearest = index.nearest([0.; 3], 100., SpatialFilter::default(), 1)?;
    let child_point = points
        .iter()
        .find(|p| p.owner == child)
        .ok_or("Missing child point")?;
    assert_eq!(
        child_point.position,
        [
            world.get::<Transform>(ROOT).unwrap().translation[0] + 3.,
            0.,
            0.
        ]
    );
    let xy = SpatialIndex::sample(world, SpatialDimensions::Xy)?;
    let box_hits = xy.aabb([-100.; 3], [100.; 3], SpatialFilter::default(), 8)?;
    Ok(json!({
        "steps":world.resource::<Counts>().unwrap().steps,
        "fast":world.read_change_cursor("fast").map_err(|e| e.to_string())?,
        "slow":world.read_change_cursor("slow").map_err(|e| e.to_string())?,
        "follows":world.relationships::<Follows>()?, "required":world.relationships::<Required>()?,
        "targets":world.relationship_targets::<Follows>(&child)?,
        "radius_xyz":points,"aabb_xy":box_hits,"nearest_xyz":nearest,
    }))
}
fn acknowledge_fast(e: &mut Engine) -> Result<(), String> {
    edit(e, |w| {
        let through = w
            .read_change_cursor("fast")
            .map_err(|e| e.to_string())?
            .through_revision;
        w.acknowledge_changes("fast", through)
            .map_err(|e| e.to_string())
    })
}
fn record(e: &mut Engine, label: &str, tape: &mut Vec<Value>) -> Result<(), String> {
    let checkpoint = e.checkpoint()?;
    let snapshot = e.snapshot()?;
    let observation = observe(e)?;
    let mut restored = builder()?.restore_checkpoint(
        scene(),
        serde_json::from_value(json!(checkpoint)).map_err(|e| e.to_string())?,
    )?;
    assert_eq!(checkpoint, restored.checkpoint()?);
    assert_eq!(snapshot, restored.snapshot()?);
    assert_eq!(observation, observe(&restored)?);
    let mut continuation = vec![];
    for n in 0..4 {
        e.step(InputState::default())?;
        restored.step(InputState::default())?;
        if n % 2 == 1 {
            acknowledge_fast(e)?;
            acknowledge_fast(&mut restored)?;
        }
        assert_eq!(e.checkpoint()?, restored.checkpoint()?);
        assert_eq!(e.snapshot()?, restored.snapshot()?);
        assert_eq!(observe(e)?, observe(&restored)?);
        continuation.push(json!({"checkpoint":e.checkpoint()?,"snapshot":e.snapshot()?,"observation":observe(e)?}));
    }
    tape.push(json!({"label":label,"checkpoint":checkpoint,"snapshot":snapshot,"observation":observation,"continuation":continuation}));
    e.restore(checkpoint)?;
    Ok(())
}
pub fn run() -> Result<Value, String> {
    let mut e = builder()?.build(scene(), 7)?;
    edit(&mut e, |w| {
        w.subscribe_changes("fast")?;
        w.subscribe_changes("slow")?;
        w.add_relationship::<Follows>(
            &w.entity_lifetime(CHILD).unwrap(),
            &w.entity_lifetime(OTHER).unwrap(),
        )?;
        w.add_relationship::<Required>(
            &w.entity_lifetime(ROOT).unwrap(),
            &w.entity_lifetime(CHILD).unwrap(),
        )?;
        Ok(())
    })?;
    let mut tape = vec![];
    record(&mut e, "linked_and_indexed", &mut tape)?;
    e.advance(3, InputState::default())?;
    acknowledge_fast(&mut e)?;
    let retained = e.world().read_change_cursor("slow").unwrap();
    assert!(retained.records.iter().any(|r| matches!(&r.change,
        ChangeKind::ResourceChanged { resource } if resource == RELATIONSHIPS)));
    assert!(retained.records.iter().any(|r| matches!(&r.change,
        ChangeKind::ResourceChanged { resource } if resource == COUNTS)));
    assert!(
        retained
            .records
            .iter()
            .any(|r| r.entity_id.as_deref() == Some(CHILD)
                && matches!(r.change, ChangeKind::WorldTransformInvalidated))
    );
    assert!(
        e.world()
            .read_change_cursor("fast")
            .unwrap()
            .records
            .is_empty()
    );
    assert!(
        !e.world()
            .read_change_cursor("slow")
            .unwrap()
            .records
            .is_empty()
    );
    record(
        &mut e,
        "checked_parent_movement_independent_cursors",
        &mut tape,
    )?;
    let before = e.checkpoint()?;
    edit(&mut e, |w| {
        assert!(w.despawn(CHILD).is_err());
        Ok(())
    })?;
    assert_eq!(before, e.checkpoint()?);
    record(
        &mut e,
        "rejected_deletion_preserves_complete_state",
        &mut tape,
    )?;
    let old_other = e.world().entity_lifetime(OTHER).unwrap();
    edit(&mut e, |w| {
        w.remove_relationship::<Required>(
            &w.entity_lifetime(ROOT).unwrap(),
            &w.entity_lifetime(CHILD).unwrap(),
        )?;
        w.despawn(OTHER)?;
        assert!(w.relationships::<Follows>()?.is_empty());
        w.spawn(OTHER, entity(None, -2., true))?;
        assert!(
            w.add_relationship::<Follows>(&w.entity_lifetime(CHILD).unwrap(), &old_other)
                .is_err()
        );
        assert!(
            w.relationship_sources::<Follows>(&w.entity_lifetime(OTHER).unwrap())?
                .is_empty()
        );
        Ok(())
    })?;
    record(
        &mut e,
        "drop_edges_and_recreate_without_resurrection",
        &mut tape,
    )?;
    // This separate callback deliberately ignores its denied Result. The sticky
    // access failure must quarantine the run without changing the target value.
    let mut denied = builder()?;
    denied.add_checked_system(SystemDescriptor::new("fixture.bad_access"), |w, _| {
        let _ignored = w.get_mut::<Transform>(ROOT);
        Ok(())
    })?;
    let mut denied = denied.build(scene(), 7)?;
    let error = denied
        .step(InputState::default())
        .expect_err("Undeclared access must fail");
    assert!(error.contains("undeclared write"));
    assert!(denied.checkpoint().is_err());
    Ok(
        json!({"passed":true,"catalog":e.catalog(),"tape":tape,"negative_access":{"error":error,"faulted":true}}),
    )
}
