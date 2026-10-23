//! Complete-state native/Wasm proof with independent behavioral assertions.
use engine_core::{Engine, EngineBuilder, EngineWorld, InputState, Transform};
use engine_features::{
    FeaturesPlugin, PATH_FOLLOWER, PATH_TRANSFORM, PathDimension, PathFollower, PathFollowerState,
    PathPoint, PathSampling, PathStatus, PathTransform, SPATIAL_PATH, SpatialPath,
    reset_path_follower, seek_path_follower, set_path_playing,
};
use engine_model::{EntityDef, Scene};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const XY: &str = "ba7a0000-0000-4000-8000-000000000001";
pub const XYZ: &str = "ba7a0000-0000-4000-8000-000000000002";
pub const INTENT: &str = "ba7a0000-0000-4000-8000-000000000003";
pub const CLAMP: &str = "ba7a0000-0000-4000-8000-000000000004";
pub const REVERSE: &str = "ba7a0000-0000-4000-8000-000000000005";
pub const LOOP: &str = "ba7a0000-0000-4000-8000-000000000006";
pub const ZERO: &str = "ba7a0000-0000-4000-8000-000000000007";
pub const CURVE: &str = "ba7a0000-0000-4000-8000-000000000008";
pub const INACTIVE: &str = "ba7a0000-0000-4000-8000-000000000009";
pub const PARENT: &str = "ba7a0000-0000-4000-8000-00000000000a";

pub fn source_xy() -> SpatialPath {
    SpatialPath {
        dimension: PathDimension::Xy,
        points: vec![
            PathPoint::default(),
            PathPoint {
                position: [4., 0., 0.],
                ..PathPoint::default()
            },
        ],
        samples_per_segment: 8,
        ..SpatialPath::default()
    }
}

fn source_xyz() -> SpatialPath {
    SpatialPath {
        points: vec![
            PathPoint {
                outgoing: [0., 4., 1.],
                ..PathPoint::default()
            },
            PathPoint {
                position: [3., 2., 4.],
                incoming: [-1., 3., 0.],
                ..PathPoint::default()
            },
        ],
        samples_per_segment: 32,
        ..SpatialPath::default()
    }
}

fn entity(label: &str, components: BTreeMap<String, Value>) -> EntityDef {
    EntityDef {
        label: label.into(),
        parent: None,
        components,
    }
}

fn follower(
    path: &str,
    speed: f64,
    start_distance: f64,
    mode: PathSampling,
    consume: bool,
) -> EntityDef {
    let mut components = BTreeMap::from([
        (
            engine_model::TRANSFORM.into(),
            json!(Transform {
                translation: [91., 92., 93.],
                rotation: [0., 0., 0.6, 0.8],
                scale: [2., 3., 4.],
            }),
        ),
        (
            PATH_FOLLOWER.into(),
            json!(PathFollower {
                path: path.into(),
                speed,
                start_distance,
                mode,
                autoplay: true,
            }),
        ),
    ]);
    if consume {
        components.insert(PATH_TRANSFORM.into(), json!(PathTransform {}));
    }
    entity("Path follower", components)
}

pub fn scene() -> Scene {
    let mut inactive = follower(XY, 60., 0., PathSampling::Loop, false);
    inactive.parent = Some(PARENT.into());
    Scene {
        schema_version: 1,
        id: "ba7a0000-0000-4000-8000-000000000000".into(),
        label: "Spatial path complete-state fixture".into(),
        entities: BTreeMap::from([
            (
                XY.into(),
                entity(
                    "XY source",
                    BTreeMap::from([(SPATIAL_PATH.into(), json!(source_xy()))]),
                ),
            ),
            (
                XYZ.into(),
                entity(
                    "XYZ source",
                    BTreeMap::from([(SPATIAL_PATH.into(), json!(source_xyz()))]),
                ),
            ),
            (
                INTENT.into(),
                follower(XY, 60., 0., PathSampling::Loop, false),
            ),
            (
                CLAMP.into(),
                follower(XY, 120., 0., PathSampling::Clamp, true),
            ),
            (
                REVERSE.into(),
                follower(XY, -120., 1., PathSampling::Clamp, false),
            ),
            (
                LOOP.into(),
                follower(XY, 60., 3.5, PathSampling::Loop, false),
            ),
            (
                ZERO.into(),
                follower(XYZ, 0., 1.25, PathSampling::Clamp, false),
            ),
            (
                CURVE.into(),
                follower(XYZ, 60., 0., PathSampling::Loop, true),
            ),
            (INACTIVE.into(), inactive),
            (
                PARENT.into(),
                entity(
                    "Inactive ancestor",
                    BTreeMap::from([
                        (engine_model::TRANSFORM.into(), json!(Transform::default())),
                        (
                            engine_core::activation::ACTIVATION.into(),
                            json!({"enabled":false}),
                        ),
                    ]),
                ),
            ),
        ]),
    }
}

