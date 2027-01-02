//! Signal Run: a small third-person action game built entirely as an SDK client.
//! Generic collision, character movement, animation and cameras live in engine crates.
pub mod animation;
pub mod audio;
pub mod campaign;
pub mod effects;
pub mod navigation;
pub mod progress;
pub mod rules;
pub mod view;

use engine_core::{Component, EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

pub const STATE: &str = "signal.state@1";
pub const RELAY: &str = "signal.relay@1";
pub const DRONE: &str = "signal.drone@1";
pub const PLAYER: &str = "30000000-0000-4000-8000-000000000001";
pub const RIG: &str = "30000000-0000-4000-8000-000000000002";
pub const CAMERA: &str = "30000000-0000-4000-8000-000000000003";
pub const SOUND: &str = "30000000-0000-4000-8000-000000000004";
/// Large outcome text, shown only after extraction or defeat.
pub const OUTCOME: &str = "30000000-0000-4000-8000-000000000610";
pub const EXTRACTION: [f32; 3] = [0., 0.95, -16.];
pub const SPAWN: [f32; 3] = [0., 0.95, 12.];

pub fn id(number: u32) -> String {
    format!("30000000-0000-4000-8000-{number:012}")
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Playing,
    Complete,
    Defeat,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalState {
    pub phase: Phase,
    pub health: u32,
    pub stamina: u32,
    pub relays: u32,
    pub kills: u32,
    pub jumps: u32,
    pub attacks: u32,
    pub damage_taken: u32,
    pub elapsed_ticks: u64,
    pub pulse_cooldown: u32,
    pub pulse_ticks: u32,
    pub invulnerable_ticks: u32,
    pub jump_held: bool,
    pub attack_held: bool,
    pub restart_held: bool,
    pub facing: f32,
    /// Authored player spawn and relay checkpoint positions are world coordinates.
    pub spawn: [f32; 3],
    pub respawn: [f32; 3],
    pub respawn_pending: bool,
    /// Initially active authored relays; restart restores this starting progress.
    pub initial_relays: BTreeSet<String>,
    pub status: String,
    pub vitals: String,
    pub objective: String,
}

impl Default for SignalState {
    fn default() -> Self {
        Self {
            phase: Phase::Playing,
            health: 100,
            stamina: 100,
            relays: 0,
            kills: 0,
            jumps: 0,
            attacks: 0,
            damage_taken: 0,
            elapsed_ticks: 0,
            pulse_cooldown: 0,
            pulse_ticks: 0,
            invulnerable_ticks: 0,
            jump_held: false,
            attack_held: false,
            restart_held: false,
            facing: 0.,
            spawn: SPAWN,
            respawn: SPAWN,
            respawn_pending: false,
            initial_relays: BTreeSet::new(),
            status: "Restore three relays. Reach the extraction beacon.".into(),
            vitals: "HP 100   EN 100   PULSE READY".into(),
            objective: "RELAYS 0 / 3".into(),
        }
    }
}

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relay {
    pub activated: bool,
    pub index: u32,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Drone {
    pub home: [f32; 3],
    pub health: u32,
    pub cooldown: u32,
}

/// Authored spawn definitions are checkpointed once; restart respects the scene
/// that was actually loaded, including edits made through project operations.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DroneRoster {
    pub entities: BTreeMap<String, engine_model::EntityDef>,
}

pub struct SignalPlugin;
impl Plugin for SignalPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_resource(STATE, SignalState::default(), |state| {
            if state.health > 100
                || state.stamina > 100
                || state.relays > 3
                || state.kills > 4
                || state.elapsed_ticks > engine_core::MAX_TICK
                || state.pulse_cooldown > 45
                || state.pulse_ticks > 12
                || state.invulnerable_ticks > 90
                || !state.facing.is_finite()
                || state
                    .spawn
                    .iter()
                    .chain(&state.respawn)
                    .any(|v| !v.is_finite() || v.abs() > 100_000.)
                || state.status.len() > 256
                || state.vitals.len() > 128
                || state.objective.len() > 128
                || state.initial_relays.len() > 3
                || (state.phase == Phase::Defeat && state.health != 0)
                || (state.phase == Phase::Complete && state.relays != 3)
            {
                Err("Invalid Signal Run mission state".into())
            } else {
                Ok(())
            }
        })?;
        register_relay(builder)?;
        register_drone(builder)?;
        navigation::register(builder)?;
        builder.register_resource(
            "signal.drone_roster@1",
            DroneRoster::default(),
            validate_roster,
        )?;
        for (name, description, min) in [
            ("move_x", "Camera-relative horizontal movement", -1.),
            (
                "move_z",
                "Camera-relative forward movement (negative is forward)",
                -1.,
            ),
            (
                "orbit",
                "Orbit the follow camera with Q/E or the right stick",
                -1.,
            ),
            ("jump", "Jump on a new press while grounded", 0.),
            ("sprint", "Run faster while held; consumes energy", 0.),
            ("attack", "Pulse nearby drones on a new press", 0.),
            ("interact", "Restore a nearby relay or extract", 0.),
            ("restart", "Restart the mission", 0.),
        ] {
            builder.register_action(name, description, min, 1.)?;
        }
        builder.add_startup_system(
            SystemDescriptor::new("signal.initialize")
                .after("features.initialize")
                .after("physics.initialize"),
            initialize,
        )?;
        builder.add_system(
            SystemDescriptor::new("signal.controls")
                .before("physics.step")
                .before("features.particles")
                .writes(STATE)
                .writes(engine_physics::CHARACTER_MOTOR),
            rules::controls,
        )?;
        builder.add_system(
            SystemDescriptor::new("signal.mission")
                .after("physics.step")
                .before("features.particles")
                .before("features.audio")
                .before("features.ui")
                .writes(STATE)
                .writes(RELAY)
                .writes(DRONE),
            rules::mission,
        )?;
        // View selects a named clip after gameplay; the animation system samples it.
        view::register(builder)?;
        campaign::register(builder)?;
        progress::register(builder)?;
        effects::register(builder)?;
        audio::register(builder)?;
        builder
            .add_named_restore_validator("signal.spawn_definitions", validate_spawn_definitions)?;
        Ok(())
    }
}

