//! Durable mission-boundary saves. IDs are authored content identities, never
//! mission labels or live ECS handles. An in-progress turn restarts on resume.
use crate::{CAMPAIGN, CONTROLLER, STATE, TacticsState, campaign::Campaign};
use engine_core::progress::{ProgressContract, ProgressResources};
use engine_core::{EngineBuilder, EngineWorld};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub const GAME_ID: &str = "games.lumen-tactics";
pub const RESUME: &str = "tactics.progress_resume@1";
// Release-1 indexes map to frozen content IDs. Reordering current content must
// never change how the legacy index is interpreted.
pub const RELEASE_1_MISSIONS: [&str; 3] = [
    "21000000-0000-4000-8000-000000000001",
    "21000000-0000-4000-8000-000000000002",
    "21000000-0000-4000-8000-000000000003",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MissionProgress {
    pub checkpoint: String,
    pub completed_missions: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resume {
    pub mission: Option<MissionProgress>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyProgress {
    pub level: u32,
    pub missions_completed: u32,
}

pub fn valid_id(id: &str) -> bool {
    // Canonical lowercase hyphenated UUID syntax, shared by all durable mission
    // references. No dependency on a particular authored mission or label.
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

pub fn validate(data: &MissionProgress) -> Result<(), String> {
    if !valid_id(&data.checkpoint)
        || data.completed_missions.len() > 8
        || data.completed_missions.iter().any(|id| !valid_id(id))
        || data
            .completed_missions
            .iter()
            .collect::<BTreeSet<_>>()
            .len()
            != data.completed_missions.len()
    {
        return Err(
            "Mission progress needs a checkpoint UUID and up to eight unique completed UUIDs"
                .into(),
        );
    }
    Ok(())
}
pub fn validate_legacy(data: &LegacyProgress) -> Result<(), String> {
    if data.level >= 3
        || data.missions_completed > 3
        || data.missions_completed < data.level
        || data.missions_completed > data.level + 1
    {
        return Err("Legacy progress must describe a reachable release-1 mission boundary".into());
    }
    Ok(())
}
pub fn migrate_v1(value: Value) -> Result<Value, String> {
    let old: LegacyProgress = serde_json::from_value(value).map_err(|e| e.to_string())?;
    validate_legacy(&old)?;
    serde_json::to_value(MissionProgress {
        checkpoint: RELEASE_1_MISSIONS[old.level as usize].into(),
        completed_missions: RELEASE_1_MISSIONS[..old.missions_completed as usize]
            .iter()
            .map(|id| (*id).into())
            .collect(),
    })
    .map_err(|e| e.to_string())
}

pub fn capture(world: &EngineWorld) -> Result<MissionProgress, String> {
    let state = world
        .resource::<TacticsState>()
        .ok_or("Missing tactics state")?;
    let campaign = world
        .get::<Campaign>(CONTROLLER)
        .ok_or("Missing tactics campaign")?;
    let checkpoint = campaign
        .levels
        .get(state.level as usize)
        .and_then(|level| level.id.clone())
        .ok_or("Durable progress requires an authored stable mission ID")?;
    if state.missions_completed as usize > campaign.levels.len() {
        return Err("Completed mission count is outside the campaign".into());
    }
    let completed_missions = campaign.levels[..state.missions_completed as usize]
        .iter()
        .map(|level| {
            level
                .id
                .clone()
                .ok_or_else(|| "Completed mission lacks a stable ID".into())
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(MissionProgress {
        checkpoint,
        completed_missions,
    })
}

pub fn resume(data: &MissionProgress) -> Result<ProgressResources, String> {
    validate(data)?;
    let mut seeds = ProgressResources::new();
    seeds.insert(
        RESUME,
        Resume {
            mission: Some(data.clone()),
        },
    )?;
    Ok(seeds)
}

/// The current game uses sequential missions. A changed campaign must still
/// contain the saved completed prefix; reject incompatible rewrites rather than
/// converting a count into different achievements.
pub fn destination(campaign: &Campaign, data: &MissionProgress) -> Result<usize, String> {
    validate(data)?;
    let index = campaign
        .levels
        .iter()
        .position(|level| level.id.as_deref() == Some(&data.checkpoint))
        .ok_or("Saved mission checkpoint is unavailable in this campaign")?;
    let count = data.completed_missions.len();
    if count < index
        || count > index + 1
        || count > campaign.levels.len()
        || data
            .completed_missions
            .iter()
            .zip(&campaign.levels)
            .any(|(id, level)| level.id.as_ref() != Some(id))
    {
        return Err("Saved completions do not match the current sequential campaign; an explicit game migration is required".into());
    }
    Ok(index)
}

pub fn register_resources(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_resource(RESUME, Resume::default(), |seed| match &seed.mission {
        Some(data) => validate(data),
        None => Ok(()),
    })?;
    Ok(())
}
pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    register_resources(builder)?;
    let mut contract = ProgressContract::new(
        GAME_ID,
        2,
        json!({"description":"Resume a fresh mission by stable UUID; retain completed mission identities", "checkpoint":{"format":"uuid"}, "completed_missions":{"type":"array","max_length":8,"items":{"format":"uuid"}}, "resources":[STATE,CAMPAIGN]}),
        validate,
        capture,
        resume,
    )?;
    contract.add_migration(
        1,
        json!({"level":"integer 0..2", "missions_completed":"integer 0..3"}),
        |value| validate_legacy(&serde_json::from_value(value.clone()).map_err(|e| e.to_string())?),
        migrate_v1,
    )?;
    builder.register_progress(contract)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migration_maps_frozen_indexes_to_ids() {
        let migrated: MissionProgress =
            serde_json::from_value(migrate_v1(json!({"level":1,"missions_completed":1})).unwrap())
                .unwrap();
        assert_eq!(migrated.checkpoint, RELEASE_1_MISSIONS[1]);
        assert_eq!(migrated.completed_missions, vec![RELEASE_1_MISSIONS[0]]);
        assert!(migrate_v1(json!({"level":3,"missions_completed":3})).is_err());
        assert!(migrate_v1(json!({"level":2,"missions_completed":0})).is_err());
    }

    #[test]
    fn resume_selects_stable_content_before_startup_and_rejects_missing_or_reordered_missions() {
        let builder = crate::build().unwrap();
        let mut scene = crate::scene(&builder).unwrap();
        let levels = scene
            .entities
            .get_mut(CONTROLLER)
            .unwrap()
            .components
            .get_mut(CAMPAIGN)
            .unwrap()["levels"]
            .as_array_mut()
            .unwrap();
        for (level, id) in levels.iter_mut().zip(RELEASE_1_MISSIONS) {
            level["id"] = json!(id);
        }
        let active = builder.clone().build(scene.clone(), 17).unwrap();
        let original = active.snapshot().unwrap();
        let mut old = active.capture_progress("Old mission").unwrap();
        old.schema_version = 1;
        old.data = json!({"level":1,"missions_completed":1});
        old.checksum = old.digest().unwrap();
        let prepared = builder.prepare_progress(&old).unwrap();
        let resumed = builder
            .clone()
            .build_with_resources(scene.clone(), 17, prepared.resource_seeds.clone())
            .unwrap();
        let state = resumed.world().resource::<TacticsState>().unwrap();
        assert_eq!(state.level, 1);
        assert_eq!(state.missions_completed, 1);
        assert_eq!(state.turn, 1);
        assert_eq!(resumed.tick(), 0);
        assert_eq!(
            resumed.capture_progress("Migrated").unwrap().data,
            prepared.data
        );

        let campaign = resumed.world().get::<Campaign>(CONTROLLER).unwrap();
        let data: MissionProgress = serde_json::from_value(prepared.data).unwrap();
        let mut renamed = campaign.clone();
        renamed.levels[1].name = "New display name".into();
        assert_eq!(destination(&renamed, &data).unwrap(), 1);
        renamed.levels[1].id = Some("21000000-0000-4000-8000-999999999999".into());
        assert!(
            destination(&renamed, &data)
                .unwrap_err()
                .contains("unavailable")
        );
        let mut reordered = campaign.clone();
        reordered.levels.swap(0, 1);
        assert!(destination(&reordered, &data).is_err());
        assert_eq!(active.snapshot().unwrap(), original);
    }
}
