//! Sky Citadel: playable deterministic 3D floating stone courtyard vertical slice.
//!
//! Showcases Kiln's 3D atmosphere pipeline, fuel-bounded scripting VM, and
//! deterministic gameplay loop together:
//! - 3D courtyard floor, four perimeter stone pillars, glossy metallic spire beacon
//!   (`metallic: 0.9`, `roughness: 0.15`), controllable Sky Runner player entity,
//!   and three glowing clearcoat Citadel Crystal Spires
//! - 3D atmosphere (`engine.render_pipeline@1`): packed-depth 8-direction SSAO,
//!   exponential height fog (`environment.fog`), analytic sky/ground hemisphere IBL
//!   specular, soft 9-tap directional PCF shadows (`pcf_radius: 2.0`), drifting clouds,
//!   HDR bloom, `AgX` tone mapping, and Wave 43 `"cinematic_warm"` LUT color grading
//! - Two live `engine.script@1` entities (`ScriptPlugin`): an Orbiting Sentinel Crystal
//!   that orbits via deterministic `libm` math and emits `"pulse"` every 20 ticks, and a
//!   Citadel Spire Beacon that accumulates charge from `"pulse"` signals and `"boost"`
//! - Playable objective: move the Sky Runner (`move_x`/`move_z`), dash through danger
//!   (`dash`), and attune all 3 Crystal Spires (`0/3 -> 3/3`) to reach `Victory` while
//!   avoiding the Sentinel's hazard pulse (3 shields before `Defeated`, instant `restart`)
use engine_core::{
    Component, EngineBuilder, EngineWorld, Material, Plugin, SystemDescriptor, TickContext,
    Transform,
};
use engine_features::{
    CAMERA_SHAKE3D, CameraShake3d, FeaturesPlugin, SCRIPT_STATE, ScriptPlugin, ScriptState, UI,
    UiElement, trigger_camera_shake3d,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const CITADEL_CONFIG: &str = "sky_citadel.config@1";
pub const CITADEL_STATE: &str = "sky_citadel.state@1";

pub const DIRECTOR: &str = "40000000-0000-4000-8000-000000000001";
pub const BEACON: &str = "40000000-0000-4000-8000-000000000007";
pub const SENTINEL: &str = "40000000-0000-4000-8000-000000000008";
pub const HUD_STATUS: &str = "40000000-0000-4000-8000-000000000009";
pub const PLAYER: &str = "40000000-0000-4000-8000-00000000000a";
pub const CRYSTAL_WEST: &str = "40000000-0000-4000-8000-00000000000b";
pub const CRYSTAL_EAST: &str = "40000000-0000-4000-8000-00000000000c";
pub const CRYSTAL_NORTH: &str = "40000000-0000-4000-8000-00000000000d";
pub const HUD_HINT: &str = "40000000-0000-4000-8000-00000000000e";

pub const CRYSTALS: [&str; 3] = [CRYSTAL_WEST, CRYSTAL_EAST, CRYSTAL_NORTH];
pub const CRYSTAL_POSITIONS: [[f32; 3]; 3] =
    [[-3.8, 1.15, 2.0], [3.8, 1.15, 2.0], [0.0, 1.15, -4.6]];
const PILLAR_CENTERS: [[f32; 2]; 4] = [[4.8, 4.8], [-4.8, 4.8], [4.8, -4.8], [-4.8, -4.8]];
const PILLAR_COLLISION_HALF: f32 = 0.9;
pub const PLAYER_SPAWN: [f32; 3] = [0.0, 0.75, 5.8];
const ARENA_HALF_EXTENT: f32 = 6.2;
pub const PLAYER_MAX_HEALTH: u8 = 3;
const PLAYER_SPEED: f32 = 6.0;
const DASH_SPEED: f32 = 13.5;
const DASH_DURATION_TICKS: u16 = 12;
const DASH_COOLDOWN_TICKS: u16 = 45;
const INVULN_DURATION_TICKS: u16 = 45;
const ATTUNE_AUTO_RADIUS: f32 = 1.45;
const ATTUNE_INTERACT_RADIUS: f32 = 2.2;
const HAZARD_BASE_RADIUS: f32 = 1.35;
const HAZARD_PULSE_RADIUS: f32 = 1.55;
const HAZARD_KNOCKBACK: f32 = 1.15;

const PLAYER_BASE_COLOR: [f32; 3] = [0.24, 0.86, 1.0];
const PLAYER_BASE_EMISSIVE: [f32; 3] = [0.08, 0.42, 0.68];
const PLAYER_DASH_COLOR: [f32; 3] = [0.78, 0.98, 1.0];
const PLAYER_DASH_EMISSIVE: [f32; 3] = [0.45, 0.92, 1.0];
const PLAYER_HURT_COLOR: [f32; 3] = [1.0, 0.32, 0.24];
const PLAYER_HURT_EMISSIVE: [f32; 3] = [0.95, 0.22, 0.14];
const CRYSTAL_DORMANT_COLOR: [f32; 3] = [1.0, 0.62, 0.22];
const CRYSTAL_DORMANT_EMISSIVE: [f32; 3] = [0.85, 0.38, 0.08];
const CRYSTAL_ATTUNED_COLOR: [f32; 3] = [0.25, 0.98, 0.78];
const CRYSTAL_ATTUNED_EMISSIVE: [f32; 3] = [0.18, 0.92, 0.68];

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CitadelConfig {
    pub orbit_radius: f32,
    pub pulse_interval: u32,
    pub boost_bonus: i64,
}

impl Default for CitadelConfig {
    fn default() -> Self {
        Self {
            orbit_radius: 4.2,
            pulse_interval: 20,
            boost_bonus: 2,
        }
    }
}

impl CitadelConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !self.orbit_radius.is_finite()
            || !(0.5..=50.0).contains(&self.orbit_radius)
            || !(1..=600).contains(&self.pulse_interval)
            || !(1..=100).contains(&self.boost_bonus)
        {
            return Err("Invalid sky_citadel.config@1 bounds".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CitadelPhase {
    #[default]
    Playing,
    Victory,
    Defeated,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CitadelState {
    pub tick: u64,
    pub beacon_charge: i64,
    pub pulse_events: u32,
    pub charge_events: u32,
    pub sentinel_pos: [f32; 3],
    pub sentinel_orbit_radius: f32,
    pub last_total_fuel: u32,
    pub max_tick_fuel: u32,
    pub script_errors: u32,
    pub phase: CitadelPhase,
    pub player_pos: [f32; 3],
    pub player_facing: [f32; 2],
    pub player_health: u8,
    pub max_health: u8,
    pub attuned_crystals: u8,
    pub crystal_attuned: [bool; 3],
    pub dash_ticks: u16,
    pub dash_cooldown_ticks: u16,
    pub invuln_ticks: u16,
    pub hazard_hits: u32,
    pub score: i64,
    pub restart_held: bool,
}

impl Default for CitadelState {
    fn default() -> Self {
        Self {
            tick: 0,
            beacon_charge: 0,
            pulse_events: 0,
            charge_events: 0,
            sentinel_pos: [4.2, 2.8, 0.0],
            sentinel_orbit_radius: 4.2,
            last_total_fuel: 0,
            max_tick_fuel: 0,
            script_errors: 0,
            phase: CitadelPhase::Playing,
            player_pos: PLAYER_SPAWN,
            player_facing: [0.0, -1.0],
            player_health: PLAYER_MAX_HEALTH,
            max_health: PLAYER_MAX_HEALTH,
            attuned_crystals: 0,
            crystal_attuned: [false; 3],
            dash_ticks: 0,
            dash_cooldown_ticks: 0,
            invuln_ticks: 0,
            hazard_hits: 0,
            score: 0,
            restart_held: false,
        }
    }
}

impl CitadelState {
    pub fn validate(&self) -> Result<(), String> {
        let attuned_count = self.crystal_attuned.iter().filter(|&&v| v).count() as u8;
        if !self.sentinel_pos.iter().all(|v| v.is_finite())
            || !self.sentinel_orbit_radius.is_finite()
            || self.sentinel_orbit_radius < 0.0
            || self.beacon_charge < 0
            || !self.player_pos.iter().all(|v| v.is_finite())
            || !self.player_facing.iter().all(|v| v.is_finite())
            || self.max_health == 0
            || self.player_health > self.max_health
            || self.attuned_crystals > 3
            || self.attuned_crystals != attuned_count
            || self.score < 0
        {
            return Err("Invalid sky_citadel.state@1 invariant".into());
        }
        Ok(())
    }
}

pub struct SkyCitadelPlugin;

impl Plugin for SkyCitadelPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.register_component::<CitadelConfig>(
            CITADEL_CONFIG,
            json!({
                "description": "Sky Citadel sentinel orbit and beacon boost parameters.",
                "fields": {
                    "orbit_radius": {"type": "number", "minimum": 0.5, "maximum": 50.0},
                    "pulse_interval": {"type": "integer", "minimum": 1, "maximum": 600},
                    "boost_bonus": {"type": "integer", "minimum": 1, "maximum": 100}
                }
            }),
            CitadelConfig::validate,
        )?;
        builder.register_resource(
            CITADEL_STATE,
            CitadelState::default(),
            CitadelState::validate,
        )?;
        for (action, description, min, max) in [
            (
                "move_x",
                "Move the Sky Runner west (-1) or east (+1)",
                -1.0,
                1.0,
            ),
            (
                "move_z",
                "Move the Sky Runner north (-1) or south (+1)",
                -1.0,
                1.0,
            ),
            (
                "dash",
                "Trigger an invulnerable Sky Runner speed dash",
                0.0,
                1.0,
            ),
            (
                "interact",
                "Attune nearby Citadel Crystal Spires at extended reach",
                0.0,
                1.0,
            ),
            (
                "boost",
                "Inject surge charge into the Citadel Spire Beacon",
                0.0,
                1.0,
            ),
            (
                "restart",
                "Reset the Sky Citadel run and player state",
                0.0,
                1.0,
            ),
        ] {
            builder.register_action(action, description, min, max)?;
        }

        builder.add_startup_system(
            SystemDescriptor::new("sky_citadel.init")
                .after("features.initialize")
                .reads(CITADEL_CONFIG)
                .reads("engine.transform3d@1")
                .writes(CITADEL_STATE),
            initialize,
        )?;
        builder.add_system(
            SystemDescriptor::new("sky_citadel.gameplay")
                .after("features.script_vm")
                .before("features.camera_shake3d")
                .reads(CITADEL_CONFIG)
                .reads(SCRIPT_STATE)
                .writes(CITADEL_STATE)
                .writes(CAMERA_SHAKE3D)
                .writes("engine.transform3d@1")
                .writes("engine.material@1"),
            step_gameplay,
        )?;
        builder.add_system(
            SystemDescriptor::new("sky_citadel.telemetry")
                .after("sky_citadel.gameplay")
                .reads(CITADEL_CONFIG)
                .reads(SCRIPT_STATE)
                .reads("engine.transform3d@1")
                .writes(CITADEL_STATE)
                .writes(UI),
            update_telemetry,
        )?;
        Ok(())
    }
}

fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let sentinel_pos = world
        .get::<Transform>(SENTINEL)
        .map(|t| t.translation)
        .unwrap_or([4.2, 2.8, 0.0]);
    let player_pos = world
        .get::<Transform>(PLAYER)
        .map(|t| t.translation)
        .unwrap_or(PLAYER_SPAWN);
    let radius = libm::hypotf(sentinel_pos[0], sentinel_pos[2]);
    *world
        .resource_mut::<CitadelState>()
        .ok_or("Missing CitadelState resource")? = CitadelState {
        sentinel_pos,
        sentinel_orbit_radius: radius,
        player_pos,
        ..CitadelState::default()
    };
    Ok(())
}

fn clamp_and_resolve_arena(mut x: f32, mut z: f32) -> (f32, f32) {
    x = x.clamp(-ARENA_HALF_EXTENT, ARENA_HALF_EXTENT);
    z = z.clamp(-ARENA_HALF_EXTENT, ARENA_HALF_EXTENT);
    for [px, pz] in PILLAR_CENTERS {
        let dx = x - px;
        let dz = z - pz;
        let ox = PILLAR_COLLISION_HALF - dx.abs();
        let oz = PILLAR_COLLISION_HALF - dz.abs();
        if ox > 0.0 && oz > 0.0 {
            if ox < oz {
                x += if dx >= 0.0 { ox } else { -ox };
            } else {
                z += if dz >= 0.0 { oz } else { -oz };
            }
        }
    }
    (
        x.clamp(-ARENA_HALF_EXTENT, ARENA_HALF_EXTENT),
        z.clamp(-ARENA_HALF_EXTENT, ARENA_HALF_EXTENT),
    )
}

fn yaw_quaternion(yaw: f32) -> [f32; 4] {
    let half = yaw * 0.5;
    [0.0, libm::sinf(half), 0.0, libm::cosf(half)]
}

fn reset_run(state: &mut CitadelState, world: &mut EngineWorld) {
    state.phase = CitadelPhase::Playing;
    state.player_pos = PLAYER_SPAWN;
    state.player_facing = [0.0, -1.0];
    state.player_health = state.max_health;
    state.attuned_crystals = 0;
    state.crystal_attuned = [false; 3];
    state.dash_ticks = 0;
    state.dash_cooldown_ticks = 0;
    state.invuln_ticks = 0;
    state.hazard_hits = 0;
    state.score = 0;

    if let Some(transform) = world.get_mut::<Transform>(PLAYER) {
        transform.translation = PLAYER_SPAWN;
        transform.rotation = [0.0, 0.0, 0.0, 1.0];
        transform.scale = [0.65, 1.15, 0.65];
    }
    if let Some(material) = world.get_mut::<Material>(PLAYER) {
        material.color = PLAYER_BASE_COLOR;
        material.emissive = PLAYER_BASE_EMISSIVE;
    }
    if let Some(shake) = world.get_mut::<CameraShake3d>(DIRECTOR) {
        shake.trauma = 0.0;
        shake.last_offset = [0.0, 0.0, 0.0];
        shake.last_roll = 0.0;
    }
    for (index, crystal_id) in CRYSTALS.iter().enumerate() {
        if let Some(transform) = world.get_mut::<Transform>(crystal_id) {
            transform.translation = CRYSTAL_POSITIONS[index];
            transform.rotation = [0.0, 0.0, 0.0, 1.0];
            transform.scale = [0.55, 2.3, 0.55];
        }
        if let Some(material) = world.get_mut::<Material>(crystal_id) {
            material.color = CRYSTAL_DORMANT_COLOR;
            material.emissive = CRYSTAL_DORMANT_EMISSIVE;
        }
    }
}

fn step_gameplay(world: &mut EngineWorld, ctx: &TickContext) -> Result<(), String> {
    let script_state = world.resource::<ScriptState>().cloned().unwrap_or_default();
    let sentinel_pos = world
        .get::<Transform>(SENTINEL)
        .map(|t| t.translation)
        .unwrap_or([4.2, 2.8, 0.0]);
    let tick_pulses = script_state
        .last_events
        .iter()
        .filter(|e| e.name == "sentinel.pulse")
        .count();

    let mut state = world
        .resource::<CitadelState>()
        .cloned()
        .unwrap_or_default();

    let restart_pressed = ctx.input.actions.get("restart").copied().unwrap_or(0.0) > 0.5;
    if restart_pressed && !state.restart_held {
        reset_run(&mut state, world);
    }
    state.restart_held = restart_pressed;

    let mut shake_trauma: f32 = 0.0;
    if state.phase == CitadelPhase::Playing {
        state.dash_ticks = state.dash_ticks.saturating_sub(1);
        state.dash_cooldown_ticks = state.dash_cooldown_ticks.saturating_sub(1);
        state.invuln_ticks = state.invuln_ticks.saturating_sub(1);

        let raw_x = ctx
            .input
            .actions
            .get("move_x")
            .copied()
            .unwrap_or(0.0)
            .clamp(-1.0, 1.0);
        let raw_z = ctx
            .input
            .actions
            .get("move_z")
            .copied()
            .unwrap_or(0.0)
            .clamp(-1.0, 1.0);
        let move_mag = libm::hypotf(raw_x, raw_z);
        let (dir_x, dir_z) = if move_mag > 1e-4 {
            let inv = 1.0 / move_mag.max(1.0);
            let ux = raw_x / move_mag;
            let uz = raw_z / move_mag;
            state.player_facing = [ux, uz];
            (raw_x * inv, raw_z * inv)
        } else {
            (0.0, 0.0)
        };

        let dash_pressed = ctx.input.actions.get("dash").copied().unwrap_or(0.0) > 0.5;
        if dash_pressed && state.dash_cooldown_ticks == 0 && state.dash_ticks == 0 {
            state.dash_ticks = DASH_DURATION_TICKS;
            state.dash_cooldown_ticks = DASH_COOLDOWN_TICKS;
            shake_trauma = shake_trauma.max(0.25);
        }

        let (vx, vz) = if state.dash_ticks > 0 {
            (
                state.player_facing[0] * DASH_SPEED,
                state.player_facing[1] * DASH_SPEED,
            )
        } else {
            (dir_x * PLAYER_SPEED, dir_z * PLAYER_SPEED)
        };

        let dt = ctx.dt.clamp(0.0, 0.1);
        let (next_x, next_z) =
            clamp_and_resolve_arena(state.player_pos[0] + vx * dt, state.player_pos[2] + vz * dt);
        let bob = libm::sinf((ctx.tick as f32) * 0.12) * 0.05;
        let dash_lift = if state.dash_ticks > 0 { 0.18 } else { 0.0 };
        state.player_pos = [next_x, PLAYER_SPAWN[1] + bob + dash_lift, next_z];

        // Attune nearby Crystal Spires (automatic proximity or extended reach via `interact`).
        let interact_pressed = ctx.input.actions.get("interact").copied().unwrap_or(0.0) > 0.5;
        let attune_radius = if interact_pressed {
            ATTUNE_INTERACT_RADIUS
        } else {
            ATTUNE_AUTO_RADIUS
        };
        let mut newly_attuned = false;
        for (index, crystal_pos) in CRYSTAL_POSITIONS.iter().enumerate() {
            if state.crystal_attuned[index] {
                continue;
            }
            let dist = libm::hypotf(
                state.player_pos[0] - crystal_pos[0],
                state.player_pos[2] - crystal_pos[2],
            );
            if dist <= attune_radius {
                state.crystal_attuned[index] = true;
                state.attuned_crystals = state.attuned_crystals.saturating_add(1);
                let bonus = if interact_pressed { 150 } else { 100 };
                state.score = state.score.saturating_add(bonus);
                newly_attuned = true;
            }
        }

        if state.attuned_crystals == 3 {
            state.phase = CitadelPhase::Victory;
            state.score = state
                .score
                .saturating_add(200 + i64::from(state.player_health) * 50);
            if newly_attuned {
                shake_trauma = shake_trauma.max(0.85);
            }
        } else {
            if newly_attuned {
                shake_trauma = shake_trauma.max(0.55);
            }
            // Check patrolling Sentinel Drone hazard contact / pulse shockwave.
            let dx = state.player_pos[0] - sentinel_pos[0];
            let dz = state.player_pos[2] - sentinel_pos[2];
            let sentinel_dist = libm::hypotf(dx, dz);
            let hazard_radius = if tick_pulses > 0 {
                HAZARD_PULSE_RADIUS
            } else {
                HAZARD_BASE_RADIUS
            };
            if sentinel_dist <= hazard_radius && state.invuln_ticks == 0 && state.dash_ticks == 0 {
                state.player_health = state.player_health.saturating_sub(1);
                state.hazard_hits = state.hazard_hits.saturating_add(1);
                state.invuln_ticks = INVULN_DURATION_TICKS;
                shake_trauma = shake_trauma.max(0.75);

                let (kx, kz) = if sentinel_dist > 1e-4 {
                    (dx / sentinel_dist, dz / sentinel_dist)
                } else {
                    (0.0, 1.0)
                };
                let (pushed_x, pushed_z) = clamp_and_resolve_arena(
                    state.player_pos[0] + kx * HAZARD_KNOCKBACK,
                    state.player_pos[2] + kz * HAZARD_KNOCKBACK,
                );
                state.player_pos[0] = pushed_x;
                state.player_pos[2] = pushed_z;

                if state.player_health == 0 {
                    state.phase = CitadelPhase::Defeated;
                }
            }
        }
    }
    if shake_trauma > 0.0 {
        trigger_camera_shake3d(world, shake_trauma);
    }

    // Update Player 3D Transform + Material feedback.
    let facing_yaw = libm::atan2f(state.player_facing[0], state.player_facing[1]);
    if let Some(transform) = world.get_mut::<Transform>(PLAYER) {
        transform.translation = state.player_pos;
        transform.rotation = yaw_quaternion(facing_yaw);
        transform.scale = if state.dash_ticks > 0 {
            [0.58, 1.32, 0.85]
        } else if state.phase == CitadelPhase::Defeated {
            [0.75, 0.45, 0.75]
        } else {
            [0.65, 1.15, 0.65]
        };
    }
    if let Some(material) = world.get_mut::<Material>(PLAYER) {
        if state.phase == CitadelPhase::Defeated
            || (state.invuln_ticks > 0 && (ctx.tick / 4).is_multiple_of(2))
        {
            material.color = PLAYER_HURT_COLOR;
            material.emissive = PLAYER_HURT_EMISSIVE;
        } else if state.dash_ticks > 0 {
            material.color = PLAYER_DASH_COLOR;
            material.emissive = PLAYER_DASH_EMISSIVE;
        } else {
            material.color = PLAYER_BASE_COLOR;
            material.emissive = PLAYER_BASE_EMISSIVE;
        }
    }

    // Update 3 Crystal Spire 3D Transforms + Materials (dormant amber -> rising emerald-cyan).
    for (index, crystal_id) in CRYSTALS.iter().enumerate() {
        let base = CRYSTAL_POSITIONS[index];
        let attuned = state.crystal_attuned[index];
        if let Some(transform) = world.get_mut::<Transform>(crystal_id) {
            if attuned {
                let float_y =
                    base[1] + 0.55 + libm::sinf((ctx.tick as f32) * 0.08 + index as f32) * 0.14;
                transform.translation = [base[0], float_y, base[2]];
                transform.rotation = yaw_quaternion((ctx.tick as f32) * 0.04 + index as f32);
                transform.scale = [0.62, 2.75, 0.62];
            } else {
                transform.translation = base;
                transform.rotation = [0.0, 0.0, 0.0, 1.0];
                transform.scale = [0.55, 2.3, 0.55];
            }
        }
        if let Some(material) = world.get_mut::<Material>(crystal_id) {
            if attuned {
                material.color = CRYSTAL_ATTUNED_COLOR;
                material.emissive = CRYSTAL_ATTUNED_EMISSIVE;
            } else {
                material.color = CRYSTAL_DORMANT_COLOR;
                material.emissive = CRYSTAL_DORMANT_EMISSIVE;
            }
        }
    }

    *world
        .resource_mut::<CitadelState>()
        .ok_or("Missing CitadelState resource")? = state;
    Ok(())
}

fn update_telemetry(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let script_state = world.resource::<ScriptState>().cloned().unwrap_or_default();
    let sentinel_pos = world
        .get::<Transform>(SENTINEL)
        .map(|t| t.translation)
        .unwrap_or([0.0, 0.0, 0.0]);
    let sentinel_orbit_radius = libm::hypotf(sentinel_pos[0], sentinel_pos[2]);

    let mut state = world
        .resource::<CitadelState>()
        .cloned()
        .unwrap_or_default();

    let charge = script_state
        .entity_vars
        .get(BEACON)
        .and_then(|vars| vars.get("charge"))
        .and_then(|v| v.as_i64())
        .unwrap_or(state.beacon_charge);

    let tick_pulses = script_state
        .last_events
        .iter()
        .filter(|e| e.name == "sentinel.pulse")
        .count() as u32;
    let tick_charges = script_state
        .last_events
        .iter()
        .filter(|e| e.name == "citadel.charge")
        .count() as u32;
    let tick_fuel: u32 = script_state
        .last_fuel_used
        .values()
        .copied()
        .fold(0u32, u32::saturating_add);
    let tick_errors = script_state.last_errors.len() as u32;

    state.tick = state.tick.saturating_add(1);
    state.beacon_charge = charge;
    state.pulse_events = state.pulse_events.saturating_add(tick_pulses);
    state.charge_events = state.charge_events.saturating_add(tick_charges);
    state.sentinel_pos = sentinel_pos;
    state.sentinel_orbit_radius = sentinel_orbit_radius;
    state.last_total_fuel = tick_fuel;
    state.max_tick_fuel = state.max_tick_fuel.max(tick_fuel);
    state.script_errors = state.script_errors.saturating_add(tick_errors);

    let dash_label = if state.dash_ticks > 0 {
        "DASHING"
    } else if state.dash_cooldown_ticks == 0 {
        "READY"
    } else {
        "RECHARGING"
    };
    let hud_text = match state.phase {
        CitadelPhase::Playing => format!(
            "SKY CITADEL [PLAYING] // CRYSTALS {}/3 // SHIELD {}/{} // DASH {} // CHARGE {} // SCORE {}",
            state.attuned_crystals,
            state.player_health,
            state.max_health,
            dash_label,
            state.beacon_charge,
            state.score,
        ),
        CitadelPhase::Victory => format!(
            "SKY CITADEL [VICTORY!] // ALL 3 CRYSTALS ATTUNED // SHIELD {}/{} // SCORE {} // PRESS R",
            state.player_health, state.max_health, state.score,
        ),
        CitadelPhase::Defeated => format!(
            "SKY CITADEL [DEFEATED] // CRYSTALS {}/3 // HITS {} // SCORE {} // PRESS R TO RETRY",
            state.attuned_crystals, state.hazard_hits, state.score,
        ),
    };
    let hint_text = match state.phase {
        CitadelPhase::Playing => {
            "WASD/ARROWS MOVE // SPACE DASH (INVULN) // E ATTUNE // F BOOST // R RESTART"
        }
        CitadelPhase::Victory => "CITADEL RESTORED! PRESS R TO START A NEW SPEEDRUN",
        CitadelPhase::Defeated => {
            "SENTINEL PULSE OVERLOAD! PRESS R TO RETRY — DASH WITH SPACE FOR INVULNERABILITY"
        }
    };

    *world
        .resource_mut::<CitadelState>()
        .ok_or("Missing CitadelState resource")? = state;

    if let Some(ui) = world.get_mut::<UiElement>(HUD_STATUS) {
        ui.text = hud_text;
    }
    if let Some(ui) = world.get_mut::<UiElement>(HUD_HINT) {
        ui.text = hint_text.to_owned();
    }
    Ok(())
}

pub fn build() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_plugin(ScriptPlugin)?;
    builder.add_plugin(SkyCitadelPlugin)?;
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
    match compiled {
        Some(identity) => Ok(identity),
        None if test_build => {
            Ok("0000000000000000000000000000000000000000000000000000000000000022")
        }
        None => {
            Err("Build Sky Citadel through `kiln build` to supply ENGINE_PROJECT_BUILD_ID".into())
        }
    }
}

