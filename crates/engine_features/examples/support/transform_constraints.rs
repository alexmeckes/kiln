//! Public-SDK ordinary transform constraints: independent geometry and exact save proof.
use engine_core::{Engine, EngineBuilder, EngineWorld, EntityBatch, InputState, Transform};
use engine_features::*;
use engine_model::Scene;
use glam::{Quat, Vec3};
use serde_json::{Value, json};

pub const TARGET: &str = "ba8a0000-0000-4000-8000-000000000001";
pub const COPY: &str = "ba8a0000-0000-4000-8000-000000000002";
pub const PARENT: &str = "ba8a0000-0000-4000-8000-000000000003";
pub const AIM_TARGET: &str = "ba8a0000-0000-4000-8000-000000000004";
pub const AIM: &str = "ba8a0000-0000-4000-8000-000000000005";
pub const CHAIN: &str = "ba8a0000-0000-4000-8000-000000000006";
pub const OTHER: &str = "ba8a0000-0000-4000-8000-000000000007";

pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_core::activation::ActivationPlugin)?;
    builder.enable_player_controls("fixture.pause")?;
    builder.add_plugin(FeaturesPlugin)?;
    Ok(builder)
}

pub fn scene() -> Scene {
    serde_json::from_value(json!({
        "schema_version":1,"id":"ba8a0000-0000-4000-8000-000000000000","label":"Ordinary transform constraints",
        "entities":{
            TARGET:{"label":"Copy target","components":{
                "engine.transform3d@1":{"translation":[6,2,0],"rotation":[0,0,0.6,0.8],"scale":[1,1,1]}
            }},
            PARENT:{"label":"Scaled parent","components":{
                "engine.transform3d@1":{"translation":[10,0,0],"rotation":[0,0,0,1],"scale":[2,2,2]}
            }},
            COPY:{"label":"Weighted copy","parent":PARENT,"components":{
                "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                TRANSFORM_CONSTRAINT:{"target":TARGET,"weight":0.5,"position":{"offset":[2,0,0]},"rotation":{"kind":"copy","offset":[0,0,0.6,0.8]}}
            }},
            AIM_TARGET:{"label":"Aim target","components":{
                "engine.transform3d@1":{"translation":[0,0,4],"rotation":[0,0,0,1],"scale":[1,1,1]}
            }},
            AIM:{"label":"Explicit axis aim","components":{
                "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                TRANSFORM_CONSTRAINT:{"target":AIM_TARGET,"rotation":{"kind":"aim","local_forward":[1,0,0],"local_up":[0,1,0],"world_up":[0,1,0]}}
            }},
            CHAIN:{"label":"Dependent copy","components":{
                "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
                TRANSFORM_CONSTRAINT:{"target":COPY,"position":{"offset":[1,0,0]}}
            }},
            OTHER:{"label":"Unowned control","components":{
                "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}
            }}
        }
    })).unwrap()
}

pub fn check(condition: bool, message: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

pub fn near3(actual: [f32; 3], expected: [f32; 3]) -> bool {
    actual
        .iter()
        .zip(expected)
        .all(|(a, b)| (*a - b).abs() < 0.00002)
}

pub fn transform<'a>(run: &'a Engine, id: &str) -> &'a Transform {
    run.world().get::<Transform>(id).unwrap()
}

pub fn state<'a>(run: &'a Engine, id: &str) -> &'a TransformConstraintState {
    run.world().get::<TransformConstraintState>(id).unwrap()
}

fn observe(run: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?}))
}

fn restore(run: &Engine) -> Result<Engine, String> {
    let wire = serde_json::to_string(&run.checkpoint()?).map_err(|e| e.to_string())?;
    builder()?.restore_checkpoint(
        scene(),
        serde_json::from_str(&wire).map_err(|e| e.to_string())?,
    )
}

fn record(run: &Engine, label: &str, samples: &mut Vec<Value>) -> Result<(), String> {
    let observation = observe(run)?;
    let restored = restore(run)?;
    let twice = restore(&restored)?;
    check(
        observe(&restored)? == observation && observe(&twice)? == observation,
        &format!("Static JSON restore changed complete constraint state at {label}"),
    )?;
    samples.push(json!({"label":label,"observation":observation}));
    Ok(())
}

