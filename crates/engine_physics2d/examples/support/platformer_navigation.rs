use engine_core::{Engine, EngineBuilder, InputState, Plugin, SystemDescriptor, Transform};
use engine_model::{EntityDef, Scene};
use engine_physics2d::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
pub const PLAYER: &str = "e4000000-0000-4000-8000-000000000001";
pub const LEFT: &str = "e4000000-0000-4000-8000-000000000002";
pub const RIGHT: &str = "e4000000-0000-4000-8000-000000000003";
pub const CARRIER: &str = "e4000000-0000-4000-8000-000000000004";
pub const GRAPH: &str = "e4000000-0000-4000-8000-000000000005";
pub const START: &str = "e4000000-0000-4000-8000-000000000006";
pub const GOAL: &str = "e4000000-0000-4000-8000-000000000007";
pub const LINK: &str = "e4000000-0000-4000-8000-000000000008";
fn body(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    kind: BodyKind2d,
    shape: ColliderShape2d,
) -> EntityDef {
    EntityDef {
        label: "Platformer fixture body".into(),
        parent: None,
        components: BTreeMap::from([
            (
                "engine.transform3d@1".into(),
                json!(Transform {
                    translation: [x, y, 0.],
                    scale: [width, height, 1.],
                    ..Default::default()
                }),
            ),
            (
                RIGID_BODY2D.into(),
                json!(RigidBody2d {
                    kind,
                    lock_rotation: true,
                    ..Default::default()
                }),
            ),
            (
                COLLIDER2D.into(),
                json!(Collider2d {
                    shape,
                    ..Default::default()
                }),
            ),
        ]),
    }
}
pub fn scene(kind: PlatformerLinkKind2d) -> Scene {
    let mut player = body(
        -1.5,
        0.92,
        0.8,
        1.8,
        BodyKind2d::Kinematic,
        ColliderShape2d::Capsule,
    );
    player.components.insert(
        CHARACTER_CONTROLLER2D.into(),
        json!(CharacterController2d {
            jump_speed: 9.,
            ..Default::default()
        }),
    );
    player
        .components
        .insert(CHARACTER_MOTOR2D.into(), json!(CharacterMotor2d::default()));
    player.components.insert(
        PLATFORMER_AGENT2D.into(),
        json!(PlatformerAgent2d {
            graph: GRAPH.into(),
            goal: Some(GOAL.into()),
            speed: 4.,
            enabled: true
        }),
    );
    let right_top = match kind {
        PlatformerLinkKind2d::Ride => 3.,
        PlatformerLinkKind2d::Drop => -2.,
        _ => 0.,
    };
    let mut left = body(-3., -0.2, 4., 0.4, BodyKind2d::Fixed, ColliderShape2d::Box);
    let mut right = body(
        3.,
        right_top - 0.2,
        4.,
        0.4,
        BodyKind2d::Fixed,
        ColliderShape2d::Box,
    );
    let mut carrier = body(
        0.,
        -0.2,
        2.,
        0.4,
        BodyKind2d::Kinematic,
        ColliderShape2d::Box,
    );
    for e in [&mut left, &mut right, &mut carrier] {
        e.components.insert(
            CHARACTER_PLATFORM2D.into(),
            json!(CharacterPlatform2d {
                one_way: true,
                ..Default::default()
            }),
        );
    }
    let mut graph = PlatformerGraph2d {
        supports: if kind == PlatformerLinkKind2d::Ride {
            vec![LEFT.into(), RIGHT.into(), CARRIER.into()]
        } else {
            vec![LEFT.into(), RIGHT.into()]
        },
        nodes: BTreeMap::from([
            (
                START.into(),
                PlatformerNode2d {
                    tile_edge: None,
                    tile_cell: None,
                    support: 0,
                    x: 0.375,
                },
            ),
            (
                GOAL.into(),
                PlatformerNode2d {
                    tile_edge: None,
                    tile_cell: None,
                    support: 1,
                    x: -0.375,
                },
            ),
        ]),
        links: BTreeMap::from([(
            LINK.into(),
            PlatformerLink2d {
                from: START.into(),
                to: GOAL.into(),
                kind,
                carrier: (kind == PlatformerLinkKind2d::Ride).then_some(2),
                enabled: true,
                cost: 1,
                timeout_ticks: 900,
                radius: 0.5,
                height: 2.,
            },
        )]),
    };
    if kind == PlatformerLinkKind2d::Walk {
        graph.nodes.get_mut(GOAL).unwrap().support = 0;
        graph.nodes.get_mut(GOAL).unwrap().x = -0.375;
    }
    if kind == PlatformerLinkKind2d::Drop {
        // A descending one-way drop directly through the current station.
        right.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
            json!([-3., -2.2, 0.]);
        graph.nodes.get_mut(GOAL).unwrap().x = 0.375;
    }
    let mut entities = BTreeMap::from([
        (PLAYER.into(), player),
        (LEFT.into(), left),
        (RIGHT.into(), right),
        (
            GRAPH.into(),
            EntityDef {
                label: "Explicit platformer graph".into(),
                parent: None,
                components: BTreeMap::from([(PLATFORMER_GRAPH2D.into(), json!(graph))]),
            },
        ),
    ]);
    if kind == PlatformerLinkKind2d::Ride {
        entities.insert(CARRIER.into(), carrier);
    }
    Scene {
        schema_version: 1,
        id: "e4000000-0000-4000-8000-000000000000".into(),
        label: "Engine-only platformer routing fixture".into(),
        entities,
    }
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = EngineBuilder::new();
    Physics2dPlugin.build(&mut b)?;
    PhysicsPlatformerNavigation2dPlugin.build(&mut b)?;
    b.add_system(
        SystemDescriptor::new("fixture.lift").before("platformer2d.follow"),
        |world, ctx| {
            if world.get::<RigidBody2d>(CARRIER).is_some() {
                let phase = ctx.tick % 560;
                let y = if (100..280).contains(&phase) {
                    1.
                } else if (380..560).contains(&phase) {
                    -1.
                } else {
                    0.
                };
                let horizontal = world.get::<Transform>(RIGHT).unwrap().translation[0] > 5.;
                set_velocity(
                    world,
                    CARRIER,
                    if horizontal { [y * 2., 0.] } else { [0., y] },
                    0.,
                )?;
            }
            Ok(())
        },
    )?;
    Ok(b)
}
pub fn state(e: &Engine) -> &PlatformerState2d {
    e.world().get::<PlatformerState2d>(PLAYER).unwrap()
}
pub fn run(kind: PlatformerLinkKind2d) -> Result<Value, String> {
    run_scene(scene(kind), kind)
}
pub fn ferry_scene() -> Scene {
    let mut source = scene(PlatformerLinkKind2d::Ride);
    source
        .entities
        .get_mut(RIGHT)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([9., -0.2, 0.]);
    source
}
pub fn run_scene(source: Scene, kind: PlatformerLinkKind2d) -> Result<Value, String> {
    let mut e = builder()?.build(source.clone(), 17)?;
    let mut phases = Vec::new();
    let mut saved = None;
    let mut resumed = None;
    for tick in 1..=450 {
        e.step(InputState::default())?;
        if let Some(other) = resumed.as_mut() {
            let other: &mut Engine = other;
            other.step(InputState::default())?;
            if e.checkpoint()? != other.checkpoint()? {
                return Err("Platformer restored continuation diverged".into());
            }
        }
        let phase = state(&e).cursor.phase;
        if phases.last() != Some(&phase) {
            phases.push(phase);
        }
        if saved.is_none()
            && matches!(
                phase,
                PlatformerPhase2d::Flight | PlatformerPhase2d::Riding | PlatformerPhase2d::Leaving
            )
        {
            let checkpoint = e.checkpoint()?;
            let checkpoint = serde_json::from_str(
                &serde_json::to_string(&checkpoint).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            resumed = Some(builder()?.restore_checkpoint(source.clone(), checkpoint)?);
            saved = Some(e.snapshot()?);
        }
        if tick > 30 && phase == PlatformerPhase2d::Arrived {
            break;
        }
    }
    if state(&e).cursor.phase != PlatformerPhase2d::Arrived {
        return Err(format!("{kind:?} did not arrive: {:?}", state(&e).cursor));
    }
    Ok(
        json!({"kind":kind,"phases":phases,"saved":saved,"final":e.snapshot()?,"checkpoint":e.checkpoint()?,"restored":resumed.is_some()}),
    )
}
pub fn conformance() -> Result<Value, String> {
    let mut cases = [
        PlatformerLinkKind2d::Walk,
        PlatformerLinkKind2d::Jump,
        PlatformerLinkKind2d::Drop,
        PlatformerLinkKind2d::Ride,
    ]
    .into_iter()
    .map(run)
    .collect::<Result<Vec<_>, _>>()?;
    cases.push(run_scene(ferry_scene(), PlatformerLinkKind2d::Ride)?);
    Ok(json!({"cases":cases,"catalog":builder()?.catalog()}))
}

#[allow(dead_code)] // Used by a dedicated conformance binary.
pub fn run_prepared() -> Result<Value, String> {
    let mut source = scene(PlatformerLinkKind2d::Jump);
    let prepared = prepare_platformer2d(
        &source,
        &PlatformerPrepare2d {
            actor: PLAYER.into(),
            speed: 4.,
            max_flight_ticks: 180,
        },
    )?;
    let goal = prepared
        .graph
        .nodes
        .iter()
        .find(|(_, n)| prepared.graph.supports[n.support] == RIGHT && n.x == 0.)
        .ok_or("Prepared destination station missing")?
        .0
        .clone();
    source
        .entities
        .get_mut(GRAPH)
        .unwrap()
        .components
        .insert(PLATFORMER_GRAPH2D.into(), json!(prepared.graph));
    source
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut(PLATFORMER_AGENT2D)
        .unwrap()["goal"] = json!(goal);
    let run = run_scene(source, PlatformerLinkKind2d::Jump)?;
    Ok(json!({"preparation":prepared,"physical_run":run}))
}
