//! Explicit platformer routes. The graph declares intent; swept character physics
//! alone moves actors, including carrier motion. No inferred collider bake.
use engine_core::{Component, EngineBuilder, EngineWorld, Plugin, SystemDescriptor};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
mod admission;
mod graph;
mod prepare;
mod runtime;
mod surfaces;
pub use graph::route_platformer2d;
pub use prepare::{PlatformerPreparation2d, PlatformerPrepare2d, prepare_platformer2d};
pub(crate) use runtime::validate_submission;
pub use runtime::{move_platformer2d_to, release_platformer2d};

pub const PLATFORMER_GRAPH2D: &str = "engine.platformer_graph2d@1";
pub const PLATFORMER_AGENT2D: &str = "engine.platformer_agent2d@1";
pub const PLATFORMER_STATE2D: &str = "engine.platformer_state2d@1";
const OWNERSHIP: &str = "engine.platformer_ownership2d@1";
pub const MAX_PLATFORMER_NODES2D: usize = 128;
pub const MAX_PLATFORMER_LINKS2D: usize = 256;
pub const MAX_PLATFORMER_AGENTS2D: usize = 16;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformerNode2d {
    /// Authored CCW polygon edge index; requires tile_cell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tile_edge: Option<u8>,
    pub support: usize,
    /// Normalized horizontal offset on the selected support face. Must fit the actor's radius.
    pub x: f32,
    /// First cell of a fixed tile run; None names an ordinary marked box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tile_cell: Option<[u32; 2]>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformerLinkKind2d {
    Walk,
    Jump,
    Drop,
    Ride,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformerLink2d {
    pub from: String,
    pub to: String,
    pub kind: PlatformerLinkKind2d,
    /// Ride links name an opt-in translating box carrier. Other links omit it.
    #[serde(default)]
    pub carrier: Option<usize>,
    pub enabled: bool,
    /// Positive integer route cost, independent of a carrier's sampled position.
    pub cost: u32,
    pub timeout_ticks: u32,
    pub radius: f32,
    pub height: f32,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformerGraph2d {
    /// Explicit live entity binding table, remapped by prefab and world admission.
    pub supports: Vec<String>,
    pub nodes: BTreeMap<String, PlatformerNode2d>,
    pub links: BTreeMap<String, PlatformerLink2d>,
}
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformerAgent2d {
    pub graph: String,
    pub goal: Option<String>,
    pub speed: f32,
    pub enabled: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformerPhase2d {
    #[default]
    Idle,
    Approach,
    Flight,
    Waiting,
    Boarding,
    Riding,
    Leaving,
    Arrived,
    Blocked,
    Unreachable,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformerReason2d {
    #[default]
    None,
    NoSupportStation,
    Disconnected,
    Timeout,
    CarryBlocked,
    LinkCapability,
    MissedLanding,
    LostCarrier,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformerCursor2d {
    pub reason: PlatformerReason2d,
    pub start: Option<String>,
    pub route: Vec<String>,
    pub edge: usize,
    pub phase: PlatformerPhase2d,
    pub elapsed: u32,
    pub airborne: bool,
}
/// The complete bounded pre-step observation is retained so restore can replay the
/// decision without consulting today's moving carrier frame or a diagnostic ring.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformerFrame2d {
    pub graph: PlatformerGraph2d,
    pub agent: PlatformerAgent2d,
    pub surfaces: BTreeMap<String, PlatformerSurface2d>,
    pub foot: [f32; 2],
    pub radius: f32,
    pub height: f32,
    pub controller: crate::CharacterController2d,
    pub motor: crate::CharacterMotor2d,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformerSurface2d {
    #[serde(default, skip_serializing_if = "is_false")]
    pub polygon: bool,
    pub center: [f32; 2],
    pub half_width: f32,
    pub scale_x: f32,
    pub one_way: bool,
    pub normal: [f32; 2],
    pub rotating: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformerCommand2d {
    pub velocity: f32,
    pub jump: bool,
    pub drop: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformerSample2d {
    pub tick: u64,
    pub revision: u64,
    pub frame: PlatformerFrame2d,
    pub before: PlatformerCursor2d,
    pub command: PlatformerCommand2d,
    pub after: PlatformerCursor2d,
    pub outcome: Option<crate::CharacterMotor2d>,
}
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlatformerState2d {
    pub admitted_tick: u64,
    pub revision: u64,
    pub sampled_revision: u64,
    pub cursor: PlatformerCursor2d,
    pub sample: Option<PlatformerSample2d>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ownership {
    owners: BTreeSet<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}
fn id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
            }
        })
}
fn bounded(v: f32, min: f32, max: f32) -> bool {
    v.is_finite() && (min..=max).contains(&v)
}
fn validate_agent(a: &PlatformerAgent2d) -> Result<(), String> {
    if !id(&a.graph) || a.goal.as_ref().is_some_and(|g| !id(g)) || !bounded(a.speed, 0.01, 100.) {
        return Err(
            "Platformer agent requires canonical graph/goal UUIDs and speed 0.01..100".into(),
        );
    }
    Ok(())
}
pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component::<PlatformerGraph2d>(PLATFORMER_GRAPH2D,json!({
        "entity_references":["/supports"],
        "description":"Explicit directed platformer graph. Fixed upright box or explicit tile-run stations; walk/jump/drop/ride links, translating or opt-in rotating marked carriers. No automatic bake or collision guarantee.",
        "fields":{"supports":"1..128 unique support entity UUIDs", "nodes":"1..128 canonical UUID map of {support: supports index, x: local top offset, tile_cell: optional first-cell coordinate, tile_edge: optional authored CCW polygon edge index}","links":"0..256 canonical UUID map of {from,to,kind:walk|jump|drop|ride,carrier:supports index|null,enabled,cost:1..1000000,timeout_ticks:1..3600,radius:0.001..100,height:2*radius..1000}"}
    }),graph::validate)?;
    builder.register_component::<PlatformerAgent2d>(PLATFORMER_AGENT2D,json!({
        "requires":[crate::CHARACTER_CONTROLLER2D,crate::CHARACTER_MOTOR2D], "entity_references":["/graph"],
        "fields":{"graph":{"type":"entity_id","requires":[PLATFORMER_GRAPH2D]},"goal":"node UUID or null","speed":"0.01..100, <= controller max_speed","enabled":"boolean"},
        "description":"Exclusive platformer motor owner. Controls before platformer2d.follow; physics alone moves bodies. Explicit release hands off manual control."
    }),validate_agent)?;
    builder.register_component::<PlatformerState2d>(PLATFORMER_STATE2D,json!({"scope":"runtime","requires":[PLATFORMER_AGENT2D],"description":"Request identity, route phase, sampled decision and complete motor outcome; bounded replay-validated checkpoint state."}),runtime::validate_state)?;
    builder.register_component_clock_fields::<PlatformerState2d>(
        PLATFORMER_STATE2D,
        engine_core::ClockFields::new(&["/admitted_tick", "/sample/tick"]),
    )?;
    builder
        .model_registry_mut()
        .register_scene_validator("engine.platformer2d.scene@1", admission::scene)?;
    Ok(())
}
pub struct PhysicsPlatformerNavigation2dPlugin;
impl Plugin for PhysicsPlatformerNavigation2dPlugin {
    fn build(&self, builder: &mut EngineBuilder) -> Result<(), String> {
        if builder.resource_scope(crate::PHYSICS2D_STATE).is_none() {
            return Err("Install Physics2dPlugin before platformer navigation".into());
        }
        builder.register_resource(OWNERSHIP, Ownership::default(), |v| {
            if v.owners.len() > MAX_PLATFORMER_AGENTS2D || v.owners.iter().any(|s| !id(s)) {
                Err("Platformer ownership exceeds bounds".into())
            } else {
                Ok(())
            }
        })?;
        builder.add_startup_system(
            SystemDescriptor::new("platformer2d.initialize").before("physics2d.initialize"),
            runtime::reconcile,
        )?;
        builder.add_reconcile_system(
            SystemDescriptor::new("platformer2d.reconcile").before("physics2d.reconcile"),
            runtime::reconcile,
        )?;
        let mut descriptor = SystemDescriptor::new("platformer2d.follow")
            .before("physics2d.step")
            .reads(PLATFORMER_GRAPH2D)
            .reads(PLATFORMER_AGENT2D)
            .writes(PLATFORMER_STATE2D)
            .writes(crate::CHARACTER_MOTOR2D);
        if builder.catalog()["systems"]
            .as_array()
            .is_some_and(|s| s.iter().any(|s| s["name"] == "features.behavior"))
        {
            descriptor = descriptor.after("features.behavior");
        }
        builder.add_system(descriptor, runtime::follow)?;
        builder.add_system(
            SystemDescriptor::new("platformer2d.complete")
                .after("physics2d.step")
                .reads(crate::CHARACTER_MOTOR2D)
                .writes(PLATFORMER_STATE2D),
            runtime::complete,
        )?;
        builder.add_restore_validator(runtime::restored);
        Ok(())
    }
}