fn step(run: &mut Engine) -> Result<(), String> {
    let mut restored = restore(run)?;
    run.step(InputState::default())?;
    restored.step(InputState::default())?;
    check(
        observe(run)? == observe(&restored)?,
        "Constraint next-boundary restored continuation differs",
    )
}

pub fn edit(
    run: &mut Engine,
    change: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
) -> Result<(), String> {
    *run = run.edited_candidate(change)?;
    Ok(())
}

fn geometry() -> Result<Value, String> {
    let mut run = builder()?.build(scene(), 29)?;
    let mut samples = vec![];
    check(
        transform(&run, COPY).translation == [0.; 3]
            && transform(&run, AIM).rotation == [0., 0., 0., 1.],
        "Constraint startup changed authored transforms",
    )?;
    record(&run, "startup", &mut samples)?;
    step(&mut run)?;
    check(
        near3(transform(&run, COPY).translation, [-0.5, 0.5, 0.]),
        "World weighted copy or parent inverse is incorrect",
    )?;
    let copied = Quat::from_array(transform(&run, COPY).rotation);
    check(
        near3((copied * Vec3::X).to_array(), [0.28, 0.96, 0.]),
        "Weighted copy rotation/offset is incorrect",
    )?;
    check(transform(&run, COPY).scale == [1.; 3], "Copy changed scale")?;
    check(
        near3(transform(&run, CHAIN).translation, [10., 1., 0.]),
        "Dependent copy read an unsolved target",
    )?;
    let aimed = Quat::from_array(transform(&run, AIM).rotation);
    check(
        near3((aimed * Vec3::X).to_array(), [0., 0., 1.])
            && near3((aimed * Vec3::Y).to_array(), [0., 1., 0.]),
        "Aim did not respect explicit local forward/up and world up",
    )?;
    record(&run, "first independently expected solve", &mut samples)?;
    let held = state(&run, COPY).clone();
    edit(&mut run, |world| {
        world.set_entity_active(PARENT, false)?;
        world.get_mut::<Transform>(TARGET).unwrap().translation = [20., 8., 0.];
        Ok(())
    })?;
    step(&mut run)?;
    check(
        state(&run, COPY) == &held && near3(transform(&run, COPY).translation, [-0.5, 0.5, 0.]),
        "Inherited inactivity sampled or moved copy",
    )?;
    record(&run, "inactive ancestor retains sample", &mut samples)?;
    edit(&mut run, |world| world.set_entity_active(PARENT, true))?;
    run.set_player_paused(true)?;
    step(&mut run)?;
    check(
        state(&run, COPY) == &held,
        "Player pause sampled constraint",
    )?;
    record(&run, "paused pending target move", &mut samples)?;
    run.set_player_paused(false)?;
    step(&mut run)?;
    check(
        near3(transform(&run, COPY).translation, [2.75, 2.25, 0.]),
        "Resumed weighted copy did not use new target",
    )?;
    record(&run, "resumed copy", &mut samples)?;
    let stable = transform(&run, AIM).rotation;
    edit(&mut run, |world| {
        world.get_mut::<Transform>(AIM_TARGET).unwrap().translation = [0., 0., 0.];
        Ok(())
    })?;
    step(&mut run)?;
    check(
        transform(&run, AIM).rotation == stable
            && state(&run, AIM).status == TransformConstraintStatus::DegenerateAim,
        "Coincident aim changed rotation or omitted degeneracy",
    )?;
    record(&run, "coincident aim", &mut samples)?;
    edit(&mut run, |world| {
        world.get_mut::<Transform>(AIM_TARGET).unwrap().translation = [0., 4., 0.];
        Ok(())
    })?;
    step(&mut run)?;
    check(
        transform(&run, AIM).rotation == stable
            && state(&run, AIM).status == TransformConstraintStatus::DegenerateAim,
        "Collinear aim/up changed rotation or omitted degeneracy",
    )?;
    record(&run, "collinear aim up", &mut samples)?;
    edit(&mut run, |world| {
        world.get_mut::<Transform>(AIM_TARGET).unwrap().translation = [4., 0., 0.];
        Ok(())
    })?;
    step(&mut run)?;
    check(
        near3(
            (Quat::from_array(transform(&run, AIM).rotation) * Vec3::X).to_array(),
            [1., 0., 0.],
        ) && state(&run, AIM).status == TransformConstraintStatus::Ready,
        "Aim did not recover from degeneracy",
    )?;
    record(&run, "aim recovered", &mut samples)?;
    Ok(json!({"case":"geometry_pause_degeneracy","samples":samples}))
}

