#[path = "support/fixture.rs"]
mod fixture;
#[path = "support/geometry_queries.rs"]
mod geometry_queries;
#[path = "support/mechanisms.rs"]
mod mechanisms;
#[path = "support/movement.rs"]
mod movement;
#[path = "support/navigation2d.rs"]
mod navigation2d;
#[path = "support/platforms.rs"]
mod platforms;
#[path = "support/surfaces.rs"]
mod surfaces;
#[path = "support/top_down.rs"]
mod top_down;
use engine_core::InputState;

/// The same Rust workload executes natively and through wasm-bindgen. It includes
/// complete solver resources, contacts, rotating shapes and continuation after load.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_physics2d_demo() -> String {
    let execute = || -> Result<serde_json::Value, String> {
        let mut run = fixture::builder()?.build(fixture::scene(), 17)?;
        let mut samples = Vec::new();
        for tick in [0, 1, 30, 83, 180, 360] {
            run.advance(tick - run.world().tick() as u32, InputState::default())?;
            samples.push(
                serde_json::json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?}),
            );
        }
        let checkpoint = run.checkpoint()?;
        let parsed =
            serde_json::from_str(&serde_json::to_string(&checkpoint).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        let mut restored = fixture::builder()?.restore_checkpoint(fixture::scene(), parsed)?;
        run.advance(120, InputState::default())?;
        restored.advance(120, InputState::default())?;
        if run.snapshot()? != restored.snapshot()? || run.checkpoint()? != restored.checkpoint()? {
            return Err("2D physics checkpoint continuation mismatch".into());
        }
        let final_state = run.snapshot()?;
        if !final_state
            .events
            .iter()
            .any(|event| event.kind == "physics2d.collision.started")
            || !final_state
                .events
                .iter()
                .any(|event| event.kind == "physics2d.sensor.entered")
        {
            return Err("2D conformance did not exercise collision and sensor events".into());
        }
        Ok(
            serde_json::json!({"catalog":run.catalog(),"samples":samples,"continuation":final_state,"continuation_checkpoint":run.checkpoint()?,"checkpoint_roundtrip":true,"movement":run_movement()?,"platforms":platforms::run_conformance()?,"mechanisms":mechanisms::run_conformance()?,"tile_surfaces":surfaces::run_conformance()?,"geometry_queries":geometry_queries::run_conformance()?,"top_down":top_down::run_conformance()?,"navigation2d":navigation2d::run_conformance()?}),
        )
    };
    match execute() {
        Ok(result) => serde_json::json!({"ok":true,"result":result}).to_string(),
        Err(error) => serde_json::json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    if std::env::args().any(|arg| arg == "--scene") {
        // Emit a draft for public Project authoring; never writes a scene itself.
        println!(
            "{}",
            serde_json::to_string_pretty(&fixture::scene()).unwrap()
        );
    } else {
        println!("{}", run_physics2d_demo());
    }
}

fn run_movement() -> Result<serde_json::Value, String> {
    use engine_physics2d::{BodyKind2d, CharacterMotor2d, ColliderShape2d};
    let mut source = movement::scene();
    source
        .entities
        .get_mut(movement::PLAYER)
        .unwrap()
        .components
        .get_mut("engine.transform3d@1")
        .unwrap()["translation"] = serde_json::json!([0., 6., 2.]);
    let mut slope = fixture::entity(
        [0., 3.5, 0.],
        [8., 0.4, 1.],
        BodyKind2d::Fixed,
        ColliderShape2d::Box,
    );
    slope.components.get_mut("engine.transform3d@1").unwrap()["rotation"] =
        serde_json::json!(glam::Quat::from_rotation_z(-1.05).to_array());
    source.entities.insert(movement::SLOPE.into(), slope);
    source.entities.insert(
        movement::WALL.into(),
        fixture::entity(
            [9., 2., 0.],
            [0.25, 4., 1.],
            BodyKind2d::Fixed,
            ColliderShape2d::Box,
        ),
    );
    let mut run = movement::builder()?.build(source.clone(), 17)?;
    let mut samples = Vec::new();
    let input = |tick| {
        movement::input(
            if (180..270).contains(&tick) {
                1.
            } else if tick >= 300 {
                -0.5
            } else {
                0.
            },
            tick == 185 || tick == 320,
        )
    };
    for tick in 0..=360 {
        if [0, 1, 30, 83, 180, 240, 360].contains(&tick) {
            samples.push(
                serde_json::json!({"snapshot":run.snapshot()?,"checkpoint":run.checkpoint()?}),
            );
        }
        if tick == 180
            && !run
                .world()
                .get::<CharacterMotor2d>(movement::PLAYER)
                .unwrap()
                .grounded
        {
            return Err(
                "Movement fixture did not slide from steep mirrored slope to tile floor".into(),
            );
        }
        if tick < 360 {
            run.step(input(tick))?;
        }
    }
    let cp = serde_json::from_str(
        &serde_json::to_string(&run.checkpoint()?).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut restored = movement::builder()?.restore_checkpoint(source, cp)?;
    for tick in 360..480 {
        run.step(input(tick))?;
        restored.step(input(tick))?;
        if run.checkpoint()? != restored.checkpoint()? {
            return Err("2D character/tile continuation mismatch".into());
        }
    }
    Ok(
        serde_json::json!({"samples":samples,"continuation":run.snapshot()?,"continuation_checkpoint":run.checkpoint()?,"checkpoint_roundtrip":true}),
    )
}
