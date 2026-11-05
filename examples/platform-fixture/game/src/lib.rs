//! The platform fixture game: an exportable game that registers `engine_platform` with a
//! manifest of three analytics events and one system that emits them.
//!
//! WEB-6 drives it in a ship export to check the platform slice end to end: facts reach
//! the simulation as recorded messages, and every `analytics.event` the game emits reaches
//! the local fixture endpoint exactly once. PS-8 reuses the same fixture. The project supplies web settings in `platform.toml`.
//!
//! The emitting system follows the contract's advice that games avoid emitting while the
//! `analytics` facet is not `allowed`, so every event the simulation emits is one the host
//! forwards. Holding `KeyE` (the `emit_anyway` action) emits a `heartbeat` whatever the
//! facet says: that is how the checks prove the host's own consent gate.
mod rewards;
use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor, TickContext};
use engine_platform::api;
use engine_platform::manifest::{
    AnalyticsEvent, AnalyticsParam, ConsentPolicy, ParamType, PlatformManifest,
};
use engine_platform::wire::{AllowDeny, Effect};
use serde_json::json;
use std::collections::BTreeMap;

/// Ticks between events: `heartbeat` every half second, `milestone` every five seconds and
/// `burst` every thirty (the simulation steps at 60 Hz).
pub const HEARTBEAT_TICKS: u64 = 30;
pub const MILESTONE_TICKS: u64 = 300;
pub const BURST_TICKS: u64 = 1800;
const TIERS: [&str; 3] = ["bronze", "silver", "gold"];

pub fn manifest() -> PlatformManifest {
    let param = |name: &str, ty: ParamType| AnalyticsParam {
        name: name.into(),
        ty,
    };
    PlatformManifest {
        placements: vec![rewards::placement()],
        analytics: vec![
            AnalyticsEvent {
                name: "heartbeat".into(),
                params: vec![param("n", ParamType::Int)],
            },
            AnalyticsEvent {
                name: "milestone".into(),
                params: vec![param(
                    "tier",
                    ParamType::Enum(TIERS.iter().map(|tier| (*tier).to_owned()).collect()),
                )],
            },
            AnalyticsEvent {
                name: "burst".into(),
                params: vec![param("count", ParamType::Int)],
            },
        ],
        // The browser host shows its consent sheet at launch.
        consent: ConsentPolicy {
            gather_on_launch: true,
        },
        ..PlatformManifest::default()
    }
}

pub fn build() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.enable_player_controls("pause")?;
    builder.add_plugin(engine_core::activation::ActivationPlugin)?;
    let mut behaviors = engine_features::BehaviorRegistry::builtin();
    engine_physics::register_navigation_behaviors(&mut behaviors)?;
    engine_physics2d::register_navigation2d_behaviors(&mut behaviors)?;
    engine_physics::register_physics_behaviors(&mut behaviors)?;
    engine_physics2d::register_physics2d_behaviors(&mut behaviors)?;
    behaviors.install(&mut builder)?;
    builder.add_plugin(engine_physics::PhysicsPlugin)?;
    builder.add_plugin(engine_physics2d::Physics2dPlugin)?;
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.add_plugin(engine_features::PerceptionPlugin)?;
    builder.add_plugin(engine_physics::PhysicsNavigationPlugin)?;
    builder.add_plugin(engine_physics2d::PhysicsNavigation2dPlugin)?;
    builder.add_plugin(engine_physics::PhysicsBehaviorPlugin)?;
    builder.add_plugin(engine_physics2d::Physics2dBehaviorPlugin)?;
    builder.register_action("emit_anyway", "Emit a heartbeat whatever the consent facet says", 0., 1.)?;
    rewards::install(&mut builder)?;
    engine_platform::install(&mut builder, manifest())?;
    builder.add_system(
        SystemDescriptor::new("platform_fixture.emit").writes("engine.platform@1"),
        emit,
    )?;
    Ok(builder)
}

fn event(name: &str, params: &[(&str, serde_json::Value)]) -> Effect {
    Effect::AnalyticsEvent {
        name: name.into(),
        params: params
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn emit(world: &mut EngineWorld, context: &TickContext) -> Result<(), String> {
    let allowed = api::facts(world)
        .consent
        .is_some_and(|status| status.analytics == AllowDeny::Allowed);
    let tick = context.tick;
    let mut effects = Vec::new();
    if allowed && tick > 0 {
        if tick % HEARTBEAT_TICKS == 0 {
            effects.push(event("heartbeat", &[("n", json!(tick / HEARTBEAT_TICKS))]));
        }
        if tick % MILESTONE_TICKS == 0 {
            let tier = TIERS[(tick / MILESTONE_TICKS % 3) as usize];
            effects.push(event("milestone", &[("tier", json!(tier))]));
        }
        if tick % BURST_TICKS == 0 {
            effects.push(event("burst", &[("count", json!(tick / BURST_TICKS))]));
        }
    }
    if context.input.action("emit_anyway") > 0. {
        effects.push(event("heartbeat", &[("n", json!(tick))]));
    }
    for effect in effects {
        api::emit(world, effect).map_err(|error| format!("analytics emit: {error:?}"))?;
    }
    Ok(())
}

/// Build identity is shared by native and Wasm and participates in checkpoint compatibility.
pub fn application() -> Result<EngineBuilder, String> {
    let mut builder = build()?;
    let local_identity = engine_core::canonical_hash(&"platform-fixture-local-v2")?;
    let local_authoring = engine_core::canonical_hash(&"platform-fixture-authoring-v2")?;
    builder.set_application_identity(
        option_env!("ENGINE_PROJECT_BUILD_ID").unwrap_or(&local_identity),
    )?;
    builder.set_authoring_identity(
        option_env!("ENGINE_PROJECT_AUTHORING_ID").unwrap_or(&local_authoring),
    )?;
    Ok(builder)
}