pub fn builder() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_core::activation::ActivationPlugin)?;
    builder.enable_player_controls("fixture.pause")?;
    builder.add_plugin(FeaturesPlugin)?;
    Ok(builder)
}

pub fn state<'a>(run: &'a Engine, id: &str) -> &'a PathFollowerState {
    run.world()
        .get::<PathFollowerState>(id)
        .expect("fixture follower state")
}

fn check(condition: bool, message: &str) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn near(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() < 1e-5
}

fn observe(run: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?}))
}

fn restore(run: &Engine) -> Result<Engine, String> {
    let wire = serde_json::to_string(&run.checkpoint()?).map_err(|error| error.to_string())?;
    builder()?.restore_checkpoint(
        scene(),
        serde_json::from_str(&wire).map_err(|error| error.to_string())?,
    )
}

fn record(run: &Engine, label: &str, samples: &mut Vec<Value>) -> Result<(), String> {
    let observation = observe(run)?;
    let restored = restore(run)?;
    let twice = restore(&restored)?;
    check(
        observe(&restored)? == observation && observe(&twice)? == observation,
        &format!("Path static JSON restore changed complete state at {label}"),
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
        "Path restored next-boundary continuation differs",
    )
}

fn edit(
    run: &mut Engine,
    change: impl FnOnce(&mut EngineWorld) -> Result<(), String>,
) -> Result<(), String> {
    *run = run.edited_candidate(change)?;
    Ok(())
}

fn motion_oracle(run: &Engine) -> Result<(), String> {
    for id in [INTENT, REVERSE, LOOP, ZERO, INACTIVE] {
        check(
            run.world().get::<Transform>(id).unwrap().translation == [91., 92., 93.],
            "Intent-only follower changed its authored transform",
        )?;
    }
    for id in [CLAMP, CURVE] {
        let transform = run.world().get::<Transform>(id).unwrap();
        check(
            transform.translation == state(run, id).sample.position,
            "Explicit path transform did not consume the completed sample",
        )?;
        check(
            transform.rotation == [0., 0., 0.6, 0.8] && transform.scale == [2., 3., 4.],
            "Path transform changed rotation or scale",
        )?;
    }
    check(
        state(run, ZERO).progress == 1.25
            && state(run, ZERO).playing
            && state(run, ZERO).status == PathStatus::Ready,
        "Zero-speed follower advanced or completed",
    )?;
    for id in [INTENT, CLAMP, REVERSE, LOOP, ZERO, CURVE, INACTIVE] {
        let follower = run.world().get::<PathFollower>(id).unwrap();
        let saved = state(run, id);
        let baked = run
            .world()
            .get::<SpatialPath>(&follower.path)
            .unwrap()
            .bake()?;
        check(
            saved.sample == baked.sample(saved.progress, follower.mode)?,
            "Follower intent differs from the bounded source sampler",
        )?;
        check(
            saved.owner == run.world().entity_lifetime(id).unwrap(),
            "Follower owner lifetime was not pinned",
        )?;
    }
    Ok(())
}

