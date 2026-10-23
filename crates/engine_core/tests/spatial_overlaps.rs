#[allow(dead_code)]
#[path = "../examples/support/spatial_overlaps.rs"]
mod fixture;
use engine_core::{
    InputState, SystemDescriptor, Transform,
    messages::{MAX_MESSAGES, Message},
    processing::ProcessMode,
    spatial::{SpatialDimensions, SpatialFilter},
    spatial_overlaps::{
        SPATIAL_OVERLAPS, SpatialOverlapEvent, SpatialOverlapKind, SpatialOverlapPlugin,
    },
    spatial_volumes::{SPATIAL_VOLUME, SpatialVolume, SpatialVolumeShape},
};
use fixture::*;
use serde_json::json;

fn members(
    e: &engine_core::Engine,
    id: engine_core::spatial_overlaps::SpatialOverlapId,
) -> Vec<String> {
    e.world()
        .spatial_overlap_members(id)
        .unwrap()
        .iter()
        .map(|m| m.entity_id.clone())
        .collect()
}

#[test]
fn registration_and_zero_time_edits_never_sample_and_first_enter_is_next_boundary() {
    let mut e = engine();
    let reader = subscribe(&mut e);
    let id = watch(&mut e, 8);
    assert!(members(&e, id).is_empty());
    let baseline = e.world().resource_json(SPATIAL_OVERLAPS).unwrap();
    edit(&mut e, |w| {
        w.get_mut::<Transform>(TARGET).unwrap().translation[0] = 1.;
        Ok(())
    });
    assert_eq!(baseline, e.world().resource_json(SPATIAL_OVERLAPS).unwrap());
    assert!(events(&e, reader).is_empty());
    step(&mut e);
    assert_eq!(members(&e, id), [TARGET]);
    assert!(events(&e, reader).is_empty());
    step(&mut e);
    let deliveries = events(&e, reader);
    assert_eq!(deliveries.len(), 1);
    assert!(matches!(deliveries[0].kind, SpatialOverlapKind::Enter));
    assert_eq!(
        deliveries[0].owner,
        e.world().entity_lifetime(OWNER).unwrap()
    );
    assert_eq!(
        deliveries[0].target,
        e.world().entity_lifetime(TARGET).unwrap()
    );
    for _ in 0..3 {
        step(&mut e);
    }
    assert_eq!(
        events(&e, reader).len(),
        1,
        "stable membership cannot emit another enter"
    );
}

#[test]
fn target_motion_owner_motion_shape_layers_and_filter_each_change_membership() {
    let mut e = engine();
    let reader = subscribe(&mut e);
    let id = watch(&mut e, 8);
    step(&mut e);
    step(&mut e);
    acknowledge(&mut e, reader);
    edit(&mut e, |w| {
        w.get_mut::<Transform>(TARGET).unwrap().translation[0] = 6.;
        Ok(())
    });
    step(&mut e);
    assert!(members(&e, id).is_empty());
    step(&mut e);
    assert!(matches!(
        events(&e, reader)[0].kind,
        SpatialOverlapKind::Exit
    ));
    acknowledge(&mut e, reader);
    edit(&mut e, |w| {
        w.get_mut::<Transform>(OWNER).unwrap().translation[0] = 4.5;
        Ok(())
    });
    step(&mut e);
    assert_eq!(members(&e, id), [TARGET]);
    edit(&mut e, |w| {
        w.get_mut::<SpatialVolume>(OWNER).unwrap().shape =
            SpatialVolumeShape::Sphere { radius: 0.1 };
        Ok(())
    });
    step(&mut e);
    assert!(members(&e, id).is_empty());
    edit(&mut e, |w| {
        w.get_mut::<SpatialVolume>(TARGET).unwrap().shape =
            SpatialVolumeShape::Sphere { radius: 2. };
        w.get_mut::<SpatialVolume>(TARGET).unwrap().layers = 2;
        w.update_spatial_overlap_filter(
            id,
            SpatialFilter {
                layers: 1,
                active_only: true,
            },
        )
    });
    step(&mut e);
    assert!(members(&e, id).is_empty());
    edit(&mut e, |w| {
        w.update_spatial_overlap_filter(
            id,
            SpatialFilter {
                layers: 2,
                active_only: true,
            },
        )
    });
    step(&mut e);
    assert_eq!(members(&e, id), [TARGET]);
    edit(&mut e, |w| {
        w.update_spatial_overlap_filter(
            id,
            SpatialFilter {
                layers: 0,
                active_only: true,
            },
        )
    });
    step(&mut e);
    assert!(members(&e, id).is_empty());
}

