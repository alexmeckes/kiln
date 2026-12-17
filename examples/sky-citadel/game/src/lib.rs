//! Sky Citadel: deterministic 3D floating stone courtyard vertical slice.
//!
//! Showcases Kiln's Wave 21 3D atmosphere pipeline and fuel-bounded scripting VM together:
//! - 3D courtyard floor, four perimeter stone pillars, and a glossy metallic spire beacon
//!   (`metallic: 0.9`, `roughness: 0.15`) lit by directional sun + point accent light
//! - Wave 21 3D atmosphere (`engine.render_pipeline@1`): packed-depth 8-direction SSAO,
//!   exponential height fog (`environment.fog`), analytic sky/ground hemisphere IBL specular,
//!   soft 9-tap directional PCF shadows (`pcf_radius: 2.0`), and HDR bloom
//! - Two live `engine.script@1` entities (`ScriptPlugin`): an Orbiting Sentinel Crystal that
//!   orbits via deterministic `libm` math and emits `"pulse"` every 20 ticks, and a Citadel
//!   Spire Beacon that accumulates charge from `"pulse"` signals and `"boost"` input actions
use engine_core::{
    Component, EngineBuilder, EngineWorld, Plugin, SystemDescriptor, TickContext, Transform,
};
use engine_features::{FeaturesPlugin, SCRIPT_STATE, ScriptPlugin, ScriptState, UI, UiElement};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const CITADEL_CONFIG: &str = "sky_citadel.config@1";
pub const CITADEL_STATE: &str = "sky_citadel.state@1";

pub const DIRECTOR: &str = "40000000-0000-4000-8000-000000000001";
pub const BEACON: &str = "40000000-0000-4000-8000-000000000007";
pub const SENTINEL: &str = "40000000-0000-4000-8000-000000000008";
pub const HUD_STATUS: &str = "40000000-0000-4000-8000-000000000009";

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

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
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
}

impl CitadelState {
    pub fn validate(&self) -> Result<(), String> {
        if !self.sentinel_pos.iter().all(|v| v.is_finite())
            || !self.sentinel_orbit_radius.is_finite()
            || self.sentinel_orbit_radius < 0.0
            || self.beacon_charge < 0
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
        for (action, description) in [
            ("boost", "Inject surge charge into the Citadel Spire Beacon"),
            ("restart", "Reset citadel telemetry counters"),
        ] {
            builder.register_action(action, description, 0.0, 1.0)?;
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
            SystemDescriptor::new("sky_citadel.telemetry")
                .after("features.script_vm")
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
    let radius = libm::hypotf(sentinel_pos[0], sentinel_pos[2]);
    *world
        .resource_mut::<CitadelState>()
        .ok_or("Missing CitadelState resource")? = CitadelState {
        tick: 0,
        beacon_charge: 0,
        pulse_events: 0,
        charge_events: 0,
        sentinel_pos,
        sentinel_orbit_radius: radius,
        last_total_fuel: 0,
        max_tick_fuel: 0,
        script_errors: 0,
    };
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

    let hud_text = format!(
        "SKY CITADEL // TICK {} // CHARGE {} // PULSES {} // FUEL {}",
        state.tick, state.beacon_charge, state.pulse_events, state.last_total_fuel
    );
    *world
        .resource_mut::<CitadelState>()
        .ok_or("Missing CitadelState resource")? = state;

    if let Some(ui) = world.get_mut::<UiElement>(HUD_STATUS) {
        ui.text = hud_text;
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

    fn boost_input() -> InputState {
        let mut actions = BTreeMap::new();
        actions.insert("boost".to_owned(), 1.0);
        InputState {
            actions,
            ..Default::default()
        }
    }

    #[test]
    fn citadel_scene_parses_and_validates_with_3d_atmosphere_and_scripts() {
        let builder = application().unwrap();
        let parsed = scene(&builder).expect("citadel.scene.json must parse cleanly");
        assert_eq!(parsed.entities.len(), 9);

        let director = parsed.entities.get(DIRECTOR).expect("director entity");
        let pipeline_json = director
            .components
            .get("engine.render_pipeline@1")
            .expect("render_pipeline component");
        let pipeline = engine_model::RenderPipeline::parse_value(pipeline_json.clone())
            .expect("Wave 21 RenderPipeline settings must validate");
        assert!(pipeline.post.ssao.enabled);
        assert_eq!(pipeline.post.tone_mapping, engine_model::ToneMapping::Agx);
        let env = pipeline.environment.expect("environment settings");
        assert!(env.fog.height_falloff > 0.0);
        assert!((env.fog.sun_scatter - 0.65).abs() < 1e-6);
        assert!(env.sky.enabled);
        assert!((env.ibl_specular - 1.2).abs() < 1e-6);
        let shadow = env.shadow.expect("shadow settings");
        assert!((shadow.pcf_radius - 2.0).abs() < 1e-6);
        assert_eq!(shadow.cascades, 2);
        assert!((shadow.cascade_split - 0.35).abs() < 1e-6);
        assert!((shadow.cascade_blend - 0.1).abs() < 1e-6);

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
}
