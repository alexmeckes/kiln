#[allow(dead_code)]
#[path = "../examples/support/swept_triggers.rs"]
mod fixture;
use engine_core::{
    InputState, Transform,
    messages::{MAX_MESSAGES, Message},
    spatial_volumes::{SpatialVolume, SpatialVolumeShape},
    swept_triggers::{SWEPT_TRIGGERS, SweptTriggerEvent, SweptTriggerShape},
};
use fixture::*;

fn sphere() -> SweptTriggerShape {
    SweptTriggerShape::Sphere { radius: 0.25 }
}
fn crossing(
    shape: SweptTriggerShape,
    source_start: f32,
    source_end: f32,
    target_start: f32,
    target_end: f32,
    y: f32,
) -> Vec<SweptTriggerEvent> {
    let mut e = engine();
    let reader = subscribe(&mut e);
    move_to(&mut e, OWNER, source_start);
    move_to(&mut e, TARGET, target_start);
    edit(&mut e, |w| {
        w.get_mut::<Transform>(OWNER).unwrap().translation[1] = y;
        Ok(())
    });
    watch(&mut e, shape);
    step(&mut e);
    move_to(&mut e, OWNER, source_end);
    move_to(&mut e, TARGET, target_end);
    step(&mut e);
    step(&mut e);
    events(&e, reader)
}
#[test]
fn fast_sphere_and_capsule_cross_thin_box_with_interior_interval() {
    for shape in [
        sphere(),
        SweptTriggerShape::Capsule {
            radius: 0.25,
            half_height: 0.75,
        },
    ] {
        let hits = crossing(shape, -100., 100., 0., 0., 0.);
        assert_eq!(hits.len(), 1);
        let h = &hits[0];
        assert!((h.enter_fraction - 0.4985).abs() < 1e-6);
        assert!((h.exit_fraction - 0.5015).abs() < 1e-6);
        assert!(!h.started_inside && !h.ended_inside);
        assert!(!h.sampled_only);
    }
}
#[test]
fn moving_target_and_relative_moving_pair_cross_without_endpoint_overlap() {
    for (a, b, c, d) in [(0., 0., -10., 10.), (-10., 10., 10., -10.)] {
        let hits = crossing(sphere(), a, b, c, d, 0.);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].enter_fraction < 0.5 && hits[0].exit_fraction > 0.5);
    }
}
#[test]
fn inclusive_grazing_hits_and_nearby_miss_remains_empty() {
    assert_eq!(crossing(sphere(), -10., 10., 0., 0., 2.25).len(), 1);
    assert!(crossing(sphere(), -10., 10., 0., 0., 2.251).is_empty());
}
#[test]
fn registration_and_reset_are_endpoint_observations_without_teleport_bridge() {
    let mut e = engine();
    let r = subscribe(&mut e);
    let id = watch(&mut e, sphere());
    move_to(&mut e, OWNER, 10.);
    step(&mut e);
    step(&mut e);
    assert!(events(&e, r).is_empty());
    move_to(&mut e, OWNER, -10.);
    edit(&mut e, |w| w.reset_swept_trigger(id));
    step(&mut e);
    step(&mut e);
    assert!(events(&e, r).is_empty());
    move_to(&mut e, OWNER, 0.);
    edit(&mut e, |w| w.reset_swept_trigger(id));
    step(&mut e);
    step(&mut e);
    let hits = events(&e, r);
    assert!(!hits.is_empty());
    assert_eq!(hits[0].enter_fraction, 1.);
    assert_eq!(hits[0].exit_fraction, 1.);
    assert!(hits[0].ended_inside);
}
#[test]
fn initial_overlap_is_observed_then_departure_interval_starts_inside() {
    let mut e = engine();
    let r = subscribe(&mut e);
    move_to(&mut e, OWNER, 0.);
    watch(&mut e, sphere());
    step(&mut e);
    move_to(&mut e, OWNER, 10.);
    step(&mut e);
    step(&mut e);
    let hits = events(&e, r);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].enter_fraction, 1.);
    assert!(hits[0].ended_inside);
    assert!(hits[1].started_inside && !hits[1].ended_inside);
    assert_eq!(hits[1].enter_fraction, 0.);
    assert!((hits[1].exit_fraction - 0.03).abs() < 1e-6);
}
#[test]
fn recreated_target_and_expired_source_never_inherit_old_sweep() {
    let mut e = engine();
    let r = subscribe(&mut e);
    watch(&mut e, sphere());
    step(&mut e);
    edit(&mut e, |w| {
        w.despawn(TARGET)?;
        w.spawn(TARGET, target(-20.))?;
        Ok(())
    });
    step(&mut e);
    step(&mut e);
    assert!(events(&e, r).is_empty());
    edit(&mut e, |w| {
        w.despawn(OWNER)?;
        w.spawn(OWNER, entity(10.))?;
        Ok(())
    });
    step(&mut e);
    step(&mut e);
    assert!(events(&e, r).is_empty());
}
#[test]
fn paused_sampling_preserves_baseline_and_pending_hit_still_delivers() {
    let mut e = engine();
    let r = subscribe(&mut e);
    watch(&mut e, sphere());
    step(&mut e);
    move_to(&mut e, OWNER, 10.);
    step(&mut e);
    e.set_player_paused(true).unwrap();
    let baseline = e.world().resource_json(SWEPT_TRIGGERS).unwrap();
    step(&mut e);
    assert_eq!(baseline, e.world().resource_json(SWEPT_TRIGGERS).unwrap());
    assert_eq!(events(&e, r).len(), 1);
}
#[test]
fn cancellation_preserves_pending_interval_but_stops_future_samples() {
    let mut e = engine();
    let r = subscribe(&mut e);
    let id = watch(&mut e, sphere());
    step(&mut e);
    move_to(&mut e, OWNER, 10.);
    step(&mut e);
    edit(&mut e, |w| {
        assert!(w.cancel_swept_trigger(id));
        Ok(())
    });
    move_to(&mut e, OWNER, -10.);
    step(&mut e);
    step(&mut e);
    assert_eq!(events(&e, r).len(), 1);
}
#[test]
fn retained_channel_overflow_leaves_complete_previous_baseline_and_no_prefix() {
    let mut e = engine();
    let r = subscribe(&mut e);
    watch(&mut e, sphere());
    step(&mut e);
    move_to(&mut e, OWNER, 10.);
    step(&mut e);
    step(&mut e);
    let payload = events(&e, r)[0].clone();
    acknowledge(&mut e, r);
    edit(&mut e, |w| {
        for _ in 0..MAX_MESSAGES {
            w.publish_message(payload.clone())?;
        }
        Ok(())
    });
    move_to(&mut e, OWNER, -10.);
    let state = e.world().resource_json(SWEPT_TRIGGERS).unwrap();
    let channel = e.world().resource_json(SweptTriggerEvent::NAME).unwrap();
    assert!(e.step(InputState::default()).is_err());
    assert_eq!(state, e.world().resource_json(SWEPT_TRIGGERS).unwrap());
    let after = e.world().resource_json(SweptTriggerEvent::NAME).unwrap();
    assert_eq!(channel["messages"], after["messages"]);
    assert_eq!(channel["serial"], after["serial"]);
}
#[test]
fn nontranslation_shape_change_does_not_bridge_old_target_geometry() {
    let mut e = engine();
    let r = subscribe(&mut e);
    watch(&mut e, sphere());
    step(&mut e);
    edit(&mut e, |w| {
        w.get_mut::<SpatialVolume>(TARGET).unwrap().shape =
            SpatialVolumeShape::Sphere { radius: 0.1 };
        w.get_mut::<Transform>(TARGET).unwrap().translation[0] = -20.;
        Ok(())
    });
    step(&mut e);
    step(&mut e);
    assert!(events(&e, r).is_empty());
}
#[test]
fn complete_interval_burst_overflow_is_atomic_across_all_targets() {
    let mut source = scene();
    for n in 1..=128u128 {
        source
            .entities
            .insert(uuid::Uuid::from_u128(n).to_string(), target(0.));
    }
    let mut e = builder().unwrap().build(source, 7).unwrap();
    subscribe(&mut e);
    watch(&mut e, sphere());
    step(&mut e);
    move_to(&mut e, OWNER, 10.);
    let state = e.world().resource_json(SWEPT_TRIGGERS).unwrap();
    let channel = e.world().resource_json(SweptTriggerEvent::NAME).unwrap();
    assert!(e.step(InputState::default()).is_err());
    assert_eq!(state, e.world().resource_json(SWEPT_TRIGGERS).unwrap());
    let after = e.world().resource_json(SweptTriggerEvent::NAME).unwrap();
    assert_eq!(channel["messages"], after["messages"]);
    assert_eq!(channel["serial"], after["serial"]);
}
#[test]
fn source_teleport_and_global_target_history_reset_suppress_artificial_crossings() {
    let mut e = engine();
    let r = subscribe(&mut e);
    watch(&mut e, sphere());
    step(&mut e);
    move_to(&mut e, TARGET, -20.);
    edit(&mut e, |w| w.reset_swept_trigger_history());
    step(&mut e);
    step(&mut e);
    assert!(events(&e, r).is_empty());
}
#[test]
fn absent_reader_rejects_crossing_without_advancing_historical_baseline() {
    let mut e = engine();
    watch(&mut e, sphere());
    step(&mut e);
    move_to(&mut e, OWNER, 10.);
    let baseline = e.world().resource_json(SWEPT_TRIGGERS).unwrap();
    assert!(e.step(InputState::default()).is_err());
    assert_eq!(baseline, e.world().resource_json(SWEPT_TRIGGERS).unwrap());
}
#[test]
fn stale_geometry_checkpoint_preserves_original_motion_segment_and_pending_delivery() {
    let mut e = engine();
    let r = subscribe(&mut e);
    watch(&mut e, sphere());
    step(&mut e);
    move_to(&mut e, OWNER, 10.);
    let checkpoint = e.checkpoint().unwrap();
    let mut restored = builder()
        .unwrap()
        .restore_checkpoint(scene(), checkpoint.clone())
        .unwrap();
    assert_eq!(checkpoint, restored.checkpoint().unwrap());
    step(&mut e);
    step(&mut restored);
    assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    assert!(events(&restored, r).is_empty());
    let pending = restored.checkpoint().unwrap();
    let mut pending_restored = builder()
        .unwrap()
        .restore_checkpoint(scene(), pending.clone())
        .unwrap();
    assert_eq!(pending, pending_restored.checkpoint().unwrap());
    step(&mut restored);
    step(&mut pending_restored);
    assert_eq!(
        restored.checkpoint().unwrap(),
        pending_restored.checkpoint().unwrap()
    );
    let hits = events(&pending_restored, r);
    assert_eq!(hits.len(), 1);
    assert!(hits[0].enter_fraction < 0.5 && hits[0].exit_fraction > 0.5);
}
#[test]
fn xy_projects_crossing_while_xyz_retains_out_of_plane_separation() {
    use engine_core::{
        spatial::{SpatialDimensions, SpatialFilter},
        swept_triggers::SweptTriggerQuery,
    };
    let mut e = engine();
    let r = subscribe(&mut e);
    let xyz = watch(&mut e, sphere());
    let mut xy = None;
    edit(&mut e, |w| {
        w.get_mut::<Transform>(TARGET).unwrap().translation[2] = 100.;
        xy = Some(w.watch_swept_trigger(
            &w.entity_lifetime(OWNER).unwrap(),
            SpatialDimensions::Xy,
            SweptTriggerQuery {
                offset: [0.; 3],
                shape: sphere(),
            },
            SpatialFilter::default(),
        )?);
        Ok(())
    });
    step(&mut e);
    move_to(&mut e, OWNER, 10.);
    step(&mut e);
    step(&mut e);
    let hits = events(&e, r);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].watch, xy.unwrap());
    assert_ne!(hits[0].watch, xyz);
    assert!(hits[0].enter_fraction < 0.5 && hits[0].exit_fraction > 0.5);
}
#[test]
fn narrowphase_work_overflow_rejects_complete_sample_even_without_any_hits() {
    use engine_core::spatial_volumes::SPATIAL_VOLUME;
    use serde_json::json;
    let mut source = scene();
    source.entities.remove(TARGET);
    source
        .entities
        .get_mut(OWNER)
        .unwrap()
        .components
        .insert("engine.transform3d@1".into(), json!(Transform::default()));
    let ids: Vec<_> = (1..=65u128)
        .map(|n| uuid::Uuid::from_u128(n).to_string())
        .collect();
    for id in &ids {
        let mut t = target(20.);
        t.components.insert(
            "engine.transform3d@1".into(),
            json!(Transform {
                translation: [20., 0.4, 0.],
                ..Default::default()
            }),
        );
        t.components.insert(
            SPATIAL_VOLUME.into(),
            json!(SpatialVolume {
                offset: [0.; 3],
                shape: SpatialVolumeShape::Sphere { radius: 0.25 },
                layers: 1
            }),
        );
        source.entities.insert(id.clone(), t);
    }
    let mut e = builder().unwrap().build(source, 7).unwrap();
    subscribe(&mut e);
    for _ in 0..64 {
        watch(&mut e, sphere());
    }
    step(&mut e);
    edit(&mut e, |w| {
        for id in &ids {
            w.get_mut::<Transform>(id).unwrap().translation[0] = 0.4;
        }
        Ok(())
    });
    let state = e.world().resource_json(SWEPT_TRIGGERS).unwrap();
    let channel = e.world().resource_json(SweptTriggerEvent::NAME).unwrap();
    let error = e.step(InputState::default()).unwrap_err();
    assert!(
        error.to_lowercase().contains("pair") || error.to_lowercase().contains("work"),
        "{error}"
    );
    assert_eq!(state, e.world().resource_json(SWEPT_TRIGGERS).unwrap());
    let after = e.world().resource_json(SweptTriggerEvent::NAME).unwrap();
    assert_eq!(channel["messages"], after["messages"]);
    assert_eq!(channel["serial"], after["serial"]);
}
#[test]
fn malformed_saved_event_flags_and_baseline_shape_are_rejected_atomically() {
    use serde_json::json;
    let mut e = engine();
    subscribe(&mut e);
    watch(&mut e, sphere());
    step(&mut e);
    move_to(&mut e, OWNER, 10.);
    step(&mut e);
    let checkpoint = e.checkpoint().unwrap();
    let channel = e.world().resource_json(SweptTriggerEvent::NAME).unwrap();
    for mutation in 0..5 {
        let mut bad = channel.clone();
        let event = &mut bad["messages"][0]["payload"];
        match mutation {
            0 => event["sampled_only"] = json!(true),
            1 => event["enter_fraction"] = json!(-0.1),
            2 => event["target"]["generation"] = json!(1_000_000),
            3 => event["started_inside"] = json!(true),
            _ => event["ended_inside"] = json!(true),
        }
        assert!(
            e.replace_resources([(SweptTriggerEvent::NAME.into(), bad)].into())
                .is_err()
        );
        assert_eq!(checkpoint, e.checkpoint().unwrap());
    }
    let mut bad = e.world().resource_json(SWEPT_TRIGGERS).unwrap();
    bad["watches"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .next()
        .unwrap()["query"]["shape"]["radius"] = json!(-1.);
    assert!(
        e.replace_resources([(SWEPT_TRIGGERS.into(), bad)].into())
            .is_err()
    );
    assert_eq!(checkpoint, e.checkpoint().unwrap());
}
#[test]
fn xy_rejects_out_of_plane_source_rotation_without_partial_baseline() {
    use engine_core::{
        spatial::{SpatialDimensions, SpatialFilter},
        swept_triggers::SweptTriggerQuery,
    };
    let mut e = engine();
    subscribe(&mut e);
    edit(&mut e, |w| {
        w.watch_swept_trigger(
            &w.entity_lifetime(OWNER).unwrap(),
            SpatialDimensions::Xy,
            SweptTriggerQuery {
                offset: [0.; 3],
                shape: sphere(),
            },
            SpatialFilter::default(),
        )?;
        Ok(())
    });
    step(&mut e);
    edit(&mut e, |w| {
        w.get_mut::<Transform>(OWNER).unwrap().rotation =
            glam::Quat::from_rotation_x(0.2).to_array();
        Ok(())
    });
    let baseline = e.world().resource_json(SWEPT_TRIGGERS).unwrap();
    let error = e.step(InputState::default()).unwrap_err();
    assert!(error.contains("planar"), "{error}");
    assert_eq!(baseline, e.world().resource_json(SWEPT_TRIGGERS).unwrap());
}
