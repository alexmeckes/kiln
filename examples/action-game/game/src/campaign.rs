//! Signal Run's campaign rules. The SDK owns scene admission and save transport;
//! this game decides mission unlocks, completion credit, entry placement and exits.
use crate::{PLAYER, Phase, RIG, SignalState};
use engine_core::system_access::{EVENTS, SystemWorld};
use engine_core::{Component, EngineBuilder, EngineWorld, SystemDescriptor, TickContext};
use engine_features::{
    SESSION_CONTEXT, SESSION_TRANSITION, SessionContext, SessionTransition,
    request_scene_transition,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

pub const SETTINGS: &str = "signal.campaign@1";
pub const PROGRESSION: &str = "signal.progression@1";
pub const STATE: &str = "signal.campaign_state@1";
pub const HUB_TO_DISTRICT: &str = "31000000-0000-4000-8000-000000000010";
pub const DISTRICT_TO_HUB: &str = "31000000-0000-4000-8000-000000000011";
pub const HUB_TO_YARD: &str = "31000000-0000-4000-8000-000000000012";
pub const YARD_TO_HUB: &str = "31000000-0000-4000-8000-000000000013";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Mission {
    District,
    RelayYard,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CampaignRole {
    Hub,
    Mission,
}

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CampaignSettings {
    pub role: CampaignRole,
    pub mission: Option<Mission>,
    pub title: String,
    /// Extraction is a world-space position; mission geometry remains authored.
    pub extraction: [f32; 3],
    pub required_kills: u32,
    pub exits: Vec<CampaignExit>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CampaignExit {
    pub action: String,
    pub transition: String,
    pub unlock: Option<Mission>,
    pub require_complete: bool,
}

/// Only domain progression crosses scenes. There are no entity/backend handles,
/// input latches, cached transforms, clocks or scene-local mission objects here.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Progression {
    pub clears: BTreeMap<Mission, u32>,
}
impl Progression {
    pub fn completed(&self, mission: Mission) -> bool {
        self.clears.get(&mission).copied().unwrap_or(0) > 0
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CampaignState {
    pub held: BTreeSet<String>,
    pub credited: bool,
    pub heading: String,
    pub progress: String,
    pub status: String,
}
impl Default for CampaignState {
    fn default() -> Self {
        Self {
            held: BTreeSet::new(),
            credited: false,
            heading: "SIGNAL / DISPATCH".into(),
            progress: "DISTRICT —   /   RELAY YARD —".into(),
            status: "Complete District to unlock Relay Yard.".into(),
        }
    }
}

fn valid_settings(settings: &CampaignSettings) -> Result<(), String> {
    if settings.title.is_empty()
        || settings.title.len() > 80
        || settings.title.chars().any(char::is_control)
        || settings.required_kills > 4
        || settings
            .extraction
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 1000.)
        || settings.exits.is_empty()
        || settings.exits.len() > 4
        || (settings.role == CampaignRole::Hub
            && (settings.mission.is_some() || settings.required_kills != 0))
        || (settings.role == CampaignRole::Mission && settings.mission.is_none())
    {
        return Err("Campaign settings need a bounded title, 1..4 exits, finite extraction, 0..4 required kills and a mission ID only for mission scenes".into());
    }
    let mut actions = BTreeSet::new();
    for exit in &settings.exits {
        if exit.action.is_empty()
            || exit.action.len() > 64
            || exit.action.chars().any(char::is_control)
            || !actions.insert(&exit.action)
        {
            return Err("Campaign exit actions must be unique bounded names".into());
        }
        engine_features::validate_session_transition(&SessionTransition {
            transition: Some(exit.transition.clone()),
        })?;
    }
    Ok(())
}

pub(crate) fn register_types(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_component(SETTINGS, json!({
        "description":"Signal Run campaign role, objective and explicit action-to-world-edge exits. Omitted in standalone game documents. Cross-scene edge IDs are not local entity references.",
        "fields":{
            "role":{"enum":["hub","mission"]},"mission":{"enum":[null,"district","relay_yard"]},
            "title":{"type":"string","max_length":80},"extraction":{"type":"number_array","length":3},
            "required_kills":{"type":"integer","minimum":0,"maximum":4},
            "exits":{"type":"array","min_length":1,"max_length":4,"items":{"action":"registered action","transition":"world edge UUID","unlock":"optional district/relay_yard","require_complete":"boolean"}}
        }
    }), valid_settings)?;
    builder.model_registry_mut().register_scene_validator(
        "signal.campaign.singleton@1",
        |scene| {
            if scene
                .entities
                .values()
                .filter(|entity| entity.components.contains_key(SETTINGS))
                .count()
                > 1
            {
                vec![engine_model::Diagnostic::new(
                    "campaign_settings_count",
                    "/entities",
                    "Signal Run permits one campaign settings component per scene",
                )]
            } else {
                Vec::new()
            }
        },
    )?;
    // This callback only counts membership and never reads a payload.
    builder
        .model_registry_mut()
        .declare_builtin_scene_validator_reads("signal.campaign.singleton@1", &[], &[], None)?;
    Ok(())
}

pub(crate) fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    register_types(builder)?;
    builder.register_session_resource(PROGRESSION, Progression::default(), |progression| {
        if progression
            .clears
            .values()
            .any(|count| *count == 0 || *count > 1_000_000)
        {
            Err("Mission clear counts must be 1..1000000".into())
        } else {
            Ok(())
        }
    })?;
    builder.register_resource(STATE, CampaignState::default(), |state| {
        if state.held.len() > 4
            || state.held.iter().any(|name| name.len() > 64)
            || state.heading.len() > 160
            || state.progress.len() > 160
            || state.status.len() > 256
        {
            Err("Campaign UI/input state exceeds bounds".into())
        } else {
            Ok(())
        }
    })?;
    for (name, label) in [
        ("mission_district", "Travel to the relay district"),
        ("mission_yard", "Travel to the sentinel relay yard"),
        (
            "return_hub",
            "Return to dispatch; unfinished scene-local progress is discarded",
        ),
    ] {
        builder.register_action(name, label, 0., 1.)?;
    }
    // Placement precedes physics body creation and camera/rig initialization.
    builder.add_startup_system(
        SystemDescriptor::new("signal.campaign_initialize")
            .before("physics.initialize")
            .before("features.initialize"),
        initialize,
    )?;
    builder.add_checked_system(
        SystemDescriptor::new("signal.campaign")
            .after("signal.mission")
            .before("features.ui")
            .writes(PROGRESSION)
            .writes(STATE)
            .reads(SETTINGS)
            .reads(crate::STATE)
            .reads(SESSION_CONTEXT)
            .writes(EVENTS)
            .writes(SESSION_TRANSITION),
        update,
    )?;
    builder.add_named_restore_validator("signal.campaign", |world| {
        if let Some(settings) = settings(world) {
            for exit in &settings.exits {
                if !world.has_action(&exit.action) {
                    return Err(format!("Unknown campaign exit action {}", exit.action));
                }
            }
            let mission = world
                .resource::<SignalState>()
                .ok_or("Missing mission state")?;
            if settings.role == CampaignRole::Mission
                && mission.phase == Phase::Complete
                && mission.kills < settings.required_kills
            {
                return Err("Completed campaign mission lacks its required sentinel clears".into());
            }
            let state = world
                .resource::<CampaignState>()
                .ok_or("Missing campaign state")?;
            let progression = world
                .resource::<Progression>()
                .ok_or("Missing campaign progression")?;
            if state.credited
                && settings
                    .mission
                    .is_none_or(|mission| !progression.completed(mission))
            {
                return Err(
                    "Credited campaign visit lacks its persistent completion record".into(),
                );
            }
        }
        Ok(())
    })?;
    Ok(())
}

pub fn settings(world: &EngineWorld) -> Option<CampaignSettings> {
    current_settings(world).cloned()
}

fn current_settings(world: &EngineWorld) -> Option<&CampaignSettings> {
    world
        .iter::<CampaignSettings>()
        .next()
        .map(|(_, settings)| settings)
}

pub fn extraction(world: &EngineWorld) -> [f32; 3] {
    current_settings(world).map_or(crate::EXTRACTION, |settings| settings.extraction)
}

pub fn required_kills(world: &EngineWorld) -> u32 {
    current_settings(world).map_or(0, |settings| settings.required_kills)
}

fn initialize(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    let context = world
        .resource::<SessionContext>()
        .ok_or("Missing session context")?
        .clone();
    if let Some(anchor) = context.entry_anchor {
        if world.get::<engine_core::Transform>(PLAYER).is_none() {
            return Err("Signal Run campaign entry requires its player".into());
        }
        let spawn = crate::rules::position(world, &anchor)?;
        crate::rules::set_world_position(world, PLAYER, spawn)?;
        if world.get::<engine_core::Transform>(RIG).is_some() {
            let half_height = world
                .world_matrix(PLAYER)?
                .transform_vector3(glam::Vec3::Y)
                .length()
                * 0.5;
            crate::rules::set_world_position(world, RIG, spawn - glam::Vec3::Y * half_height)?;
        }
    }
    if let Some(settings) = settings(world) {
        let progression = world
            .resource::<Progression>()
            .ok_or("Missing campaign progression")?
            .clone();
        let state = world.resource_mut::<CampaignState>().unwrap();
        state.heading = settings.title;
        state.progress = progress_label(&progression);
        state.status = if settings.role == CampaignRole::Hub {
            hub_message(&progression)
        } else {
            "H returns to dispatch. Mission state starts fresh when revisited.".into()
        };
    }
    Ok(())
}

fn progress_label(progression: &Progression) -> String {
    format!(
        "DISTRICT {}  /  RELAY YARD {}",
        if progression.completed(Mission::District) {
            "ONLINE"
        } else {
            "—"
        },
        if progression.completed(Mission::RelayYard) {
            "ONLINE"
        } else {
            "—"
        }
    )
}
fn hub_message(progression: &Progression) -> String {
    if progression.completed(Mission::RelayYard) {
        "NETWORK RESTORED. Both sectors are online; replay either mission.".into()
    } else if progression.completed(Mission::District) {
        "District online. Relay Yard unlocked: clear its four sentinels.".into()
    } else {
        "Start District [1]. Restore its three relays to unlock Relay Yard.".into()
    }
}

fn update(world: &mut SystemWorld<'_>, context: &TickContext) -> Result<(), String> {
    let settings = world.iter::<CampaignSettings>()?.next();
    let Some(settings) = settings.map(|(_, settings)| settings.clone()) else {
        return Ok(());
    };
    if world
        .resource::<SessionContext>()?
        .is_none_or(|context| context.world_id.is_empty())
    {
        return Ok(());
    }
    let mission = world
        .resource::<SignalState>()?
        .ok_or("Missing mission state")?
        .clone();
    let mut state = world.resource::<CampaignState>()?.unwrap().clone();
    let mut progression = world.resource::<Progression>()?.unwrap().clone();
    if settings.role == CampaignRole::Mission && mission.phase == Phase::Complete && !state.credited
    {
        let id = settings.mission.ok_or("Missing campaign mission ID")?;
        let count = progression.clears.entry(id).or_default();
        *count = count
            .checked_add(1)
            .filter(|count| *count <= 1_000_000)
            .ok_or("Mission clear counter exhausted")?;
        state.credited = true;
        state.status = "Sector recorded. Return to dispatch [H] to continue the campaign.".into();
        world.emit(
            "signal.campaign_cleared",
            PLAYER,
            None,
            &format!("{id:?} completion recorded"),
        )?;
    }
    state.progress = progress_label(&progression);
    if settings.role == CampaignRole::Hub {
        state.status = hub_message(&progression);
    }
    let held: BTreeSet<_> = settings
        .exits
        .iter()
        .filter(|exit| context.input.action(&exit.action) > 0.5)
        .map(|exit| exit.action.clone())
        .collect();
    // Author order breaks simultaneous UI choices deterministically. Exactly one
    // request is emitted, so input cannot create conflicting SDK requests.
    for exit in &settings.exits {
        if !held.contains(&exit.action) || state.held.contains(&exit.action) {
            continue;
        }
        if exit
            .unlock
            .is_some_and(|mission| !progression.completed(mission))
        {
            state.status = "Relay Yard is locked. Complete District first.".into();
        } else if exit.require_complete && mission.phase != Phase::Complete {
            state.status = "Complete this mission before taking that exit.".into();
        } else {
            request_scene_transition(world, &exit.transition)?;
            state.status = "Preparing destination…".into();
        }
        break;
    }
    state.held = held;
    *world.resource_mut::<Progression>()?.unwrap() = progression;
    *world.resource_mut::<CampaignState>()?.unwrap() = state;
    Ok(())
}