fn lifetimes() -> Result<Value, String> {
    let mut run = builder()?.build(scene(), 29)?;
    let mut samples = vec![];
    step(&mut run)?;
    let history = state(&run, COPY).clone();
    let output = transform(&run, COPY).clone();
    edit(&mut run, |world| {
        world
            .get_mut::<TransformConstraint>(COPY)
            .unwrap()
            .position
            .as_mut()
            .unwrap()
            .offset = [4., 0., 0.];
        Ok(())
    })?;
    check(
        state(&run, COPY) == &history,
        "Zero-time source edit refreshed historical sample",
    )?;
    record(&run, "pending authored offset edit", &mut samples)?;
    step(&mut run)?;
    check(
        state(&run, COPY).status == TransformConstraintStatus::SourceChanged
            && transform(&run, COPY) == &output,
        "Source edit did not latch stopped state",
    )?;
    record(&run, "source change latched", &mut samples)?;
    edit(&mut run, |world| reset_transform_constraint(world, COPY))?;
    check(
        transform(&run, COPY) == &output,
        "Reset wrote transform before gameplay boundary",
    )?;
    record(&run, "explicit source reset", &mut samples)?;
    step(&mut run)?;
    check(
        near3(transform(&run, COPY).translation, [-0.25, 0.75, 0.]),
        "Reset failed to adopt explicitly changed offset",
    )?;
    record(&run, "source reset solved", &mut samples)?;
    let target_def = run.world().scene()?.entities[TARGET].clone();
    let pinned = state(&run, COPY).target.clone();
    let retained = transform(&run, COPY).clone();
    edit(&mut run, |world| {
        world.apply_entity_batch(EntityBatch {
            despawn: [TARGET.into()].into(),
            ..Default::default()
        })?;
        Ok(())
    })?;
    record(&run, "target deletion pending", &mut samples)?;
    step(&mut run)?;
    check(
        state(&run, COPY).status == TransformConstraintStatus::TargetExpired
            && transform(&run, COPY) == &retained,
        "Destroyed target did not retain stopped output",
    )?;
    record(&run, "target expired", &mut samples)?;
    edit(&mut run, |world| world.spawn(TARGET, target_def))?;
    check(
        run.world().entity_lifetime(TARGET).unwrap() != pinned,
        "Recreated target did not change incarnation",
    )?;
    step(&mut run)?;
    check(
        state(&run, COPY).target == pinned
            && state(&run, COPY).status == TransformConstraintStatus::TargetExpired
            && transform(&run, COPY) == &retained,
        "Recreated UUID silently rebound stale constraint",
    )?;
    record(&run, "same UUID remains expired", &mut samples)?;
    edit(&mut run, |world| reset_transform_constraint(world, COPY))?;
    check(
        state(&run, COPY).target == run.world().entity_lifetime(TARGET).unwrap(),
        "Explicit reset did not adopt target incarnation",
    )?;
    step(&mut run)?;
    check(
        state(&run, COPY).status == TransformConstraintStatus::Ready
            && near3(transform(&run, COPY).translation, [-0.125, 0.875, 0.]),
        "Explicit target reset failed to resume",
    )?;
    record(&run, "explicit incarnation reset solved", &mut samples)?;
    Ok(json!({"case":"source_target_lifetimes","samples":samples}))
}

