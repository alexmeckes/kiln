//! Generate complete stock-runtime checkpoints for browser GPU acceptance.
#[allow(dead_code)]
#[path = "../../engine_features/examples/support/camera_composition.rs"]
mod fixture;
use engine_core::InputState;
use engine_runtime::Simulation;
use serde_json::json;
fn execute() -> Result<serde_json::Value, String> {
    let mut scene = fixture::scene();
    scene
        .entities
        .get_mut(fixture::TARGET)
        .unwrap()
        .components
        .insert(
            "engine.shape@1".into(),
            json!({"kind":"box","color":[0.1,0.7,0.9]}),
        );
    let mut simulation = Simulation::new(scene.clone(), 47)?;
    simulation.engine_mut().step(InputState::default())?;
    let baseline = simulation.try_checkpoint()?;
    *simulation.engine_mut() = simulation.engine().edited_candidate(|world| {
        fixture::request(world, fixture::OWNER, 8., 10, 12)?;
        Ok(())
    })?;
    simulation.engine_mut().advance(4, InputState::default())?;
    let blend = simulation.try_checkpoint()?;
    *simulation.engine_mut() = simulation.engine().edited_candidate(|world| {
        fixture::request(world, fixture::OTHER, -6., 20, 8)?;
        fixture::impulse(world, 12)?;
        Ok(())
    })?;
    simulation.engine_mut().advance(3, InputState::default())?;
    let interrupted = simulation.try_checkpoint()?;
    // Stock runtimes have no pause action; host suspension retains this exact frame.
    // The shared features fixture separately verifies registered kernel pause.
    let paused = simulation.try_checkpoint()?;
    simulation.engine_mut().advance(16, InputState::default())?;
    let continuation = simulation.try_checkpoint()?;
    Ok(
        json!({"scene":scene,"phases":{"baseline":baseline,"blend":blend,"interrupted":interrupted,"paused":paused},"continuation":continuation,"continuation_ticks":16}),
    )
}
fn main() {
    match execute() {
        Ok(result) => println!("{result}"),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
