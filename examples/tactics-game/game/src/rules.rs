use crate::*;
use engine_core::Transform;
use engine_features::{play_audio, stop_audio};

pub fn can_attack(world: &EngineWorld, attacker: &str, target: &str) -> Result<bool, String> {
    let a = world.get::<Unit>(attacker).ok_or("Unknown attacker")?;
    let b = world.get::<Unit>(target).ok_or("Unknown target")?;
    if a.team == b.team || a.ap == 0 {
        return Ok(false);
    }
    let start = cell(world, attacker);
    let end = cell(world, target);
    if GridMap::distance(start, end) > a.role.range() {
        return Ok(false);
    }
    let mut opaque = blockers(world, attacker);
    opaque.remove(&end);
    grid(world)?.line_of_sight(start, end, &opaque)
}
pub fn attack(
    world: &mut EngineWorld,
    state: &mut TacticsState,
    attacker: &str,
    target: &str,
    tick: u64,
) -> Result<bool, String> {
    if !can_attack(world, attacker, target)? {
        return Ok(false);
    }
    let a = world.get::<Unit>(attacker).unwrap().clone();
    let b = world.get::<Unit>(target).unwrap().clone();
    let target_cell = cell(world, target);
    crate::unit_animation::attack(
        world,
        attacker,
        world_point(target_cell)[0],
        world_point(cell(world, attacker))[0],
    )?;
    crate::effects::attack(world, target_cell)?;
    let damage = a.role.damage();
    world.get_mut::<Unit>(attacker).unwrap().ap -= 1;
    if damage >= b.hp {
        world.despawn(target)?;
        state.motions.remove(target);
        state.kills = state.kills.saturating_add(u32::from(b.team == Team::Enemy));
        if state.selected.as_deref() == Some(target) {
            state.selected = units(world, Team::Player).first().cloned();
        }
        state.message = format!("{} disabled {}.", a.role.name(), b.role.name());
        world.emit(
            "tactics.unit_defeated",
            attacker,
            Some(target),
            &state.message,
        );
    } else {
        world.get_mut::<Unit>(target).unwrap().hp -= damage;
        state.message = format!(
            "{} hit {} for {damage} damage.",
            a.role.name(),
            b.role.name()
        );
        world.emit("tactics.attack", attacker, Some(target), &state.message);
    }
    state.effect = Some((target_cell, tick.saturating_add(10)));
    state.attacks = state.attacks.saturating_add(1);
    if world
        .get::<engine_features::AudioMixer>(crate::audio::MIXER)
        .is_none()
    {
        stop_audio(world, SOUND)?;
        play_audio(world, SOUND)?;
    }
    outcome(world, state)?;
    Ok(true)
}
pub fn move_unit(
    world: &mut EngineWorld,
    state: &mut TacticsState,
    entity: &str,
    target: GridCell,
    tick: u64,
) -> Result<bool, String> {
    let unit = world
        .get::<Unit>(entity)
        .ok_or("Unknown moving unit")?
        .clone();
    let start = cell(world, entity);
    if unit.ap == 0 || start == target {
        return Ok(false);
    }
    let Some(path) = grid(world)?.shortest_path(
        start,
        target,
        &blockers(world, entity),
        unit.role.movement(),
    )?
    else {
        return Ok(false);
    };
    let current = world
        .get::<Transform>(entity)
        .ok_or("Moving unit has no transform")?
        .translation;
    world.get_mut::<GridOccupant>(entity).unwrap().cell = target;
    world.get_mut::<Unit>(entity).unwrap().ap -= 1;
    state.motions.insert(
        entity.into(),
        Motion {
            from: [current[0], current[1]],
            to: world_point(target),
            started: tick,
        },
    );
    state.moves = state.moves.saturating_add(1);
    state.message = format!(
        "{} moved {} cells. One action point spent.",
        unit.role.name(),
        path.cells.len() - 1
    );
    world.emit("tactics.moved", entity, None, &state.message);
    Ok(true)
}
fn outcome(world: &EngineWorld, state: &mut TacticsState) -> Result<(), String> {
    if units(world, Team::Player).is_empty() {
        state.phase = Phase::Defeat;
        state.selected = None;
        state.message =
            "The squad fell. Restart the mission and use cover to separate the guards.".into();
        state.primary_label = "Retry / E".into();
        state.enemy_queue.clear();
        state.enemy_index = 0;
    } else if units(world, Team::Enemy).is_empty() {
        state.missions_completed = state.missions_completed.max(state.level + 1);
        let last = state.level as usize + 1
            == world
                .get::<campaign::Campaign>(CONTROLLER)
                .ok_or("Missing campaign")?
                .levels
                .len();
        state.phase = if last {
            Phase::Complete
        } else {
            Phase::Victory
        };
        state.message = if last {
            "All relays restored. The city has its light back. Campaign complete."
        } else {
            "Relay secured. The squad is healed before the next mission."
        }
        .into();
        state.primary_label = if last { "Replay / E" } else { "Next / E" }.into();
        state.enemy_queue.clear();
        state.enemy_index = 0;
    }
    Ok(())
}
fn begin_enemy(world: &mut EngineWorld, state: &mut TacticsState, tick: u64) {
    state.phase = Phase::Enemy;
    state.enemy_queue.clear();
    for entity in units(world, Team::Enemy) {
        world.get_mut::<Unit>(&entity).unwrap().ap = 2;
        state.enemy_queue.push(entity.clone());
        state.enemy_queue.push(entity);
    }
    state.enemy_index = 0;
    state.ai_tick = tick.saturating_add(10);
    state.message = "Guard turn. Watch their approach and plan your next move.".into();
    state.primary_label = "Guards moving".into();
}
fn finish_enemy(world: &mut EngineWorld, state: &mut TacticsState) {
    for entity in units(world, Team::Player) {
        world.get_mut::<Unit>(&entity).unwrap().ap = 2;
    }
    state.phase = Phase::Player;
    state.turn = state.turn.saturating_add(1);
    state.enemy_queue.clear();
    state.enemy_index = 0;
    state.primary_label = "End turn / E".into();
    state.message = "Your turn. Each unit has two actions: move, fire, or hold.".into();
}
/// Deterministic movement selection shared by enemy AI and the test campaign bot.
/// Terrain paths, blockers, attack opportunities and stable cell order resolve ties.
pub fn best_move(
    world: &EngineWorld,
    entity: &str,
    targets: &[String],
) -> Result<Option<GridCell>, String> {
    let unit = world.get::<Unit>(entity).ok_or("Unknown unit")?;
    let start = cell(world, entity);
    let blocked = blockers(world, entity);
    let map = grid(world)?;
    let reachable = map.reachable(start, &blocked, unit.role.movement())?;
    let mut best = None;
    for (candidate, cost) in reachable {
        if candidate == start {
            continue;
        }
        let mut distance = u32::MAX;
        let mut firing = false;
        for target in targets {
            let target_cell = cell(world, target);
            let mut obstacles = blocked.clone();
            obstacles.remove(&target_cell);
            if let Some(path) = map.shortest_path(candidate, target_cell, &obstacles, u32::MAX)? {
                distance = distance.min(path.cost);
            }
            if GridMap::distance(candidate, target_cell) <= unit.role.range()
                && map.line_of_sight(candidate, target_cell, &obstacles)?
            {
                firing = true;
            }
        }
        if distance == u32::MAX {
            continue;
        }
        let key = (
            u8::from(!firing),
            distance,
            cost,
            candidate[1],
            candidate[0],
        );
        if best.as_ref().is_none_or(|(score, _)| key < *score) {
            best = Some((key, candidate));
        }
    }
    Ok(best.map(|(_, cell)| cell))
}
fn enemy_action(
    world: &mut EngineWorld,
    state: &mut TacticsState,
    tick: u64,
) -> Result<(), String> {
    if state.enemy_index >= state.enemy_queue.len() {
        finish_enemy(world, state);
        return Ok(());
    }
    let entity = state.enemy_queue[state.enemy_index].clone();
    state.enemy_index += 1;
    state.ai_tick = tick.saturating_add(12);
    if world.get::<Unit>(&entity).is_none() {
        return Ok(());
    }
    let targets = units(world, Team::Player);
    let mut attacks = Vec::new();
    for target in &targets {
        if can_attack(world, &entity, target)? {
            attacks.push((world.get::<Unit>(target).unwrap().hp, target.clone()));
        }
    }
    attacks.sort();
    if let Some((_, target)) = attacks.first() {
        attack(world, state, &entity, target, tick)?;
    } else if let Some(target) = best_move(world, &entity, &targets)? {
        move_unit(world, state, &entity, target, tick)?;
    } else {
        world.get_mut::<Unit>(&entity).unwrap().ap = 0;
    }
    Ok(())
}
fn select_next(world: &EngineWorld, state: &mut TacticsState) {
    let ids = units(world, Team::Player);
    if ids.is_empty() {
        return;
    }
    let next = state
        .selected
        .as_ref()
        .and_then(|selected| ids.iter().position(|id| id == selected))
        .map_or(0, |index| (index + 1) % ids.len());
    state.selected = Some(ids[next].clone());
    state.cursor = cell(world, &ids[next]);
}
fn confirm(world: &mut EngineWorld, state: &mut TacticsState, tick: u64) -> Result<(), String> {
    let occupant = world
        .query::<Unit>()
        .into_iter()
        .find(|id| cell(world, id) == state.cursor);
    if let Some(entity) = &occupant
        && world.get::<Unit>(entity).unwrap().team == Team::Player
    {
        state.selected = Some(entity.clone());
        state.message = "Unit selected. Cyan cells move; click an enemy to fire.".into();
        return Ok(());
    }
    let Some(selected) = state.selected.clone() else {
        return Ok(());
    };
    let acted = if let Some(target) = occupant {
        attack(world, state, &selected, &target, tick)?
    } else {
        move_unit(world, state, &selected, state.cursor, tick)?
    };
    if !acted {
        state.message =
            "That action is unavailable. Check range, cover and remaining action points.".into();
    }
    if state.phase == Phase::Player
        && units(world, Team::Player)
            .iter()
            .all(|id| world.get::<Unit>(id).unwrap().ap == 0)
    {
        begin_enemy(world, state, tick);
    }
    Ok(())
}
pub fn update(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let mut state = world
        .resource::<TacticsState>()
        .ok_or("Missing tactics state")?
        .clone();
    let down = BUTTONS
        .into_iter()
        .filter(|name| context.input.action(name) > 0.5)
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    let previously_held = state.held.clone();
    let pressed = |name: &str| down.contains(name) && !previously_held.contains(name);
    if BUTTONS.iter().any(|name| pressed(name)) {
        world.emit("tactics.ui", CONTROLLER, None, "Tactical input accepted");
    }
    if pressed("restart") {
        let index = state.level;
        campaign::load(world, &mut state, index)?;
    } else if state.phase == Phase::Victory
        || state.phase == Phase::Complete
        || state.phase == Phase::Defeat
    {
        if pressed("end_turn") || pressed("next_mission") {
            let index = match state.phase {
                Phase::Victory => state.level + 1,
                Phase::Complete => {
                    state.missions_completed = 0;
                    0
                }
                _ => state.level,
            };
            campaign::load(world, &mut state, index)?;
        }
    } else if state.phase == Phase::Enemy {
        if context.tick >= state.ai_tick {
            enemy_action(world, &mut state, context.tick)?;
        }
    } else {
        let pointer = [
            context.input.action("pointer_x"),
            context.input.action("pointer_y"),
        ];
        if pointer != state.pointer {
            if let Some(cell) = pointer_cell(pointer[0] * 16., pointer[1] * 16.) {
                state.cursor = cell;
            }
            state.pointer = pointer;
        }
        if pressed("cursor_left") {
            state.cursor[0] = state.cursor[0].saturating_sub(1);
        }
        if pressed("cursor_right") {
            state.cursor[0] = (state.cursor[0] + 1).min(9);
        }
        if pressed("cursor_up") {
            state.cursor[1] = state.cursor[1].saturating_sub(1);
        }
        if pressed("cursor_down") {
            state.cursor[1] = (state.cursor[1] + 1).min(7);
        }
        if pressed("next_unit") {
            select_next(world, &mut state);
        }
        if pressed("end_turn") {
            begin_enemy(world, &mut state, context.tick);
        } else if pressed("pointer_press") {
            if let Some(cell) = pointer_cell(pointer[0] * 16., pointer[1] * 16.) {
                state.cursor = cell;
                confirm(world, &mut state, context.tick)?;
            }
        } else if pressed("confirm") {
            confirm(world, &mut state, context.tick)?;
        }
    }
    state.held = down;
    if world.resource::<TacticsState>().unwrap().phase != state.phase
        && matches!(state.phase, Phase::Victory | Phase::Complete)
    {
        world.emit("tactics.victory", CONTROLLER, None, "Relay secured");
    }
    *world.resource_mut::<TacticsState>().unwrap() = state;
    Ok(())
}
