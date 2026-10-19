//! Lumen Tactics: an independent, deterministic game plugin.
//! Combat, missions and AI belong here; sprites, navigation and input remain engine facilities.
pub mod audio;
pub mod campaign;
pub mod effects;
pub mod progress;
pub mod rules;
mod unit_animation;
mod view;

use engine_core::{Component, EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use engine_features::{FeaturesPlugin, GRID_MAP, GRID_OCCUPANT, GridCell, GridMap, GridOccupant};
use engine_model::{AssetKind, AssetPathSegment, AssetReferenceDeclaration};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub const STATE: &str = "tactics.state@1";
pub const UNIT: &str = "tactics.unit@1";
pub const CAMPAIGN: &str = "tactics.campaign@1";
pub const CONTROLLER: &str = "20000000-0000-4000-8000-000000000001";
pub const BOARD: &str = "20000000-0000-4000-8000-000000000002";
pub const OVERLAY: &str = "20000000-0000-4000-8000-000000000003";
pub const CURSOR: &str = "20000000-0000-4000-8000-000000000004";
pub const EFFECT: &str = "20000000-0000-4000-8000-000000000005";
pub const SOUND: &str = "20000000-0000-4000-8000-000000000006";
const BUTTONS: [&str; 10] = [
    "cursor_left",
    "cursor_right",
    "cursor_up",
    "cursor_down",
    "confirm",
    "next_unit",
    "end_turn",
    "restart",
    "next_mission",
    "pointer_press",
];

pub fn id(number: u32) -> String {
    format!("20000000-0000-4000-8000-{number:012}")
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Team {
    Player,
    Enemy,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Vanguard,
    Scout,
    Drone,
    Sentry,
}
impl Role {
    pub fn health(self) -> u8 {
        match self {
            Self::Vanguard => 9,
            Self::Scout => 7,
            Self::Drone => 3,
            Self::Sentry => 4,
        }
    }
    pub fn range(self) -> u32 {
        match self {
            Self::Vanguard | Self::Drone => 1,
            Self::Scout => 4,
            Self::Sentry => 3,
        }
    }
    pub fn damage(self) -> u8 {
        match self {
            Self::Vanguard => 3,
            Self::Scout => 2,
            _ => 1,
        }
    }
    pub fn movement(self) -> u32 {
        match self {
            Self::Vanguard | Self::Scout => 3,
            Self::Drone => 2,
            Self::Sentry => 2,
        }
    }
    pub fn team(self) -> Team {
        match self {
            Self::Vanguard | Self::Scout => Team::Player,
            _ => Team::Enemy,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Vanguard => "Vanguard",
            Self::Scout => "Scout",
            Self::Drone => "Drone",
            Self::Sentry => "Sentry",
        }
    }
    pub fn frame(self) -> u32 {
        match self {
            Self::Vanguard => 4,
            Self::Scout => 5,
            Self::Drone => 6,
            Self::Sentry => 7,
        }
    }
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Unit {
    pub role: Role,
    pub team: Team,
    pub hp: u8,
    pub ap: u8,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Player,
    Enemy,
    Victory,
    Defeat,
    Complete,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Motion {
    pub from: [f32; 2],
    pub to: [f32; 2],
    pub started: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TacticsState {
    pub level: u32,
    pub turn: u32,
    pub phase: Phase,
    pub selected: Option<String>,
    pub cursor: GridCell,
    pub held: BTreeSet<String>,
    pub pointer: [f32; 2],
    pub enemy_queue: Vec<String>,
    pub enemy_index: usize,
    pub ai_tick: u64,
    pub motions: BTreeMap<String, Motion>,
    pub effect: Option<(GridCell, u64)>,
    pub moves: u32,
    pub attacks: u32,
    pub kills: u32,
    pub missions_completed: u32,
    pub mission_name: String,
    pub selection_label: String,
    pub message: String,
    pub hint: String,
    pub primary_label: String,
}
impl Default for TacticsState {
    fn default() -> Self {
        Self {
            level: 0,
            turn: 1,
            phase: Phase::Player,
            selected: None,
            cursor: [1, 6],
            held: BTreeSet::new(),
            pointer: [0., 0.],
            enemy_queue: vec![],
            enemy_index: 0,
            ai_tick: 0,
            motions: BTreeMap::new(),
            effect: None,
            moves: 0,
            attacks: 0,
            kills: 0,
            missions_completed: 0,
            mission_name: "LUMEN / TACTICS".into(),
            selection_label: "Preparing the relay".into(),
            message: "Select a unit to begin.".into(),
            hint: "Click a unit, then a cyan cell or an enemy.".into(),
            primary_label: "End turn / E".into(),
        }
    }
}
fn validate_state(state: &TacticsState) -> Result<(), String> {
    if state.level >= 8
        || state.turn > 10000
        || state.cursor[0] >= 10
        || state.cursor[1] >= 8
        || state.held.len() > BUTTONS.len()
        || state
            .held
            .iter()
            .any(|name| !BUTTONS.contains(&name.as_str()))
        || state
            .pointer
            .iter()
            .any(|value| !value.is_finite() || value.abs() > 1.)
        || state.enemy_queue.len() > 16
        || state.enemy_index > state.enemy_queue.len()
        || state.ai_tick > engine_core::MAX_TICK
        || state.motions.len() > 12
        || state.motions.values().any(|m| {
            m.started > engine_core::MAX_TICK
                || m.from
                    .iter()
                    .chain(&m.to)
                    .any(|v| !v.is_finite() || v.abs() > 16.)
        })
        || state.effect.is_some_and(|(cell, tick)| {
            cell[0] >= 10 || cell[1] >= 8 || tick > engine_core::MAX_TICK
        })
        || state.missions_completed > 8
        || state.message.len() > 512
        || state.mission_name.len() > 80
        || state.selection_label.len() > 160
        || state.hint.len() > 160
        || state.primary_label.len() > 32
    {
        return Err("Tactics state exceeds its bounded campaign/turn/presentation contract".into());
    }
    Ok(())
}
pub struct TacticsPlugin;
impl Plugin for TacticsPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_component::<Unit>(
            UNIT,
            json!({
                "requires": ["engine.transform3d@1", "engine.sprite@1", GRID_OCCUPANT],
                "description": "Combat unit; role sets team, health, damage, range and movement.",
                "fields": {
                    "role": {"enum": ["vanguard", "scout", "drone", "sentry"]},
                    "team": {"enum": ["player", "enemy"]},
                    "hp": {"type": "integer", "minimum": 1, "maximum": 9},
                    "ap": {"type": "integer", "minimum": 0, "maximum": 2}
                },
                "constraints": ["team must match role", "hp must not exceed role maximum"]
            }),
            |unit| {
                if unit.team == unit.role.team()
                    && unit.hp > 0
                    && unit.hp <= unit.role.health()
                    && unit.ap <= 2
                {
                    Ok(())
                } else {
                    Err("Unit role/team, health or action points are invalid".into())
                }
            },
        )?;
        let spawn = json!({
            "type": "object",
            "fields": {
                "role": {"enum": ["vanguard", "scout", "drone", "sentry"]},
                "cell": {"type": "integer_array", "length": 2, "minimum": 0,
                    "description": "[column,row] inside the 10 by 8 map"}
            }
        });
        builder.register_component::<campaign::Campaign>(
            CAMPAIGN,
            json!({
                "description": "Authored missions. # blocks movement/vision, ~ costs two, . costs one.",
                "fields": {
                    "levels": {"type": "array", "min_length": 1, "max_length": 8,
                        "items": {"type": "object", "fields": {
                            "id": {"type": "string", "format": "uuid", "optional": true, "description": "Stable durable-save identity; never reuse for a different mission"},
                            "name": {"type": "string", "min_length": 1, "max_length": 80},
                            "briefing": {"type": "string", "max_length": 240},
                            "rows": {"type": "array", "length": 8,
                                "items": {"type": "string", "length": 10, "characters": ".#~"}},
                            "players": {"type": "array", "min_length": 1, "max_length": 4, "items": spawn},
                            "enemies": {"type": "array", "min_length": 1, "max_length": 8, "items": spawn}
                        }}
                    },
                    "texture": {"type": "string", "format": "sha256"},
                    "sound": {"type": "string", "format": "sha256"}
                },
                "constraints": [
                    "spawn roles match their team", "spawn cells are unique and walkable",
                    "all spawns share a reachable terrain region"
                ]
            }),
            campaign::validate,
        )?;
        builder.register_component_asset_references(
            CAMPAIGN,
            vec![
                AssetReferenceDeclaration::new(
                    AssetKind::Texture,
                    vec![AssetPathSegment::field("texture")],
                ),
                AssetReferenceDeclaration::new(
                    AssetKind::Audio,
                    vec![AssetPathSegment::field("sound")],
                ),
            ],
        )?;
        builder.register_resource(STATE, TacticsState::default(), validate_state)?;
        progress::register(builder)?;
        audio::register(builder)?;
        for (name, description) in [
            ("cursor_left", "Move cursor left"),
            ("cursor_right", "Move cursor right"),
            ("cursor_up", "Move cursor up"),
            ("cursor_down", "Move cursor down"),
            ("confirm", "Select, move or attack at cursor"),
            ("next_unit", "Select next squad unit"),
            ("end_turn", "End turn or continue after victory"),
            ("restart", "Restart current mission"),
            ("next_mission", "Continue after a cleared mission"),
            ("pointer_press", "Confirm the world pointer cell"),
        ] {
            builder.register_action(name, description, 0., 1.)?;
        }
        builder.register_action(
            "pointer_x",
            "Normalized world X from authored PointerAxis binding",
            -1.,
            1.,
        )?;
        builder.register_action(
            "pointer_y",
            "Normalized world Y from authored PointerAxis binding",
            -1.,
            1.,
        )?;
        builder.add_startup_system(
            SystemDescriptor::new("tactics.initialize")
                .before("features.initialize")
                .reads(progress::RESUME)
                .writes(STATE)
                .writes(UNIT)
                .writes(GRID_MAP)
                .writes(GRID_OCCUPANT),
            initialize,
        )?;
        builder.add_system(
            SystemDescriptor::new("tactics.rules")
                .before("features.sprite_animation")
                .before("features.particles")
                .before("features.ui")
                .before("features.audio")
                .writes(STATE)
                .writes(UNIT)
                .writes(GRID_OCCUPANT),
            rules::update,
        )?;
        builder.add_system(
            SystemDescriptor::new("tactics.presentation")
                .after("tactics.rules")
                .before("features.sprite_animation")
                .before("features.ui")
                .writes("engine.transform3d@1")
                .writes("engine.sprite@1")
                .writes("engine.tilemap@1"),
            view::update,
        )?;
        builder.add_restore_validator(|world| {
            let state = world
                .resource::<TacticsState>()
                .ok_or("Missing tactics state")?;
            let campaign = world
                .get::<campaign::Campaign>(CONTROLLER)
                .ok_or("Missing campaign")?;
            if state.level as usize >= campaign.levels.len() {
                return Err("Saved mission is outside this campaign".into());
            }
            if let Some(selected) = &state.selected
                && world
                    .get::<Unit>(selected)
                    .is_none_or(|unit| unit.team != Team::Player)
            {
                return Err("Saved selected unit is missing or not a player".into());
            }
            for entity in world.query::<Unit>() {
                if world
                    .get::<GridOccupant>(&entity)
                    .is_none_or(|occupant| occupant.map != BOARD)
                {
                    return Err("Combat unit is not on the tactics board".into());
                }
            }
            Ok(())
        });
        Ok(())
    }
}
fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let campaign = world
        .get::<campaign::Campaign>(CONTROLLER)
        .ok_or("Tactics scene needs its campaign controller")?
        .clone();
    campaign::validate(&campaign)?;
    let mut state = TacticsState::default();
    let saved = world
        .resource::<progress::Resume>()
        .and_then(|seed| seed.mission.clone());
    let level = match &saved {
        Some(data) => progress::destination(&campaign, data)?,
        None => 0,
    };
    campaign::load(world, &mut state, level as u32)?;
    if let Some(data) = saved {
        state.missions_completed = data.completed_missions.len() as u32;
    }
    *world.resource_mut::<TacticsState>().unwrap() = state;
    Ok(())
}
pub fn build() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_plugin(TacticsPlugin)?;
    Ok(builder)
}
pub fn application() -> Result<EngineBuilder, String> {
    let mut builder = build()?;
    builder.set_application_identity(application_identity(
        option_env!("ENGINE_PROJECT_BUILD_ID"),
        cfg!(test),
    )?)?;
    if let Some(identity) = option_env!("ENGINE_PROJECT_AUTHORING_ID") {
        builder.set_authoring_identity(identity)?;
    }
    Ok(builder)
}

fn application_identity(
    compiled: Option<&'static str>,
    test_build: bool,
) -> Result<&'static str, String> {
    // Generated native/Wasm project builds must retain their actual coherent ID.
    // Cargo unit tests get an explicit fixture identity; ordinary library builds
    // compile without the variable but cannot start a falsely identified app.
    match compiled {
        Some(identity) => Ok(identity),
        None if test_build => Ok("lumen-tactics-direct-tests"),
        None => Err(
            "Build the Tactics application through engine build to supply ENGINE_PROJECT_BUILD_ID"
                .into(),
        ),
    }
}

