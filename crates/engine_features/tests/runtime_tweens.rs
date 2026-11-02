use engine_core::{
    Engine, EngineBuilder, EngineWorld, InputState, Transform,
    scopes::OwnershipScopesPlugin,
    time::{PausePolicy, TimeDomain, TimePlugin},
};
use engine_features::*;
use serde_json::json;
const TARGET: &str = "a5100000-0000-4000-8000-000000000002";
const OWNER: &str = "a5100000-0000-4000-8000-000000000003";
fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.enable_player_controls("pause").unwrap();
    b.add_plugin(OwnershipScopesPlugin).unwrap();
    b.add_plugin(TimePlugin {
        domains: vec![TimeDomain {
            name: "ui".into(),
            pause_policy: PausePolicy::Independent,
            scale: 512,
        }],
    })
    .unwrap();
    b.add_plugin(FeaturesPlugin).unwrap();
    b.add_plugin(TweenDomainsPlugin {
        domains: vec!["ui".into()],
    })
    .unwrap();
    b
}
fn engine() -> Engine {
    let scene = serde_json::from_value(json!({"schema_version":1,"id":"a5100000-0000-4000-8000-000000000000","label":"Tween fixture","entities":{
        TARGET:{"label":"Target","components":{"engine.transform3d@1":{"translation":[2,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}}},
        OWNER:{"label":"Owner","components":{}}
    }})).unwrap();
    builder().build(scene, 7).unwrap()
}
fn request() -> TweenRequest {
    TweenRequest {
        target: SequenceTarget {
            entity_id: TARGET.into(),
            property: "transform.translation".into(),
            parameter: None,
        },
        end: SequenceValue::Vec3([10., 0., 0.]),
        duration_ticks: 4,
        easing: SequenceEasing::Linear,
        conflict: TweenConflict::Reject,
        clock: TweenClock::Gameplay,
        scope: None,
    }
}
fn edit<T>(e: &mut Engine, f: impl FnOnce(&mut EngineWorld) -> Result<T, String>) -> T {
    let mut value = None;
    *e = e
        .edited_candidate(|w| {
            value = Some(f(w)?);
            Ok(())
        })
        .unwrap();
    value.unwrap()
}
fn x(e: &Engine) -> f32 {
    e.world().get::<Transform>(TARGET).unwrap().translation[0]
}
#[test]
fn captures_once_restores_exactly_and_releases_on_completion() {
    let mut e = engine();
    let id = edit(&mut e, |w| start_tween(w, request()));
    assert_eq!(x(&e), 2.);
    e.step(InputState::default()).unwrap();
    assert_eq!(x(&e), 4.);
    let saved =
        serde_json::from_str(&serde_json::to_string(&e.checkpoint().unwrap()).unwrap()).unwrap();
    let mut restored = e.restored_candidate(saved).unwrap();
    for expected in [6., 8., 10.] {
        e.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(x(&e), expected);
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert!(tween_observation(e.world(), &id).is_none());
    edit(&mut e, |w| start_tween(w, request()));
}
#[test]
fn reject_and_replace_are_atomic_and_old_ids_cannot_cancel_replacements() {
    let mut e = engine();
    let old = edit(&mut e, |w| start_tween(w, request()));
    let saved = e.checkpoint().unwrap();
    edit(&mut e, |w| {
        assert!(start_tween(w, request()).is_err());
        let mut r = request();
        r.conflict = TweenConflict::Replace;
        r.end = SequenceValue::Scalar(3.);
        assert!(start_tween(w, r).is_err());
        Ok(())
    });
    assert_eq!(e.checkpoint().unwrap(), saved);
    e.step(InputState::default()).unwrap();
    let newer = edit(&mut e, |w| {
        let mut r = request();
        r.conflict = TweenConflict::Replace;
        r.end = SequenceValue::Vec3([0., 0., 0.]);
        start_tween(w, r)
    });
    assert_eq!(
        tween_observation(e.world(), &newer).unwrap().start,
        SequenceValue::Vec3([4., 0., 0.])
    );
    edit(&mut e, |w| {
        assert!(!cancel_tween(w, &old)?);
        Ok(())
    });
    e.step(InputState::default()).unwrap();
    assert_eq!(x(&e), 3.);
    edit(&mut e, |w| {
        assert!(cancel_tween(w, &newer)?);
        Ok(())
    });
    e.advance(10, InputState::default()).unwrap();
    assert_eq!(x(&e), 3.);
}
#[test]
fn named_fractional_clock_runs_while_paused_and_scope_cancellation_is_synchronous() {
    let mut e = engine();
    let (scope, id) = edit(&mut e, |w| {
        let owner = w.entity_lifetime(OWNER).unwrap();
        let scope = w.create_scope(&owner, None)?;
        let mut r = request();
        r.clock = TweenClock::Domain { name: "ui".into() };
        r.scope = Some(w.create_scope(&owner, Some(&scope))?);
        Ok((scope, start_tween(w, r)?))
    });
    e.set_player_paused(true).unwrap();
    e.step(InputState::default()).unwrap();
    assert_eq!(x(&e), 3.);
    assert_eq!(e.tick(), 0);
    let mut restored = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    for _ in 0..2 {
        e.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    edit(&mut e, |w| {
        w.cancel_scope(&scope)?;
        assert!(tween_observation(w, &id).is_none());
        w.release_scope(&scope)?;
        Ok(())
    });
    let held = x(&e);
    e.advance(5, InputState::default()).unwrap();
    assert_eq!(x(&e), held);
}
#[test]
fn paused_gameplay_freezes_and_step_easing_finishes_at_exact_endpoint() {
    let mut e = engine();
    edit(&mut e, |w| {
        let mut r = request();
        r.easing = SequenceEasing::Step;
        start_tween(w, r)
    });
    e.set_player_paused(true).unwrap();
    e.advance(5, InputState::default()).unwrap();
    assert_eq!(x(&e), 2.);
    e.set_player_paused(false).unwrap();
    e.advance(3, InputState::default()).unwrap();
    assert_eq!(x(&e), 2.);
    e.step(InputState::default()).unwrap();
    assert_eq!(x(&e), 10.);
}
#[test]
fn sequence_ownership_and_physical_authority_are_rejected() {
    let e = engine();
    let before = e.checkpoint().unwrap();
    let result=e.edited_candidate(|w| {
        let sequence:Sequence=serde_json::from_value(json!({"duration_ticks":4,"tracks":[{"target":request().target,"keys":[{"tick":0,"value":{"type":"vec3","value":[2,0,0]}},{"tick":4,"value":{"type":"vec3","value":[10,0,0]}}]}]})).unwrap();
        w.insert(OWNER,sequence)?;
        assert!(start_tween(w,request()).is_err());
        Err("rollback".into())
    });
    assert!(result.is_err());
    assert_eq!(e.checkpoint().unwrap(), before);
    let mut scene = e.world().scene().unwrap();
    scene.entities.get_mut(TARGET).unwrap().components.insert("engine.animation@1".into(),json!({"duration_ticks":4,"looped":true,"autoplay":true,"tracks":[{"property":"translation","keyframes":[{"tick":0,"value":[2,0,0]},{"tick":4,"value":[10,0,0]}]}]}));
    // Adapter ownership is evaluated against the complete scene, even without a sequence.
    assert!(
        sequence_targets::SequenceTargetRegistry::builtin()
            .validate_scene_target(&scene, &request().target, Some(&request().end))
            .is_err()
    );
}
#[test]
fn stale_target_cannot_retarget_recreated_uuid_and_stale_scope_owner_cancels() {
    let mut e = engine();
    let id = edit(&mut e, |w| start_tween(w, request()));
    let def = e.world().scene().unwrap().entities[TARGET].clone();
    edit(&mut e, |w| {
        w.despawn(TARGET)?;
        Ok(())
    });
    // Exact restores preserve stale observations without executing cleanup.
    let mut restored = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    for run in [&mut e, &mut restored] {
        edit(run, |w| w.spawn(TARGET, def.clone()));
        run.step(InputState::default()).unwrap();
        assert!(tween_observation(run.world(), &id).is_none());
        assert_eq!(x(run), 2.);
    }
    assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    let id = edit(&mut e, |w| {
        let owner = w.entity_lifetime(OWNER).unwrap();
        let scope = w.create_scope(&owner, None)?;
        let mut r = request();
        r.scope = Some(scope);
        let id = start_tween(w, r)?;
        w.despawn(OWNER)?;
        Ok(id)
    });
    e.set_player_paused(true).unwrap();
    e.step(InputState::default()).unwrap();
    assert!(tween_observation(e.world(), &id).is_none());
}
#[test]
fn forged_saved_samples_and_future_incarnations_are_rejected() {
    let mut e = engine();
    edit(&mut e, |w| start_tween(w, request()));
    e.step(InputState::default()).unwrap();
    for (field, value) in [
        ("elapsed_subticks", json!(2048)),
        ("owner", json!({"entity_id":TARGET,"generation":1000})),
        ("duration_ticks", json!(0)),
    ] {
        let mut cp = e.checkpoint().unwrap();
        cp.resources.get_mut(RUNTIME_TWEENS).unwrap()["entries"]["1"][field] = value;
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
        assert!(e.restored_candidate(cp).is_err(), "accepted forged {field}");
    }
}

#[test]
fn path_adapter_translation_cannot_acquire_a_second_writer() {
    let e = engine();
    let mut scene = e.world().scene().unwrap();
    scene
        .entities
        .get_mut(TARGET)
        .unwrap()
        .components
        .insert("engine.path_transform@1".into(), json!({}));
    let registry = sequence_targets::SequenceTargetRegistry::builtin();
    assert!(
        registry
            .validate_scene_target(&scene, &request().target, Some(&request().end))
            .is_err()
    );
    let mut scale = request().target;
    scale.property = "transform.scale".into();
    assert!(
        registry
            .validate_scene_target(&scene, &scale, Some(&SequenceValue::Vec3([2., 2., 2.])))
            .is_ok()
    );
}
#[test]
fn capacity_releases_and_monotonic_ids_survive_repeated_completion() {
    let mut e = engine();
    let mut targets = Vec::new();
    let def = e.world().scene().unwrap().entities[TARGET].clone();
    edit(&mut e, |w| {
        for index in 0..MAX_RUNTIME_TWEENS {
            let id = format!("a5300000-0000-4000-8000-{index:012}");
            w.spawn(&id, def.clone())?;
            targets.push(id);
        }
        Ok(())
    });
    let ids = edit(&mut e, |w| {
        targets
            .iter()
            .map(|target| {
                let mut r = request();
                r.target.entity_id = target.clone();
                start_tween(w, r)
            })
            .collect::<Result<Vec<_>, _>>()
    });
    let before = e.checkpoint().unwrap();
    edit(&mut e, |w| {
        assert!(start_tween(w, request()).is_err());
        Ok(())
    });
    assert_eq!(e.checkpoint().unwrap(), before);
    edit(&mut e, |w| {
        cancel_tween(w, &ids[0])?;
        let newer = start_tween(w, request())?;
        assert!(newer > ids[MAX_RUNTIME_TWEENS - 1]);
        Ok(())
    });
    e.advance(4, InputState::default()).unwrap();
    for _ in 0..MAX_RUNTIME_TWEENS + 1 {
        let id = edit(&mut e, |w| {
            let mut r = request();
            r.duration_ticks = 1;
            start_tween(w, r)
        });
        e.step(InputState::default()).unwrap();
        assert!(tween_observation(e.world(), &id).is_none());
    }
}

#[test]
fn quaternion_admission_and_zero_progress_restore_preserve_captured_bits() {
    let mut e = engine();
    edit(&mut e, |w| {
        w.get_mut::<Transform>(TARGET).unwrap().rotation = [0., 0., 0., 0.99999];
        Ok(())
    });
    let original = e.world().get::<Transform>(TARGET).unwrap().rotation;
    let id = edit(&mut e, |w| {
        let mut r = request();
        r.target.property = "transform.rotation".into();
        r.end = SequenceValue::Quaternion([0., 1., 0., 0.]);
        start_tween(w, r)
    });
    let restored = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    assert_eq!(
        e.world().get::<Transform>(TARGET).unwrap().rotation,
        original
    );
    assert_eq!(
        restored.world().get::<Transform>(TARGET).unwrap().rotation,
        original
    );
    assert_eq!(
        tween_observation(e.world(), &id).unwrap().start,
        SequenceValue::Quaternion(original)
    );
}

#[test]
fn named_domain_samples_only_at_its_declared_schedule_position() {
    let mut b = EngineBuilder::new();
    b.add_plugin(TimePlugin {
        domains: ["a", "b"]
            .into_iter()
            .map(|name| TimeDomain {
                name: name.into(),
                pause_policy: PausePolicy::Independent,
                scale: 1024,
            })
            .collect(),
    })
    .unwrap();
    b.add_plugin(FeaturesPlugin).unwrap();
    b.add_plugin(TweenDomainsPlugin {
        domains: vec!["a".into(), "b".into()],
    })
    .unwrap();
    b.add_system(
        engine_core::SystemDescriptor::new("test.before_b")
            .after("features.tweens.domain.a")
            .before("features.tweens.domain.b"),
        |w, _| {
            if w.get::<Transform>(TARGET).unwrap().translation[0] != 2. {
                return Err("Domain b sampled before its scheduled control boundary".into());
            }
            Ok(())
        },
    )
    .unwrap();
    let scene = engine().world().scene().unwrap();
    let mut e = b.build(scene, 7).unwrap();
    edit(&mut e, |w| {
        let mut r = request();
        r.clock = TweenClock::Domain { name: "b".into() };
        start_tween(w, r)
    });
    e.step(InputState::default()).unwrap();
    assert_eq!(x(&e), 4.);
}

#[test]
fn ancestor_cancellation_releases_tweens_and_closed_scopes_reject_new_work() {
    let mut e = engine();
    let (parent, child, id) = edit(&mut e, |w| {
        let owner = w.entity_lifetime(OWNER).unwrap();
        let parent = w.create_scope(&owner, None)?;
        let child = w.create_scope(&owner, Some(&parent))?;
        let mut r = request();
        r.scope = Some(child.clone());
        Ok((parent, child, start_tween(w, r)?))
    });
    e.step(InputState::default()).unwrap();
    let held = x(&e);
    edit(&mut e, |w| {
        w.cancel_scope(&parent)?;
        assert!(tween_observation(w, &id).is_none());
        let mut r = request();
        r.scope = Some(child.clone());
        assert!(start_tween(w, r).is_err());
        w.release_scope(&parent)?;
        Ok(())
    });
    let mut restored = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    restored.advance(3, InputState::default()).unwrap();
    assert_eq!(x(&restored), held);
    edit(&mut restored, |w| start_tween(w, request()));
}

#[test]
fn overshoot_survives_pause_and_exact_checkpoint_continuation() {
    let mut e = engine();
    let mut r = request();
    r.easing = SequenceEasing::BackOut { overshoot: 1.70158 };
    r.duration_ticks = 8;
    edit(&mut e, |w| start_tween(w, r));
    for _ in 0..4 {
        e.step(InputState::default()).unwrap();
    }
    assert!(x(&e) > 10., "must actually extrapolate beyond endpoint");
    let mut restored = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    for _ in 0..4 {
        e.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert_eq!(x(&e), 10.);
}

#[test]
fn easing_serialization_bounds_and_endpoint_contract() {
    for text in [
        r#"{"back_in":{}}"#,
        r#"{"back_out":{}}"#,
        r#"{"back_in_out":{}}"#,
        r#"{"spring":{}}"#,
    ] {
        let easing: SequenceEasing = serde_json::from_str(text).unwrap();
        easing.validate().unwrap();
        assert_eq!(easing.sample(0.).to_bits(), 0f32.to_bits());
        assert_eq!(easing.sample(1.).to_bits(), 1f32.to_bits());
        for i in 0..=1000 {
            assert!((-1. ..=2.).contains(&easing.sample(i as f32 / 1000.)));
        }
    }
    assert!(
        SequenceEasing::BackIn {
            overshoot: f32::NAN
        }
        .validate()
        .is_err()
    );
    assert!(
        SequenceEasing::Spring {
            oscillations: 0,
            damping: 2
        }
        .validate()
        .is_err()
    );
    assert!(serde_json::from_str::<SequenceEasing>(r#"{"spring":{"unexpected":1}}"#).is_err());
    assert!(
        SequenceValue::Scalar(0.)
            .interpolate(&SequenceValue::Scalar(1.), 1.1)
            .is_err()
    );
    assert_eq!(
        SequenceValue::Scalar(0.)
            .interpolate_eased(&SequenceValue::Scalar(1.), 1.1)
            .unwrap(),
        SequenceValue::Scalar(1.1)
    );
}

#[test]
fn eased_values_clamp_to_registered_target_bounds() {
    let registry = engine_features::sequence_targets::SequenceTargetRegistry::builtin();
    let target = SequenceTarget {
        entity_id: TARGET.into(),
        property: "ui.color".into(),
        parameter: None,
    };
    let sampled = SequenceValue::Vec4([0.; 4])
        .interpolate_eased(&SequenceValue::Vec4([1.; 4]), 1.5)
        .unwrap();
    assert_eq!(
        registry.clamp_eased(&target, sampled).unwrap(),
        SequenceValue::Vec4([1.; 4])
    );
    let sampled = SequenceValue::Vec4([0.; 4])
        .interpolate_eased(&SequenceValue::Vec4([1.; 4]), -0.5)
        .unwrap();
    assert_eq!(
        registry.clamp_eased(&target, sampled).unwrap(),
        SequenceValue::Vec4([0.; 4])
    );
    for i in 0..=64 {
        let t = i as f32 / 64.;
        let a = SequenceValue::Vec3([-2., 4., 9.]);
        let b = SequenceValue::Vec3([10., -9., 0.]);
        assert_eq!(
            a.interpolate(&b, t).unwrap(),
            a.interpolate_eased(&b, t).unwrap()
        );
    }
}