fn register_relay(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<Relay>(RELAY, json!({
        "requires": ["engine.transform3d@1"],
        "fields": {"activated":{"type":"boolean"},"index":{"type":"integer","minimum":0,"maximum":2}}
    }), |relay| if relay.index < 3 { Ok(()) } else { Err("Relay index must be 0..2".into()) })?;
    Ok(())
}

fn register_drone(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<Drone>(DRONE, json!({
            "requires": ["engine.transform3d@1", "engine.character_controller@1"],
            "fields": {"home":{"type":"number_array","length":3,"description":"Return position in the drone parent's coordinate space (world space for a root entity)."},"health":{"type":"integer","maximum":2},"cooldown":{"type":"integer","maximum":90}}
        }), |drone| if drone.health <= 2 && drone.cooldown <= 90 && drone.home.iter().all(|v| v.is_finite() && v.abs() <= 100.) {
            Ok(())
        } else { Err("Invalid drone health, cooldown or home".into()) })?;
    Ok(())
}

fn spawn_registry() -> &'static engine_model::ComponentRegistry {
    // Reuse the same descriptors without rebuilding a registry on every tick.
    static REGISTRY: OnceLock<engine_model::ComponentRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut builder = EngineBuilder::new();
        builder
            .add_plugin(engine_physics::PhysicsTypesPlugin)
            .expect("static physics types");
        builder
            .add_plugin(engine_features::FeaturesTypesPlugin)
            .expect("static feature types");
        register_drone(&mut builder).expect("static drone type");
        register_relay(&mut builder).expect("static relay type");
        navigation::register_types(&mut builder).expect("static navigation game types");
        campaign::register_types(&mut builder).expect("static campaign type");
        builder.model_registry().clone()
    })
}

impl DroneRoster {
    pub fn roots(&self) -> Vec<String> {
        self.entities
            .iter()
            .filter(|(_, entity)| entity.components.contains_key(DRONE))
            .map(|(id, _)| id.clone())
            .collect()
    }
}

fn validate_roster(roster: &DroneRoster) -> Result<(), String> {
    let roots: BTreeSet<_> = roster.roots().into_iter().collect();
    if roots.len() > 4 || roster.entities.len() > 512 {
        Err("Invalid authored drone roster".into())
    } else {
        // A saved group can refer to an external prefab anchor, audio listener or
        // other live entity. Validate typed fields here, then validate the assembled
        // scene in validate_spawn_definitions instead of inventing a standalone scene.
        let registry = spawn_registry();
        for (id, entity) in &roster.entities {
            for (name, value) in &entity.components {
                if !registry.validate_component(name, value).is_empty() {
                    return Err(format!("Invalid drone spawn component {id}/{name}"));
                }
            }
            let mut ancestor = Some(id.as_str());
            let mut visited = BTreeSet::new();
            let mut belongs_to_drone = false;
            while let Some(id) = ancestor {
                if !visited.insert(id) {
                    return Err("Cycle in drone spawn definitions".into());
                }
                if roots.contains(id) {
                    belongs_to_drone = true;
                    break;
                }
                ancestor = roster
                    .entities
                    .get(id)
                    .and_then(|entity| entity.parent.as_deref());
            }
            if !belongs_to_drone {
                return Err("Drone spawn definitions must belong to a saved drone subtree".into());
            }
        }
        Ok(())
    }
}