fn motion() -> Result<Value, String> {
    let mut run = builder()?.build(scene(), 17)?;
    let mut samples = vec![];
    for id in [CLAMP, CURVE] {
        check(
            run.world().get::<Transform>(id).unwrap().translation == [91., 92., 93.],
            "Path transform placed an entity during startup",
        )?;
    }
    record(&run, "initial", &mut samples)?;
    step(&mut run)?;
    motion_oracle(&run)?;
    check(
        near(state(&run, INTENT).progress, 1.)
            && near(state(&run, CLAMP).progress, 2.)
            && near(state(&run, LOOP).progress, 0.5)
            && state(&run, REVERSE).progress == 0.
            && state(&run, REVERSE).status == PathStatus::Finished
            && state(&run, INACTIVE).progress == 0.,
        "Initial distance, reverse, loop or inherited inactivity behavior differs",
    )?;
    check(
        state(&run, CURVE).sample.position[2] > 0.,
        "XYZ follower did not travel in Z",
    )?;
    record(&run, "first_boundary", &mut samples)?;
    let earlier = run.checkpoint()?;
    let earlier_observation = observe(&run)?;
    step(&mut run)?;
    motion_oracle(&run)?;
    check(
        state(&run, CLAMP).progress == 4.
            && state(&run, CLAMP).status == PathStatus::Finished
            && !state(&run, CLAMP).playing,
        "Clamp follower did not stop at the endpoint",
    )?;
    record(&run, "clamped", &mut samples)?;
    edit(&mut run, |world| set_path_playing(world, INTENT, false))?;
    let paused = state(&run, INTENT).clone();
    step(&mut run)?;
    motion_oracle(&run)?;
    check(
        state(&run, INTENT) == &paused,
        "Local pause changed follower progress or sample",
    )?;
    record(&run, "local_pause", &mut samples)?;
    run.set_player_paused(true)?;
    let globally_paused = run.checkpoint()?;
    step(&mut run)?;
    check(
        run.checkpoint()? == globally_paused,
        "Global pause advanced a path or simulation clock",
    )?;
    record(&run, "global_pause", &mut samples)?;
    run.set_player_paused(false)?;
    edit(&mut run, |world| {
        set_path_playing(world, INTENT, true)?;
        world.set_entity_active(PARENT, true)
    })?;
    step(&mut run)?;
    motion_oracle(&run)?;
    check(
        near(state(&run, INTENT).progress, 3.) && near(state(&run, INACTIVE).progress, 1.),
        "Resume failed to continue local and inherited-active follower distances",
    )?;
    record(&run, "resumed", &mut samples)?;
    edit(&mut run, |world| seek_path_follower(world, INTENT, -0.5))?;
    check(
        state(&run, INTENT).progress == 3.5,
        "Negative loop seek did not wrap",
    )?;
    record(&run, "negative_seek_zero_time", &mut samples)?;
    step(&mut run)?;
    motion_oracle(&run)?;
    check(
        near(state(&run, INTENT).progress, 0.5),
        "Loop seek did not continue at constant distance speed",
    )?;
    record(&run, "seek_continuation", &mut samples)?;

    // Restore a checkpoint from before the later edits twice. Static admission
    // must preserve its old clock, observations and identity without startup.
    let wire = serde_json::to_string(&earlier).map_err(|error| error.to_string())?;
    let mut old = builder()?.restore_checkpoint(
        scene(),
        serde_json::from_str(&wire).map_err(|error| error.to_string())?,
    )?;
    check(
        observe(&old)? == earlier_observation,
        "Restoring a prior-time checkpoint changed its state",
    )?;
    let mut old_twice = restore(&old)?;
    check(
        observe(&old_twice)? == earlier_observation,
        "Second prior-time restore changed its state",
    )?;
    for _ in 0..3 {
        old.step(InputState::default())?;
        old_twice.step(InputState::default())?;
        check(
            observe(&old)? == observe(&old_twice)?,
            "Prior-time restored continuations differ",
        )?;
    }
    record(&old, "prior_time_restored_continuation", &mut samples)?;
    Ok(json!({"case":"motion","samples":samples,"prior_time_checkpoint":earlier}))
}

