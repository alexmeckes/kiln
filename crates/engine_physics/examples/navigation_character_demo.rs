#[path = "support/navigation_demo.rs"]
mod demo;
use engine_core::{Engine, InputState};
use engine_physics::{NavigationAgentState, NavigationStatus};
use serde_json::json;

fn continuation(engine: &mut Engine, frames: u32) -> Result<serde_json::Value, String> {
    let saved = engine.checkpoint()?;
    let bytes = serde_json::to_string(&saved).map_err(|e| e.to_string())?;
    let mut states = Vec::new();
    let mut checkpoints = Vec::new();
    for _ in 0..frames {
        engine.step(InputState::default())?;
        states.push(engine.snapshot()?);
        checkpoints.push(engine.checkpoint()?);
    }
    engine.restore(serde_json::from_str(&bytes).map_err(|e| e.to_string())?)?;
    for (state, checkpoint) in states.iter().zip(&checkpoints) {
        engine.step(InputState::default())?;
        if engine.snapshot()? != *state || engine.checkpoint()? != *checkpoint {
            return Err("Navigation restored continuation differs".into());
        }
    }
    Ok(json!({"saved":saved,"states":states,"checkpoints":checkpoints}))
}
fn execute(parented: bool, blocked: bool, unreachable: bool) -> Result<serde_json::Value, String> {
    let mut engine = demo::builder()?.build(
        demo::scene(
            parented,
            blocked,
            if unreachable {
                demo::ISLAND
            } else {
                demo::GOAL
            },
        ),
        53,
    )?;
    let mut frames = vec![engine.snapshot()?];
    engine.advance(50, InputState::default())?;
    frames.push(engine.snapshot()?);
    let resumed = continuation(&mut engine, 60)?;
    engine.advance(240, InputState::default())?;
    let expected = if unreachable {
        NavigationStatus::Unreachable
    } else if blocked {
        NavigationStatus::Blocked
    } else {
        NavigationStatus::Arrived
    };
    if engine
        .world()
        .get::<NavigationAgentState>(demo::ACTOR)
        .unwrap()
        .status
        != expected
    {
        return Err(format!(
            "Expected {expected:?}, got {:?}",
            engine.world().get::<NavigationAgentState>(demo::ACTOR)
        ));
    }
    frames.push(engine.snapshot()?);
    engine.step(demo::input(0., 1.))?;
    let pending = continuation(&mut engine, 20)?;
    frames.push(engine.snapshot()?);
    Ok(
        json!({"catalog":engine.catalog(),"frames":frames,"mid_route_restore":resumed,"pending_goal_restore":pending}),
    )
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_navigation_character_demo() -> String {
    let result = (|| -> Result<_, String> {
        Ok(json!({
            "root":execute(false,false,false)?,"parented":execute(true,false,false)?,
            "blocked":execute(false,true,false)?,"unreachable":execute(false,false,true)?
        }))
    })();
    match result {
        Ok(result) => json!({"ok":true,"result":result}).to_string(),
        Err(error) => json!({"ok":false,"error":error}).to_string(),
    }
}
fn main() {
    println!("{}", run_navigation_character_demo());
}
