//! Game policy selects reusable sprite clips. Templates are ordinary authored
//! sprites so their atlases remain discoverable before any units are spawned.
use crate::{Role, TacticsState};
use engine_core::{EngineWorld, Sprite};
use engine_features::{SpriteAnimation, SpriteAnimationState, sprite_set_clip, sprite_set_flips};

pub fn template(role: Role) -> String {
    crate::id(970 + role.frame() - 4)
}

pub fn install(world: &mut EngineWorld, entity: &str, role: Role) -> Result<(), String> {
    let template = template(role);
    // Older user scenes retain their static sprites. New scenes opt in by
    // authoring one template per role, without hard-coded atlas IDs in rules.
    if let Some(source) = world.get::<SpriteAnimation>(&template).cloned() {
        let sprite = world
            .get::<Sprite>(&template)
            .ok_or("Animation template needs a sprite")?
            .clone();
        world.insert(entity, sprite)?;
        world.insert(entity, source)?;
    }
    Ok(())
}

pub fn attack(
    world: &mut EngineWorld,
    entity: &str,
    target_x: f32,
    actor_x: f32,
) -> Result<(), String> {
    if world.get::<SpriteAnimation>(entity).is_some() {
        sprite_set_flips(world, entity, target_x < actor_x, false)?;
        sprite_set_clip(world, entity, "attack", true)?;
    }
    Ok(())
}

pub fn update(
    world: &mut EngineWorld,
    state: &TacticsState,
    entity: &str,
    tick: u64,
) -> Result<(), String> {
    if world.get::<SpriteAnimation>(entity).is_none() {
        return Ok(());
    }
    if world
        .get::<SpriteAnimationState>(entity)
        .is_some_and(|state| state.clip == "attack" && state.playing)
    {
        return Ok(());
    }
    let moving = state
        .motions
        .get(entity)
        .filter(|motion| tick.saturating_sub(motion.started) < 7);
    if let Some(motion) = moving
        && motion.from[0] != motion.to[0]
    {
        sprite_set_flips(world, entity, motion.to[0] < motion.from[0], false)?;
    }
    sprite_set_clip(
        world,
        entity,
        if moving.is_some() { "walk" } else { "idle" },
        false,
    )
}
