//! Generate complete stock-runtime checkpoints for browser GPU acceptance.
#[allow(dead_code)]
#[path = "../../engine_features/examples/support/camera_composition.rs"]
mod fixture;
use engine_core::{InputState, Transform};
use engine_features::{
    CameraCompositionObstructionConfig, CameraImpulseRequest, CameraImpulseWave,
    CameraOverrideRequest, CameraSource, FollowCameraProjection, FollowCameraView,
    add_camera_impulse, camera_composition_obstruction_active,
    camera_composition_obstruction_observation, configure_camera_composition_obstruction,
    follow_camera_view, request_camera_override,
};
use engine_model::{EntityDef, Scene};
use engine_physics::RigidBody;
use engine_runtime::Simulation;
use serde_json::json;
fn execute() -> Result<serde_json::Value, String> {
    let mut scene = fixture::scene();
    scene
        .entities
        .get_mut(fixture::TARGET)
        .unwrap()
        .components
        .insert(
            "engine.shape@1".into(),
            json!({"kind":"box","color":[0.1,0.7,0.9]}),
        );
    let mut simulation = Simulation::new(scene.clone(), 47)?;
    simulation.engine_mut().step(InputState::default())?;
    let baseline = simulation.try_checkpoint()?;
    *simulation.engine_mut() = simulation.engine().edited_candidate(|world| {
        fixture::request(world, fixture::OWNER, 8., 10, 12)?;
        Ok(())
    })?;
    simulation.engine_mut().advance(4, InputState::default())?;
    let blend = simulation.try_checkpoint()?;
    *simulation.engine_mut() = simulation.engine().edited_candidate(|world| {
        fixture::request(world, fixture::OTHER, -6., 20, 8)?;
        fixture::impulse(world, 12)?;
        Ok(())
    })?;
    simulation.engine_mut().advance(3, InputState::default())?;
    let interrupted = simulation.try_checkpoint()?;
    // Stock runtimes have no pause action; host suspension retains this exact frame.
    // The shared features fixture separately verifies registered kernel pause.
    let paused = simulation.try_checkpoint()?;
    simulation.engine_mut().advance(16, InputState::default())?;
    let continuation = simulation.try_checkpoint()?;
    Ok(
        json!({"scene":scene,"phases":{"baseline":baseline,"blend":blend,"interrupted":interrupted,"paused":paused},"continuation":continuation,"continuation_ticks":16,"obstruction":obstruction_proof()?}),
    )
}

const WALL: &str = "92000000-0000-4000-8000-000000000005";

fn obstruction_view(x: f32) -> FollowCameraView {
    FollowCameraView {
        pitch: 0.,
        ..fixture::view(x)
    }
}

/// Capture both the historical frame and complete native future. The browser
/// restores these checkpoints; it never fabricates producer-owned receipts.
fn obstruction_phase(simulation: &Simulation, scene: &Scene) -> Result<serde_json::Value, String> {
    let checkpoint = simulation.try_checkpoint()?;
    let mut future = Simulation::from_checkpoint(scene.clone(), checkpoint.clone())?;
    future.engine_mut().step(InputState::default())?;
    let next = future.try_checkpoint()?;
    let view = follow_camera_view(future.engine().world())?;
    let active = camera_composition_obstruction_active(future.engine().world());
    let observation = camera_composition_obstruction_observation(future.engine().world()).cloned();
    future.engine_mut().advance(3, InputState::default())?;
    let continuation = future.try_checkpoint()?;
    let mut restored = simulation.saved_candidate(simulation.save_game("Final camera proof")?)?;
    restored.engine_mut().advance(4, InputState::default())?;
    if restored.try_checkpoint()? != continuation {
        return Err("Native final-camera saved continuation differs".into());
    }
    Ok(json!({
        "checkpoint": checkpoint,
        "next": next,
        "view": view,
        "protected": active,
        "observation": observation,
        "continuation": continuation,
        "continuation_ticks": 3,
    }))
}

