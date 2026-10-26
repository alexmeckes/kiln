#[path = "../examples/support/collision_exceptions.rs"]
mod fixture;
#[test]
fn pair_policy_and_exact_saved_continuation() {
    fixture::run().unwrap();
}
use engine_core::collision_exceptions::{
    MAX_COLLISION_EXCEPTIONS, collision_exceptions, collision_exceptions_name,
    remove_collision_exception,
};
use engine_core::{Checkpoint, EngineBuilder, InputState, SystemDescriptor};
use serde_json::json;
fn resign(cp: &mut Checkpoint) {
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
}
fn admission<const D: u8>() {
    let mut source = fixture::scene::<D>(true, false, false);
    // 17 bodies supply 136 distinct pairs: exceed the cap without a large scene.
    for i in 4..=17 {
        let mut entity = source.entities[fixture::B].clone();
        entity.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
            json!([i as f32 * 2., 20., 0.]);
        source
            .entities
            .insert(format!("ce010000-0000-4000-8000-{i:012}"), entity);
    }
    let mut e = fixture::builder::<D>()
        .unwrap()
        .build(source.clone(), 7)
        .unwrap();
    e = e
        .edited_candidate(|w| {
            let pins: Vec<_> = source
                .entities
                .keys()
                .map(|id| w.entity_lifetime(id).unwrap())
                .collect();
            assert!(fixture::add::<D>(w, &pins[0], &pins[0]).is_err());
            let mut count = 0;
            for (i, a) in pins.iter().enumerate() {
                for b in &pins[i + 1..] {
                    if count < MAX_COLLISION_EXCEPTIONS {
                        assert!(fixture::add::<D>(w, a, b)?);
                        count += 1;
                    } else {
                        let before = collision_exceptions::<D>(w)?.to_vec();
                        assert!(fixture::add::<D>(w, a, b).is_err());
                        assert_eq!(collision_exceptions::<D>(w)?, before);
                    }
                }
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(
        collision_exceptions::<D>(e.world()).unwrap().len(),
        MAX_COLLISION_EXCEPTIONS
    );
    let cp = e.checkpoint().unwrap();
    let r = fixture::builder::<D>()
        .unwrap()
        .restore_checkpoint(source.clone(), cp.clone())
        .unwrap();
    assert_eq!(r.checkpoint().unwrap(), cp);
    let resource = collision_exceptions_name::<D>();
    for forged in [0, 1, 2, 3] {
        let mut bad = cp.clone();
        let pairs = &mut bad.resources.get_mut(resource).unwrap()["pairs"];
        match forged {
            0 => {
                pairs[0]["a"]["generation"] = json!(9_007_199_254_740_991u64);
            }
            1 => {
                pairs[0]["b"] = pairs[0]["a"].clone();
            }
            2 => {
                pairs.as_array_mut().unwrap().swap(0, 1);
            }
            _ => {
                let first = pairs[0].clone();
                pairs.as_array_mut().unwrap().push(first);
            }
        }
        resign(&mut bad);
        assert!(
            fixture::builder::<D>()
                .unwrap()
                .restore_checkpoint(source.clone(), bad)
                .is_err()
        );
    }
    let mut bad = cp.clone();
    bad.resources.get_mut(fixture::state_name::<D>()).unwrap()["collision_exceptions"][0]["a"]["generation"] =
        json!(9_007_199_254_740_991u64);
    resign(&mut bad);
    assert!(
        fixture::builder::<D>()
            .unwrap()
            .restore_checkpoint(source, bad)
            .is_err()
    );
}
#[test]
fn capacity_atomic_rejection_and_corrupt_save_validation() {
    admission::<2>();
    admission::<3>();
}
fn late_builder<const D: u8>() -> EngineBuilder {
    let mut b = fixture::builder::<D>().unwrap();
    b.add_system(
        SystemDescriptor::new("fixture.late_exception").after(if D == 2 {
            "physics2d.step"
        } else {
            "physics.step"
        }),
        |w, t| {
            if t.tick == 0 {
                let a = w.entity_lifetime(fixture::A).unwrap();
                let b = w.entity_lifetime(fixture::B).unwrap();
                fixture::add::<D>(w, &a, &b)?;
            }
            Ok(())
        },
    )
    .unwrap();
    b
}
fn pending<const D: u8>() {
    let source = fixture::scene::<D>(true, false, false);
    let mut e = late_builder::<D>().build(source.clone(), 7).unwrap();
    e.step(InputState::default()).unwrap();
    let cp = e.checkpoint().unwrap();
    assert_eq!(
        cp.resources[collision_exceptions_name::<D>()]["pairs"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(
        cp.resources[fixture::state_name::<D>()]["collision_exceptions"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let mut r = late_builder::<D>()
        .restore_checkpoint(source.clone(), cp.clone())
        .unwrap();
    assert_eq!(
        r.checkpoint().unwrap(),
        cp,
        "restore must not apply pending policy"
    );
    e.step(InputState::default()).unwrap();
    r.step(InputState::default()).unwrap();
    assert_eq!(
        fixture::observation(&e).unwrap(),
        fixture::observation(&r).unwrap()
    );
    assert!(
        e.checkpoint().unwrap().resources[fixture::state_name::<D>()]["sensors"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    // Exact old pins cannot remove the newer incarnation's pair.
    let old = e.world().entity_lifetime(fixture::B).unwrap();
    e = e
        .edited_candidate(|w| {
            w.despawn(fixture::B)?;
            w.spawn(fixture::B, source.entities[fixture::B].clone())?;
            let a = w.entity_lifetime(fixture::A).unwrap();
            let b = w.entity_lifetime(fixture::B).unwrap();
            fixture::add::<D>(w, &a, &b)?;
            assert!(!remove_collision_exception::<D>(w, &a, &old)?);
            Ok(())
        })
        .unwrap();
    assert_eq!(collision_exceptions::<D>(e.world()).unwrap().len(), 1);
}
#[test]
fn pending_requests_restore_without_application_and_old_removals_are_harmless() {
    pending::<2>();
    pending::<3>();
}