#[test]
fn inherited_target_activation_filter_and_inactive_owner_have_distinct_rules() {
    let mut e = engine();
    subscribe(&mut e);
    let id = watch(&mut e, 8);
    step(&mut e);
    edit(&mut e, |w| w.set_entity_active(GROUP, false));
    step(&mut e);
    assert!(members(&e, id).is_empty());
    edit(&mut e, |w| {
        w.update_spatial_overlap_filter(
            id,
            SpatialFilter {
                layers: 1,
                active_only: false,
            },
        )
    });
    step(&mut e);
    assert_eq!(members(&e, id), [TARGET]);
    edit(&mut e, |w| w.set_entity_active(OWNER, false));
    step(&mut e);
    assert!(
        members(&e, id).is_empty(),
        "inactive owner freezes participation even when targets include inactive entities"
    );
    edit(&mut e, |w| w.set_entity_active(OWNER, true));
    step(&mut e);
    assert_eq!(members(&e, id), [TARGET]);
}

#[test]
fn recycled_target_exits_old_incarnation_before_entering_new_and_owner_expiry_exits() {
    let mut e = engine();
    let reader = subscribe(&mut e);
    let id = watch(&mut e, 8);
    step(&mut e);
    step(&mut e);
    acknowledge(&mut e, reader);
    let old_target = e.world().entity_lifetime(TARGET).unwrap();
    let old_owner = e.world().entity_lifetime(OWNER).unwrap();
    edit(&mut e, |w| {
        w.despawn(TARGET)?;
        w.spawn(TARGET, entity(1., 0.5))?;
        Ok(())
    });
    assert_eq!(
        e.world().spatial_overlap_members(id).unwrap(),
        std::slice::from_ref(&old_target)
    );
    step(&mut e);
    step(&mut e);
    let delta = events(&e, reader);
    assert_eq!(delta.len(), 2);
    assert!(matches!(delta[0].kind, SpatialOverlapKind::Exit));
    assert_eq!(delta[0].target, old_target);
    assert!(matches!(delta[1].kind, SpatialOverlapKind::Enter));
    assert_ne!(delta[1].target, old_target);
    acknowledge(&mut e, reader);
    edit(&mut e, |w| {
        w.despawn(OWNER)?;
        w.spawn(OWNER, entity(0., 1.))?;
        Ok(())
    });
    step(&mut e);
    assert!(e.world().spatial_overlap_members(id).is_err());
    step(&mut e);
    let delta = events(&e, reader);
    assert_eq!(delta.len(), 1);
    assert!(matches!(delta[0].kind, SpatialOverlapKind::Exit));
    assert_eq!(delta[0].owner, old_owner);
    assert_ne!(delta[0].owner, e.world().entity_lifetime(OWNER).unwrap());
}

#[test]
fn removing_owner_volume_exits_without_rebinding_watch_and_reinsertion_enters() {
    let mut e = engine();
    let reader = subscribe(&mut e);
    let id = watch(&mut e, 8);
    step(&mut e);
    edit(&mut e, |w| {
        w.remove_component::<SpatialVolume>(OWNER)?;
        Ok(())
    });
    step(&mut e);
    assert!(members(&e, id).is_empty());
    step(&mut e);
    assert_eq!(events(&e, reader).len(), 2);
    assert!(matches!(
        events(&e, reader)[1].kind,
        SpatialOverlapKind::Exit
    ));
    edit(&mut e, |w| {
        w.insert(
            OWNER,
            SpatialVolume {
                offset: [0.; 3],
                shape: SpatialVolumeShape::Sphere { radius: 1. },
                layers: 1,
            },
        )?;
        Ok(())
    });
    step(&mut e);
    assert_eq!(members(&e, id), [TARGET]);
}

