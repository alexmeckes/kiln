#[allow(dead_code)]
#[path = "../examples/support/particles.rs"]
mod fixture;
use engine_core::{EngineBuilder, InputState, Transform};
use engine_features::*;
use serde_json::json;
const CHILD: &str = "98000000-0000-4000-8000-000000000003";
fn scene() -> engine_model::Scene {
    let mut scene = fixture::scene(ParticleEmitter {
        autoplay: true,
        burst: 40,
        capacity: 64,
        lifetime_ticks: [1, 1],
        sub_emitters: vec![ParticleSubEmitter {
            trigger: ParticleTrigger::Death,
            target: CHILD.into(),
            count: 2,
        }],
        ..Default::default()
    });
    scene.entities.insert(
        CHILD.into(),
        engine_model::EntityDef {
            label: "Child".into(),
            parent: None,
            components: std::collections::BTreeMap::from([
                ("engine.transform3d@1".into(), json!(Transform::default())),
                (
                    PARTICLE_EMITTER.into(),
                    json!(ParticleEmitter {
                        capacity: 128,
                        acceleration: [0.; 3],
                        velocity_min: [0.; 3],
                        velocity_max: [0.; 3],
                        ..Default::default()
                    }),
                ),
            ]),
        },
    );
    scene
}
fn builder() -> EngineBuilder {
    let mut b = EngineBuilder::new();
    b.add_plugin(FeaturesPlugin).unwrap();
    b
}
#[test]
fn death_delivery_is_next_tick_and_queue_saturation_is_observable_and_saved() {
    let mut e = builder().build(scene(), 1).unwrap();
    e.advance(2, InputState::default()).unwrap();
    let s = e.world().get::<ParticleState>(fixture::EMITTER).unwrap();
    assert_eq!(s.expired, 40);
    assert_eq!(s.sub_emitted, 64);
    assert_eq!(s.sub_dropped, 16);
    let child = e.world().get::<ParticleState>(CHILD).unwrap();
    assert_eq!(child.pending.len(), 32);
    assert!(child.particles.is_empty());
    let before = e.checkpoint().unwrap();
    let mut restored = e.restored_candidate(before).unwrap();
    for _ in 0..10 {
        e.step(InputState::default()).unwrap();
        restored.step(InputState::default()).unwrap();
        assert_eq!(e.checkpoint().unwrap(), restored.checkpoint().unwrap());
    }
    assert_eq!(e.world().get::<ParticleState>(CHILD).unwrap().emitted, 64);
}
#[test]
fn cyclic_and_missing_sub_emitters_are_rejected_and_preview_is_explicit() {
    for target in [fixture::EMITTER, "98000000-0000-4000-8000-000000000099"] {
        let mut s = scene();
        s.entities
            .get_mut(fixture::EMITTER)
            .unwrap()
            .components
            .get_mut(PARTICLE_EMITTER)
            .unwrap()["sub_emitters"][0]["target"] = json!(target);
        assert!(builder().build(s, 0).is_err());
    }
    assert!(
        preview_particles(&scene(), fixture::EMITTER, None, 4, None)
            .unwrap_err()
            .contains("complete scene runtime")
    );
}
#[test]
fn mesh_soft_particle_contracts_and_dormant_dependencies_are_explicit() {
    let source = ParticleEmitter {
        mesh: Some("b".repeat(64)),
        capacity: 256,
        ..Default::default()
    };
    let e = builder().build(fixture::scene(source.clone()), 0).unwrap();
    assert_eq!(particle_mesh_ids(e.world()), vec!["b".repeat(64)]);
    assert!(extract_particles(e.world()).unwrap().is_empty());
    let mut invalid = source;
    invalid.soft_distance = 0.3;
    assert!(validate_particle_emitter(&invalid).is_err());
    invalid = ParticleEmitter {
        dimension: ParticleDimension::Xy,
        soft_distance: 1.,
        ..Default::default()
    };
    assert!(validate_particle_emitter(&invalid).is_err());
}
