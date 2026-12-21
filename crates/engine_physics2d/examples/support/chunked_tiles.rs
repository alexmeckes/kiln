#![allow(dead_code)]
use engine_core::{EngineBuilder, InputState, Plugin, SystemDescriptor, Transform};
use engine_features::*;
use engine_model::{EntityDef, Scene};
use engine_physics2d::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const OWNER: &str = "e5100000-0000-4000-8000-000000000001";
pub const PLAYER: &str = "e5100000-0000-4000-8000-000000000002";
pub fn scene() -> Scene {
    let source = ChunkedLevelMap {
        chunk_assets: BTreeMap::new(),
        tileset: Tileset {
            texture: "a".repeat(64),
            atlas_columns: 16,
            atlas_rows: 1,
            tiles: BTreeMap::from([(
                "ground".into(),
                TileDefinition {
                    frame: 0,
                    solid: true,
                    collision: None,
                    tags: vec![],
                    terrain: Some(TerrainRule {
                        group: "ground".into(),
                        mode: TerrainMode::Cardinal,
                        frames: (0..16).map(|n| (n, n as u32)).collect(),
                    }),
                },
            )]),
            frame_animations: vec![],
        },
        chunk_size: [4, 2],
        cell_size: [1., 1.],
        chunks: (-1..=8)
            .map(|x| {
                (
                    format!("{x},0"),
                    vec![
                        None,
                        None,
                        None,
                        None,
                        Some("ground".into()),
                        Some("ground".into()),
                        Some("ground".into()),
                        Some("ground".into()),
                    ],
                )
            })
            .collect(),
        origin: [0., 0.],
        initial_center: [0, 0],
        focus: Some(PLAYER.into()),
        load_radius: 1,
        keep_radius: 2,
        max_resident: 9,
        layer: 0,
        tint: [1.; 4],
        filter: "nearest".into(),
        animation_autoplay: true,
    };
    Scene {
        schema_version: 1,
        id: "e5100000-0000-4000-8000-000000000000".into(),
        label: "Streamed collision seam fixture".into(),
        entities: BTreeMap::from([
            (
                OWNER.into(),
                EntityDef {
                    label: "World chunks".into(),
                    parent: None,
                    components: BTreeMap::from([
                        ("engine.transform3d@1".into(), json!(Transform::default())),
                        (CHUNKED_LEVEL_MAP.into(), json!(source)),
                    ]),
                },
            ),
            (
                PLAYER.into(),
                EntityDef {
                    label: "Swept capsule".into(),
                    parent: None,
                    components: BTreeMap::from([
                        (
                            "engine.transform3d@1".into(),
                            json!(Transform {
                                translation: [1., -0.08, 0.],
                                scale: [0.8, 1.8, 1.],
                                ..Default::default()
                            }),
                        ),
                        (
                            RIGID_BODY2D.into(),
                            json!(RigidBody2d {
                                kind: BodyKind2d::Kinematic,
                                lock_rotation: true,
                                ..Default::default()
                            }),
                        ),
                        (
                            COLLIDER2D.into(),
                            json!(Collider2d {
                                shape: ColliderShape2d::Capsule,
                                ..Default::default()
                            }),
                        ),
                        (
                            CHARACTER_CONTROLLER2D.into(),
                            json!(CharacterController2d::default()),
                        ),
                        (CHARACTER_MOTOR2D.into(), json!(CharacterMotor2d::default())),
                    ]),
                },
            ),
        ]),
    }
}
pub fn builder(features_first: bool) -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    if features_first {
        FeaturesPlugin.build(&mut b)?;
        Physics2dPlugin.build(&mut b)?;
    } else {
        Physics2dPlugin.build(&mut b)?;
        FeaturesPlugin.build(&mut b)?;
    }
    b.register_action("move", "Fixture horizontal speed", -1., 1.)?;
    b.add_system(
        SystemDescriptor::new("fixture.walk").before("features.chunks"),
        |w, c| {
            w.get_mut::<CharacterMotor2d>(PLAYER)
                .unwrap()
                .desired_velocity = c.input.action("move") * 6.;
            Ok(())
        },
    )?;
    Ok(b)
}
pub fn conformance() -> Result<Value, String> {
    let source = scene();
    let mut run = builder(false)?.build(source.clone(), 13)?;
    let start = run.snapshot()?;
    let mut resumed = None;
    let mut saved = None;
    let mut peak = 0;
    for tick in 1..=260 {
        let input = InputState {
            actions: BTreeMap::from([("move".into(), 1.)]),
            messages: Vec::new(),
        };
        run.step(input.clone())?;
        if let Some(copy) = resumed.as_mut() {
            let copy: &mut engine_core::Engine = copy;
            copy.step(input)?;
            if run.checkpoint()? != copy.checkpoint()? {
                return Err("Chunk physical save continuation diverged".into());
            }
        }
        let pose = run.world().world_transform(PLAYER)?;
        if pose.translation[1] < -0.15 {
            return Err("Capsule fell through a resident chunk seam".into());
        }
        peak = peak.max(run.world().query::<LevelChunk>().len());
        if tick == 65 {
            let checkpoint = serde_json::from_str(
                &serde_json::to_string(&run.checkpoint()?).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            resumed = Some(builder(false)?.restore_checkpoint(source.clone(), checkpoint)?);
            saved = Some(run.snapshot()?);
        }
    }
    if run.world().world_transform(PLAYER)?.translation[0] < 26.
        || run.world().contains(&chunk_entity_id(OWNER, [-1, 0])?)
    {
        return Err("Fixture failed movement or chunk retirement".into());
    }
    Ok(
        json!({"start":start,"saved":saved,"final":run.snapshot()?,"checkpoint":run.checkpoint()?,"peak_resident":peak,"catalog":builder(false)?.catalog()}),
    )
}