#[test]
fn explicit_cancellation_is_deferred_and_saved_pending_enter_precedes_terminal_exit() {
    let mut e = engine();
    let reader = subscribe(&mut e);
    let id = watch(&mut e, 8);
    step(&mut e);
    edit(&mut e, |w| {
        assert!(w.cancel_spatial_overlap(id));
        Ok(())
    });
    assert_eq!(members(&e, id), [TARGET]);
    let checkpoint = e.checkpoint().unwrap();
    let mut restored = builder()
        .unwrap()
        .restore_checkpoint(scene(), checkpoint.clone())
        .unwrap();
    assert_eq!(checkpoint, restored.checkpoint().unwrap());
    for _ in 0..4 {
        step(&mut e);
        step(&mut restored);
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert!(e.world().spatial_overlap_members(id).is_err());
    let delta = events(&e, reader);
    assert_eq!(delta.len(), 2);
    assert!(matches!(delta[0].kind, SpatialOverlapKind::Enter));
    assert!(matches!(delta[1].kind, SpatialOverlapKind::Exit));
}

#[test]
fn independent_paused_boundaries_deliver_messages_but_do_not_resample() {
    let mut e = engine();
    let reader = subscribe(&mut e);
    let id = watch(&mut e, 8);
    step(&mut e);
    edit(&mut e, |w| {
        w.get_mut::<Transform>(TARGET).unwrap().translation[0] = 100.;
        Ok(())
    });
    let baseline = e.world().resource_json(SPATIAL_OVERLAPS).unwrap();
    e.set_player_paused(true).unwrap();
    let tick = e.tick();
    let clock = e
        .world()
        .domain_clock("independent")
        .unwrap()
        .elapsed_subticks;
    for _ in 0..3 {
        step(&mut e);
    }
    assert_eq!(e.tick(), tick);
    assert!(
        e.world()
            .domain_clock("independent")
            .unwrap()
            .elapsed_subticks
            > clock
    );
    assert_eq!(baseline, e.world().resource_json(SPATIAL_OVERLAPS).unwrap());
    assert_eq!(members(&e, id), [TARGET]);
    assert_eq!(events(&e, reader).len(), 1);
    e.set_player_paused(false).unwrap();
    step(&mut e);
    assert!(members(&e, id).is_empty());
}

#[test]
fn multiple_readers_pause_unsubscribe_and_cursors_are_independent() {
    let mut e = engine();
    let first = subscribe(&mut e);
    let second = subscribe(&mut e);
    watch(&mut e, 8);
    edit(&mut e, |w| {
        w.pause_subscription::<SpatialOverlapEvent>(second, true)
    });
    step(&mut e);
    step(&mut e);
    assert_eq!(events(&e, first).len(), 1);
    assert!(events(&e, second).is_empty());
    acknowledge(&mut e, first);
    edit(&mut e, |w| {
        w.pause_subscription::<SpatialOverlapEvent>(second, false)
    });
    assert_eq!(events(&e, second).len(), 1);
    assert!(events(&e, first).is_empty());
    edit(&mut e, |w| {
        assert!(w.unsubscribe_messages::<SpatialOverlapEvent>(second));
        Ok(())
    });
    let late = subscribe(&mut e);
    assert!(events(&e, late).is_empty());
    edit(&mut e, |w| {
        w.get_mut::<Transform>(TARGET).unwrap().translation[0] = 100.;
        Ok(())
    });
    step(&mut e);
    step(&mut e);
    assert_eq!(events(&e, first).len(), 1);
    assert_eq!(events(&e, late).len(), 1);
}

#[test]
fn retained_channel_overflow_rejects_whole_new_baseline_and_batch() {
    let mut e = engine();
    let reader = subscribe(&mut e);
    let id = watch(&mut e, 8);
    step(&mut e);
    step(&mut e);
    let payload = events(&e, reader)[0].clone();
    acknowledge(&mut e, reader);
    edit(&mut e, |w| {
        for _ in 0..MAX_MESSAGES {
            w.publish_message(payload.clone())?;
        }
        w.get_mut::<Transform>(TARGET).unwrap().translation[0] = 100.;
        Ok(())
    });
    let baseline = e.world().resource_json(SPATIAL_OVERLAPS).unwrap();
    let channel = e.world().resource_json(SpatialOverlapEvent::NAME).unwrap();
    assert!(e.step(InputState::default()).is_err());
    assert_eq!(baseline, e.world().resource_json(SPATIAL_OVERLAPS).unwrap());
    assert_eq!(members(&e, id), [TARGET]);
    let after = e.world().resource_json(SpatialOverlapEvent::NAME).unwrap();
    assert_eq!(channel["messages"], after["messages"]);
    assert_eq!(channel["serial"], after["serial"]);
}

#[test]
fn no_subscribers_and_member_limit_fail_without_partial_membership() {
    let mut e = engine();
    let id = watch(&mut e, 8);
    let baseline = e.world().resource_json(SPATIAL_OVERLAPS).unwrap();
    assert!(e.step(InputState::default()).is_err());
    assert_eq!(baseline, e.world().resource_json(SPATIAL_OVERLAPS).unwrap());
    assert!(members(&e, id).is_empty());
    let mut e = engine();
    subscribe(&mut e);
    let id = watch(&mut e, 1);
    edit(&mut e, |w| {
        w.get_mut::<Transform>(OTHER).unwrap().translation[0] = 1.;
        Ok(())
    });
    let baseline = e.world().resource_json(SPATIAL_OVERLAPS).unwrap();
    assert!(e.step(InputState::default()).is_err());
    assert_eq!(baseline, e.world().resource_json(SPATIAL_OVERLAPS).unwrap());
    assert!(members(&e, id).is_empty());
    assert!(
        e.world().resource_json(SpatialOverlapEvent::NAME).unwrap()["messages"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn malformed_restore_is_atomic_and_pending_membership_is_not_recomputed() {
    let mut e = engine();
    let reader = subscribe(&mut e);
    let id = watch(&mut e, 8);
    step(&mut e);
    edit(&mut e, |w| {
        w.get_mut::<Transform>(TARGET).unwrap().translation[0] = 100.;
        Ok(())
    });
    let checkpoint = e.checkpoint().unwrap();
    let restored = e.restored_candidate(checkpoint.clone()).unwrap();
    assert_eq!(members(&restored, id), [TARGET]);
    assert!(events(&restored, reader).is_empty());
    let mut bad = e.world().resource_json(SPATIAL_OVERLAPS).unwrap();
    bad["unexpected"] = json!(true);
    assert!(
        e.replace_resources([(SPATIAL_OVERLAPS.into(), bad)].into())
            .is_err()
    );
    assert_eq!(checkpoint, e.checkpoint().unwrap());
    let mut bad_channel = e.world().resource_json(SpatialOverlapEvent::NAME).unwrap();
    bad_channel["messages"] = json!([]);
    assert!(
        e.replace_resources([(SpatialOverlapEvent::NAME.into(), bad_channel)].into())
            .is_err()
    );
    assert_eq!(checkpoint, e.checkpoint().unwrap());
}

#[test]
fn source_box_uses_exact_rotated_geometry_and_xy_projection_is_explicit() {
    let mut source = scene();
    source.entities.get_mut(OWNER).unwrap().components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            rotation: glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_4).to_array(),
            ..Default::default()
        }),
    );
    source.entities.get_mut(OWNER).unwrap().components.insert(
        SPATIAL_VOLUME.into(),
        json!(SpatialVolume {
            offset: [0.; 3],
            shape: SpatialVolumeShape::Box {
                half_extents: [3., 0.1, 0.1]
            },
            layers: 1
        }),
    );
    source.entities.get_mut(TARGET).unwrap().components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [2., -2., 0.],
            ..Default::default()
        }),
    );
    let mut e = builder().unwrap().build(source, 7).unwrap();
    subscribe(&mut e);
    let id = watch(&mut e, 8);
    step(&mut e);
    assert!(
        members(&e, id).is_empty(),
        "overlapping AABBs cannot establish shape overlap"
    );
    edit(&mut e, |w| {
        w.get_mut::<Transform>(TARGET).unwrap().translation = [2., 2., 0.];
        Ok(())
    });
    step(&mut e);
    assert_eq!(members(&e, id), [TARGET]);
    let mut e = engine();
    subscribe(&mut e);
    let xyz = watch(&mut e, 8);
    let mut xy = None;
    edit(&mut e, |w| {
        w.get_mut::<Transform>(TARGET).unwrap().translation[2] = 100.;
        xy = Some(w.watch_spatial_overlaps(
            &w.entity_lifetime(OWNER).unwrap(),
            SpatialDimensions::Xy,
            SpatialFilter::default(),
            8,
        )?);
        Ok(())
    });
    step(&mut e);
    assert!(members(&e, xyz).is_empty());
    assert_eq!(members(&e, xy.unwrap()), [TARGET]);
}

