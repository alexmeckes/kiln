#[path = "../examples/support/lighting.rs"]
mod fixture;
use engine_physics2d::*;
use serde_json::json;
#[test]
fn moving_shadow_save_continuation() {
    fixture::run().unwrap();
}
#[test]
fn silhouettes_and_capacity_are_explicit() {
    for shape in [
        ColliderShape2d::Box,
        ColliderShape2d::Circle,
        ColliderShape2d::Capsule,
    ] {
        let scale = if shape == ColliderShape2d::Capsule {
            [2., 4., 1.]
        } else {
            [2., 2., 1.]
        };
        let p = collider_occluder2d(
            &Collider2d {
                shape,
                ..Default::default()
            },
            scale,
            &Default::default(),
        )
        .unwrap();
        assert_eq!(
            p.vertices.len(),
            if shape == ColliderShape2d::Box { 4 } else { 16 }
        );
        p.validate().unwrap();
    }
    let mut source = fixture::scene();
    source
        .entities
        .get_mut(fixture::BODY)
        .unwrap()
        .components
        .insert(
            engine_model::LIGHT2D_OCCLUDER.into(),
            json!({"vertices":[[0,0],[1,0],[0,1]]}),
        );
    assert!(fixture::builder().unwrap().build(source, 7).is_err());
    let mut source = fixture::scene();
    let base = source.entities[fixture::BODY].clone();
    for i in 10..42 {
        source
            .entities
            .insert(format!("77000000-0000-4000-8000-{i:012}"), base.clone());
    }
    assert!(fixture::builder().unwrap().build(source, 7).is_err());
    let mut source = fixture::scene();
    source
        .entities
        .get_mut(fixture::BODY)
        .unwrap()
        .components
        .get_mut(COLLIDER2D)
        .unwrap()["shape"] = json!("compound");
    assert!(fixture::builder().unwrap().build(source, 7).is_err());
}
#[test]
fn live_geometry_changes_validate_without_mutating_source() {
    let mut e = fixture::builder()
        .unwrap()
        .build(fixture::scene(), 7)
        .unwrap();
    e = e
        .edited_candidate(|world| {
            world.get_mut::<Collider2d>(fixture::BODY).unwrap().shape = ColliderShape2d::Capsule;
            Ok(())
        })
        .unwrap();
    let state = e.snapshot().unwrap();
    let a = e.world().presentation().unwrap();
    let b = e.world().presentation().unwrap();
    assert_eq!(a, b);
    assert_eq!(e.snapshot().unwrap(), state);
    assert_eq!(
        a.iter()
            .find(|e| e.id == fixture::BODY)
            .unwrap()
            .light2d_occluder
            .as_ref()
            .unwrap()
            .vertices
            .len(),
        16
    );
}
