#[path = "../examples/support/character_environment.rs"]
mod fixture;
use engine_features::*;
use engine_physics::*;
use serde_json::json;
#[test]
fn contacts_slopes_moving_surfaces_balance_and_midpause_save_continue() {
    fixture::conformance().unwrap();
}
#[test]
fn reject_ambiguous_ownership_and_invalid_probe_bindings() {
    for edit in ["body", "surface", "normal", "owner", "speed", "probes"] {
        let mut s = fixture::scene(false, false, true, false);
        let c = &mut s.entities.get_mut(fixture::rig::IK).unwrap().components;
        match edit {
            "body" => c.get_mut(GROUND_PROBE).unwrap()["body"] = json!(fixture::FLOOR),
            "surface" => {
                c.insert(FOOT_PLANT_SURFACE.into(), json!({"surface":fixture::FLOOR}));
            }
            "normal" => {
                c.get_mut(JOINT_CONSTRAINT).unwrap()["kind"]["normal"] = json!([0., 0., 0.])
            }
            "owner" => {
                s.entities
                    .get_mut(fixture::BODY)
                    .unwrap()
                    .components
                    .insert(
                        CHARACTER_ROOT_MOTION.into(),
                        json!({"rig":fixture::rig::RIG_ID}),
                    );
            }
            "speed" => {
                s.entities
                    .get_mut(fixture::BODY)
                    .unwrap()
                    .components
                    .get_mut(CHARACTER_BALANCE)
                    .unwrap()["gain"] = json!(61.)
            }
            "probes" => {
                s.entities
                    .get_mut(fixture::BODY)
                    .unwrap()
                    .components
                    .get_mut(CHARACTER_BALANCE)
                    .unwrap()["probes"] = json!([])
            }
            _ => unreachable!(),
        }
        assert!(fixture::builder().unwrap().build(s, 1).is_err(), "{edit}");
    }
}
#[test]
fn resigned_contact_normal_and_balance_receipt_corruption_is_rejected() {
    let source = fixture::scene(true, false, true, false);
    let mut e = fixture::builder()
        .unwrap()
        .build(source.clone(), 4)
        .unwrap();
    e.advance(9, engine_core::InputState::default()).unwrap();
    let before = e.checkpoint().unwrap();
    for case in [
        "contact", "normal", "anchor", "tick", "balance", "receipt", "missing",
    ] {
        let mut cp = before.clone();
        if case == "balance" {
            cp.scene
                .entities
                .get_mut(fixture::BODY)
                .unwrap()
                .components
                .get_mut(CHARACTER_BALANCE_STATE)
                .unwrap()["sample"]["output"]["correction"][0] = json!(0.9);
        } else if case == "receipt" {
            cp.scene
                .entities
                .get_mut(fixture::BODY)
                .unwrap()
                .components
                .get_mut(CHARACTER_BALANCE_STATE)
                .unwrap()["sample"]["receipt"] = json!(null);
        } else if case == "missing" {
            cp.scene
                .entities
                .get_mut(fixture::rig::IK)
                .unwrap()
                .components
                .remove(GROUND_PROBE_STATE);
        } else {
            let s = cp
                .scene
                .entities
                .get_mut(fixture::rig::IK)
                .unwrap()
                .components
                .get_mut(GROUND_PROBE_STATE)
                .unwrap();
            match case {
                "contact" => s["contact"][0] = json!(123.),
                "normal" => s["normal"] = json!([1., 0., 0.]),
                "anchor" => s["anchor"]["point"][0] = json!(123.),
                "tick" => s["tick"] = json!(0),
                _ => unreachable!(),
            }
        }
        cp.checksum = engine_core::canonical_hash(&(
            cp.format,
            &cp.engine,
            &cp.catalog_hash,
            &cp.scene_revision,
            cp.tick,
            cp.seed,
            &cp.scene,
            &cp.resources,
            &cp.events,
        ))
        .unwrap();
        assert!(
            fixture::builder()
                .unwrap()
                .restore_checkpoint(source.clone(), cp)
                .is_err(),
            "{case}"
        );
        assert_eq!(e.checkpoint().unwrap(), before);
    }
}
#[allow(dead_code)]
#[path = "../examples/support/root_motion_character.rs"]
mod motion;
#[test]
fn ground_sampling_precedes_root_motion_consumption() {
    let mut source = fixture::scene(false, false, false, false);
    source.entities.remove(fixture::BODY);
    source.entities.remove(fixture::FLOOR);
    source
        .entities
        .get_mut(fixture::rig::IK)
        .unwrap()
        .components
        .get_mut(GROUND_PROBE)
        .unwrap()["body"] = json!(motion::BODY);
    source.entities.extend(motion::scene().entities);
    let builder = || {
        let mut b = motion::builder().unwrap();
        b.add_plugin(PhysicsCharacterEnvironmentPlugin).unwrap();
        b
    };
    let mut e = builder().build(source.clone(), 1).unwrap();
    e.advance(15, motion::input(0.2, 0., 0.1)).unwrap();
    let mut r = builder()
        .restore_checkpoint(source, e.checkpoint().unwrap())
        .unwrap();
    e.step(motion::input(0.2, 0., 0.1)).unwrap();
    r.step(motion::input(0.2, 0., 0.1)).unwrap();
    assert_eq!(e.checkpoint().unwrap(), r.checkpoint().unwrap());
}
#[test]
fn zero_delta_geometry_and_pending_controls_keep_animation_history_and_restore() {
    fixture::zero_edit().unwrap();
}
