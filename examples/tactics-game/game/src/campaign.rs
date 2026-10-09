use crate::*;
use engine_core::{Sprite, Tilemap, Transform};
use engine_model::EntityDef;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Spawn {
    pub role: Role,
    pub cell: GridCell,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Level {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    pub briefing: String,
    pub rows: Vec<String>,
    pub players: Vec<Spawn>,
    pub enemies: Vec<Spawn>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Campaign {
    pub levels: Vec<Level>,
    pub texture: String,
    pub sound: String,
}
fn asset(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
pub fn level_grid(level: &Level) -> GridMap {
    GridMap {
        width: 10,
        height: 8,
        costs: level
            .rows
            .iter()
            .flat_map(|row| {
                row.bytes().map(|c| match c {
                    b'#' => 0,
                    b'~' => 2,
                    _ => 1,
                })
            })
            .collect(),
    }
}
pub fn validate(campaign: &Campaign) -> Result<(), String> {
    if campaign.levels.is_empty()
        || campaign.levels.len() > 8
        || !asset(&campaign.texture)
        || !asset(&campaign.sound)
    {
        return Err(
            "Campaign needs 1..8 missions and content-addressed texture/sound assets".into(),
        );
    }
    let mut identities = BTreeSet::new();
    for level in &campaign.levels {
        if let Some(id) = &level.id
            && (!progress::valid_id(id) || !identities.insert(id))
        {
            return Err("Authored mission IDs must be unique canonical UUIDs".into());
        }
        if level.name.is_empty()
            || level.name.len() > 80
            || level.briefing.len() > 240
            || level.rows.len() != 8
            || level
                .rows
                .iter()
                .any(|row| row.len() != 10 || row.bytes().any(|c| !b".#~".contains(&c)))
            || level.players.is_empty()
            || level.players.len() > 4
            || level.enemies.is_empty()
            || level.enemies.len() > 8
        {
            return Err(
                "Mission needs a 10x8 terrain grid, 1..4 squad units and 1..8 enemies".into(),
            );
        }
        let grid = level_grid(level);
        let mut cells = BTreeSet::new();
        for (spawns, team) in [
            (&level.players, Team::Player),
            (&level.enemies, Team::Enemy),
        ] {
            for spawn in spawns {
                if spawn.role.team() != team
                    || !grid.walkable(spawn.cell)
                    || !cells.insert(spawn.cell)
                {
                    return Err(
                        "Mission spawn roles must match their team on unique walkable cells".into(),
                    );
                }
            }
        }
        let reachable = grid.reachable(level.players[0].cell, &BTreeSet::new(), u32::MAX)?;
        if cells.iter().any(|cell| !reachable.contains_key(cell)) {
            return Err("All mission spawns must share a reachable terrain region".into());
        }
    }
    Ok(())
}
pub fn sprite(texture: &str, frame: u32, size: [f32; 2], layer: i32) -> serde_json::Value {
    json!({
        "texture": texture,
        "size": size,
        "anchor": [0.5, 0.5],
        "uv_rect": [
            (frame % 8) as f32 / 8., (frame / 8) as f32 / 2.,
            (frame % 8 + 1) as f32 / 8., (frame / 8 + 1) as f32 / 2.
        ],
        "tint": [1, 1, 1, 1],
        "layer": layer,
        "filter": "nearest"
    })
}
fn spawn_unit(
    world: &mut EngineWorld,
    texture: &str,
    spawn: &Spawn,
    number: u32,
) -> Result<(), String> {
    let entity = id(number);
    let point = world_point(spawn.cell);
    world.spawn(
        &entity,
        EntityDef {
            label: spawn.role.name().into(),
            parent: None,
            components: BTreeMap::from([
                (
                    "engine.transform3d@1".into(),
                    json!(Transform {
                        translation: [point[0], point[1], 0.05],
                        ..Default::default()
                    }),
                ),
                (
                    "engine.sprite@1".into(),
                    sprite(texture, spawn.role.frame(), [0.92, 0.98], 10),
                ),
                (
                    GRID_OCCUPANT.into(),
                    json!(GridOccupant {
                        map: BOARD.into(),
                        cell: spawn.cell,
                        blocking: true
                    }),
                ),
                (
                    UNIT.into(),
                    json!(Unit {
                        role: spawn.role,
                        team: spawn.role.team(),
                        hp: spawn.role.health(),
                        ap: 2
                    }),
                ),
            ]),
        },
    )?;
    crate::unit_animation::install(world, &entity, spawn.role)?;
    for (slot, y, width, tint) in [
        (0, -0.39, 0.76, [0.04, 0.07, 0.10, 1.]),
        (
            1,
            -0.39,
            0.72,
            if spawn.role.team() == Team::Player {
                [0.36, 0.93, 0.75, 1.]
            } else {
                [1., 0.40, 0.34, 1.]
            },
        ),
    ] {
        let mut bar = sprite(texture, 13, [width, 0.07], 20);
        bar["tint"] = json!(tint);
        world.spawn(
            &id(number * 10 + slot + 1000),
            EntityDef {
                label: "Health bar".into(),
                parent: Some(entity.clone()),
                components: BTreeMap::from([
                    (
                        "engine.transform3d@1".into(),
                        json!(Transform {
                            translation: [0., y, 0.02],
                            ..Default::default()
                        }),
                    ),
                    ("engine.sprite@1".into(), bar),
                ]),
            },
        )?;
    }
    Ok(())
}
pub fn load(world: &mut EngineWorld, state: &mut TacticsState, index: u32) -> Result<(), String> {
    // Existing mission progression reconstructs healthy units. Capture damaged
    // survivors before replacing them so feedback describes actual restoration,
    // and neither initial load nor a retry pretends to be a new healing action.
    let advancing = state.phase == Phase::Victory && index == state.level + 1;
    let injured: BTreeMap<_, _> = units(world, Team::Player)
        .into_iter()
        .filter_map(|entity| {
            let unit = world.get::<Unit>(&entity).unwrap();
            (advancing && unit.hp < unit.role.health()).then_some((entity, (unit.role, unit.hp)))
        })
        .collect();
    let campaign = world
        .get::<Campaign>(CONTROLLER)
        .ok_or("Missing campaign")?
        .clone();
    let level = campaign
        .levels
        .get(index as usize)
        .ok_or("Missing mission")?;
    for entity in world.query::<Unit>() {
        world.despawn(&entity)?;
    }
    world.insert(BOARD, level_grid(level))?;
    world
        .get_mut::<Tilemap>(BOARD)
        .ok_or("Missing board tilemap")?
        .tiles = level
        .rows
        .iter()
        .enumerate()
        .flat_map(|(y, row)| {
            row.bytes().enumerate().map(move |(x, c)| {
                Some(match c {
                    b'#' => 2,
                    b'~' => 3,
                    _ => ((x + y) % 2) as u32,
                })
            })
        })
        .collect();
    for (spawns, base) in [(&level.players, 100), (&level.enemies, 200)] {
        for (i, spawn) in spawns.iter().enumerate() {
            spawn_unit(world, &campaign.texture, spawn, base + i as u32)?;
        }
    }
    state.level = index;
    state.turn = 1;
    state.phase = Phase::Player;
    state.selected = Some(id(100));
    state.cursor = level.players[0].cell;
    state.enemy_queue.clear();
    state.enemy_index = 0;
    state.ai_tick = 0;
    state.motions.clear();
    state.effect = None;
    state.mission_name = level.name.clone();
    state.message = level.briefing.clone();
    state.hint = "Click / tap to act · arrows + Enter also work".into();
    state.primary_label = "End turn / E".into();
    for (entity, (role, old_hp)) in injured {
        if world
            .get::<Unit>(&entity)
            .is_some_and(|unit| unit.role == role && unit.hp > old_hp)
        {
            crate::effects::restored(world, cell(world, &entity))?;
            world.emit(
                "tactics.unit_restored",
                &entity,
                None,
                "Surviving squad member restored between missions",
            );
        }
    }
    world
        .get_mut::<Sprite>(EFFECT)
        .ok_or("Missing effect sprite")?
        .tint[3] = 0.;
    world.emit("tactics.mission_started", CONTROLLER, None, &level.name);
    Ok(())
}