fn obstruction_proof() -> Result<serde_json::Value, String> {
    let mut scene = fixture::scene();
    let transform = |translation, scale| {
        json!(Transform {
            translation,
            scale,
            ..Transform::default()
        })
    };
    scene
        .entities
        .get_mut(fixture::TARGET)
        .unwrap()
        .components
        .extend([
            (
                "engine.transform3d@1".into(),
                transform([-4., 0., 0.], [1.; 3]),
            ),
            (
                "engine.shape@1".into(),
                json!({"kind":"box","color":[0.1,0.7,0.9]}),
            ),
        ]);
    scene
        .entities
        .get_mut(fixture::CAMERA)
        .unwrap()
        .components
        .get_mut("engine.follow_camera@1")
        .unwrap()["pitch"] = json!(0.);
    for (id, x, color) in [
        (fixture::OWNER, 0., [0.9, 0.8, 0.1]),
        (fixture::OTHER, 4., [0.3, 0.9, 0.3]),
    ] {
        scene.entities.get_mut(id).unwrap().components.extend([
            (
                "engine.transform3d@1".into(),
                transform([x, 0., 0.], [0.7; 3]),
            ),
            ("engine.shape@1".into(), json!({"kind":"box","color":color})),
        ]);
    }
    scene.entities.insert(
        WALL.into(),
        EntityDef {
            label: "Moving final-camera obstacle".into(),
            parent: None,
            components: [
                (
                    "engine.transform3d@1".into(),
                    transform([0., 0., 3.], [4., 8., 0.5]),
                ),
                (
                    "engine.rigid_body@1".into(),
                    json!(RigidBody {
                        kind: "fixed".into(),
                        ..Default::default()
                    }),
                ),
                (
                    "engine.collider@1".into(),
                    json!({"shape":"box","sensor":false}),
                ),
                (
                    "engine.shape@1".into(),
                    json!({"kind":"box","color":[0.7,0.15,0.2]}),
                ),
            ]
            .into(),
        },
    );
    let policy = CameraCompositionObstructionConfig {
        recovery_per_tick: 0.5,
        ..Default::default()
    };
    let mut simulation = Simulation::new(scene.clone(), 47)?;
    simulation.engine_mut().step(InputState::default())?;
    *simulation.engine_mut() = simulation.engine().edited_candidate(|world| {
        configure_camera_composition_obstruction(world, Some(policy.clone()))?;
        request_camera_override(
            world,
            CameraOverrideRequest {
                owner: world.entity_lifetime(fixture::OWNER).unwrap(),
                source: CameraSource::View {
                    view: obstruction_view(4.),
                },
                priority: 10,
                blend_ticks: 8,
            },
        )?;
        Ok(())
    })?;
    let mut phases = std::collections::BTreeMap::new();
    phases.insert("activation", obstruction_phase(&simulation, &scene)?);
    simulation.engine_mut().advance(4, InputState::default())?;
    phases.insert("blend", obstruction_phase(&simulation, &scene)?);
    *simulation.engine_mut() = simulation.engine().edited_candidate(|world| {
        request_camera_override(
            world,
            CameraOverrideRequest {
                owner: world.entity_lifetime(fixture::OTHER).unwrap(),
                source: CameraSource::View {
                    view: obstruction_view(0.),
                },
                priority: 20,
                blend_ticks: 0,
            },
        )?;
        add_camera_impulse(
            world,
            CameraImpulseRequest {
                owner: world.entity_lifetime(fixture::OWNER).unwrap(),
                translation: [0.25, 0., 0.],
                yaw: 0.15,
                pitch: 0.04,
                duration_ticks: 24,
                wave: CameraImpulseWave::Decay,
            },
        )?;
        Ok(())
    })?;
    simulation.engine_mut().step(InputState::default())?;
    phases.insert("shake", obstruction_phase(&simulation, &scene)?);
    phases.insert("paused", obstruction_phase(&simulation, &scene)?);
    *simulation.engine_mut() = simulation.engine().edited_candidate(|world| {
        world.get_mut::<Transform>(WALL).unwrap().translation[2] = 5.;
        Ok(())
    })?;
    phases.insert("moving_obstacle", obstruction_phase(&simulation, &scene)?);
    simulation.engine_mut().step(InputState::default())?;
    *simulation.engine_mut() = simulation.engine().edited_candidate(|world| {
        world.get_mut::<Transform>(WALL).unwrap().translation[0] = 20.;
        Ok(())
    })?;
    phases.insert("recovery", obstruction_phase(&simulation, &scene)?);
    simulation.engine_mut().advance(30, InputState::default())?;
    phases.insert("clear", obstruction_phase(&simulation, &scene)?);
    *simulation.engine_mut() = simulation
        .engine()
        .edited_candidate(|world| configure_camera_composition_obstruction(world, None))?;
    phases.insert("disabled", obstruction_phase(&simulation, &scene)?);
    simulation.engine_mut().step(InputState::default())?;
    *simulation.engine_mut() = simulation.engine().edited_candidate(|world| {
        configure_camera_composition_obstruction(world, Some(policy.clone()))?;
        request_camera_override(
            world,
            CameraOverrideRequest {
                owner: world.entity_lifetime(fixture::OTHER).unwrap(),
                source: CameraSource::View {
                    view: FollowCameraView {
                        projection: FollowCameraProjection::Orthographic,
                        ..obstruction_view(1.)
                    },
                },
                priority: 30,
                blend_ticks: 0,
            },
        )?;
        Ok(())
    })?;
    phases.insert("cut", obstruction_phase(&simulation, &scene)?);
    Ok(json!({"scene":scene,"wall":WALL,"phases":phases}))
}
fn main() {
    match execute() {
        Ok(result) => println!("{result}"),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
