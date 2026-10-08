use crate::*;
use engine_core::{Sprite, Tilemap, Transform};

pub fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let mut state = world.resource::<TacticsState>().unwrap().clone();
    for entity in world.query::<Unit>() {
        crate::unit_animation::update(world, &state, &entity, context.tick)?;
        let unit = world.get::<Unit>(&entity).unwrap().clone();
        let target = world_point(cell(world, &entity));
        let position = if let Some(motion) = state.motions.get(&entity) {
            let t = ((context.tick.saturating_sub(motion.started)) as f32 / 7.).min(1.);
            [
                motion.from[0] + (motion.to[0] - motion.from[0]) * t,
                motion.from[1] + (motion.to[1] - motion.from[1]) * t,
            ]
        } else {
            target
        };
        world.get_mut::<Transform>(&entity).unwrap().translation = [position[0], position[1], 0.05];
        world.get_mut::<Sprite>(&entity).unwrap().tint =
            if unit.team == Team::Player && unit.ap == 0 {
                [0.55, 0.62, 0.68, 1.]
            } else {
                [1.; 4]
            };
        let number = entity
            .rsplit('-')
            .next()
            .unwrap()
            .parse::<u32>()
            .map_err(|e| e.to_string())?;
        if let Some(bar) = world.get_mut::<Sprite>(&id(number * 10 + 1001)) {
            bar.size[0] = 0.72 * f32::from(unit.hp) / f32::from(unit.role.health());
        }
    }
    state
        .motions
        .retain(|_, motion| context.tick.saturating_sub(motion.started) < 7);
    let mut overlay = vec![None; 80];
    if state.phase == Phase::Player
        && let Some(selected) = &state.selected
        && let Some(unit) = world.get::<Unit>(selected)
    {
        let start = cell(world, selected);
        if unit.ap > 0 {
            for (cell, _) in
                grid(world)?.reachable(start, &blockers(world, selected), unit.role.movement())?
            {
                overlay[usize::from(cell[1]) * 10 + usize::from(cell[0])] = Some(8);
            }
            for target in units(world, Team::Enemy) {
                if rules::can_attack(world, selected, &target)? {
                    let c = cell(world, &target);
                    overlay[usize::from(c[1]) * 10 + usize::from(c[0])] = Some(9);
                }
            }
        }
        overlay[usize::from(start[1]) * 10 + usize::from(start[0])] = Some(10);
    }
    world
        .get_mut::<Tilemap>(OVERLAY)
        .ok_or("Missing movement overlay")?
        .tiles = overlay;
    let point = world_point(state.cursor);
    world
        .get_mut::<Transform>(CURSOR)
        .ok_or("Missing cursor")?
        .translation = [point[0], point[1], 0.1];
    world.get_mut::<Sprite>(CURSOR).unwrap().tint[3] = if state.phase == Phase::Player {
        1.
    } else {
        0.25
    };
    let effect = state.effect.filter(|(_, until)| context.tick < *until);
    world.get_mut::<Sprite>(EFFECT).unwrap().tint[3] = if effect.is_some() { 1. } else { 0. };
    if let Some((cell, _)) = effect {
        let point = world_point(cell);
        world.get_mut::<Transform>(EFFECT).unwrap().translation = [point[0], point[1], 0.2];
    } else {
        state.effect = None;
    }
    state.selection_label = if let Some(entity) = &state.selected
        && let Some(unit) = world.get::<Unit>(entity)
    {
        format!(
            "TURN {} · {} {} HP · {} AP",
            state.turn,
            unit.role.name().to_uppercase(),
            unit.hp,
            unit.ap
        )
    } else {
        format!("TURN {} · SQUAD OFFLINE", state.turn)
    };
    if state.phase == Phase::Enemy {
        state.selection_label = format!("TURN {} · GUARD PHASE", state.turn);
    }
    if state.phase == Phase::Complete {
        state.selection_label = "CAMPAIGN COMPLETE · ALL RELAYS RESTORED".into();
    }
    state.hint = match state.phase {
        Phase::Player => "Click / tap to act · arrows + Enter also work",
        Phase::Enemy => "Guards act one at a time · your turn follows",
        Phase::Victory => "Press N or Next to enter the next mission",
        Phase::Defeat => "Press R or Retry to try a different approach",
        Phase::Complete => "The city is online · Replay starts a new campaign",
    }
    .into();
    *world.resource_mut::<TacticsState>().unwrap() = state;
    Ok(())
}
