//! Small deterministic transition tape shared with the browser prefetch proof.
use engine_core::InputState;
use engine_runtime::session::{SessionSnapshot, WorldBundle, WorldPreloadPlan, WorldSession};
use serde::Serialize;
#[derive(Serialize)]
struct Report {
    initial: SessionSnapshot,
    plan: WorldPreloadPlan,
    final_state: SessionSnapshot,
    continued: SessionSnapshot,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let source = include_str!("../../../scripts/fixtures/world-preload.json");
    let bundle = WorldBundle::from_json(source)?;
    let mut world = WorldSession::new(bundle.clone(), 17)?;
    let initial = world.snapshot()?;
    let plan = world.preload_plan()?;
    for _ in 0..12 {
        world.step(InputState::default())?;
    }
    for edge in [5, 6, 5, 6, 5, 6] {
        world.prepare_transition(
            &format!("be000000-0000-4000-8000-{edge:012}"),
            world.status().epoch,
        )?;
        world.activate_pending()?;
        world.step(InputState::default())?;
    }
    let final_state = world.snapshot()?;
    let save = world.save_game("continuation")?;
    let mut restored = WorldSession::from_save(bundle, save)?;
    restored.preload_plan()?;
    for _ in 0..3 {
        restored.step(InputState::default())?;
        world.step(InputState::default())?;
    }
    assert_eq!(restored.snapshot()?, world.snapshot()?);
    // Serialize typed f32 presentation fields directly, exactly as state_json.
    // Converting through json! first widens them to f64 and changes JSON spelling.
    println!(
        "{}",
        serde_json::to_string(&Report {
            initial,
            plan,
            final_state,
            continued: world.snapshot()?,
        })?
    );
    Ok(())
}