fn damping_primitives() -> Result<Value, String> {
    use engine_core::damping::{
        AngularDampingSettings, DampedAngle, DampedRotation, DampedScalar, DampedVector3,
        DampingSettings,
    };
    let settings = DampingSettings {
        response_seconds: 2.,
        max_speed: 1000.,
    };
    let oracle = DampedScalar::at(0.)?.step(1., 1., settings)?;
    check(
        (oracle.value - 0.264_241_13).abs() < 1e-7 && (oracle.velocity - 0.367_879_45).abs() < 1e-7,
        "Independent damping oracle differs",
    )?;
    let mut scalar = DampedScalar::at(0.)?;
    let mut vector = DampedVector3::at([0.; 3])?;
    let mut samples = vec![];
    let mut angle = DampedAngle::at(179_f32.to_radians())?;
    let mut rotation = DampedRotation::at(Quat::from_rotation_z(179_f32.to_radians()).to_array())?;
    for i in 0..24 {
        let target = if i < 8 { 10. } else { -10. };
        let dt = [0., 1. / 60., 0.5, 1.][i % 4];
        let settings = DampingSettings {
            response_seconds: 0.5,
            max_speed: 3.,
        };
        let saved: DampedScalar =
            serde_json::from_value(json!(scalar)).map_err(|e| e.to_string())?;
        let saved_vector: DampedVector3 =
            serde_json::from_value(json!(vector)).map_err(|e| e.to_string())?;
        scalar = scalar.step(target, dt, settings)?;
        vector = vector.step([target, -target, target], dt, settings)?;
        check(
            saved.step(target, dt, settings)? == scalar
                && saved_vector.step([target, -target, target], dt, settings)? == vector,
            "Primitive JSON continuation differs",
        )?;
        let angular_settings = AngularDampingSettings {
            response_seconds: 0.5,
            max_angular_speed: 2.,
        };
        let target_angle = if i < 8 { -179_f32.to_radians() } else { 1. };
        let target_rotation = (Quat::from_rotation_z(target_angle)
            * Quat::from_rotation_x(i as f32 * 0.1))
        .to_array();
        let saved_angle: DampedAngle =
            serde_json::from_str(&serde_json::to_string(&angle).unwrap()).unwrap();
        let saved_rotation: DampedRotation =
            serde_json::from_str(&serde_json::to_string(&rotation).unwrap()).unwrap();
        angle = angle.step(target_angle, dt, angular_settings)?;
        rotation = rotation.step(target_rotation, dt, angular_settings)?;
        check(
            saved_angle.step(target_angle, dt, angular_settings)? == angle
                && saved_rotation.step(target_rotation, dt, angular_settings)? == rotation,
            "Angular JSON continuation differs",
        )?;
        if dt > 0. {
            check(
                saved_rotation.step(target_rotation.map(|v| -v), dt, angular_settings)? == rotation,
                "Equivalent quaternion target changed angular sample",
            )?;
        }
        samples.push(json!({"scalar":scalar,"vector":vector,"angle":angle,"rotation":rotation}));
    }
    Ok(json!({"oracle":oracle,"samples":samples}))
}