fn validate_spawn_definitions(world: &EngineWorld) -> Result<(), String> {
    validate_game_contract(world)?;
    if world
        .resource::<SignalState>()
        .ok_or("Missing mission state")?
        .initial_relays
        .iter()
        .any(|id| world.get::<Relay>(id).is_none())
    {
        return Err("Authored relay progress references a missing relay".into());
    }
    let roster = world
        .resource::<DroneRoster>()
        .ok_or("Missing drone roster")?;
    if !roster.entities.is_empty() {
        // Check the complete candidate with the live game's scene validators.
        // Unchanged animation tracks can stay borrowed during this check.
        let errors = world.validate_scene_overlay(&roster.entities)?;
        if !errors.is_empty() {
            return Err(format!(
                "Saved drone groups cannot be restored in this scene: {errors:?}"
            ));
        }
    }
    // A follow-rig cannot also be an ancestor of the physics body it follows.
    let mut ancestor = world.parent(PLAYER);
    while let Some(id) = ancestor {
        if id == RIG {
            return Err("The player collider cannot descend from its follow rig".into());
        }
        ancestor = world.parent(id);
    }
    Ok(())
}

fn validate_game_contract(world: &EngineWorld) -> Result<(), String> {
    let relays = world.query::<Relay>();
    // Relay-free partial scenes remain valid authoring documents.
    if relays.is_empty() {
        return Ok(());
    }
    let mut indices: Vec<_> = relays
        .iter()
        .map(|id| world.get::<Relay>(id).unwrap().index)
        .collect();
    indices.sort_unstable();
    if indices != [0, 1, 2]
        || world
            .get::<engine_physics::CharacterMotor>(PLAYER)
            .is_none()
        || world
            .get::<engine_physics::CharacterController>(PLAYER)
            .is_none()
    {
        return Err("Signal Run requires three indexed relays and its player character controller and motor".into());
    }
    let rig = world
        .get::<engine_features::Rig>(RIG)
        .ok_or("Signal Run requires its named player rig")?;
    if ["idle", "run", "jump", "pulse"]
        .iter()
        .any(|clip| !rig.clips.contains_key(*clip))
    {
        return Err("Signal Run's player rig requires idle, run, jump and pulse clips".into());
    }
    if world.get::<engine_features::AudioSource>(SOUND).is_none() {
        return Err("Signal Run requires its relay audio source".into());
    }
    Ok(())
}

fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    validate_game_contract(world)?;
    let authored = world.scene()?;
    let mut selected: BTreeSet<_> = world.query::<Drone>().into_iter().collect();
    loop {
        let before = selected.len();
        for (id, entity) in &authored.entities {
            if entity
                .parent
                .as_ref()
                .is_some_and(|parent| selected.contains(parent))
            {
                selected.insert(id.clone());
            }
        }
        if selected.len() == before {
            break;
        }
    }
    let entities = authored
        .entities
        .into_iter()
        .filter(|(id, _)| selected.contains(id))
        .collect();
    *world.resource_mut::<DroneRoster>().unwrap() = DroneRoster { entities };
    if world
        .get::<engine_physics::CharacterMotor>(PLAYER)
        .is_some()
    {
        let spawn = rules::position(world, PLAYER)?.to_array();
        let state = world.resource_mut::<SignalState>().unwrap();
        state.spawn = spawn;
        state.respawn = spawn;
    }
    let active = world
        .query::<Relay>()
        .into_iter()
        .filter(|id| world.get::<Relay>(id).unwrap().activated)
        .collect::<BTreeSet<_>>();
    let mut state = world.resource::<SignalState>().unwrap().clone();
    state.relays = active.len() as u32;
    state.initial_relays = active;
    state.objective = format!("RELAYS {} / 3   ·   DRONES 0 / 4", state.relays);
    if world
        .get::<engine_physics::CharacterMotor>(PLAYER)
        .is_some()
    {
        state.status = rules::guidance(world, &state, rules::position(world, PLAYER)?)?.message();
    }
    *world.resource_mut::<SignalState>().unwrap() = state;
    Ok(())
}

pub fn build() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_physics::PhysicsPlugin)?;
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.add_plugin(engine_physics::PhysicsCameraPlugin)?;
    builder.add_plugin(engine_physics::PhysicsNavigationPlugin)?;
    builder.add_plugin(SignalPlugin)?;
    // All installed component serializers are stable across read-only validation.
    // The saved drone overlay still runs the complete scene validator set.
    builder.enable_restore_overlay_reuse();
    Ok(builder)
}

pub fn application() -> Result<EngineBuilder, String> {
    let mut builder = build()?;
    builder.set_application_identity(
        option_env!("ENGINE_PROJECT_BUILD_ID").unwrap_or("signal-run-tests"),
    )?;
    if let Some(identity) = option_env!("ENGINE_PROJECT_AUTHORING_ID") {
        builder.set_authoring_identity(identity)?;
    }
    Ok(builder)
}
