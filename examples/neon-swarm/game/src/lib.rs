//! Neon Swarm: deterministic 2D arcade horde-survival vertical slice.
//!
//! Showcases Wave 10–18 engine capabilities together in one independent project:
//! - 2,048-unit `engine.sprite_batches@1` (`SpriteBatches2d`) zero-entity swarm rendering
//! - Parallel `SpatialHash2d` batch queries (`query_radius_batch` & `raycast_nearest_batch`)
//! - Live parallel ECS read-only observer + disjoint-write waves (`EngineBuilder::add_parallel_system` & `add_parallel_write_system` + `ParallelWriteBuffer`)
//! - Wave 17–18 2D spot lighting (`direction`, `cone_angle_deg`, `falloff`) + `Light2dReceiver` (`emissive_color`, `emissive_intensity`, `specular_intensity`) + `Light2dEnvironment`
//! - Authored `AudioMixer` cues using generated stereo Freeverb reverb and independent `speed` resampling
//! - Custom `ProgramDomain::Sprite` WGSL shaders (`assets/shaders/{hit_flash,dissolve}.program.json`)
use engine_core::{
    Component, EngineBuilder, EngineWorld, ParallelCommandBuffer, ParallelWriteBuffer, Plugin,
    ReadWorld, SPRITE_BATCHES2D, SpriteBatch2d, SpriteBatches2d, SpriteBlend, SpriteInstance2d,
    SystemDescriptor, TickContext, Transform,
};
use engine_features::{AudioPlayOptions, FeaturesPlugin, SpatialHash2d, UI, UiElement, play_cue};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const SWARM_CONFIG: &str = "neon_swarm.config@1";
pub const SWARM_STATE: &str = "neon_swarm.state@1";
pub const SWARM_TELEMETRY: &str = "neon_swarm.telemetry@1";
pub const SWARM_PACING: &str = "neon_swarm.pacing@1";
pub const DIRECTOR: &str = "30000000-0000-4000-8000-000000000001";
pub const PLAYER: &str = "30000000-0000-4000-8000-000000000002";
pub const AUDIO_DIRECTOR: &str = "30000000-0000-4000-8000-000000000003";
pub const HUD_STATUS: &str = "30000000-0000-4000-8000-000000000004";
pub const PLAYER_SPOTLIGHT: &str = "30000000-0000-4000-8000-000000000005";
pub const SWARM_TEXTURE: &str = "f854f2977f618ac6b2b156b22621e57e000513b70f6443e93991ccc4eb06ae12";

const MAX_SWARM_UNITS: u32 = 2_048;
const SECTOR_PROBES: usize = 32;
const VOLLEY_RAYS: usize = 16;

#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SwarmConfig {
    pub arena_half_extent: [f32; 2],
    pub swarm_count: u32,
    pub player_speed: f32,
    pub swarm_speed: f32,
    pub fire_range: f32,
    pub fire_cooldown_ticks: u32,
    pub threat_radius: f32,
}

impl Default for SwarmConfig {
    fn default() -> Self {
        Self {
            arena_half_extent: [16.0, 10.0],
            swarm_count: MAX_SWARM_UNITS,
            player_speed: 7.5,
            swarm_speed: 2.4,
            fire_range: 9.5,
            fire_cooldown_ticks: 6,
            threat_radius: 4.0,
        }
    }
}