fn damped_motion() -> Result<Value, String> {
    use engine_core::damping::{AngularDampingSettings, DampingSettings};
    let mut run = builder()?.build(scene(), 29)?;
    let mut samples = vec![];
    edit(&mut run, |world| {
        let constraint = world.get_mut::<TransformConstraint>(COPY).unwrap();
        constraint.weight = 1.;
        constraint.position.as_mut().unwrap().damping = Some(DampingSettings {
            response_seconds: 0.5,
            max_speed: 100.,
        });
        if let Some(TransformConstraintRotation::Copy { damping, .. }) = &mut constraint.rotation {
            *damping = Some(AngularDampingSettings {
                response_seconds: 0.5,
                max_angular_speed: 4.,
            });
        }
        world.get_mut::<Transform>(PARENT).unwrap().rotation =
            Quat::from_rotation_y(0.4).to_array();
        reset_transform_constraint(world, COPY)
    })?;
    record(
        &run,
        "damping reset holds pose with zero velocity",
        &mut samples,
    )?;
    step(&mut run)?;
    let position = run.world().world_transform(COPY)?.translation;
    check(
        position[0] < 10. && position[0] > 8. && position[1] > 0. && position[1] < 2.,
        "Damped parent conversion did not partially approach target",
    )?;
    check(
        state(&run, COPY).damping.as_ref().unwrap().output_velocity[0] < 0.,
        "Damping did not retain world velocity",
    )?;
    check(
        state(&run, COPY)
            .angular_damping
            .as_ref()
            .unwrap()
            .output_velocity[2]
            > 0.,
        "Rotation did not retain world angular velocity",
    )?;
    record(&run, "first damped parented sample", &mut samples)?;
    for i in 0..24 {
        edit(&mut run, |world| {
            world.get_mut::<Transform>(TARGET).unwrap().translation =
                [if i < 12 { 6. - i as f32 * 0.1 } else { 20. }, 2., 0.];
            Ok(())
        })?;
        step(&mut run)?;
    }
    record(&run, "moving target reversed", &mut samples)?;
    let held = state(&run, COPY).clone();
    run.set_player_paused(true)?;
    step(&mut run)?;
    check(
        state(&run, COPY) == &held,
        "Pause advanced damping momentum",
    )?;
    record(&run, "paused damping", &mut samples)?;
    run.set_player_paused(false)?;
    edit(&mut run, |world| world.set_entity_active(PARENT, false))?;
    step(&mut run)?;
    check(
        state(&run, COPY) == &held,
        "Inactive hierarchy advanced damping momentum",
    )?;
    record(&run, "inactive damping", &mut samples)?;
    edit(&mut run, |world| world.set_entity_active(PARENT, true))?;
    step(&mut run)?;
    record(&run, "resumed damping", &mut samples)?;
    // A zero-time teleport preserves history; reset explicitly clears momentum.
    edit(&mut run, |world| {
        world.get_mut::<Transform>(COPY).unwrap().translation = [-2., 1., 0.];
        Ok(())
    })?;
    record(&run, "pending owner teleport", &mut samples)?;
    edit(&mut run, |world| reset_transform_constraint(world, COPY))?;
    check(
        state(&run, COPY).damping.as_ref().unwrap().output_velocity == [0.; 3]
            && state(&run, COPY)
                .angular_damping
                .as_ref()
                .unwrap()
                .output_velocity
                == [0.; 3]
            && transform(&run, COPY).translation == [-2., 1., 0.],
        "Teleport reset moved owner or retained velocity",
    )?;
    record(&run, "teleport reset", &mut samples)?;
    step(&mut run)?;
    let target = run.world().scene()?.entities[TARGET].clone();
    let held = state(&run, COPY).clone();
    edit(&mut run, |world| {
        world.apply_entity_batch(EntityBatch {
            despawn: [TARGET.into()].into(),
            ..Default::default()
        })?;
        Ok(())
    })?;
    record(&run, "damped target deletion pending", &mut samples)?;
    step(&mut run)?;
    check(
        state(&run, COPY).status == TransformConstraintStatus::TargetExpired
            && state(&run, COPY).damping == held.damping
            && state(&run, COPY).angular_damping == held.angular_damping,
        "Expiry changed retained damping history",
    )?;
    record(&run, "damped target expired", &mut samples)?;
    edit(&mut run, |world| world.spawn(TARGET, target))?;
    step(&mut run)?;
    check(
        state(&run, COPY).status == TransformConstraintStatus::TargetExpired,
        "Damping rebound same UUID",
    )?;
    record(&run, "damped target recreated", &mut samples)?;
    edit(&mut run, |world| reset_transform_constraint(world, COPY))?;
    record(&run, "damped target rebind reset", &mut samples)?;
    step(&mut run)?;
    record(&run, "damped target resumed", &mut samples)?;
    edit(&mut run, |world| {
        world
            .get_mut::<TransformConstraint>(COPY)
            .unwrap()
            .position
            .as_mut()
            .unwrap()
            .damping
            .as_mut()
            .unwrap()
            .response_seconds = 1.;
        Ok(())
    })?;
    record(&run, "pending damping settings change", &mut samples)?;
    step(&mut run)?;
    check(
        state(&run, COPY).status == TransformConstraintStatus::SourceChanged,
        "Damping settings silently rebound",
    )?;
    record(&run, "damping settings latched", &mut samples)?;
    Ok(json!({"case":"damped_motion","samples":samples}))
}