fn source_lifetimes() -> Result<Value, String> {
    let mut run = builder()?.build(scene(), 17)?;
    let mut samples = vec![];
    step(&mut run)?;
    let original = state(&run, INTENT).clone();
    edit(&mut run, |world| {
        world.get_mut::<SpatialPath>(XY).unwrap().points[1].position[0] = 8.;
        Ok(())
    })?;
    check(
        state(&run, INTENT) == &original,
        "Zero-time source edit resampled or rebound retained path intent",
    )?;
    record(&run, "source_changed_zero_time", &mut samples)?;
    step(&mut run)?;
    check(
        state(&run, INTENT).status == PathStatus::SourceChanged
            && !state(&run, INTENT).playing
            && state(&run, INTENT).sample == original.sample,
        "Changed source did not latch and preserve historical sample",
    )?;
    record(&run, "source_changed_latched", &mut samples)?;
    let before = run.checkpoint()?;
    check(
        run.edited_candidate(|world| set_path_playing(world, INTENT, true))
            .is_err()
            && run
                .edited_candidate(|world| seek_path_follower(world, INTENT, 2.))
                .is_err(),
        "Stale path controls adopted changed geometry without explicit reset",
    )?;
    check(
        run.checkpoint()? == before,
        "Rejected stale controls changed the source runtime",
    )?;
    check(
        run.edited_candidate(|world| {
            world.remove_component::<SpatialPath>(XY)?;
            reset_path_follower(world, INTENT)
        })
        .is_err(),
        "Reset admitted a source lacking its path component",
    )?;
    check(
        run.checkpoint()? == before,
        "Rejected invalid reset changed complete state",
    )?;
    edit(&mut run, |world| reset_path_follower(world, INTENT))?;
    check(
        state(&run, INTENT).status == PathStatus::Ready
            && state(&run, INTENT).progress == 0.
            && state(&run, INTENT).source_hash != original.source_hash
            && state(&run, INTENT).sample.length == 8.,
        "Explicit reset failed to adopt changed source",
    )?;
    record(&run, "changed_source_reset", &mut samples)?;
    step(&mut run)?;
    let before_reuse = state(&run, INTENT).clone();
    let source_entity = scene().entities.remove(XY).unwrap();
    edit(&mut run, |world| {
        world.despawn(XY)?;
        world.spawn(XY, source_entity)
    })?;
    check(
        state(&run, INTENT) == &before_reuse
            && world_path_generation(&run) != before_reuse.path.generation,
        "Path UUID reuse silently replaced a retained lifetime pin",
    )?;
    record(&run, "path_uuid_reused_zero_time", &mut samples)?;
    step(&mut run)?;
    check(
        state(&run, INTENT).status == PathStatus::SourceExpired
            && state(&run, INTENT).sample == before_reuse.sample
            && !state(&run, INTENT).playing,
        "Path UUID reuse retargeted a follower instead of expiring its source",
    )?;
    record(&run, "path_uuid_reused_expired", &mut samples)?;
    edit(&mut run, |world| reset_path_follower(world, INTENT))?;
    check(
        state(&run, INTENT).path.generation == world_path_generation(&run)
            && state(&run, INTENT).sample.length == 4.,
        "Explicit reset failed to adopt the new path incarnation",
    )?;
    step(&mut run)?;
    record(&run, "recreated_path_reset", &mut samples)?;
    let old_owner = state(&run, INTENT).clone();
    let replacement = scene().entities.remove(INTENT).unwrap();
    edit(&mut run, |world| {
        world.despawn(INTENT)?;
        world.spawn(INTENT, replacement)
    })?;
    check(
        state(&run, INTENT).owner != old_owner.owner && state(&run, INTENT).progress == 0.,
        "Recreated follower inherited the previous owner's progress or lifetime",
    )?;
    let before = run.checkpoint()?;
    check(
        run.edited_candidate(|world| world.insert(INTENT, old_owner))
            .is_err(),
        "Recreated follower admitted another owner's retained state",
    )?;
    check(
        run.checkpoint()? == before,
        "Rejected stale owner state changed the live runtime",
    )?;
    record(&run, "follower_uuid_recreated", &mut samples)?;
    step(&mut run)?;
    check(
        near(state(&run, INTENT).progress, 1.),
        "Recreated follower did not start from its own source distance",
    )?;
    record(&run, "recreated_follower_continuation", &mut samples)?;
    Ok(json!({"case":"source_lifetimes","samples":samples}))
}

fn world_path_generation(run: &Engine) -> u64 {
    run.world().entity_lifetime(XY).unwrap().generation
}

pub fn run() -> Result<Value, String> {
    let trials = vec![motion()?, source_lifetimes()?];
    Ok(json!({
        "passed":true,
        "assertions":["xy_xyz_distance_sampling","intent_only_does_not_move_transform", "explicit_root_transform_preserves_rotation_scale",
            "clamp_reverse_loop_zero_speed","local_global_inherited_activation_pause","every_boundary_complete_json_restore_twice",
            "complete_next_boundary_restored_continuation","prior_time_checkpoint_static_restore","source_edit_zero_time_preserves_sample",
            "source_changed_latches_until_reset","invalid_reset_preserves_complete_state","path_uuid_reuse_does_not_retarget",
            "follower_uuid_reuse_pins_owner"],
        "trials":trials
    }))
}