#[test]
fn independently_clocked_or_owned_pumps_are_rejected() {
    let mut b = engine_core::EngineBuilder::new();
    b.add_plugin(engine_core::spatial_volumes::SpatialVolumePlugin)
        .unwrap();
    assert!(
        b.add_plugin(SpatialOverlapPlugin::new(
            SystemDescriptor::new("bad.overlaps").in_domain("independent", ProcessMode::Always)
        ))
        .is_err()
    );
    let mut b = engine_core::EngineBuilder::new();
    b.add_plugin(engine_core::spatial_volumes::SpatialVolumePlugin)
        .unwrap();
    assert!(
        b.add_plugin(SpatialOverlapPlugin::new(
            SystemDescriptor::new("bad.overlaps").owned_by(OWNER)
        ))
        .is_err()
    );
}

#[test]
fn malformed_member_order_duplicates_and_future_incarnations_reject_atomically() {
    let mut e = engine();
    subscribe(&mut e);
    watch(&mut e, 8);
    edit(&mut e, |w| {
        w.get_mut::<Transform>(OTHER).unwrap().translation[0] = 1.;
        Ok(())
    });
    step(&mut e);
    let checkpoint = e.checkpoint().unwrap();
    let baseline = e.world().resource_json(SPATIAL_OVERLAPS).unwrap();
    for mutation in 0..4 {
        let mut bad = baseline.clone();
        let watch = bad["watches"]
            .as_object_mut()
            .unwrap()
            .values_mut()
            .next()
            .unwrap();
        match mutation {
            0 => watch["members"].as_array_mut().unwrap().reverse(),
            1 => watch["members"][1] = watch["members"][0].clone(),
            2 => watch["members"][0]["generation"] = json!(1_000_000),
            _ => watch["owner"]["generation"] = json!(1_000_000),
        }
        assert!(
            e.replace_resources([(SPATIAL_OVERLAPS.into(), bad)].into())
                .is_err()
        );
        assert_eq!(checkpoint, e.checkpoint().unwrap());
    }
    let channel = e.world().resource_json(SpatialOverlapEvent::NAME).unwrap();
    for mutation in 0..3 {
        let mut bad = channel.clone();
        let event = &mut bad["messages"][0]["payload"];
        match mutation {
            0 => event["target"]["generation"] = json!(1_000_000),
            1 => event["sample_sequence"] = json!(1_000_000),
            _ => event["watch"]["scene_id"] = json!("ec000000-0000-4000-8000-000000000099"),
        }
        assert!(
            e.replace_resources([(SpatialOverlapEvent::NAME.into(), bad)].into())
                .is_err()
        );
        assert_eq!(checkpoint, e.checkpoint().unwrap());
    }
}

