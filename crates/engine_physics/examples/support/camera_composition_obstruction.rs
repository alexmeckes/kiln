//! Engine-only final-camera acceptance. Every retained frame includes the entire
//! snapshot and checkpoint; the Node harness compares both platforms exactly.
use engine_core::{Engine, EngineBuilder, EngineWorld, InputState, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use engine_physics::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const TARGET: &str = "93000000-0000-4000-8000-000000000001";
const CAMERA: &str = "93000000-0000-4000-8000-000000000002";
const OWNER: &str = "93000000-0000-4000-8000-000000000003";
const OTHER: &str = "93000000-0000-4000-8000-000000000004";
const WALL: &str = "93000000-0000-4000-8000-000000000005";

fn view(x: f32) -> FollowCameraView {
    FollowCameraView {
        target: [x, 0., 0.],
        yaw: 0.,
        pitch: 0.,
        distance: 8.,
        fov_y: 0.8,
        projection: FollowCameraProjection::Perspective,
        ortho_height: 18.,
        near: 0.05,
        far: 1000.,
    }
}
fn request(
    world: &mut EngineWorld,
    owner: &str,
    x: f32,
    priority: i32,
    ticks: u32,
) -> Result<(), String> {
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
    )?;
    Ok(())
}
fn input(action: &str) -> InputState {
    InputState {
        actions: [(action.into(), 1.)].into(),
        ..Default::default()
    }
}
fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    b.enable_player_controls("pause")?;
    for name in [
        "blend",
        "interrupt",
        "impulse",
        "center",
        "move_wall",
        "clear_wall",
        "overlap_wall",
        "expire",
    ] {
        b.register_action(name, "Final camera fixture control", 0., 1.)?;
    }
    b.add_plugin(PhysicsPlugin)?;
    b.add_plugin(FeaturesPlugin)?;
    b.add_plugin(CameraCompositionPlugin)?;
    b.add_plugin(PhysicsCameraPlugin)?;
    b.add_plugin(PhysicsCameraCompositionPlugin)?;
    b.add_system(
        SystemDescriptor::new("fixture.final_camera_controls")
            .before("physics.step")
            .before("features.follow_camera"),
        |w, c| {
            if c.input.action("blend") > 0. {
                request(w, OWNER, 4., 10, 8)?;
            }
            if c.input.action("interrupt") > 0. {
                request(w, OTHER, -2., 20, 6)?;
            }
            if c.input.action("center") > 0. {
                request(w, OWNER, 0., 10, 0)?;
            }
            if c.input.action("impulse") > 0. {
                add_camera_impulse(
                    w,
                    CameraImpulseRequest {
                        owner: w.entity_lifetime(OWNER).ok_or("Missing impulse owner")?,
                        translation: [4., 0., 0.],
                        yaw: 0.,
                        pitch: 0.,
                        duration_ticks: 12,
                        wave: CameraImpulseWave::Decay,
                    },
                )?;
            }
            for (action, position) in [
                ("move_wall", [0., 0., 4.]),
                ("clear_wall", [20., 0., 4.]),
                ("overlap_wall", [0., 0., 0.]),
            ] {
                if c.input.action(action) > 0. {
                    w.get_mut::<Transform>(WALL)
                        .ok_or("Missing wall")?
                        .translation = position;
                }
            }
            if c.input.action("expire") > 0. && w.contains(OTHER) {
                w.despawn(OTHER)?;
            }
            Ok(())
        },
    )?;
    Ok(b)
}
fn entity(label: &str, components: BTreeMap<String, Value>) -> EntityDef {
    EntityDef {
        label: label.into(),
        parent: None,
        components,
    }
}
fn scene(wall_x: f32) -> Scene {
    Scene {
        schema_version: 1,
        id: "93000000-0000-4000-8000-000000000000".into(),
        label: "Final composed camera obstruction".into(),
        entities: [
            (
                TARGET.into(),
                entity(
                    "Target",
                    [(
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [-4., 0., 0.],
                            ..Default::default()
                        }),
                    )]
                    .into(),
                ),
            ),
            (
                CAMERA.into(),
                entity(
                    "Base camera",
                    [(
                        FOLLOW_CAMERA.into(),
                        json!(FollowCamera {
                            target: TARGET.into(),
                            offset: [0.; 3],
                            pitch: 0.,
                            distance: 8.,
                            ..Default::default()
                        }),
                    )]
                    .into(),
                ),
            ),
            (
                OWNER.into(),
                entity("Override and impulse owner", BTreeMap::new()),
            ),
            (OTHER.into(), entity("Interrupting owner", BTreeMap::new())),
            (
                WALL.into(),
                entity(
                    "Moving blocker",
                    [
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [wall_x, 0., 4.],
                                scale: [1., 4., 0.5],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY.into(),
                            json!(RigidBody {
                                kind: "kinematic".into(),
                                ..Default::default()
                            }),
                        ),
                        (
                            COLLIDER.into(),
                            json!(Collider {
                                shape: "box".into(),
                                sensor: false
                            }),
                        ),
                    ]
                    .into(),
                ),
            ),
        ]
        .into(),
    }
}
fn configured(wall_x: f32) -> Result<Engine, String> {
    let engine = builder()?
        .build(scene(wall_x), 53)
        .map_err(|e| format!("configure/build wall_x={wall_x}: {e}"))?;
    engine
        .edited_candidate(|world| {
            configure_camera_composition_obstruction(
                world,
                Some(CameraCompositionObstructionConfig {
                    radius: 0.2,
                    margin: 0.03,
                    min_distance: 0.05,
                    exclude: vec![],
                    recovery_per_tick: 0.5,
                }),
            )
        })
        .map_err(|e| format!("configure/zero-time policy wall_x={wall_x}: {e}"))
}
fn state(engine: &Engine) -> Result<&CameraCompositionObstructionState, String> {
    camera_composition_obstruction_observation(engine.world())
        .ok_or("Missing final obstruction state".into())
}
fn receipt(engine: &Engine) -> Result<&CameraCompositionObstructionReceipt, String> {
    state(engine)?
        .receipt
        .as_ref()
        .ok_or("Missing final obstruction receipt".into())
}
fn capture(engine: &Engine, label: &str) -> Result<Value, String> {
    let snapshot = engine
        .snapshot()
        .map_err(|e| format!("capture/{label}/snapshot: {e}"))?;
    let checkpoint = engine
        .checkpoint()
        .map_err(|e| format!("capture/{label}/checkpoint: {e}"))?;
    Ok(
        json!({"label":label, "snapshot":snapshot, "checkpoint":checkpoint, "obstruction":state(engine)?}),
    )
}
fn corrected(engine: &Engine) -> Result<(), String> {
    let r = receipt(engine)?;
    if r.requested_view == r.resolved_view || r.requested_eye == r.resolved_eye {
        return Err("Final sweep did not change the raw blended/offset eye".into());
    }
    let requested = composed_camera_view(engine.world())
        .cloned()
        .or(base_follow_camera_view(engine.world())?);
    if requested.as_ref() != Some(&r.requested_view) {
        return Err("Final bridge changed or failed to record the raw composition".into());
    }
    if follow_camera_view(engine.world())?.as_ref() != Some(&r.resolved_view) {
        return Err("Public camera consumer did not receive the final corrected view".into());
    }
    Ok(())
}
fn continue_exact(
    engine: &mut Engine,
    label: &str,
    actions: &[&str],
) -> Result<Vec<Value>, String> {
    let saved = serde_json::from_str(
        &serde_json::to_string(
            &engine
                .checkpoint()
                .map_err(|e| format!("continuation/{label}/save: {e}"))?,
        )
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut restored = engine
        .restored_candidate(saved)
        .map_err(|e| format!("continuation/{label}/restore: {e}"))?;
    if engine.checkpoint()? != restored.checkpoint()?
        || engine.snapshot()? != restored.snapshot()?
    {
        return Err("Restore recomputed historical camera or physics state".into());
    }
    let mut frames = Vec::new();
    for (tick, action) in actions.iter().enumerate() {
        let input = if action.is_empty() {
            InputState::default()
        } else {
            input(action)
        };
        engine
            .step(input.clone())
            .map_err(|e| format!("continuation/{label}/live step {tick} {action}: {e}"))?;
        restored
            .step(input)
            .map_err(|e| format!("continuation/{label}/restored step {tick} {action}: {e}"))?;
        if engine.checkpoint()? != restored.checkpoint()?
            || engine.snapshot()? != restored.snapshot()?
        {
            return Err(format!(
                "Final camera restored continuation differs at tick {tick}"
            ));
        }
        frames.push(capture(engine, action)?);
    }
    Ok(frames)
}

pub fn run() -> Result<Value, String> {
    let mut cases = Vec::new();
    let mut blend = configured(0.)?;
    blend.step(InputState::default())?;
    let initial = capture(&blend, "safe base endpoint")?;
    blend.step(input("blend"))?;
    blend.advance(3, InputState::default())?;
    // Both endpoint sightlines are at x +/-4; the midpoint passes through x=0.
    if receipt(&blend)?.requested_view.target[0] != 0. || receipt(&blend)?.sightline_hit.is_none() {
        return Err("Safe-endpoint blend did not encounter the midpoint wall".into());
    }
    corrected(&blend)?;
    let midpoint = capture(&blend, "blocked midpoint")?;
    blend.step(input("interrupt"))?;
    let interrupted = capture(&blend, "interrupted while blocked")?;
    let continuation = continue_exact(
        &mut blend,
        "blend",
        &["", "", "expire", "", "", "", "", "", "", "", "", ""],
    )?;
    if camera_composition_observation(blend.world())
        .unwrap()
        .active
        .is_none()
    {
        return Err("Expiring interrupt owner lost the retained lower-priority override".into());
    }
    cases.push(json!({"kind":"blend_interrupt_expiry", "initial":initial, "midpoint":midpoint, "interrupted":interrupted, "continuation":continuation}));

    let mut impulse = configured(0.)?;
    impulse.step(InputState::default())?;
    impulse.step(input("impulse"))?;
    if receipt(&impulse)?.requested_view.target[0] != 0.
        || receipt(&impulse)?.sightline_hit.is_none()
    {
        return Err("Translated impulse escaped the final obstruction pass".into());
    }
    corrected(&impulse)?;
    let blocked = capture(&impulse, "impulse moved final sightline into blocker")?;
    let continuation = continue_exact(
        &mut impulse,
        "impulse",
        &[
            "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "",
        ],
    )?;
    cases.push(json!({"kind":"impulse", "blocked":blocked, "continuation":continuation}));

    let mut temporal = configured(20.)?;
    temporal = temporal
        .edited_candidate(|world| {
            let wall = world
                .get_mut::<Transform>(WALL)
                .ok_or("Missing temporal blocker")?;
            wall.translation = [-2., 0., 8.];
            wall.scale = [0.5, 4., 1.];
            Ok(())
        })
        .map_err(|e| format!("temporal/zero-time wall pose+scale edit: {e}"))?;
    temporal.step(InputState::default())?;
    temporal.step(input("impulse"))?;
    if receipt(&temporal)?.sightline_hit.is_some() || receipt(&temporal)?.temporal_hit.is_none() {
        return Err(
            "Clear endpoint sightline missed the obstructed previous-to-current eye segment".into(),
        );
    }
    corrected(&temporal)?;
    let crossing = capture(&temporal, "impulse eye path crossed lateral wall")?;
    let continuation = continue_exact(
        &mut temporal,
        "temporal",
        &[
            "",
            "",
            "",
            "clear_wall",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
        ],
    )?;
    cases.push(
        json!({"kind":"temporal_eye_sweep", "crossing":crossing, "continuation":continuation}),
    );

    let mut moving = configured(20.)?;
    moving.step(input("center"))?;
    if receipt(&moving)?.sightline_hit.is_some() {
        return Err("Distant wall obstructed clear sightline".into());
    }
    moving.step(input("move_wall"))?;
    corrected(&moving)?;
    let blocked = capture(&moving, "moving wall arrived")?;
    let historical = state(&moving)?.clone();
    moving.set_player_paused(true)?;
    moving = moving
        .edited_candidate(|w| {
            w.get_mut::<Transform>(WALL)
                .ok_or("Missing paused blocker")?
                .translation = [20., 0., 4.];
            Ok(())
        })
        .map_err(|e| format!("moving_paused/zero-time kinematic translation edit: {e}"))?;
    if state(&moving)? != &historical {
        return Err("Zero-time geometry edit resampled historical obstruction".into());
    }
    let paused = capture(&moving, "paused with edited geometry and historical hit")?;
    let paused_continuation = continue_exact(&mut moving, "moving_paused", &["", "", ""])?;
    if state(&moving)? != &historical {
        return Err("Paused camera sampled changed geometry".into());
    }
    moving.set_player_paused(false)?;
    let recovery = continue_exact(
        &mut moving,
        "moving_recovery",
        &[
            "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "",
        ],
    )?;
    let recovered = receipt(&moving)?;
    if recovered.sightline_hit.is_some() || recovered.requested_view != recovered.resolved_view {
        return Err("Final camera failed to recover after moving blocker left".into());
    }
    cases.push(json!({"kind":"moving_pause_historical_restore_recovery", "blocked":blocked, "paused":paused, "paused_continuation":paused_continuation, "recovery":recovery}));

    let mut overlap = configured(20.)?;
    overlap.step(input("center"))?;
    overlap.step(input("overlap_wall"))?;
    if receipt(&overlap)?.unresolved_overlaps.is_empty() {
        return Err("Initial overlap was not exposed as unresolved geometry".into());
    }
    let initial_overlap = capture(&overlap, "blocker enveloped target")?;
    let continuation = continue_exact(
        &mut overlap,
        "initial_overlap",
        &[
            "",
            "clear_wall",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
            "",
        ],
    )?;
    cases.push(json!({"kind":"initial_overlap", "initial_overlap":initial_overlap, "continuation":continuation}));
    Ok(json!({"cases":cases, "checks":{
        "safe_endpoints_blocked_midpoint":true, "final_impulse_sweep":true, "temporal_eye_sweep":true,
        "interrupted_blend_owner_expiry":true, "moving_geometry":true,
        "pause_frozen":true, "historical_geometry_not_resampled":true,
        "complete_checkpoint_continuation":true, "bounded_recovery":true,
        "unresolved_initial_overlap_reported":true
    }}))
}