impl SwarmConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_SWARM_UNITS).contains(&self.swarm_count)
            || !self
                .arena_half_extent
                .iter()
                .all(|v| v.is_finite() && (2.0..=200.0).contains(v))
            || !self.player_speed.is_finite()
            || !(0.5..=60.0).contains(&self.player_speed)
            || !self.swarm_speed.is_finite()
            || !(0.1..=40.0).contains(&self.swarm_speed)
            || !self.fire_range.is_finite()
            || !(1.0..=100.0).contains(&self.fire_range)
            || !(1..=120).contains(&self.fire_cooldown_ticks)
            || !self.threat_radius.is_finite()
            || !(0.5..=50.0).contains(&self.threat_radius)
        {
            return Err("Invalid neon_swarm.config@1 bounds".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SwarmUnit {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub tier: u8,
    pub flash_ticks: u8,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SwarmState {
    pub tick: u64,
    pub wave: u32,
    pub score: u32,
    pub kills: u32,
    pub player_pos: [f32; 2],
    pub player_hp: u32,
    pub fire_cooldown: u32,
    pub dash_cooldown: u32,
    pub active_swarm: u32,
    pub threat_nearby: u32,
    pub nearest_target_id: Option<u32>,
    pub units: Vec<SwarmUnit>,
}

impl SwarmState {
    pub fn validate(&self) -> Result<(), String> {
        if self.units.len() > MAX_SWARM_UNITS as usize
            || self.active_swarm as usize != self.units.len()
            || !self
                .player_pos
                .iter()
                .all(|v| v.is_finite() && v.abs() <= 1_000.0)
        {
            return Err("Invalid neon_swarm.state@1 bounds".into());
        }
        for unit in &self.units {
            if !unit.x.is_finite()
                || !unit.y.is_finite()
                || !unit.vx.is_finite()
                || !unit.vy.is_finite()
                || unit.x.abs() > 1_000.0
                || unit.y.abs() > 1_000.0
            {
                return Err("SwarmUnit coordinates must remain finite and bounded".into());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SwarmTelemetry {
    pub peak_threat: u32,
    pub threat_samples: u64,
    pub last_nearest_id: Option<u32>,
}

impl SwarmTelemetry {
    pub fn validate(&self) -> Result<(), String> {
        if self.peak_threat > MAX_SWARM_UNITS {
            return Err("SwarmTelemetry.peak_threat exceeds MAX_SWARM_UNITS".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SwarmPacing {
    pub intensity_tier: u8,
    pub highest_score: u32,
    pub wave_ticks: u64,
}

impl SwarmPacing {
    pub fn validate(&self) -> Result<(), String> {
        if self.intensity_tier > 10 {
            return Err("SwarmPacing.intensity_tier exceeds 10".into());
        }
        Ok(())
    }
}

fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^ (x >> 16)
}

fn spawn_ring_unit(id: u32, salt: u32, half_x: f32, half_y: f32) -> SwarmUnit {
    let h = hash_u32(id.wrapping_mul(0x9E37_79B9) ^ salt.wrapping_mul(0x85EB_CA6B));
    let angle = ((h & 0xFFFF) as f32 / 65536.0) * std::f32::consts::TAU;
    let radial = 0.35 + (((h >> 16) & 0xFF) as f32 / 255.0) * 0.63;
    let x = libm::cosf(angle) * half_x * radial;
    let y = libm::sinf(angle) * half_y * radial;
    SwarmUnit {
        id,
        x,
        y,
        vx: 0.0,
        vy: 0.0,
        tier: ((h >> 24) % 3) as u8,
        flash_ticks: 0,
    }
}

pub struct NeonSwarmPlugin;

impl Plugin for NeonSwarmPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        builder.enable_sprite_batches()?;
        builder.register_component::<SwarmConfig>(
            SWARM_CONFIG,
            json!({
                "description": "Neon Swarm arena dimensions, 2,048-unit swarm density, and auto-fire parameters.",
                "fields": {
                    "arena_half_extent": {"type": "number_array", "length": 2},
                    "swarm_count": {"type": "integer", "minimum": 1, "maximum": 2048},
                    "player_speed": {"type": "number"},
                    "swarm_speed": {"type": "number"},
                    "fire_range": {"type": "number"},
                    "fire_cooldown_ticks": {"type": "integer"},
                    "threat_radius": {"type": "number"}
                }
            }),
            SwarmConfig::validate,
        )?;
        builder.register_resource(SWARM_STATE, SwarmState::default(), SwarmState::validate)?;
        builder.register_resource(
            SWARM_TELEMETRY,
            SwarmTelemetry::default(),
            SwarmTelemetry::validate,
        )?;
        builder.register_resource(SWARM_PACING, SwarmPacing::default(), SwarmPacing::validate)?;
        for (action, description) in [
            ("move_left", "Move player left"),
            ("move_right", "Move player right"),
            ("move_up", "Move player up"),
            ("move_down", "Move player down"),
            ("dash", "Trigger invulnerability speed dash"),
            ("restart", "Reset the arena wave"),
        ] {
            builder.register_action(action, description, 0.0, 1.0)?;
        }

        builder.add_startup_system(
            SystemDescriptor::new("neon_swarm.init")
                .after("features.initialize")
                .reads(SWARM_CONFIG)
                .writes(SWARM_STATE)
                .writes(SPRITE_BATCHES2D)
                .writes("engine.transform3d@1"),
            initialize,
        )?;

        builder.add_system(
            SystemDescriptor::new("neon_swarm.simulate")
                .before("features.audio_mixer")
                .before("features.ui")
                .reads(SWARM_CONFIG)
                .writes(SWARM_STATE)
                .writes(SPRITE_BATCHES2D)
                .writes("engine.transform3d@1")
                .writes(UI),
            simulate,
        )?;

        // Two conflict-free read-only parallel observer systems + two disjoint-write
        // parallel systems executing concurrently inside one deterministic 4-wide `ParallelWave`.
        builder.add_parallel_system(
            SystemDescriptor::new("neon_swarm.threat_observer")
                .after("neon_swarm.simulate")
                .before("features.ui")
                .reads(SWARM_CONFIG)
                .reads(SWARM_STATE),
            observe_threat,
        )?;
        builder.add_parallel_system(
            SystemDescriptor::new("neon_swarm.score_observer")
                .after("neon_swarm.simulate")
                .before("features.ui")
                .reads(SWARM_CONFIG)
                .reads(SWARM_STATE),
            observe_milestones,
        )?;
        builder.add_parallel_write_system(
            SystemDescriptor::new("neon_swarm.write_telemetry")
                .after("neon_swarm.simulate")
                .before("features.ui")
                .reads(SWARM_STATE)
                .reads(SWARM_TELEMETRY)
                .writes(SWARM_TELEMETRY),
            write_telemetry,
        )?;
        builder.add_parallel_write_system(
            SystemDescriptor::new("neon_swarm.write_pacing")
                .after("neon_swarm.simulate")
                .before("features.ui")
                .reads(SWARM_STATE)
                .reads(SWARM_PACING)
                .writes(SWARM_PACING),
            write_pacing,
        )?;

        Ok(())
    }
}

fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let config = world
        .get::<SwarmConfig>(DIRECTOR)
        .ok_or("Missing neon_swarm.config@1 on Arena Director")?
        .clone();
    config.validate()?;
    let [hx, hy] = config.arena_half_extent;
    let units: Vec<SwarmUnit> = (0..config.swarm_count)
        .map(|i| spawn_ring_unit(i + 1, 1, hx, hy))
        .collect();
    let state = SwarmState {
        tick: 0,
        wave: 1,
        score: 0,
        kills: 0,
        player_pos: [0.0, 0.0],
        player_hp: 100,
        fire_cooldown: 0,
        dash_cooldown: 0,
        active_swarm: units.len() as u32,
        threat_nearby: 0,
        nearest_target_id: None,
        units,
    };
    *world.resource_mut::<SwarmState>().unwrap() = state;
    sync_batches_and_hud(world, &config)?;
    Ok(())
}

fn simulate(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let config = world
        .get::<SwarmConfig>(DIRECTOR)
        .ok_or("Missing neon_swarm.config@1 on Arena Director")?
        .clone();
    let dt = context.dt;
    let [hx, hy] = config.arena_half_extent;

    let move_x = context.input.action("move_right") - context.input.action("move_left");
    let move_y = context.input.action("move_up") - context.input.action("move_down");
    let dash_pressed = context.input.action("dash") > 0.5;
    let restart_pressed = context.input.action("restart") > 0.5;

    if restart_pressed {
        return initialize(world, context);
    }

    let mut state = world.resource::<SwarmState>().unwrap().clone();
    state.tick = state.tick.saturating_add(1);

    // 1) Move player with normalized input and optional dash burst.
    let mut dir_x = move_x;
    let mut dir_y = move_y;
    let len = libm::hypotf(dir_x, dir_y);
    if len > 1e-4 {
        dir_x /= len;
        dir_y /= len;
    }
    let dash_mult = if dash_pressed && state.dash_cooldown == 0 && len > 1e-4 {
        state.dash_cooldown = 24;
        2.6
    } else {
        state.dash_cooldown = state.dash_cooldown.saturating_sub(1);
        1.0
    };
    state.player_pos[0] =
        (state.player_pos[0] + dir_x * config.player_speed * dash_mult * dt).clamp(-hx, hx);
    state.player_pos[1] =
        (state.player_pos[1] + dir_y * config.player_speed * dash_mult * dt).clamp(-hy, hy);

    // 2) Populate SpatialHash2d with all active swarm units.
    let mut grid = SpatialHash2d::with_capacity(2.0, state.units.len())?;
    for (idx, unit) in state.units.iter().enumerate() {
        grid.insert(idx as u32, unit.x, unit.y, 0.28)?;
    }

    // 3) Parallel batch radius queries: sector density + player threat ring.
    let mut radius_queries = Vec::with_capacity(SECTOR_PROBES);
    radius_queries.push((
        state.player_pos[0],
        state.player_pos[1],
        config.threat_radius,
    ));
    for s in 1..SECTOR_PROBES {
        let angle = (s as f32) * (std::f32::consts::TAU / (SECTOR_PROBES - 1) as f32);
        let qx = libm::cosf(angle) * (hx * 0.55);
        let qy = libm::sinf(angle) * (hy * 0.55);
        radius_queries.push((qx, qy, 3.0));
    }
    let mut radius_results: Vec<Vec<u32>> = vec![Vec::new(); SECTOR_PROBES];
    grid.query_radius_batch(&radius_queries, &mut radius_results);
    state.threat_nearby = radius_results[0].len() as u32;

    // 4) Parallel batch raycasts: 16-ray radial auto-turret scan around the player.
    let mut ray_queries = Vec::with_capacity(VOLLEY_RAYS);
    let spin = (state.tick as f32) * 0.11;
    for r in 0..VOLLEY_RAYS {
        let angle = spin + (r as f32) * (std::f32::consts::TAU / VOLLEY_RAYS as f32);
        ray_queries.push((
            state.player_pos[0],
            state.player_pos[1],
            libm::cosf(angle),
            libm::sinf(angle),
            config.fire_range,
            0.35,
        ));
    }
    let mut ray_hits: Vec<Option<(u32, f32)>> = vec![None; VOLLEY_RAYS];
    grid.raycast_nearest_batch(&ray_queries, &mut ray_hits);

    let mut fired = false;
    let mut popped = false;
    let nearest = ray_hits
        .iter()
        .flatten()
        .copied()
        .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    state.nearest_target_id = nearest.map(|(idx, _)| state.units[idx as usize].id);

    if state.fire_cooldown == 0 {
        // Pick up to 2 closest distinct hits across the radial volley.
        let mut sorted_hits: Vec<(u32, f32)> = ray_hits.into_iter().flatten().collect();
        sorted_hits.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        let mut targets = Vec::new();
        for (idx, _) in sorted_hits {
            if !targets.contains(&idx) {
                targets.push(idx);
                if targets.len() == 2 {
                    break;
                }
            }
        }
        if !targets.is_empty() {
            fired = true;
            state.fire_cooldown = config.fire_cooldown_ticks;
            for idx in targets {
                let unit = &mut state.units[idx as usize];
                state.kills = state.kills.saturating_add(1);
                state.score = state.score.saturating_add(100 + u32::from(unit.tier) * 50);
                // Respawn defeated unit on outer perimeter with flash effect.
                let mut respawned =
                    spawn_ring_unit(unit.id, state.tick as u32 + state.kills, hx, hy);
                respawned.flash_ticks = 6;
                *unit = respawned;
                popped = true;
            }
        }
    } else {
        state.fire_cooldown = state.fire_cooldown.saturating_sub(1);
    }

    // 5) Steer all 2,048 swarm units deterministically toward the player with orbital swirl.
    let [px, py] = state.player_pos;
    for unit in &mut state.units {
        if unit.flash_ticks > 0 {
            unit.flash_ticks -= 1;
        }
        let dx = px - unit.x;
        let dy = py - unit.y;
        let dist = libm::hypotf(dx, dy).max(0.05);
        let swirl = if unit.tier == 1 { 0.35 } else { -0.25 };
        let speed = config.swarm_speed * (0.85 + f32::from(unit.tier) * 0.15);
        let ux = dx / dist;
        let uy = dy / dist;
        unit.vx = (ux - uy * swirl) * speed;
        unit.vy = (uy + ux * swirl) * speed;
        unit.x = (unit.x + unit.vx * dt).clamp(-hx, hx);
        unit.y = (unit.y + unit.vy * dt).clamp(-hy, hy);
    }

    state.wave = 1 + state.kills / 25;
    state.active_swarm = state.units.len() as u32;
    *world.resource_mut::<SwarmState>().unwrap() = state;

    // 6) Trigger authored stereo-reverb + speed-shifted SFX cues when firing/popping.
    if fired
        && world
            .get::<engine_features::AudioMixer>(AUDIO_DIRECTOR)
            .is_some()
    {
        let _ = play_cue(
            world,
            AUDIO_DIRECTOR,
            "pulse_fire",
            AudioPlayOptions::default(),
        );
    }
    if popped
        && world
            .get::<engine_features::AudioMixer>(AUDIO_DIRECTOR)
            .is_some()
    {
        let _ = play_cue(
            world,
            AUDIO_DIRECTOR,
            "swarm_pop",
            AudioPlayOptions::default(),
        );
    }

    sync_batches_and_hud(world, &config)?;
    Ok(())
}

fn sync_batches_and_hud(world: &mut EngineWorld, _config: &SwarmConfig) -> Result<(), String> {
    let state = world.resource::<SwarmState>().unwrap().clone();
    if let Some(transform) = world.get_mut::<Transform>(PLAYER) {
        transform.translation = [state.player_pos[0], state.player_pos[1], 0.2];
    }

    // Build single homogeneous additive 2,048-unit SpriteBatch2d for GPU instancing.
    let mut instances = Vec::with_capacity(state.units.len());
    for unit in &state.units {
        let tint = if unit.flash_ticks > 0 {
            [1.6, 1.6, 1.6, 1.0]
        } else {
            match unit.tier {
                0 => [1.0, 0.22, 0.65, 0.95],
                1 => [0.25, 0.95, 1.0, 0.95],
                _ => [1.0, 0.78, 0.2, 0.95],
            }
        };
        instances.push(SpriteInstance2d {
            id: unit.id,
            position: [unit.x, unit.y, 0.05 + (unit.id as f32) * 1e-5],
            rotation: libm::atan2f(unit.vy, unit.vx),
            size: [0.36, 0.36],
            tint,
            ..Default::default()
        });
    }
    if let Some(batches) = world.resource_mut::<SpriteBatches2d>() {
        batches.batches = vec![SpriteBatch2d {
            texture: SWARM_TEXTURE.into(),
            filter: "nearest".into(),
            layer: 10,
            blend: SpriteBlend::Additive,
            instances,
        }];
    }
    if let Some(hud) = world.get_mut::<UiElement>(HUD_STATUS) {
        hud.text = format!(
            "NEON SWARM // WAVE {} // SWARM {} // KILLS {} // SCORE {}",
            state.wave, state.active_swarm, state.kills, state.score
        );
    }
    Ok(())
}

/// Parallel read-only observer 1: monitors local swarm pressure around the player.
fn observe_threat(
    world: &ReadWorld<'_>,
    _: &TickContext,
    commands: &mut ParallelCommandBuffer,
) -> Result<(), String> {
    let Some(state) = world.resource::<SwarmState>()? else {
        return Ok(());
    };
    let Some(config) = world.get::<SwarmConfig>(DIRECTOR)? else {
        return Ok(());
    };
    let r2 = config.threat_radius * config.threat_radius;
    let [px, py] = state.player_pos;
    let close_count = state
        .units
        .iter()
        .filter(|u| {
            let dx = u.x - px;
            let dy = u.y - py;
            dx * dx + dy * dy <= r2
        })
        .count();
    if close_count >= 16 && state.tick % 10 == 0 {
        commands.emit(
            "neon_swarm.threat_alert",
            PLAYER,
            None,
            format!("close={close_count}"),
        );
    }
    Ok(())
}

/// Parallel read-only observer 2: emits deterministic score/wave milestone telemetry.
fn observe_milestones(
    world: &ReadWorld<'_>,
    _: &TickContext,
    commands: &mut ParallelCommandBuffer,
) -> Result<(), String> {
    let Some(state) = world.resource::<SwarmState>()? else {
        return Ok(());
    };
    if state.kills > 0 && state.tick % 15 == 0 {
        commands.emit(
            "neon_swarm.wave_milestone",
            DIRECTOR,
            None,
            format!(
                "wave={} kills={} score={}",
                state.wave, state.kills, state.score
            ),
        );
    }
    Ok(())
}

fn write_telemetry(
    world: &ReadWorld<'_>,
    _: &TickContext,
    writes: &mut ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    let state = world
        .resource::<SwarmState>()?
        .ok_or("Missing SwarmState in write_telemetry")?;
    let current = world
        .resource::<SwarmTelemetry>()?
        .ok_or("Missing SwarmTelemetry in write_telemetry")?;
    let next = SwarmTelemetry {
        peak_threat: current.peak_threat.max(state.threat_nearby),
        threat_samples: current.threat_samples.saturating_add(1),
        last_nearest_id: state.nearest_target_id,
    };
    writes.set_resource(next)?;
    Ok(())
}

fn write_pacing(
    world: &ReadWorld<'_>,
    _: &TickContext,
    writes: &mut ParallelWriteBuffer<'_>,
) -> Result<(), String> {
    let state = world
        .resource::<SwarmState>()?
        .ok_or("Missing SwarmState in write_pacing")?;
    let current = world
        .resource::<SwarmPacing>()?
        .ok_or("Missing SwarmPacing in write_pacing")?;
    let tier = ((state.score / 250).min(10)) as u8;
    let next = SwarmPacing {
        intensity_tier: current.intensity_tier.max(tier),
        highest_score: current.highest_score.max(state.score),
        wave_ticks: current.wave_ticks.saturating_add(1),
    };
    writes.set_resource(next)?;
    Ok(())
}

pub fn build() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.add_plugin(FeaturesPlugin)?;
    builder.add_plugin(NeonSwarmPlugin)?;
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
            Ok("0000000000000000000000000000000000000000000000000000000000000017")
        }
        None => {
            Err("Build Neon Swarm through engine build to supply ENGINE_PROJECT_BUILD_ID".into())
        }
    }
}

pub fn scene(builder: &EngineBuilder) -> Result<engine_model::Scene, String> {
    engine_model::Scene::from_json_with_registry(
        include_str!("../../scenes/arena.scene.json"),
        builder.model_registry(),
    )
    .map_err(|errors| serde_json::to_string(&errors).unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::InputState;
    use std::collections::BTreeMap;

    fn move_input(x_action: &str, dash: bool) -> InputState {
        let mut actions = BTreeMap::new();
        actions.insert(x_action.to_owned(), 1.0);
        if dash {
            actions.insert("dash".to_owned(), 1.0);
        }
        InputState {
            actions,
            ..Default::default()
        }
    }

    #[test]
    fn swarm_simulation_2048_units_runs_deterministically_with_spatial_batches_and_audio() {
        let builder = application().unwrap();
        let arena = scene(&builder).unwrap();
        let mut engine = builder.build(arena, 7).unwrap();

        for tick in 0..45 {
            let input = if tick < 15 {
                move_input("move_right", tick == 4)
            } else if tick < 30 {
                move_input("move_up", false)
            } else {
                move_input("move_left", false)
            };
            engine.step(input).unwrap();
        }

        let state = engine.world().resource::<SwarmState>().unwrap();
        assert_eq!(state.tick, 45);
        assert_eq!(state.active_swarm, 2_048);
        assert!(state.kills >= 4, "expected >= 4 kills, got {}", state.kills);
        assert!(
            state.score >= 400,
            "expected >= 400 score, got {}",
            state.score
        );

        let batches = engine.sprite_batches().expect("SpriteBatches2d enabled");
        assert_eq!(batches.batches.len(), 1);
        assert_eq!(batches.batches[0].instances.len(), 2_048);

        // Verify checkpoint save & restore yields exact same future state hash.
        let checkpoint = engine.checkpoint().unwrap();
        let expected_hash_before = engine.state_hash().unwrap();
        engine.advance(10, InputState::default()).unwrap();
        let expected_hash_after = engine.state_hash().unwrap();

        engine.restore(checkpoint).unwrap();
        assert_eq!(engine.state_hash().unwrap(), expected_hash_before);
        engine.advance(10, InputState::default()).unwrap();
        assert_eq!(engine.state_hash().unwrap(), expected_hash_after);
    }

    #[test]
    fn parallel_ecs_wave_fires_and_matches_sequential_bit_exact() {
        let build_engine = |parallel: bool| {
            let mut builder = application().unwrap();
            builder.set_parallel_systems(parallel);
            let arena = scene(&builder).unwrap();
            builder.build(arena, 7).unwrap()
        };

        let mut seq = build_engine(false);
        let mut par = build_engine(true);
        let mut total_parallel_waves = 0usize;

        for tick in 0..30 {
            let input = if tick % 3 == 0 {
                move_input("move_right", tick == 6)
            } else {
                InputState::default()
            };
            seq.step(input.clone()).unwrap();
            par.step(input).unwrap();
            total_parallel_waves += par.parallel_wave_stats().parallel_waves_run;

            assert_eq!(
                seq.state_hash().unwrap(),
                par.state_hash().unwrap(),
                "parallel vs sequential state_hash diverged at tick {tick}"
            );
            assert_eq!(
                seq.world().events(),
                par.world().events(),
                "parallel vs sequential events diverged at tick {tick}"
            );
        }

        if engine_model::parallel::worker_count() > 1 {
            assert!(
                total_parallel_waves > 0,
                "expected Neon Swarm's read-only observer pair to fire in a live ParallelWave"
            );
        }
    }

    #[test]
    fn custom_sprite_wgsl_shaders_compile_with_stdlib_prelude() {
        for (name, raw) in [
            (
                "hit_flash.program.json",
                include_str!("../../assets/shaders/hit_flash.program.json"),
            ),
            (
                "dissolve.program.json",
                include_str!("../../assets/shaders/dissolve.program.json"),
            ),
        ] {
            let program = engine_assets::MaterialProgram::parse(raw.as_bytes())
                .unwrap_or_else(|e| panic!("{name} failed to parse: {e:?}"));
            assert_eq!(
                program.domain,
                engine_assets::ProgramDomain::Sprite,
                "{name} must target ProgramDomain::Sprite"
            );
            let compiled = program
                .compile()
                .unwrap_or_else(|e| panic!("{name} failed to compile: {e:?}"));
            assert!(
                compiled.stats.functions >= 1,
                "{name} expected at least one compiled WGSL function"
            );
        }
    }

    #[test]
    fn scenario_json_is_valid_and_satisfies_assertions() {
        let raw = include_str!("../../tests/swarm_wave.scenario.json");
        let spec: serde_json::Value = serde_json::from_str(raw).expect("valid scenario json");
        let ticks = spec["ticks"].as_u64().expect("ticks") as usize;
        let seed = spec["seed"].as_u64().expect("seed");
        let actions: Vec<InputState> =
            serde_json::from_value(spec["actions"].clone()).expect("valid input tape");

        let builder = application().unwrap();
        let arena = scene(&builder).unwrap();
        let mut engine = builder.build(arena, seed).unwrap();

        for tick in 0..ticks {
            let input = actions.get(tick).cloned().unwrap_or_default();
            engine.step(input).unwrap();
        }

        let state = engine.world().resource::<SwarmState>().unwrap();
        assert_eq!(state.tick, 45);
        assert_eq!(state.active_swarm, 2_048);
        assert!(
            state.kills >= 4,
            "scenario expected >= 4 kills, got {}",
            state.kills
        );
        assert!(
            state.score >= 400,
            "scenario expected >= 400 score, got {}",
            state.score
        );
    }

    #[test]
    fn disjoint_parallel_write_wave_and_lighting2d_scene_match_sequential_bit_exact() {
        let build_engine = |parallel: bool| {
            let mut builder = application().unwrap();
            builder.set_parallel_systems(parallel);
            let arena = scene(&builder).unwrap();
            builder.build(arena, 7).unwrap()
        };

        let mut seq = build_engine(false);
        let mut par = build_engine(true);

        // Verify Wave 18 StagePlanSummary detects our 4-wide conflict-free parallel wave
        // (2 read-only observers + 2 disjoint-write resource systems).
        let summary = par.tick_stage_summary();
        assert!(
            summary.parallel_waves >= 1,
            "expected at least 1 parallel wave in Neon Swarm StagePlanSummary: {summary:?}"
        );
        assert!(
            summary.max_wave_width >= 4,
            "expected 4-wide parallel wave (observers + disjoint writers), got {}",
            summary.max_wave_width
        );

        // Verify Wave 17–18 2D lighting components exist on the arena scene.
        assert!(
            par.world()
                .get::<engine_core::Light2dEnvironment>(DIRECTOR)
                .is_some()
        );
        let spotlight = par
            .world()
            .get::<engine_core::Light2d>(PLAYER_SPOTLIGHT)
            .expect("Player Spotlight must have engine.light2d@1");
        assert!(spotlight.0.direction.is_some());
        assert!(spotlight.0.cone_angle_deg < 360.0);
        let receiver = par
            .world()
            .get::<engine_core::Light2dReceiver>(PLAYER)
            .expect("Player Core must have engine.light2d_receiver@1");
        assert!(receiver.0.emissive_intensity > 1.0);
        assert!(receiver.0.specular_intensity > 0.0);

        for tick in 0..25 {
            let input = if tick < 12 {
                move_input("move_right", tick == 4)
            } else {
                move_input("move_up", false)
            };
            seq.step(input.clone()).unwrap();
            par.step(input).unwrap();
            assert_eq!(seq.state_hash().unwrap(), par.state_hash().unwrap());
        }

        let par_telemetry = par.world().resource::<SwarmTelemetry>().unwrap();
        let seq_telemetry = seq.world().resource::<SwarmTelemetry>().unwrap();
        assert_eq!(par_telemetry, seq_telemetry);
        assert_eq!(par_telemetry.threat_samples, 25);

        let par_pacing = par.world().resource::<SwarmPacing>().unwrap();
        let seq_pacing = seq.world().resource::<SwarmPacing>().unwrap();
        assert_eq!(par_pacing, seq_pacing);
        assert_eq!(par_pacing.wave_ticks, 25);
        assert!(par_pacing.highest_score > 0);
    }
}
