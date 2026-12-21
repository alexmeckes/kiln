#![allow(dead_code)]
use engine_core::{EngineBuilder, InputState, Transform};
use engine_features::*;
use engine_physics::*;
use serde_json::{Value, json};
pub const EMITTER: &str = "e7600000-0000-4000-8000-000000000001";
pub const CHILD: &str = "e7600000-0000-4000-8000-000000000002";
pub const FLOOR: &str = "e7600000-0000-4000-8000-000000000003";
pub fn source() -> ParticleEmitter {
    ParticleEmitter {
        autoplay: true,
        capacity: 8,
        burst: 4,
        lifetime_ticks: [120, 120],
        velocity_min: [0., -8., 0.],
        velocity_max: [0., -8., 0.],
        acceleration: [0.; 3],
        collision: Some(ParticleCollision {
            dimension: PerceptionDimension::Xyz,
            response: ParticleCollisionResponse::Bounce,
            restitution: 0.75,
            friction: 0.2,
            max_hits: 4,
            memberships: u32::MAX,
            filter: u32::MAX,
        }),
        sub_emitters: vec![ParticleSubEmitter {
            trigger: ParticleTrigger::Collision,
            target: CHILD.into(),
            count: 2,
        }],
        ..Default::default()
    }
}
pub fn scene() -> engine_model::Scene {
    serde_json::from_value(json!({"schema_version":1,"id":"e7600000-0000-4000-8000-000000000000","label":"Particle collision fixture","entities":{
        EMITTER:{"label":"Colliding sparks","components":{"engine.transform3d@1":Transform{translation:[0.,1.,0.],..Default::default()},PARTICLE_EMITTER:source()}},
        CHILD:{"label":"Impact sub-emitter","components":{"engine.transform3d@1":Transform::default(),PARTICLE_EMITTER:ParticleEmitter{capacity:64,velocity_min:[0.;3],velocity_max:[0.;3],acceleration:[0.;3],lifetime_ticks:[20,20],..Default::default()}}},
        FLOOR:{"label":"Fixed floor","components":{"engine.transform3d@1":Transform{translation:[0.,-0.5,0.],scale:[10.,1.,10.],..Default::default()},RIGID_BODY:RigidBody{kind:"fixed".into(),..Default::default()},COLLIDER:Collider{shape:"box".into(),sensor:false}}}
    }})).unwrap()
}
pub fn builder(features_first: bool) -> EngineBuilder {
    let mut b = EngineBuilder::new();
    if features_first {
        b.add_plugin(FeaturesPlugin).unwrap();
    }
    b.add_plugin(PhysicsPlugin).unwrap();
    if !features_first {
        b.add_plugin(FeaturesPlugin).unwrap();
    }
    b
}
pub fn run() -> Result<Value, String> {
    let mut cases = Vec::new();
    for first in [false, true] {
        let mut e = builder(first).build(scene(), 73)?;
        e.advance(9, InputState::default())?;
        let state = e.world().get::<ParticleState>(EMITTER).unwrap();
        if state.particles.iter().any(|p| {
            p.motion.as_ref().unwrap().hits != 1 || p.motion.as_ref().unwrap().velocity[1] <= 0.
        }) || state.sub_emitted != 8
        {
            return Err("Particle floor collision or child delivery failed".into());
        }
        let saved = e.checkpoint()?;
        let mut restored = e.restored_candidate(saved.clone())?;
        let mut frames = Vec::new();
        for tick in 0..30 {
            e.step(InputState::default())?;
            restored.step(InputState::default())?;
            if e.checkpoint()? != restored.checkpoint()? {
                return Err("Particle collision continuation diverged".into());
            }
            if tick % 5 == 0 {
                frames.push(e.snapshot()?);
            }
        }
        let before = e.checkpoint()?;
        let particles = extract_particles(e.world())?;
        if before != e.checkpoint()? {
            return Err("Particle projection changed simulation".into());
        }
        cases.push(
            json!({"saved":saved,"frames":frames,"final":e.checkpoint()?,"particles":particles}),
        );
    }
    Ok(json!({"cases":cases}))
}