fn angular_motion() -> Result<Value, String> {
    use engine_core::damping::AngularDampingSettings;
    let mut run = builder()?.build(scene(), 29)?;
    let mut samples = vec![];
    edit(&mut run, |world| {
        let constraint = world.get_mut::<TransformConstraint>(AIM).unwrap();
        if let Some(TransformConstraintRotation::Aim { damping, .. }) = &mut constraint.rotation {
            *damping = Some(AngularDampingSettings {
                response_seconds: 0.2,
                max_angular_speed: 4.,
            });
        }
        reset_transform_constraint(world, AIM)
    })?;
    record(&run, "angular reset holds orientation", &mut samples)?;
    step(&mut run)?;
    let forward = Quat::from_array(transform(&run, AIM).rotation) * Vec3::X;
    check(
        forward.x > 0.9 && forward.z > 0. && forward.z < 0.1,
        "Damped aim must partially turn toward +Z",
    )?;
    check(
        state(&run, AIM)
            .angular_damping
            .as_ref()
            .unwrap()
            .output_velocity[1]
            < 0.,
        "Aim angular velocity must use world-Y turn",
    )?;
    record(&run, "first partial angular solve", &mut samples)?;
    for _ in 0..60 {
        step(&mut run)?;
    }
    let forward = Quat::from_array(transform(&run, AIM).rotation) * Vec3::X;
    check(
        forward.z > 0.999,
        "Damped aim failed to settle toward fixed target",
    )?;
    record(&run, "settled aim", &mut samples)?;
    edit(&mut run, |world| {
        world.get_mut::<Transform>(AIM_TARGET).unwrap().translation = [4., 0., 0.];
        Ok(())
    })?;
    for _ in 0..4 {
        step(&mut run)?;
    }
    check(
        state(&run, AIM)
            .angular_damping
            .as_ref()
            .unwrap()
            .output_velocity[1]
            > 0.,
        "Aim failed to reverse angular velocity",
    )?;
    record(&run, "reversed aim", &mut samples)?;
    let held = state(&run, AIM).angular_damping.clone();
    let orientation = transform(&run, AIM).rotation;
    edit(&mut run, |world| {
        world.get_mut::<Transform>(AIM_TARGET).unwrap().translation = [0.; 3];
        Ok(())
    })?;
    step(&mut run)?;
    check(
        state(&run, AIM).status == TransformConstraintStatus::DegenerateAim
            && transform(&run, AIM).rotation == orientation
            && state(&run, AIM)
                .angular_damping
                .as_ref()
                .unwrap()
                .output_velocity
                == held.unwrap().output_velocity,
        "Degenerate aim must hold orientation and momentum",
    )?;
    record(&run, "coincident damped aim", &mut samples)?;
    edit(&mut run, |world| {
        world.get_mut::<Transform>(AIM_TARGET).unwrap().translation = [0., 4., 0.];
        Ok(())
    })?;
    step(&mut run)?;
    check(
        transform(&run, AIM).rotation == orientation,
        "Collinear damped aim moved",
    )?;
    record(&run, "collinear damped aim", &mut samples)?;
    edit(&mut run, |world| {
        world.get_mut::<Transform>(AIM_TARGET).unwrap().translation = [4., 0., 0.];
        Ok(())
    })?;
    step(&mut run)?;
    check(
        state(&run, AIM).status == TransformConstraintStatus::Ready,
        "Damped aim failed to recover",
    )?;
    record(&run, "damped aim recovered", &mut samples)?;
    edit(&mut run, |world| {
        world.get_mut::<Transform>(AIM).unwrap().rotation = Quat::from_rotation_z(0.8).to_array();
        Ok(())
    })?;
    record(&run, "pending orientation teleport", &mut samples)?;
    let teleported = transform(&run, AIM).rotation;
    edit(&mut run, |world| reset_transform_constraint(world, AIM))?;
    check(
        transform(&run, AIM).rotation == teleported
            && state(&run, AIM)
                .angular_damping
                .as_ref()
                .unwrap()
                .output_velocity
                == [0.; 3],
        "Angular reset moved owner or kept velocity",
    )?;
    record(&run, "explicit angular teleport reset", &mut samples)?;
    step(&mut run)?;
    record(&run, "angular teleport continuation", &mut samples)?;
    Ok(json!({"case":"angular_motion","samples":samples}))
}

pub fn run() -> Result<Value, String> {
    Ok(
        json!({"passed":true,"catalog":builder()?.build(scene(),29)?.catalog(),
        "primitives":damping_primitives()?,"trials":[geometry()?,lifetimes()?,damped_motion()?,angular_motion()?],
        "assertions":["independent world/local transform oracles","explicit aim axes and up","copy offsets and partial weight","dependent solved target","inherited inactivity and global pause","coincident and collinear stability","source edit historical pending state","target incarnation expiry and explicit reset","twice JSON static restore at every observation","complete next-boundary continued checkpoints","critically damped scalar/vector oracle and speed limits","saved momentum through moving targets, pause, teleport and lifetime reset","wrapped angles and equivalent quaternion signs","angular response, reversal, degenerate aim and teleport continuation"]}),
    )
}
