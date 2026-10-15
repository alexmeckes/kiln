//! Ordinary bundled native runtime, compared with the public browser bindings.
use engine_core::InputState;
use engine_runtime::session::{SessionSnapshot, WorldBundle, WorldSession};
use serde::Serialize;
const PREFIX: &str = "da000000-0000-4000-8000-";
fn travel(world: &mut WorldSession, edge: u32) -> Result<(), Box<dyn std::error::Error>> {
    world.prepare_transition(&format!("{PREFIX}{edge:012}"), world.status().epoch)?;
    world.activate_pending()?;
    Ok(())
}
#[derive(Serialize)]
struct Report {
    before: SessionSnapshot,
    dormant: SessionSnapshot,
    returned: SessionSnapshot,
    continued: SessionSnapshot,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let source = WorldBundle::from_json(include_str!(
        "../../../scripts/fixtures/world-archives.json"
    ))?;
    let mut world = WorldSession::new(source.clone(), 41)?;
    for _ in 0..3 {
        world.step(InputState::default())?;
    }
    let before = world.snapshot()?;
    travel(&mut world, 7)?;
    for _ in 0..40 {
        world.step(InputState::default())?;
    }
    let dormant = world.snapshot()?;
    let save = world.save_game("archives")?;
    let mut restored = WorldSession::from_save(source, save)?;
    travel(&mut world, 8)?;
    travel(&mut restored, 8)?;
    let returned = world.snapshot()?;
    let body = format!("{PREFIX}{:012}", 4);
    assert_eq!(
        before.active.scene.entities[&body],
        returned.active.scene.entities[&body]
    );
    assert_eq!(returned, restored.snapshot()?);
    for _ in 0..12 {
        world.step(InputState::default())?;
        restored.step(InputState::default())?;
        assert_eq!(world.snapshot()?, restored.snapshot()?);
    }
    println!(
        "{}",
        serde_json::to_string(&Report {
            before,
            dormant,
            returned,
            continued: world.snapshot()?
        })?
    );
    Ok(())
}
