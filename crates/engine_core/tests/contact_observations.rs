use engine_core::contact_observations::*;
use engine_core::messages::Message;
use engine_core::{Engine, EngineBuilder, InputState};
use engine_model::Scene;
use serde_json::json;
fn id(n: usize) -> String {
    format!("bc020000-0000-4000-8000-{n:012}")
}
fn scene() -> Scene {
    serde_json::from_value(json!({"schema_version":1,"id":id(0),"label":"Contact contract bounds",
        "entities":(1..=66).map(|n| (id(n),json!({"label":"Endpoint","components":{}}))).collect::<serde_json::Map<_,_>>()
    })).unwrap()
}
fn builder(notices: bool) -> EngineBuilder {
    let mut b = EngineBuilder::new();
    register_contact_observations::<3>(&mut b, notices).unwrap();
    b
}
fn engine(notices: bool) -> Engine {
    builder(notices).build(scene(), 11).unwrap()
}
fn point(ordinal: u32) -> ContactPoint {
    ContactPoint {
        manifold: 0,
        contact: ordinal,
        first_subshape: Some(0),
        second_subshape: Some(0),
        first_point: [0.; 3],
        second_point: [0.; 3],
        normal: [0., 1., 0.],
        separation: 0.,
        normal_impulse: Some(1.),
    }
}
fn pair(w: &engine_core::EngineWorld, n: usize, points: usize) -> ContactPair {
    ContactPair::new(
        w.entity_lifetime(&id(1)).unwrap(),
        w.entity_lifetime(&id(n)).unwrap(),
        (0..points).map(|i| point(i as u32)).collect(),
    )
}
#[test]
fn failed_channel_publication_preserves_complete_frame_and_all_deliveries() {
    let mut e = engine(true);
    let mut reader = None;
    e = e
        .edited_candidate(|w| {
            reader = Some(w.subscribe_messages::<ContactEvent3d>(None)?);
            for _ in 0..128 {
                publish_contacts::<3>(w, vec![pair(w, 2, 1)])?;
            }
            Ok(())
        })
        .unwrap();
    let before = e.checkpoint().unwrap();
    e = e
        .edited_candidate(|w| {
            let old = inspect_contacts::<3>(w)?.clone();
            assert!(
                publish_contacts::<3>(w, vec![pair(w, 3, 1)])
                    .unwrap_err()
                    .contains("full")
            );
            assert_eq!(&old, inspect_contacts::<3>(w)?);
            Ok(())
        })
        .unwrap();
    assert_eq!(before, e.checkpoint().unwrap());
    e.step(InputState::default()).unwrap();
    let events = e
        .world()
        .read_messages::<ContactEvent3d>(reader.unwrap(), 128)
        .unwrap();
    assert_eq!(events.len(), 128);
    assert!(events.iter().all(|v| v.payload.second.entity_id == id(2)));
}
#[test]
fn notifications_require_readers_but_frame_only_sampling_does_not() {
    let e = engine(true);
    let before = e.checkpoint().unwrap();
    assert!(
        e.edited_candidate(|w| publish_contacts::<3>(w, vec![pair(w, 2, 1)]))
            .is_err()
    );
    assert_eq!(before, e.checkpoint().unwrap());
    let e = engine(false);
    assert!(
        e.edited_candidate(|w| publish_contacts::<3>(w, vec![pair(w, 2, 1)]))
            .is_ok()
    );
}
#[test]
fn complete_frame_bounds_and_geometry_reject_without_partial_publication() {
    let e = engine(false);
    e.edited_candidate(|w| {
        for bad in [
            vec![pair(w, 2, 33)],
            (2..=66).map(|n| pair(w, n, 1)).collect(),
            (2..=18).map(|n| pair(w, n, 32)).collect(),
        ] {
            assert!(publish_contacts::<3>(w, bad).is_err());
            assert_eq!(inspect_contacts::<3>(w)?.sample_sequence, 0);
        }
        let valid = pair(w, 2, 1);
        for mutate in [0, 1, 2, 3, 4] {
            let mut bad = valid.clone();
            match mutate {
                0 => bad.points[0].normal = [0.; 3],
                1 => bad.points[0].separation = 1.,
                2 => bad.total_normal_impulse = Some(7.),
                3 => bad.second.generation = u64::MAX,
                _ => bad.points.push(bad.points[0].clone()),
            }
            assert!(publish_contacts::<3>(w, vec![bad]).is_err());
        }
        publish_contacts::<3>(w, (2..=17).map(|n| pair(w, n, 32)).collect())?;
        assert_eq!(
            inspect_contacts::<3>(w)?
                .pairs
                .iter()
                .map(|p| p.points.len())
                .sum::<usize>(),
            512
        );
        Ok(())
    })
    .unwrap();
}
#[test]
fn restore_rejects_forged_geometry_and_future_history_without_resampling() {
    let e = engine(false);
    let e = e
        .edited_candidate(|w| publish_contacts::<3>(w, vec![pair(w, 2, 1)]))
        .unwrap();
    let original = e.checkpoint().unwrap();
    for (path, value) in [
        ("/frame/pairs/0/points/0/separation", json!(123)),
        ("/frame/pairs/0/second/generation", json!(999999)),
        ("/frame/sample_sequence", json!(0)),
    ] {
        let mut corrupt = original.clone();
        *corrupt
            .resources
            .get_mut(contact_frame_name::<3>())
            .unwrap()
            .pointer_mut(path)
            .unwrap() = value;
        assert!(
            builder(false).restore_checkpoint(scene(), corrupt).is_err(),
            "{path}"
        );
    }
    assert_eq!(
        builder(false)
            .restore_checkpoint(scene(), original.clone())
            .unwrap()
            .checkpoint()
            .unwrap(),
        original
    );
}
#[test]
fn event_schema_rejects_malformed_phase_and_planarity() {
    let e = engine(false);
    let p = pair(e.world(), 2, 1);
    let mut event = ContactEvent::<2> {
        phase: ContactPhase::Begin,
        sample_sequence: 1,
        contact_sequence: 1,
        first: p.first,
        second: p.second,
        point_count: 1,
        representative: p.points[0].clone(),
        total_normal_impulse: Some(1.),
    };
    assert!(event.validate().is_ok());
    event.phase = ContactPhase::End;
    assert!(event.validate().is_err());
    event.sample_sequence = 2;
    assert!(event.validate().is_ok());
    event.total_normal_impulse = Some(2.);
    assert!(event.validate().is_err());
    event.total_normal_impulse = Some(1.);
    event.representative.normal_impulse = None;
    assert!(event.validate().is_err());
    event.representative.normal_impulse = Some(1.);
    event.representative.first_point[2] = 1.;
    assert!(event.validate().is_err());
}