pub fn scene(builder: &EngineBuilder) -> Result<engine_model::Scene, String> {
    engine_model::Scene::from_json_with_registry(
        include_str!("../../scenes/citadel.scene.json"),
        builder.model_registry(),
    )
    .map_err(|errors| serde_json::to_string(&errors).unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::InputState;
    use engine_features::ScriptValue;
    use std::collections::BTreeMap;

    fn actions_input(pairs: &[(&str, f32)]) -> InputState {
        let mut actions = BTreeMap::new();
        for &(key, value) in pairs {
            actions.insert(key.to_owned(), value);
        }
        InputState {
            actions,
            ..Default::default()
        }
    }

    fn boost_input() -> InputState {
        actions_input(&[("boost", 1.0)])
    }

    fn steer_towards(from: [f32; 3], target: [f32; 3], dash: bool, interact: bool) -> InputState {
        let dx = target[0] - from[0];
        let dz = target[2] - from[2];
        let dist = libm::hypotf(dx, dz);
        let mut actions = BTreeMap::new();
        if dist > 0.05 {
            actions.insert("move_x".to_owned(), (dx / dist).clamp(-1.0, 1.0));
            actions.insert("move_z".to_owned(), (dz / dist).clamp(-1.0, 1.0));
        }
        if dash {
            actions.insert("dash".to_owned(), 1.0);
        }
        if interact {
            actions.insert("interact".to_owned(), 1.0);
        }
        InputState {
            actions,
            ..Default::default()
        }
    }

    #[test]
    fn citadel_scene_parses_and_validates_with_3d_atmosphere_and_scripts() {
        let builder = application().unwrap();
        let parsed = scene(&builder).expect("citadel.scene.json must parse cleanly");
        assert_eq!(parsed.entities.len(), 14);

        let director = parsed.entities.get(DIRECTOR).expect("director entity");
        let pipeline_json = director
            .components
            .get("engine.render_pipeline@1")
            .expect("render_pipeline component");
        let pipeline = engine_model::RenderPipeline::parse_value(pipeline_json.clone())
            .expect("3D RenderPipeline settings must validate");
        assert!(pipeline.post.ssao.enabled);
        assert_eq!(pipeline.post.tone_mapping, engine_model::ToneMapping::Agx);
        assert_eq!(
            pipeline.post.lut_preset,
            engine_model::LutPreset::CinematicWarm
        );
        let env = pipeline.environment.expect("environment settings");
        assert!(env.fog.height_falloff > 0.0);
        assert!((env.fog.sun_scatter - 0.65).abs() < 1e-6);
        assert!(env.sky.enabled);
        assert!((env.ibl_specular - 1.2).abs() < 1e-6);
        assert!(env.hemisphere_ambient > 0.0);
        assert!((env.hemisphere_ambient - 0.65).abs() < 1e-6);
        assert!(env.specular_aa > 0.0);
        assert!((env.specular_aa - 0.75).abs() < 1e-6);
        let shadow = env.shadow.expect("shadow settings");
        assert!((shadow.pcf_radius - 2.0).abs() < 1e-6);
        assert_eq!(shadow.cascades, 2);
        assert!((shadow.cascade_split - 0.35).abs() < 1e-6);
        assert!((shadow.cascade_blend - 0.1).abs() < 1e-6);

        assert!(director.components.contains_key("engine.follow_camera@1"));
        assert!(director.components.contains_key(CAMERA_SHAKE3D));
        assert!(parsed.entities.contains_key(PLAYER));
        for crystal_id in CRYSTALS {
            assert!(
                parsed.entities.contains_key(crystal_id),
                "missing crystal spire {crystal_id}"
            );
        }
        assert!(parsed.entities.contains_key(HUD_HINT));
        assert!(
            parsed.entities[BEACON]
                .components
                .contains_key("engine.script@1")
        );
        assert!(
            parsed.entities[SENTINEL]
                .components
                .contains_key("engine.script@1")
        );
    }

    #[test]
    fn citadel_60_tick_scripts_exchange_signals_stay_in_fuel_and_checkpoint_bit_exact() {
        let builder = application().unwrap();
        let parsed = scene(&builder).unwrap();
        let mut engine = builder.build(parsed, 22).unwrap();

        let initial_pos = engine
            .world()
            .get::<Transform>(SENTINEL)
            .expect("sentinel transform")
            .translation;

        for tick in 0..60 {
            let input = if tick == 10 || tick == 35 {
                boost_input()
            } else {
                InputState::default()
            };
            engine.step(input).unwrap();
        }

        let state = engine.world().resource::<CitadelState>().unwrap().clone();
        assert_eq!(state.tick, 60);
        assert_eq!(state.phase, CitadelPhase::Playing);
        assert_eq!(state.player_health, PLAYER_MAX_HEALTH);
        assert_eq!(state.hazard_hits, 0);
        assert_eq!(state.script_errors, 0, "no script runtime or fuel errors");
        assert!(
            state.max_tick_fuel > 0 && state.max_tick_fuel <= 2048,
            "expected bounded fuel usage, got {}",
            state.max_tick_fuel
        );
        assert!(
            state.pulse_events >= 2,
            "sentinel must emit periodic pulse events, got {}",
            state.pulse_events
        );
        assert!(
            state.beacon_charge >= 6,
            "beacon must accumulate pulses + boosts (expected >= 6, got {})",
            state.beacon_charge
        );
        assert!(
            (state.sentinel_orbit_radius - 4.2).abs() < 0.05,
            "sentinel must remain on 4.2m orbit (got {})",
            state.sentinel_orbit_radius
        );
        assert!(
            (state.sentinel_pos[0] - initial_pos[0]).abs() > 0.1
                || (state.sentinel_pos[2] - initial_pos[2]).abs() > 0.1,
            "sentinel must move along orbit"
        );

        // Verify look_at(0.0, 2.4, 0.0) faces the central spire beacon with a unit quaternion.
        let sentinel_rot = engine
            .world()
            .get::<Transform>(SENTINEL)
            .expect("sentinel transform")
            .rotation;
        assert!(sentinel_rot.iter().all(|v| v.is_finite()));
        let q_len = libm::sqrt(
            f64::from(sentinel_rot[0]).powi(2)
                + f64::from(sentinel_rot[1]).powi(2)
                + f64::from(sentinel_rot[2]).powi(2)
                + f64::from(sentinel_rot[3]).powi(2),
        );
        assert!((q_len - 1.0).abs() < 1e-5);
        let (qx, qy, qz, qw) = (
            f64::from(sentinel_rot[0]),
            f64::from(sentinel_rot[1]),
            f64::from(sentinel_rot[2]),
            f64::from(sentinel_rot[3]),
        );
        let (vx, vy, vz) = (0.0, 0.0, -1.0);
        let tx = 2.0 * (qy * vz - qz * vy);
        let ty = 2.0 * (qz * vx - qx * vz);
        let tz = 2.0 * (qx * vy - qy * vx);
        let fwd = [
            vx + qw * tx + (qy * tz - qz * ty),
            vy + qw * ty + (qz * tx - qx * tz),
            vz + qw * tz + (qx * ty - qy * tx),
        ];
        let to_beacon = [
            -f64::from(state.sentinel_pos[0]),
            2.4 - f64::from(state.sentinel_pos[1]),
            -f64::from(state.sentinel_pos[2]),
        ];
        let dist = libm::sqrt(
            to_beacon[0] * to_beacon[0] + to_beacon[1] * to_beacon[1] + to_beacon[2] * to_beacon[2],
        );
        let alignment =
            (fwd[0] * to_beacon[0] + fwd[1] * to_beacon[1] + fwd[2] * to_beacon[2]) / dist;
        assert!(
            alignment > 0.999,
            "sentinel look_at should face central beacon (alignment={alignment})"
        );

        let script_state = engine.world().resource::<ScriptState>().unwrap();
        assert_eq!(
            script_state.globals.get("beacon_charge"),
            Some(&ScriptValue::Int(state.beacon_charge))
        );

        // Verify Script VM v12 `set_emissive` dynamically boosts Beacon & Sentinel glow.
        let beacon_emissive = engine.world().get::<Material>(BEACON).unwrap().emissive;
        assert!(
            beacon_emissive[2] > 1.0 && beacon_emissive.iter().all(|v| v.is_finite()),
            "expected scripted Beacon emissive glow boost, got {beacon_emissive:?}"
        );
        let sentinel_emissive = engine.world().get::<Material>(SENTINEL).unwrap().emissive;
        assert!(
            sentinel_emissive.iter().all(|v| v.is_finite() && *v > 0.0),
            "expected scripted Sentinel emissive glow, got {sentinel_emissive:?}"
        );

        // Verify Checkpoint save/restore produces bit-exact future state hash.
        let checkpoint = engine.checkpoint().unwrap();
        let hash_at_60 = engine.state_hash().unwrap();
        engine.advance(25, InputState::default()).unwrap();
        let hash_at_85 = engine.state_hash().unwrap();

        engine.restore(checkpoint).unwrap();
        assert_eq!(engine.state_hash().unwrap(), hash_at_60);
        engine.advance(25, InputState::default()).unwrap();
        assert_eq!(engine.state_hash().unwrap(), hash_at_85);
    }

    #[test]
    fn citadel_playthrough_attunes_all_three_crystals_to_victory() {
        let builder = application().unwrap();
        let parsed = scene(&builder).unwrap();
        let mut engine = builder.build(parsed, 22).unwrap();

        for target_index in [0usize, 2, 1] {
            let target = CRYSTAL_POSITIONS[target_index];
            for step in 0..160 {
                let state = engine.world().resource::<CitadelState>().unwrap().clone();
                if state.crystal_attuned[target_index] || state.phase != CitadelPhase::Playing {
                    break;
                }
                let sentinel_dist = libm::hypotf(
                    state.player_pos[0] - state.sentinel_pos[0],
                    state.player_pos[2] - state.sentinel_pos[2],
                );
                let dash = sentinel_dist < 2.3 || step % 50 == 0;
                let input = steer_towards(state.player_pos, target, dash, true);
                engine.step(input).unwrap();
            }
        }

        let state = engine.world().resource::<CitadelState>().unwrap().clone();
        assert_eq!(state.attuned_crystals, 3, "all 3 crystals must be attuned");
        assert_eq!(state.crystal_attuned, [true, true, true]);
        assert_eq!(state.phase, CitadelPhase::Victory);
        assert!(
            state.score >= 500,
            "victory score should be >= 500, got {}",
            state.score
        );
        assert_eq!(state.script_errors, 0);

        // Attuned crystals must visibly lift and shift material to emerald-cyan.
        for (index, crystal_id) in CRYSTALS.iter().enumerate() {
            let transform = engine.world().get::<Transform>(crystal_id).unwrap();
            assert!(transform.translation[1] > CRYSTAL_POSITIONS[index][1] + 0.3);
            let mat = engine.world().get::<Material>(crystal_id).unwrap();
            assert_eq!(mat.color, CRYSTAL_ATTUNED_COLOR);
        }
        let hud = engine.world().get::<UiElement>(HUD_STATUS).unwrap();
        assert!(
            hud.text.contains("VICTORY"),
            "HUD must report victory: {}",
            hud.text
        );
    }

    #[test]
    fn citadel_hazard_collision_leads_to_defeat_and_restart_resets_cleanly() {
        let builder = application().unwrap();
        let parsed = scene(&builder).unwrap();
        let mut engine = builder.build(parsed, 22).unwrap();

        // Deliberately chase the Sentinel Drone without dashing to exhaust all 3 shields.
        for _ in 0..360 {
            let state = engine.world().resource::<CitadelState>().unwrap().clone();
            if state.phase == CitadelPhase::Defeated {
                break;
            }
            let input = steer_towards(state.player_pos, state.sentinel_pos, false, false);
            engine.step(input).unwrap();
        }

        let defeated = engine.world().resource::<CitadelState>().unwrap().clone();
        assert_eq!(defeated.phase, CitadelPhase::Defeated);
        assert_eq!(defeated.player_health, 0);
        assert_eq!(defeated.hazard_hits, u32::from(PLAYER_MAX_HEALTH));
        let hud = engine.world().get::<UiElement>(HUD_STATUS).unwrap();
        assert!(
            hud.text.contains("DEFEATED"),
            "HUD must report defeat: {}",
            hud.text
        );

        // Pressing restart resets phase, health, position, crystals, and score cleanly.
        engine.step(actions_input(&[("restart", 1.0)])).unwrap();
        let reset = engine.world().resource::<CitadelState>().unwrap().clone();
        assert_eq!(reset.phase, CitadelPhase::Playing);
        assert_eq!(reset.player_health, PLAYER_MAX_HEALTH);
        assert_eq!(reset.attuned_crystals, 0);
        assert_eq!(reset.crystal_attuned, [false; 3]);
        assert_eq!(reset.hazard_hits, 0);
        assert_eq!(reset.score, 0);
        assert!(
            libm::hypotf(
                reset.player_pos[0] - PLAYER_SPAWN[0],
                reset.player_pos[2] - PLAYER_SPAWN[2]
            ) < 0.01
        );
    }

    #[test]
    fn citadel_mid_run_checkpoint_restore_is_bit_exact() {
        let builder = application().unwrap();
        let parsed = scene(&builder).unwrap();
        let mut engine = builder.build(parsed, 22).unwrap();

        // Advance mid-run until at least the West crystal is attuned.
        for step in 0..120 {
            let state = engine.world().resource::<CitadelState>().unwrap().clone();
            if state.attuned_crystals >= 1 {
                break;
            }
            let input = steer_towards(state.player_pos, CRYSTAL_POSITIONS[0], step == 10, true);
            engine.step(input).unwrap();
        }
        let mid_state = engine.world().resource::<CitadelState>().unwrap().clone();
        assert!(
            mid_state.attuned_crystals >= 1,
            "expected mid-run progress before checkpoint"
        );

        let checkpoint = engine.checkpoint().unwrap();
        let hash_before = engine.state_hash().unwrap();

        let replay_inputs: Vec<InputState> = (0..45)
            .map(|i| {
                if i == 5 {
                    actions_input(&[("move_x", 0.6), ("move_z", -0.8), ("dash", 1.0)])
                } else if i == 20 {
                    actions_input(&[("move_x", 0.8), ("move_z", -0.4), ("boost", 1.0)])
                } else {
                    actions_input(&[("move_x", 0.5), ("move_z", -0.85), ("interact", 1.0)])
                }
            })
            .collect();

        for input in &replay_inputs {
            engine.step(input.clone()).unwrap();
        }
        let hash_after = engine.state_hash().unwrap();
        let state_after = engine.world().resource::<CitadelState>().unwrap().clone();

        engine.restore(checkpoint).unwrap();
        assert_eq!(engine.state_hash().unwrap(), hash_before);
        for input in &replay_inputs {
            engine.step(input.clone()).unwrap();
        }
        assert_eq!(engine.state_hash().unwrap(), hash_after);
        assert_eq!(
            engine.world().resource::<CitadelState>().unwrap(),
            &state_after
        );
    }

    #[test]
    fn citadel_scenario_files_pass_with_checkpoint_continuation() {
        for (name, raw) in [
            (
                "citadel_patrol.scenario.json",
                include_str!("../../tests/citadel_patrol.scenario.json"),
            ),
            (
                "citadel_playthrough.scenario.json",
                include_str!("../../tests/citadel_playthrough.scenario.json"),
            ),
        ] {
            let doc: serde_json::Value =
                serde_json::from_str(raw).unwrap_or_else(|e| panic!("{name}: invalid JSON: {e}"));
            let ticks = doc["ticks"].as_u64().expect("ticks") as usize;
            let seed = doc["seed"].as_u64().expect("seed");
            let checkpoint_at = doc["checkpoint_at"].as_u64().expect("checkpoint_at") as usize;
            let frames: Vec<InputState> = doc["actions"]
                .as_array()
                .expect("actions array")
                .iter()
                .map(|frame| {
                    serde_json::from_value::<InputState>(frame.clone())
                        .unwrap_or_else(|e| panic!("{name}: invalid input frame: {e}"))
                })
                .collect();

            let builder = application().unwrap();
            let parsed = scene(&builder).unwrap();
            let mut engine = builder.build(parsed, seed).unwrap();

            let mut checkpoint = None;
            let mut hash_at_cp = None;
            for tick in 0..ticks {
                if tick == checkpoint_at {
                    checkpoint = Some(engine.checkpoint().unwrap());
                    hash_at_cp = Some(engine.state_hash().unwrap());
                }
                let input = frames.get(tick).cloned().unwrap_or_default();
                engine.step(input).unwrap();
            }

            let final_hash = engine.state_hash().unwrap();
            let state_json =
                serde_json::to_value(engine.world().resource::<CitadelState>().unwrap()).unwrap();

            for assertion in doc["assertions"].as_array().expect("assertions") {
                let path = assertion["path"].as_str().expect("path");
                let op = assertion["op"].as_str().expect("op");
                let expected = &assertion["value"];
                let field = path
                    .strip_prefix("/resources/sky_citadel.state@1/")
                    .unwrap_or_else(|| panic!("{name}: unexpected path {path}"));
                let actual = &state_json[field];
                match op {
                    "eq" => assert_eq!(
                        actual, expected,
                        "{name}: assertion {path} == {expected} failed (got {actual})"
                    ),
                    "gte" => assert!(
                        actual.as_i64().unwrap() >= expected.as_i64().unwrap(),
                        "{name}: assertion {path} >= {expected} failed (got {actual})"
                    ),
                    other => panic!("{name}: unsupported op {other}"),
                }
            }

            // Verify checkpoint_at continuation produces the exact same final state hash.
            engine.restore(checkpoint.expect("checkpoint")).unwrap();
            assert_eq!(engine.state_hash().unwrap(), hash_at_cp.unwrap());
            for tick in checkpoint_at..ticks {
                let input = frames.get(tick).cloned().unwrap_or_default();
                engine.step(input).unwrap();
            }
            assert_eq!(
                engine.state_hash().unwrap(),
                final_hash,
                "{name}: checkpoint continuation hash mismatch"
            );
        }
    }

    #[test]
    fn citadel_camera_shake3d_triggers_on_dash_attune_hit_and_decays_with_checkpoint_parity() {
        let builder = application().unwrap();
        let parsed = scene(&builder).unwrap();
        let mut engine = builder.build(parsed, 22).unwrap();

        let initial_shake = engine.world().get::<CameraShake3d>(DIRECTOR).unwrap();
        assert_eq!(initial_shake.trauma, 0.0);

        // 1. Dash burst triggers 3D camera shake trauma and non-zero presentation offset.
        engine
            .step(actions_input(&[("move_z", -1.0), ("dash", 1.0)]))
            .unwrap();
        let after_dash = engine
            .world()
            .get::<CameraShake3d>(DIRECTOR)
            .unwrap()
            .clone();
        assert!(
            after_dash.trauma > 0.15,
            "expected dash trauma > 0.15, got {}",
            after_dash.trauma
        );

        // 2. Steer to West Crystal Spire to trigger attunement shake (>= 0.55 before 1-tick decay).
        let mut peak_attune_trauma: f32 = 0.0;
        for _ in 0..100 {
            let state = engine.world().resource::<CitadelState>().unwrap().clone();
            if state.attuned_crystals >= 1 {
                break;
            }
            let input = steer_towards(state.player_pos, CRYSTAL_POSITIONS[0], false, true);
            engine.step(input).unwrap();
            let trauma = engine
                .world()
                .get::<CameraShake3d>(DIRECTOR)
                .unwrap()
                .trauma;
            peak_attune_trauma = peak_attune_trauma.max(trauma);
        }
        assert!(
            peak_attune_trauma >= 0.45,
            "expected attunement trauma spike >= 0.45, got {peak_attune_trauma}"
        );

        // 3. Mid-shake checkpoint save/restore parity + deterministic decay.
        let cp = engine.checkpoint().unwrap();
        let hash_before = engine.state_hash().unwrap();
        let trauma_before = engine
            .world()
            .get::<CameraShake3d>(DIRECTOR)
            .unwrap()
            .trauma;
        engine.advance(12, InputState::default()).unwrap();
        let hash_after = engine.state_hash().unwrap();
        let trauma_after = engine
            .world()
            .get::<CameraShake3d>(DIRECTOR)
            .unwrap()
            .trauma;
        assert!(
            trauma_after < trauma_before,
            "expected trauma to decay from {trauma_before}, got {trauma_after}"
        );

        engine.restore(cp).unwrap();
        assert_eq!(engine.state_hash().unwrap(), hash_before);
        engine.advance(12, InputState::default()).unwrap();
        assert_eq!(engine.state_hash().unwrap(), hash_after);

        // 4. Sentinel hazard hit triggers high-trauma impact shake (>= 0.65).
        let mut hit_trauma: f32 = 0.0;
        for _ in 0..200 {
            let state = engine.world().resource::<CitadelState>().unwrap().clone();
            if state.hazard_hits >= 1 {
                break;
            }
            let input = steer_towards(state.player_pos, state.sentinel_pos, false, false);
            engine.step(input).unwrap();
            if engine
                .world()
                .resource::<CitadelState>()
                .unwrap()
                .hazard_hits
                >= 1
            {
                hit_trauma = engine
                    .world()
                    .get::<CameraShake3d>(DIRECTOR)
                    .unwrap()
                    .trauma;
            }
        }
        assert!(
            hit_trauma >= 0.65,
            "expected Sentinel hit trauma >= 0.65, got {hit_trauma}"
        );
    }
}