pub fn scene(builder: &EngineBuilder) -> Result<engine_model::Scene, String> {
    engine_model::Scene::from_json_with_registry(
        include_str!("../../scenes/main.scene.json"),
        builder.model_registry(),
    )
    .map_err(|errors| serde_json::to_string(&errors).unwrap())
}
pub fn grid(world: &EngineWorld) -> Result<&GridMap, String> {
    world
        .get::<GridMap>(BOARD)
        .ok_or_else(|| "Missing tactical navigation grid".into())
}
pub fn cell(world: &EngineWorld, entity: &str) -> GridCell {
    world
        .get::<GridOccupant>(entity)
        .expect("Validated combat unit occupant")
        .cell
}
pub fn units(world: &EngineWorld, team: Team) -> Vec<String> {
    world
        .query::<Unit>()
        .into_iter()
        .filter(|id| world.get::<Unit>(id).unwrap().team == team)
        .collect()
}
pub fn blockers(world: &EngineWorld, except: &str) -> BTreeSet<GridCell> {
    world
        .query::<GridOccupant>()
        .into_iter()
        .filter(|id| id != except)
        .filter_map(|id| {
            let o = world.get::<GridOccupant>(&id).unwrap();
            o.blocking.then_some(o.cell)
        })
        .collect()
}
pub fn world_point(cell: GridCell) -> [f32; 2] {
    [f32::from(cell[0]) - 4.5, 3.5 - f32::from(cell[1])]
}
pub fn pointer_cell(x: f32, y: f32) -> Option<GridCell> {
    let column = (x + 5.).floor();
    let row = (4. - y).floor();
    ((0. ..10.).contains(&column) && (0. ..8.).contains(&row))
        .then_some([column as u16, row as u16])
}

#[cfg(test)]
mod application_identity_tests {
    #[test]
    fn generated_identity_wins_and_missing_production_identity_is_rejected() {
        for test_build in [false, true] {
            assert_eq!(
                super::application_identity(Some("coherent-project-build"), test_build).unwrap(),
                "coherent-project-build"
            );
        }
        assert!(super::application_identity(None, false).is_err());
        assert_eq!(
            super::application_identity(None, true).unwrap(),
            "lumen-tactics-direct-tests"
        );
    }
}
