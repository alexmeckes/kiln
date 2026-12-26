//! Bounded producer-owned sight/hearing observations. Game policy consumes the
//! previous completed frame; device audio and diagnostic events are not inputs.
mod budgeted;
mod runtime;
mod targets;
pub use budgeted::{
    MAX_PERCEPTION_SIGHT_AGE, MAX_PERCEPTION_SIGHT_BUDGET, MIN_PERCEPTION_SIGHT_BUDGET,
    PERCEPTION_BUDGETED_SIGHT, PerceptionBudgetObservation, PerceptionBudgetedPlugin,
    PerceptionSightObservation, inspect_perception_budget, perception_sight_observation,
    register_perception_budgeted_behaviors,
};
mod validation;
use engine_core::{Component, EngineBuilder, EngineWorld, Plugin, SystemDescriptor};
pub use runtime::{emit_perception_sound, inspect_perception, perception_observation};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub const PERCEPTION: &str = "engine.perception@1";
pub const PERCEPTION_TARGET: &str = "engine.perception_target@1";
pub const PERCEPTION_STATE: &str = "engine.perception_state@1";
pub const PERCEPTION_SOUNDS: &str = "engine.perception_sounds@1";
pub use engine_particles::PerceptionDimension;
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Perception {
    pub dimension: PerceptionDimension,
    pub range: f32,
    /// Cosine of the cone half-angle; -1 admits the complete sphere.
    pub cone_cos: f32,
    pub forward: [f32; 3],
    pub target_mask: u32,
    pub hearing_mask: u32,
    pub memory_ticks: u32,
    pub occlusion: bool,
    pub memberships: u32,
    pub filter: u32,
}
impl Default for Perception {
    fn default() -> Self {
        Self {
            dimension: PerceptionDimension::Xyz,
            range: 20.,
            cone_cos: 0.5,
            forward: [0., 0., -1.],
            target_mask: u32::MAX,
            hearing_mask: u32::MAX,
            memory_ticks: 120,
            occlusion: false,
            memberships: u32::MAX,
            filter: u32::MAX,
        }
    }
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct PerceptionTarget {
    pub groups: u32,
    pub enabled: bool,
}
impl Default for PerceptionTarget {
    fn default() -> Self {
        Self {
            groups: 1,
            enabled: true,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PerceptionSound {
    pub serial: u64,
    pub delivery_tick: u64,
    /// Historical provenance, not a live entity reference after emission.
    pub source: String,
    pub position: [f32; 3],
    pub radius: f32,
    pub strength: f32,
    pub groups: u32,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PerceptionSounds {
    pub next_serial: u64,
    pub pending: Vec<PerceptionSound>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PerceptionMemory {
    pub target: String,
    pub position: [f32; 3],
    pub age_ticks: u32,
    pub strength: f32,
    pub awareness: f32,
    pub visible: bool,
    pub heard: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PerceptionSightSample {
    pub target: String,
    pub position: [f32; 3],
    pub blocked: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PerceptionFrame {
    pub origin: [f32; 3],
    pub forward: [f32; 3],
    pub sight: Vec<PerceptionSightSample>,
    pub sounds: Vec<PerceptionSound>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PerceptionState {
    pub source_hash: String,
    pub sampled_tick: u64,
    pub frame: Option<PerceptionFrame>,
    pub previous: Vec<PerceptionMemory>,
    pub memories: Vec<PerceptionMemory>,
    /// Highest awareness, then nearest remembered position, then stable UUID.
    pub selected: Option<String>,
}
/// Physics plugins install immutable completed-cache callbacks. No engine_features
/// dependency on either solver or opaque device observations is introduced.
pub struct PerceptionQuery2d {
    pub blocked: PerceptionRayQuery,
    pub blocked_batch: PerceptionRayBatchQuery,
}
pub struct PerceptionQuery3d {
    pub blocked: PerceptionRayQuery,
    pub blocked_batch: PerceptionRayBatchQuery,
}
pub type PerceptionRayQuery = fn(&EngineWorld, &PerceptionRay) -> Result<bool, String>;
pub type PerceptionRayBatchQuery = fn(&EngineWorld, &[PerceptionRay]) -> Result<Vec<bool>, String>;
pub struct PerceptionRay {
    pub origin: [f32; 3],
    pub direction: [f32; 3],
    pub max_distance: f32,
    pub memberships: u32,
    pub filter: u32,
    pub excluded_entities: Vec<String>,
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<Perception>(PERCEPTION, json!({"requires":[engine_model::TRANSFORM],"description":"Sight cone and deterministic next-tick hearing with 16 remembered targets. Install PerceptionPlugin after features/physics. Forward is an explicit local direction. Conditions read prior completed tick.","limits":{"sensors":32,"targets":128,"sounds_per_tick":64,"memories_per_sensor":16},"fields":{"dimension":"xy|xyz","range":"0.001..10000","cone_cos":"-1..1","forward":"unit local direction, planar in XY mode","target_mask":"u32","hearing_mask":"u32","memory_ticks":"1..216000","occlusion":"requires dimensional physics query","memberships":"u32","filter":"u32"}}), validation::source)?;
    builder.register_component::<PerceptionTarget>(PERCEPTION_TARGET, json!({"requires":[engine_model::TRANSFORM],"fields":{"groups":"u32 default1","enabled":"bool defaulttrue"}}), |_|Ok(()))?;
    builder.register_component::<PerceptionState>(PERCEPTION_STATE, json!({"scope":"runtime","requires":[PERCEPTION],"description":"Source-bound replayable observations, historical target UUIDs, selected target and decaying memory. No live entity references in retained history."}), validation::state)?;
    builder.register_component_clock_fields::<PerceptionState>(
        PERCEPTION_STATE,
        engine_core::ClockFields::new(&["/sampled_tick", "/frame/sounds/*/delivery_tick"]),
    )?;
    builder.register_resource(
        PERCEPTION_SOUNDS,
        PerceptionSounds::default(),
        validation::sounds,
    )?;
    builder.register_resource_clock_fields::<PerceptionSounds>(
        PERCEPTION_SOUNDS,
        engine_core::ClockFields::new(&["/pending/*/delivery_tick"]),
    )?;
    builder.model_registry_mut().register_scene_validator(
        "engine.perception.admission@1",
        |scene| match validation::scene(scene) {
            Ok(()) => vec![],
            Err(message) => vec![engine_model::Diagnostic::new(
                "perception_admission",
                "/entities",
                message,
            )],
        },
    )?;
    Ok(())
}
/// Install after FeaturesPlugin and any desired physics plugins. Observation is
/// after behaviors and completed movement; consumers see it on the following tick.
pub struct PerceptionPlugin;
impl Plugin for PerceptionPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if !builder.model_registry().contains(PERCEPTION) {
            return Err("PerceptionPlugin requires FeaturesPlugin first".into());
        }
        let catalog = builder.catalog();
        let has = |name: &str| {
            catalog["systems"]
                .as_array()
                .is_some_and(|s| s.iter().any(|s| s["name"] == name))
        };
        if !has("features.behavior") {
            return Err("PerceptionPlugin requires running features".into());
        }
        let mut update = SystemDescriptor::new("features.perception")
            .after("features.behavior")
            .after("features.trails")
            .reads(engine_core::system_access::ENTITIES)
            .reads(engine_model::TRANSFORM)
            .reads(PERCEPTION)
            .reads(PERCEPTION_TARGET)
            .writes(PERCEPTION_STATE)
            .writes(PERCEPTION_SOUNDS);
        let mut initialize =
            SystemDescriptor::new("perception.initialize").after("features.initialize");
        let mut reconcile =
            SystemDescriptor::new("perception.reconcile").after("features.reconcile");
        for (step, init, recon) in [
            ("physics.step", "physics.initialize", "physics.reconcile"),
            (
                "physics2d.step",
                "physics2d.initialize",
                "physics2d.reconcile",
            ),
        ] {
            if has(step) {
                update = update.after(step);
                initialize = initialize.after(init);
                reconcile = reconcile.after(recon);
            }
        }
        builder.add_startup_system(initialize, |w, _| runtime::initialize(w))?;
        builder.add_reconcile_system(reconcile, |w, _| runtime::initialize(w))?;
        builder.add_parallel_write_system_when(
            update,
            runtime::is_active,
            runtime::update_parallel,
        )?;
        builder.add_optional_system_write("features.perception", PERCEPTION_BUDGETED_SIGHT)?;
        builder.add_optional_system_read("features.perception", "engine.physics.state@1")?;
        builder.add_optional_system_read("features.perception", "engine.physics2d.state@1")?;
        builder.add_restore_validator(validation::world);
        Ok(())
    }
}

pub(crate) fn register_behaviors(registry: &mut crate::BehaviorRegistry) -> Result<(), String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Threshold {
        minimum: f32,
    }
    for mode in ["visible", "heard", "aware"] {
        registry.register_condition(
            crate::BehaviorCapabilityDescriptor {
                name: format!("perception.{mode}"),
                version: 1,
                description: format!(
                    "Any prior-tick remembered target is {mode} at or above minimum awareness."
                ),
                arguments: std::collections::BTreeMap::from([(
                    "minimum".into(),
                    crate::BehaviorValueType::Number,
                )]),
                required_component: Some(PERCEPTION.into()),
                reads: vec![PERCEPTION_STATE.into()],
                writes: vec![],
            },
            |args: &Threshold| {
                if args.minimum.is_finite() && (0. ..=1.).contains(&args.minimum) {
                    Ok(())
                } else {
                    Err("Awareness threshold must be0..1".into())
                }
            },
            |_, _, _| Ok(()),
            move |world, id, args, context| {
                Ok(
                    perception_observation(world, id, context.tick)?.is_some_and(|s| {
                        s.memories.iter().any(|m| {
                            m.awareness >= args.minimum
                                && match mode {
                                    "visible" => m.visible,
                                    "heard" => m.heard,
                                    _ => true,
                                }
                        })
                    }),
                )
            },
        )?;
    }
    Ok(())
}
