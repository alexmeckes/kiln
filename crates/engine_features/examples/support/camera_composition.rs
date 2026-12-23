//! Shared public-SDK camera fixture; no game factory or renderer dependencies.
#![allow(dead_code)]
use engine_core::spatial::{SpatialDimensions, SpatialFilter};
use engine_core::spatial_volumes::{
    SPATIAL_VOLUME, SpatialVolumeIndex, SpatialVolumePlugin, SpatialVolumeQuery,
};
use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor};
use engine_features::*;
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct TriggerState {
    fired: bool,
}
use engine_model::{EntityDef, Scene};
use serde_json::json;
use std::collections::BTreeMap;

pub const TARGET: &str = "92000000-0000-4000-8000-000000000001";
pub const CAMERA: &str = "92000000-0000-4000-8000-000000000002";
pub const OWNER: &str = "92000000-0000-4000-8000-000000000003";
pub const OTHER: &str = "92000000-0000-4000-8000-000000000004";
pub fn view(x: f32) -> FollowCameraView {
    FollowCameraView {
        target: [x, 0., 0.],
        yaw: 0.,
        pitch: 0.7,
        distance: 12.,
        fov_y: 0.8,
        projection: FollowCameraProjection::Perspective,
        ortho_height: 18.,
        near: 0.05,
        far: 1000.,
    }
}
pub fn request(
    world: &mut EngineWorld,
    owner: &str,
    x: f32,
    priority: i32,
    ticks: u32,
) -> Result<CameraTicket, String> {
    request_camera_override(
        world,
        CameraOverrideRequest {
            owner: world
                .entity_lifetime(owner)
                .ok_or("Missing fixture owner")?,
            source: CameraSource::View { view: view(x) },
            priority,
            blend_ticks: ticks,
        },
    )
}
pub fn impulse(world: &mut EngineWorld, ticks: u32) -> Result<CameraTicket, String> {
    add_camera_impulse(
        world,
        CameraImpulseRequest {
            owner: world
                .entity_lifetime(OWNER)
                .ok_or("Missing fixture owner")?,
            translation: [2., 0., 0.],
            yaw: 0.1,
            pitch: 0.05,
            duration_ticks: ticks,
            wave: CameraImpulseWave::Decay,
        },
    )
}
pub fn input(action: &str) -> InputState {
    InputState {
        actions: [(action.into(), 1.)].into(),
        ..Default::default()
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.enable_player_controls("pause")?;
    for action in [
        "select_camera",
        "enter_trigger",
        "interrupt_blend",
        "impulse",
        "destroy_owner",
        "destroy_interrupt_owner",
    ] {
        builder.register_action(action, "Camera composition fixture control", 0., 1.)?;
    }
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_plugin(SpatialVolumePlugin)?;
    builder.register_resource("fixture.camera_trigger@1", TriggerState::default(), |_| {
        Ok(())
    })?;
    builder.add_plugin(CameraCompositionPlugin)?;
    builder.add_system(
        SystemDescriptor::new("camera_fixture.controls").before("features.follow_camera"),
        |world, context| {
            if context.input.action("enter_trigger") > 0. {
                world
                    .get_mut::<engine_core::Transform>(TARGET)
                    .unwrap()
                    .translation[0] = 4.;
            }
            let entered = !world.resource::<TriggerState>().unwrap().fired
                && SpatialVolumeIndex::sample(world, SpatialDimensions::Xyz)?
                    .overlap(
                        &SpatialVolumeQuery::sphere([4., 0., 0.], 0.5),
                        SpatialFilter::default(),
                        8,
                    )?
                    .iter()
                    .any(|hit| hit.owner.entity_id == TARGET);
            if entered {
                request(world, OWNER, 8., 10, 12)?;
                world.resource_mut::<TriggerState>().unwrap().fired = true;
            }
            if context.input.action("select_camera") > 0. {
                request(world, OWNER, 8., 10, 12)?;
            }
            if context.input.action("interrupt_blend") > 0. {
                request(world, OTHER, -6., 20, 8)?;
            }
            if context.input.action("impulse") > 0. {
                impulse(world, 12)?;
            }
            if context.input.action("destroy_owner") > 0. && world.contains(OWNER) {
                world.despawn(OWNER)?;
            }
            if context.input.action("destroy_interrupt_owner") > 0. && world.contains(OTHER) {
                world.despawn(OTHER)?;
            }
            Ok(())
        },
    )?;
    Ok(builder)
}
pub fn scene() -> Scene {
    let entity = |label: &str, components: BTreeMap<String, serde_json::Value>| EntityDef {
        label: label.into(),
        parent: None,
        components,
    };
    Scene {
        schema_version: 1, id: "92000000-0000-4000-8000-000000000000".into(), label: "Owned interruptible camera composition".into(),
        entities: [
            (TARGET.into(), entity("Target", [("engine.transform3d@1".into(), json!({"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}))].into())),
            (CAMERA.into(), entity("Camera", [(FOLLOW_CAMERA.into(), json!({"target":TARGET,"offset":[0,0,0],"pitch":0.7,"distance":12,"fov_y":0.8,"far":1000}))].into())),
            (OWNER.into(), entity("Override owner", BTreeMap::new())),
            (OTHER.into(), entity("Interrupt owner", BTreeMap::new())),
        ].into(),
    }
}
pub fn run() -> Result<serde_json::Value, String> {
    let mut source = scene();
    source.entities.get_mut(TARGET).unwrap().components.insert(
        SPATIAL_VOLUME.into(),
        json!({"shape":{"kind":"sphere","radius":0.25},"offset":[0,0,0],"layers":1}),
    );
    let mut engine = builder()?.build(source, 47)?;
    engine.step(InputState::default())?;
    let mut frames = vec![engine.snapshot()?];
    let mut checkpoints = vec![engine.checkpoint()?];
    engine.step(input("enter_trigger"))?;
    if !engine.world().resource::<TriggerState>().unwrap().fired {
        return Err("Spatial trigger did not select camera".into());
    }
    engine.advance(3, InputState::default())?;
    frames.push(engine.snapshot()?);
    checkpoints.push(engine.checkpoint()?);
    engine.step(input("interrupt_blend"))?;
    engine.step(input("impulse"))?;
    engine = engine.edited_candidate(|world| {
        add_camera_impulse(
            world,
            CameraImpulseRequest {
                owner: world.entity_lifetime(OTHER).unwrap(),
                translation: [0., 0.5, 0.],
                yaw: 0.05,
                pitch: 0.,
                duration_ticks: 18,
                wave: CameraImpulseWave::Oscillate { cycles: 3 },
            },
        )?;
        Ok(())
    })?;
    let saved = serde_json::from_str(
        &serde_json::to_string(&engine.checkpoint()?).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    frames.push(engine.snapshot()?);
    checkpoints.push(engine.checkpoint()?);
    engine.set_player_paused(true)?;
    let paused = composed_camera_view(engine.world()).cloned();
    engine.advance(5, InputState::default())?;
    if composed_camera_view(engine.world()).cloned() != paused {
        return Err("Paused camera advanced".into());
    }
    engine.set_player_paused(false)?;
    engine.advance(16, InputState::default())?;
    let expected = engine.snapshot()?;
    let expected_checkpoint = engine.checkpoint()?;
    engine.restore(saved)?;
    engine.advance(16, InputState::default())?;
    if engine.snapshot()? != expected || engine.checkpoint()? != expected_checkpoint {
        return Err("Camera checkpoint continuation differs".into());
    }
    frames.push(expected);
    checkpoints.push(expected_checkpoint);
    engine.step(input("destroy_owner"))?;
    frames.push(engine.snapshot()?);
    checkpoints.push(engine.checkpoint()?);
    engine.step(input("destroy_interrupt_owner"))?;
    let returning = engine.checkpoint()?;
    if camera_composition_observation(engine.world())
        .unwrap()
        .active
        .is_some()
        || camera_composition_observation(engine.world())
            .unwrap()
            .blend
            .is_none()
    {
        return Err("Expired winning owner did not start its return blend".into());
    }
    frames.push(engine.snapshot()?);
    checkpoints.push(returning.clone());
    engine.advance(10, InputState::default())?;
    let settled = engine.checkpoint()?;
    if composed_camera_view(engine.world()).is_some() {
        return Err("Camera override failed to settle back to its base".into());
    }
    engine.restore(returning)?;
    engine.advance(10, InputState::default())?;
    if engine.checkpoint()? != settled {
        return Err("Return blend checkpoint continuation differs".into());
    }
    frames.push(engine.snapshot()?);
    checkpoints.push(settled);
    Ok(
        json!({"catalog":engine.catalog(),"frames":frames,"checkpoints":checkpoints,"checkpoint_roundtrip":true,"pause_frozen":true,"spatial_trigger_selected":true,"final_camera":composed_camera_view(engine.world())}),
    )
}
