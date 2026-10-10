//! A mixed map proves that one-way filtering addresses one surface, never the
//! entire map collider. Shared by native tests and the actual Wasm workload.
use super::{fixture, platforms};
use engine_core::{Engine, InputState};
use engine_model::{Scene, TileCollisionShape};
use engine_physics2d::*;
use serde_json::{Value, json};

pub const MAP: &str = "d2d00000-0000-4000-8000-000000000001";
pub const BALL: &str = "d2d00000-0000-4000-8000-000000000002";

pub fn scene() -> Scene {
    let mut source = platforms::scene(false);
    source.id = "d2d00000-0000-4000-8000-000000000000".into();
    source.label = "Stacked one-way tile surfaces, solid walls and polygon slopes".into();
    source.entities.remove(platforms::UPPER);
    source.entities.remove(platforms::LOWER);
    source
        .entities
        .get_mut(platforms::PLAYER)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = json!([0., 7.5, 2.]);
    let mut cells = vec![false; 12 * 8];
    let mut shapes = vec![None; cells.len()];
    for row in [0, 3] {
        for column in 2..10 {
            cells[row * 12 + column] = true;
            shapes[row * 12 + column] = Some(TileCollisionShape::OneWayTop {});
        }
    }
    for column in 0..12 {
        cells[6 * 12 + column] = true;
    }
    for row in 0..6 {
        cells[row * 12 + 11] = true;
    }
    // Local tile coordinates start at its top-left and extend toward -Y.
    cells[5 * 12] = true;
    shapes[5 * 12] = Some(TileCollisionShape::Polygon {
        vertices: vec![[0., -1.], [1., -1.], [1., 0.]],
    });
    let mut map = fixture::entity(
        [-6., 6., 0.],
        [1.; 3],
        BodyKind2d::Fixed,
        ColliderShape2d::Box,
    );
    map.components.insert(
        TILE_COLLIDER2D.into(),
        json!(TileCollider2d {
            size: [12, 8],
            cell_size: [1.; 2],
            cells,
            shapes: Some(shapes),
        }),
    );
    source.entities.insert(MAP.into(), map);
    source.entities.insert(
        BALL.into(),
        fixture::entity(
            [-2., 8., 0.],
            [0.5, 0.5, 1.],
            BodyKind2d::Dynamic,
            ColliderShape2d::Circle,
        ),
    );
    source
}

pub fn build() -> Result<Engine, String> {
    platforms::builder()?.build(scene(), 17)
}

fn sample(run: &Engine) -> Result<Value, String> {
    Ok(json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?}))
}

pub fn run_conformance() -> Result<Value, String> {
    let source = scene();
    let mut run = build()?;
    let before_queries = run.checkpoint()?;
    let query = ShapeQuery2d {
        shape: ConvexShape2d::Circle { diameter: 0.2 },
        position: [0., 4.1],
        filter: QueryFilter2d {
            excluded_entities: vec![platforms::PLAYER.into(), BALL.into()],
            ..Default::default()
        },
        ..Default::default()
    };
    let cast = shape_cast(
        run.world(),
        &ShapeCastQuery2d {
            query: query.clone(),
            direction: [0., 1.],
            max_distance: 2.,
        },
    )?
    .ok_or("Public shape cast did not hit the one-way tile underside")?;
    let touching = overlap(
        run.world(),
        &OverlapQuery2d {
            query: ShapeQuery2d {
                position: [0., 5.5],
                ..query
            },
            ..Default::default()
        },
    )?;
    if cast.entity_id != MAP
        || (cast.distance - 0.8).abs() > 0.001
        || cast.normal[1] > -0.999
        || touching.entity_ids != [MAP]
        || run.checkpoint()? != before_queries
    {
        return Err("Public queries changed solver state or weakened one-way tile geometry".into());
    }
    let public_queries = json!({"shape_cast":cast,"overlap":touching});
    run.advance(60, InputState::default())?;
    if platforms::motor(&run).support.as_deref() != Some(MAP)
        || platforms::motor(&run).support_tile != Some([2, 0])
    {
        return Err("Tile fixture failed to land on upper one-way run".into());
    }
    let mut samples = vec![sample(&run)?];
    run.step(platforms::input(0., false, true, [0.; 2]))?;
    let ignored = TileSupport2d {
        entity: MAP.into(),
        cell: [2, 0],
    };
    if platforms::motor(&run).ignored_tile.as_ref() != Some(&ignored) {
        return Err("Drop did not retain the exact one-way tile run".into());
    }
    samples.push(sample(&run)?);
    let parsed = serde_json::from_str(
        &serde_json::to_string(&run.checkpoint()?).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut restored = platforms::builder()?.restore_checkpoint(source, parsed)?;
    for _ in 0..90 {
        run.step(InputState::default())?;
        restored.step(InputState::default())?;
        if run.snapshot()? != restored.snapshot()? || run.checkpoint()? != restored.checkpoint()? {
            return Err("One-way tile drop continuation changed complete state".into());
        }
    }
    if platforms::motor(&run).support_tile != Some([2, 3])
        || platforms::motor(&run).ignored_tile.is_some()
    {
        return Err(
            "Dropping through upper tiles did not land on lower tiles of the same map".into(),
        );
    }
    samples.push(sample(&run)?);
    run.step(platforms::input(0., true, false, [0.; 2]))?;
    run.advance(120, InputState::default())?;
    if platforms::motor(&run).support_tile != Some([2, 0]) {
        return Err(
            "Jump did not pass through the upper tile underside and land on its top".into(),
        );
    }
    samples.push(sample(&run)?);
    // Drop again while moving toward the wall; the same map's solid cells must
    // remain collidable throughout the ignored-tile interval.
    run.step(platforms::input(1., false, true, [0.; 2]))?;
    run.advance(100, platforms::input(1., false, false, [0.; 2]))?;
    if platforms::position(&run, platforms::PLAYER)[0] > 4.61 {
        return Err("One-way tile filtering disabled a solid wall in the same map".into());
    }
    if platforms::position(&run, BALL)[1] < 6.2 {
        return Err("Character-only one-way tiles weakened ordinary rigid-body collision".into());
    }
    samples.push(sample(&run)?);
    Ok(
        json!({"samples":samples,"restored_ticks":90,"checkpoint_roundtrip":true,"public_queries":public_queries,
        "assertions":["merged surface identity","drop only current run","same-map lower landing",
            "rising underside admission","same-map solid wall","rigid-body solidity","public query geometry","exact restored continuation"]}),
    )
}
