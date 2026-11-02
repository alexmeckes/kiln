use super::*;
use engine_core::InputState;

use crate::navigation2d::test_fixture as fixture;

#[test]
fn private_keys_preserve_semantic_identity_without_saved_hash_changes() {
    // Compare equivalence classes with the previous JSON key. Include adjacent
    // float values, signed zero, varied grid strings and full-grid exclusions.
    let mut old_to_new = BTreeMap::new();
    let mut new_to_old = BTreeMap::new();
    for grid in [fixture::GRID, fixture::ACTOR, "grid", "grid\0", "地図"] {
        let agent = NavigationAgent2d {
            grid: grid.into(),
            ..Default::default()
        };
        for radius in [0.001, 0.2, f32::from_bits(0.2f32.to_bits() + 1), 1., 1000.] {
            for skin_width in [0., -0., f32::from_bits(1), 0.01, 0.2] {
                let profile = NavigationProfile2d { radius, skin_width };
                for count in [0, 1, 2, 256, 16_384] {
                    let exclusions = (0..count)
                        .map(|i| [(i % 128) as u16, (i / 128) as u16])
                        .collect();
                    let old =
                        engine_core::canonical_hash(&(&agent.grid, &profile, &exclusions)).unwrap();
                    let new = key(&agent, &profile, &exclusions).unwrap();
                    if let Some(previous) = old_to_new.insert(old.clone(), new) {
                        assert_eq!(previous, new);
                    }
                    if let Some(previous) = new_to_old.insert(new, old.clone()) {
                        assert_eq!(previous, old);
                    }
                }
            }
        }
    }
    // Canonical set ordering is independent of insertion order, while equal
    // counts and different coordinates must remain distinct lookup inputs.
    let agent = NavigationAgent2d::default();
    let profile = NavigationProfile2d {
        radius: 0.2,
        skin_width: 0.,
    };
    assert_eq!(
        key(&agent, &profile, &[[0, 1], [1, 0]].into()).unwrap(),
        key(&agent, &profile, &[[1, 0], [0, 1]].into()).unwrap()
    );
    assert_ne!(
        key(&agent, &profile, &[[0, 1]].into()).unwrap(),
        key(&agent, &profile, &[[1, 0]].into()).unwrap()
    );
}

#[test]
fn invalid_profiles_cannot_name_a_cached_preparation() {
    for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.] {
        for profile in [
            NavigationProfile2d {
                radius: invalid,
                skin_width: 0.,
            },
            NavigationProfile2d {
                radius: 0.2,
                skin_width: invalid,
            },
        ] {
            assert!(key(&NavigationAgent2d::default(), &profile, &BTreeSet::new()).is_err());
        }
    }
}

fn only_preparation(world: &EngineWorld) -> Arc<PreparedNavigation2d> {
    let cache = world.resource::<Navigation2dCache>().unwrap();
    assert_eq!(cache.prepared.len(), 1);
    Arc::clone(&cache.prepared.values().next().unwrap().value)
}

#[test]
fn warm_reuse_cold_restore_and_source_invalidation_preserve_state() {
    let mut run = fixture::builder()
        .unwrap()
        .build(fixture::scene([6.5, 4.5]), 19)
        .unwrap();
    run.step(InputState::default()).unwrap();
    let original = only_preparation(run.world());
    let checkpoint = run.checkpoint().unwrap();
    assert_eq!(
        checkpoint.resources["engine.navigation_cache2d@1"],
        serde_json::json!({})
    );
    let mut restored = run.restored_candidate(checkpoint).unwrap();
    assert!(
        restored
            .world()
            .resource::<Navigation2dCache>()
            .unwrap()
            .prepared
            .is_empty()
    );
    for _ in 0..3 {
        run.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(run.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert!(Arc::ptr_eq(&original, &only_preparation(run.world())));
    let rebuilt = only_preparation(restored.world());
    assert!(!Arc::ptr_eq(&original, &rebuilt));
    assert_eq!(original.preparation_hash(), rebuilt.preparation_hash());
    let changed = run
        .edited_candidate(|world| {
            let mut map = world.get::<GridMap>(fixture::GRID).unwrap().clone();
            map.costs[0] = 2;
            world.insert(fixture::GRID, map)
        })
        .unwrap();
    let replacement = only_preparation(changed.world());
    assert!(!Arc::ptr_eq(&original, &replacement));
    assert_ne!(original.source_hash(), replacement.source_hash());
    let released = changed
        .edited_candidate(|world| crate::release_navigation2d(world, fixture::ACTOR))
        .unwrap();
    let cache = released.world().resource::<Navigation2dCache>().unwrap();
    assert!(cache.prepared.is_empty() && cache.sources.is_empty());
}
