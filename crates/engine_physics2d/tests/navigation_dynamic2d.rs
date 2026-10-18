#[allow(dead_code)]
#[path = "../examples/support/navigation_dynamic2d.rs"]
mod fixture;
#[allow(dead_code)]
#[path = "../examples/support/navigation2d.rs"]
mod navigation_base;
use engine_core::InputState;
use engine_physics2d::*;
use fixture::*;
#[test]
fn moving_obstacle_replans_and_exact_save_preserves_cells() {
    run().unwrap();
}
#[test]
fn zero_delta_obstacle_edit_retains_last_sample_until_tick() {
    let mut e = builder().unwrap().build(scene(), 17).unwrap();
    e.step(InputState::default()).unwrap();
    let old = e.world().resource::<NavigationCarving2d>().unwrap().clone();
    let e = e
        .edited_candidate(|w| {
            let mut s = w.get::<NavigationObstacle2d>(WALL).unwrap().clone();
            s.enabled = false;
            w.insert(WALL, s)
        })
        .unwrap();
    assert_eq!(e.world().resource::<NavigationCarving2d>(), Some(&old));
    let mut e = e.restored_candidate(e.checkpoint().unwrap()).unwrap();
    e.step(InputState::default()).unwrap();
    assert!(
        e.world()
            .resource::<NavigationCarving2d>()
            .unwrap()
            .grids
            .is_empty()
    );
}
#[test]
fn forged_carved_cells_reject_without_mutating_live_state() {
    let mut e = builder().unwrap().build(scene(), 17).unwrap();
    e.step(InputState::default()).unwrap();
    let before = e.checkpoint().unwrap();
    let mut cp = before.clone();
    cp.resources.get_mut(NAVIGATION_CARVING2D).unwrap()["grids"][GRID]["excluded_cells"] =
        serde_json::json!([]);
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
    assert!(e.restore(cp).is_err());
    assert_eq!(e.checkpoint().unwrap(), before);
}
