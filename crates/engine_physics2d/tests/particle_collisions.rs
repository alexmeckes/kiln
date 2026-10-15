#[path = "../examples/support/particle_collisions.rs"]
mod fixture;
use engine_core::InputState;
use engine_features::*;
#[test]
fn collisions_save_and_plugin_orders() {
    fixture::run().unwrap();
}
#[test]
fn kill_is_expiration_and_queues_next_tick_child_at_impact() {
    let mut scene = fixture::scene();
    let mut source = fixture::source();
    source.collision.as_mut().unwrap().response = ParticleCollisionResponse::Kill;
    scene
        .entities
        .get_mut(fixture::EMITTER)
        .unwrap()
        .components
        .insert(PARTICLE_EMITTER.into(), serde_json::json!(source));
    let mut e = fixture::builder(false).build(scene, 1).unwrap();
    e.advance(9, InputState::default()).unwrap();
    let s = e.world().get::<ParticleState>(fixture::EMITTER).unwrap();
    assert_eq!(s.expired, 4);
    assert!(s.particles.is_empty());
    assert_eq!(
        e.world()
            .get::<ParticleState>(fixture::CHILD)
            .unwrap()
            .pending
            .len(),
        4
    );
    assert!(
        e.world()
            .get::<ParticleState>(fixture::CHILD)
            .unwrap()
            .particles
            .is_empty()
    );
    e.step(InputState::default()).unwrap();
    let child = extract_particles(e.world()).unwrap();
    assert_eq!(child.len(), 8);
    assert!(
        child
            .iter()
            .all(|p| p.position[1] >= 0. && p.position[1] < 0.001)
    );
}
#[test]
fn budget_and_missing_adapter_fail_admission() {
    let scene = fixture::scene();
    let mut b = engine_core::EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    // Strip physics components so rejection specifically comes from missing query capability.
    let mut s = scene.clone();
    s.entities.remove(fixture::FLOOR);
    let err = b.build(s, 0).err().unwrap();
    assert!(err.contains("physics plugin"), "{err}");
    let mut s = scene;
    let mut source = fixture::source();
    source.capacity = 513;
    s.entities
        .get_mut(fixture::EMITTER)
        .unwrap()
        .components
        .insert(PARTICLE_EMITTER.into(), serde_json::json!(source));
    assert!(fixture::builder(false).build(s, 0).is_err());
}
