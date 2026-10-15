use engine_core::InputState;
use engine_model::{Scene, TileCollisionShape};
use engine_physics2d::*;
use serde_json::{Value, json};
#[path = "platformer_navigation.rs"]
#[allow(dead_code)]
pub mod base;
use base::*;
pub fn scene() -> Scene {
    let mut s = base::scene(PlatformerLinkKind2d::Walk);
    s.entities.remove(RIGHT);
    s.entities.remove(CARRIER);
    let map = s.entities.get_mut(LEFT).unwrap();
    map.components.remove(CHARACTER_PLATFORM2D);
    map.components.get_mut("engine.transform3d@1").unwrap()["translation"] = json!([-4., 2., 0.]);
    map.components.get_mut("engine.transform3d@1").unwrap()["scale"] = json!([1., 1., 1.]);
    map.components.insert(
        TILE_COLLIDER2D.into(),
        json!(TileCollider2d {
            size: [1, 1],
            cell_size: [8., 2.],
            cells: vec![true],
            shapes: Some(vec![Some(TileCollisionShape::Polygon {
                vertices: vec![[0., -1.], [1., -1.], [1., 0.]],
            })]),
        }),
    );
    let player = s.entities.get_mut(PLAYER).unwrap();
    // The capsule begins over the left end of the sloping upper face.
    player.components.get_mut("engine.transform3d@1").unwrap()["translation"] =
        json!([-3., 1.3, 0.]);
    s
}
pub fn prepare(source: &Scene) -> Result<PlatformerPreparation2d, String> {
    prepare_platformer2d(
        source,
        &PlatformerPrepare2d {
            actor: PLAYER.into(),
            speed: 4.,
            max_flight_ticks: 180,
        },
    )
}
pub fn install(mut source: Scene, prepared: &PlatformerPreparation2d, goal: String) -> Scene {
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
    source
}
pub fn run(jump: bool) -> Result<Value, String> {
    let mut source = scene();
    if jump {
        let mut destination = base::scene(PlatformerLinkKind2d::Jump).entities[RIGHT].clone();
        destination
            .components
            .get_mut("engine.transform3d@1")
            .unwrap()["translation"] = json!([7., -0.2, 0.]);
        source.entities.insert(RIGHT.into(), destination);
    }
    let prepared = prepare(&source)?;
    let goal = prepared
        .graph
        .nodes
        .iter()
        .filter(|(_, n)| !jump || prepared.graph.supports[n.support] == RIGHT)
        .max_by(|a, b| a.1.x.total_cmp(&b.1.x))
        .ok_or("No slope station")?
        .0
        .clone();
    let source = install(source, &prepared, goal);
    let mut live = builder()?
        .build(source.clone(), 91)
        .map_err(|e| e.to_string())?;
    live.advance(45, InputState::default())?;
    let saved = serde_json::from_str(
        &serde_json::to_string(&live.checkpoint()?).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut restored = builder()?
        .restore_checkpoint(source, saved)
        .map_err(|e| e.to_string())?;
    for _ in 0..300 {
        live.step(InputState::default())?;
        restored.step(InputState::default())?;
        if live.checkpoint()? != restored.checkpoint()? {
            return Err("Slope continuation differs".into());
        }
    }
    if state(&live).cursor.phase != PlatformerPhase2d::Arrived {
        return Err(format!(
            "Slope route did not arrive: {:?}, {:?}",
            state(&live),
            live.world().world_transform(PLAYER)
        ));
    }
    Ok(
        json!({"preparation":prepared,"snapshot":live.snapshot(),"checkpoint":live.checkpoint()?,"restored":true}),
    )
}