#[test]
fn oversized_delta_burst_fails_before_any_watch_or_event_publication() {
    let mut source = scene();
    for n in 16..80u128 {
        source
            .entities
            .insert(uuid::Uuid::from_u128(n).to_string(), entity(0., 0.1));
    }
    let mut e = builder().unwrap().build(source, 7).unwrap();
    subscribe(&mut e);
    let id = watch(&mut e, 512);
    let second = watch(&mut e, 512);
    let baseline = e.world().resource_json(SPATIAL_OVERLAPS).unwrap();
    assert!(e.step(InputState::default()).is_err());
    assert_eq!(baseline, e.world().resource_json(SPATIAL_OVERLAPS).unwrap());
    assert!(members(&e, id).is_empty());
    assert!(members(&e, second).is_empty());
    let channel = e.world().resource_json(SpatialOverlapEvent::NAME).unwrap();
    assert_eq!(channel["serial"], 0);
    assert!(channel["messages"].as_array().unwrap().is_empty());
}

#[test]
fn rejected_registration_preserves_serial_and_complete_watch_capacity() {
    let mut e = engine();
    edit(&mut e, |w| {
        let owner = w.entity_lifetime(OWNER).unwrap();
        let baseline = w.resource_json(SPATIAL_OVERLAPS)?;
        for limit in [0, 513] {
            assert!(
                w.watch_spatial_overlaps(
                    &owner,
                    SpatialDimensions::Xyz,
                    SpatialFilter::default(),
                    limit
                )
                .is_err()
            );
            assert_eq!(baseline, w.resource_json(SPATIAL_OVERLAPS)?);
        }
        for _ in 0..64 {
            w.watch_spatial_overlaps(&owner, SpatialDimensions::Xyz, SpatialFilter::default(), 8)?;
        }
        let full = w.resource_json(SPATIAL_OVERLAPS)?;
        assert!(
            w.watch_spatial_overlaps(&owner, SpatialDimensions::Xyz, SpatialFilter::default(), 8)
                .is_err()
        );
        assert_eq!(full, w.resource_json(SPATIAL_OVERLAPS)?);
        Ok(())
    });
}

