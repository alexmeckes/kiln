#[allow(dead_code)]
#[path = "../examples/support/network_pages_fixture.rs"]
mod fixture;
#[test]
fn streamed_authority_and_world_barriers_preserve_pages_and_saves() {
    fixture::run().unwrap();
}
#[test]
fn canceled_travel_rejects_old_page_delivery_and_children_are_opt_in() {
    use engine_runtime::{network::*, session::WorldSession};
    use fixture::base;
    let (mut s, pages) = fixture::server(None).unwrap();
    fixture::deliver(&mut s, &pages).unwrap();
    let epoch = s
        .prepare_world_transition(base::OUT, s.world_observation().unwrap().epoch)
        .unwrap()
        .epoch;
    let plan = s.page_plan().unwrap().unwrap();
    s.cancel_world_transition(epoch).unwrap();
    let before = s.simulation().engine().checkpoint().unwrap();
    assert!(s.admit_pages(&plan, &pages).is_err());
    assert_eq!(s.simulation().engine().checkpoint().unwrap(), before);
    let (mut bundle, pages) = fixture::bundle();
    for entity in bundle
        .scenes
        .get_mut(base::ROOT)
        .unwrap()
        .entities
        .values_mut()
    {
        if let Some(v) = entity.components.get_mut(NETWORK_VISIBILITY) {
            v["streamed_children"] = serde_json::json!(false);
        }
    }
    let mut builder = base::builder().unwrap();
    builder.add_plugin(engine_physics::PhysicsPlugin).unwrap();
    let world = WorldSession::from_builder(bundle, 7, builder).unwrap();
    let mut s = base::server_from_world(world).unwrap();
    fixture::deliver(&mut s, &pages).unwrap();
    let identity = s.view_identity().unwrap();
    let view = s
        .connect_view("alice", &base::ticket("alice"), &identity)
        .unwrap();
    assert!(
        !view
            .entities
            .values()
            .any(|e| e.presentation.as_ref().is_some_and(|r| r.terrain.is_some()))
    );
}
