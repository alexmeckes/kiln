use engine_core::{EngineBuilder, InputState, SystemDescriptor};
use engine_model::Scene;
use engine_physics2d::*;
use serde_json::{Value, json};
#[allow(dead_code)]
#[path = "platformer_navigation.rs"]
mod base;
pub use base::{CARRIER, GRAPH, LEFT, PLAYER, RIGHT, state};
pub fn tile_scene(drop: bool, one_way: bool) -> Scene {
    let mut scene = base::scene(if drop {
        PlatformerLinkKind2d::Drop
    } else {
        PlatformerLinkKind2d::Jump
    });
    for (id, x) in [(LEFT, -5.), (RIGHT, 1.)] {
        if drop && id == RIGHT {
            scene.entities.remove(id);
            continue;
        }
        let e = scene.entities.get_mut(id).unwrap();
        e.components.remove(CHARACTER_PLATFORM2D);
        let rows = if drop { 3 } else { 1 };
        let cells: Vec<bool> = (0..rows).flat_map(|r| vec![r != 1; 4]).collect();
        let shapes = one_way.then(|| {
            cells
                .iter()
                .map(|solid| solid.then_some(engine_model::TileCollisionShape::OneWayTop {}))
                .collect()
        });
        e.components.insert(
            TILE_COLLIDER2D.into(),
            json!(TileCollider2d {
                size: [4, rows],
                cell_size: [1., 1.],
                cells,
                shapes
            }),
        );
        e.components.get_mut("engine.transform3d@1").unwrap()["translation"] = json!([x, 0., 0.]);
        e.components.get_mut("engine.transform3d@1").unwrap()["scale"] = json!([1., 1., 1.]);
    }
    let result = prepare_platformer2d(
        &scene,
        &PlatformerPrepare2d {
            actor: PLAYER.into(),
            speed: 4.,
            max_flight_ticks: 180,
        },
    )
    .unwrap();
    let goal = result
        .graph
        .nodes
        .iter()
        .find(|(_, n)| {
            n.x == 0.
                && if drop {
                    n.tile_cell == Some([0, 2])
                } else {
                    result.graph.supports[n.support] == RIGHT
                }
        })
        .unwrap()
        .0
        .clone();
    scene
        .entities
        .get_mut(GRAPH)
        .unwrap()
        .components
        .insert(PLATFORMER_GRAPH2D.into(), json!(result.graph));
    scene
        .entities
        .get_mut(PLAYER)
        .unwrap()
        .components
        .get_mut(PLATFORMER_AGENT2D)
        .unwrap()["goal"] = json!(goal);
    scene
}
pub fn rotating_scene() -> Scene {
    let mut scene = base::scene(PlatformerLinkKind2d::Ride);
    let carrier = scene.entities.get_mut(CARRIER).unwrap();
    carrier.components.get_mut(CHARACTER_PLATFORM2D).unwrap()["one_way"] = json!(false);
    carrier.components.get_mut(CHARACTER_PLATFORM2D).unwrap()["rotating"] = json!(true);
    carrier.components.get_mut(RIGID_BODY2D).unwrap()["lock_rotation"] = json!(false);
    scene
}
pub fn builder() -> Result<EngineBuilder, String> {
    let mut b = base::builder()?;
    b.add_system(
        SystemDescriptor::new("fixture.rock")
            .after("fixture.lift")
            .before("platformer2d.follow"),
        |w, c| {
            if let Some(body) = w.get::<RigidBody2d>(CARRIER).cloned() {
                let turn = if (130..160).contains(&c.tick) {
                    0.4
                } else if (160..190).contains(&c.tick) {
                    -0.4
                } else {
                    0.
                };
                set_velocity(w, CARRIER, body.velocity, turn)?;
            }
            Ok(())
        },
    )?;
    Ok(b)
}
pub fn run_scene(source: Scene, kind: &str) -> Result<Value, String> {
    let mut e = builder()?.build(source, 17)?;
    let mut saved = None;
    let mut restored = None;
    let mut phases = Vec::new();
    let mut tilted = false;
    for tick in 0..450 {
        e.step(InputState::default())?;
        if let Some(r) = restored.as_mut() {
            let r: &mut engine_core::Engine = r;
            r.step(InputState::default())?;
            if e.checkpoint()? != r.checkpoint()? {
                return Err("Navigation expansion save diverged".into());
            }
        }
        let s = state(&e);
        if phases.last() != Some(&s.cursor.phase) {
            phases.push(s.cursor.phase);
        }
        tilted |= s
            .sample
            .as_ref()
            .is_some_and(|v| v.frame.surfaces.values().any(|s| s.normal[0].abs() > 0.1));
        if saved.is_none()
            && ((kind == "rotating" && tick == 145)
                || (kind != "rotating" && s.cursor.phase == PlatformerPhase2d::Flight))
        {
            let checkpoint = e.checkpoint()?;
            let cp = serde_json::from_str(
                &serde_json::to_string(&checkpoint).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            restored = Some(e.restored_candidate(cp)?);
            saved = Some(checkpoint);
        }
        if tick > 30 && state(&e).cursor.phase == PlatformerPhase2d::Arrived {
            break;
        }
    }
    if state(&e).cursor.phase != PlatformerPhase2d::Arrived
        || saved.is_none()
        || (kind == "rotating" && !tilted)
    {
        return Err(format!(
            "{kind} navigation failed: {:?}, saved={}, tilted={tilted}",
            state(&e).cursor,
            saved.is_some()
        ));
    }
    Ok(json!({"kind":kind,"phases":phases,"saved":saved,"final":e.checkpoint()?,"tilted":tilted}))
}
pub fn run() -> Result<Value, String> {
    let mut cases = Vec::new();
    for (kind, source) in [
        ("solid_tile_jump", tile_scene(false, false)),
        ("one_way_tile_jump", tile_scene(false, true)),
        ("same_map_drop", tile_scene(true, true)),
        ("rotating", rotating_scene()),
    ] {
        cases.push(run_scene(source, kind)?);
    }
    Ok(json!({"cases":cases}))
}