#[test]
fn preview_preserves_unsampled_state_and_ordered_gameplay_pump_observes_movement() {
    let mut preview = builder().unwrap().for_preview().build(scene(), 7).unwrap();
    let reader = subscribe(&mut preview);
    let id = watch(&mut preview, 8);
    let baseline = preview.world().resource_json(SPATIAL_OVERLAPS).unwrap();
    for _ in 0..4 {
        step(&mut preview);
    }
    assert_eq!(
        baseline,
        preview.world().resource_json(SPATIAL_OVERLAPS).unwrap()
    );
    assert!(members(&preview, id).is_empty());
    assert!(events(&preview, reader).is_empty());
    let mut b = builder().unwrap();
    b.add_system(
        SystemDescriptor::new("fixture.move").before("fixture.overlaps"),
        |w, _| {
            w.get_mut::<Transform>(TARGET).unwrap().translation[0] = 100.;
            Ok(())
        },
    )
    .unwrap();
    let mut e = b.build(scene(), 7).unwrap();
    subscribe(&mut e);
    let id = watch(&mut e, 8);
    step(&mut e);
    assert!(members(&e, id).is_empty());
}

#[test]
fn watch_controls_and_events_are_scene_scoped() {
    let mut first = engine();
    let foreign = watch(&mut first, 8);
    let mut other_scene = scene();
    other_scene.id = "ec000000-0000-4000-8000-000000000099".into();
    let mut second = builder().unwrap().build(other_scene, 7).unwrap();
    let own = watch(&mut second, 8);
    assert_ne!(foreign, own);
    edit(&mut second, |w| {
        let baseline = w.resource_json(SPATIAL_OVERLAPS)?;
        assert!(w.spatial_overlap_members(foreign).is_err());
        assert!(
            w.update_spatial_overlap_filter(foreign, SpatialFilter::default())
                .is_err()
        );
        assert!(!w.cancel_spatial_overlap(foreign));
        assert_eq!(baseline, w.resource_json(SPATIAL_OVERLAPS)?);
        Ok(())
    });
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct BatchNotice(i32);
impl Message for BatchNotice {
    const NAME: &'static str = "fixture.batch_notice@1";
    fn validate(&self) -> Result<(), String> {
        if self.0 < 0 {
            Err("Negative notice".into())
        } else {
            Ok(())
        }
    }
}

#[test]
fn public_message_batch_validates_later_payloads_and_capacity_before_any_publication() {
    let mut b = builder().unwrap();
    b.register_message::<BatchNotice>().unwrap();
    let mut e = b.build(scene(), 7).unwrap();
    let mut reader = None;
    edit(&mut e, |w| {
        reader = Some(w.subscribe_messages::<BatchNotice>(None)?);
        let before = w.resource_json(BatchNotice::NAME)?;
        assert!(
            w.publish_message_batch(&[BatchNotice(1), BatchNotice(-1)])
                .is_err()
        );
        assert_eq!(before, w.resource_json(BatchNotice::NAME)?);
        assert_eq!(
            w.publish_message_batch(&[BatchNotice(10), BatchNotice(20)])?,
            [1, 2]
        );
        assert!(
            w.read_messages::<BatchNotice>(reader.unwrap(), 128)?
                .is_empty()
        );
        Ok(())
    });
    let reader = reader.unwrap();
    step(&mut e);
    let delivered = e.world().read_messages::<BatchNotice>(reader, 128).unwrap();
    assert_eq!(
        delivered.iter().map(|d| d.payload.0).collect::<Vec<_>>(),
        [10, 20]
    );
    edit(&mut e, |w| {
        w.publish_message_batch(&vec![BatchNotice(30); MAX_MESSAGES - 3])?;
        let before = w.resource_json(BatchNotice::NAME)?;
        assert!(
            w.publish_message_batch(&[BatchNotice(40), BatchNotice(50)])
                .is_err()
        );
        assert_eq!(before, w.resource_json(BatchNotice::NAME)?);
        assert_eq!(w.read_messages::<BatchNotice>(reader, 128)?.len(), 2);
        Ok(())
    });
    step(&mut e);
    assert_eq!(
        e.world()
            .read_messages::<BatchNotice>(reader, 128)
            .unwrap()
            .len(),
        MAX_MESSAGES - 1
    );
}

#[test]
fn dormant_rebase_preserves_membership_pending_deliveries_and_sample_sequence() {
    let mut e = engine();
    let reader = subscribe(&mut e);
    let id = watch(&mut e, 8);
    step(&mut e);
    let state = e.world().resource_json(SPATIAL_OVERLAPS).unwrap();
    let channel = e.world().resource_json(SpatialOverlapEvent::NAME).unwrap();
    let mut dormant = e.dormant_candidate(105).unwrap();
    assert_eq!(dormant.tick(), 105);
    assert_eq!(
        state,
        dormant.world().resource_json(SPATIAL_OVERLAPS).unwrap()
    );
    assert_eq!(
        channel,
        dormant
            .world()
            .resource_json(SpatialOverlapEvent::NAME)
            .unwrap()
    );
    assert_eq!(members(&dormant, id), [TARGET]);
    let checkpoint = dormant.checkpoint().unwrap();
    let mut restored = builder()
        .unwrap()
        .restore_checkpoint(scene(), checkpoint)
        .unwrap();
    for _ in 0..4 {
        step(&mut dormant);
        step(&mut restored);
        assert_eq!(
            dormant.checkpoint().unwrap(),
            restored.checkpoint().unwrap()
        );
    }
    assert_eq!(events(&dormant, reader).len(), 1);
}

#[test]
fn affine_sheared_source_box_uses_its_complete_composed_frame() {
    let mut source = scene();
    let group = source.entities.get_mut(GROUP).unwrap();
    group.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            scale: [2., 1., 1.],
            ..Default::default()
        }),
    );
    let owner = source.entities.get_mut(OWNER).unwrap();
    owner.parent = Some(GROUP.into());
    owner.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            rotation: glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_4).to_array(),
            ..Default::default()
        }),
    );
    owner.components.insert(
        SPATIAL_VOLUME.into(),
        json!(SpatialVolume {
            offset: [0.; 3],
            shape: SpatialVolumeShape::Box {
                half_extents: [1.; 3]
            },
            layers: 1
        }),
    );
    let target = source.entities.get_mut(TARGET).unwrap();
    target.parent = None;
    target.components.insert(
        "engine.transform3d@1".into(),
        json!(Transform {
            translation: [2., 1., 0.],
            ..Default::default()
        }),
    );
    target.components.insert(
        SPATIAL_VOLUME.into(),
        json!(SpatialVolume {
            offset: [0.; 3],
            shape: SpatialVolumeShape::Sphere { radius: 0. },
            layers: 1
        }),
    );
    let mut e = builder().unwrap().build(source, 7).unwrap();
    subscribe(&mut e);
    let id = watch(&mut e, 8);
    step(&mut e);
    assert!(members(&e, id).is_empty());
    edit(&mut e, |w| {
        w.get_mut::<Transform>(TARGET).unwrap().translation[1] = 0.;
        Ok(())
    });
    step(&mut e);
    assert_eq!(members(&e, id), [TARGET]);
}
