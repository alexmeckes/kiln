//! Durable campaign progress. Loading resumes the current dispatch scene; exact
//! positions, combat and physics remain the responsibility of full checkpoints.
use crate::campaign::{self, CampaignRole, Mission, Progression};
use engine_core::progress::{ProgressContract, ProgressResources};
use engine_core::{EngineBuilder, EngineWorld, SystemDescriptor};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const GAME_ID: &str = "games.signal-run";
const RESUME: &str = "signal.progress_resume@1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CampaignProgress {
    pub checkpoint: Checkpoint,
    pub mission_clears: BTreeMap<Mission, u32>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Checkpoint {
    Dispatch,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Resume {
    dispatch: bool,
}

/// Frozen release-1 domain. Keep this validator with the migration even after
/// the live resource structure changes, so old data is never reinterpreted.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyProgress {
    pub completed: Vec<Mission>,
}

pub fn validate(data: &CampaignProgress) -> Result<(), String> {
    if data
        .mission_clears
        .values()
        .any(|count| !(1..=1_000_000).contains(count))
    {
        return Err("Mission clear counts must be 1..1000000".into());
    }
    Ok(())
}

pub fn validate_legacy(data: &LegacyProgress) -> Result<(), String> {
    if data.completed.len() > 2
        || data.completed.iter().collect::<BTreeSet<_>>().len() != data.completed.len()
    {
        return Err("Legacy completed missions must be unique known missions".into());
    }
    Ok(())
}

pub fn migrate_v1(value: Value) -> Result<Value, String> {
    let old: LegacyProgress = serde_json::from_value(value).map_err(|e| e.to_string())?;
    validate_legacy(&old)?;
    serde_json::to_value(CampaignProgress {
        checkpoint: Checkpoint::Dispatch,
        mission_clears: old
            .completed
            .into_iter()
            .map(|mission| (mission, 1))
            .collect(),
    })
    .map_err(|e| e.to_string())
}

pub fn capture(world: &EngineWorld) -> Result<CampaignProgress, String> {
    if campaign::settings(world).is_none() || !has_campaign_session(world) {
        return Err(
            "Durable campaign progress requires the Signal Run campaign; open its hub scene".into(),
        );
    }
    let progression = world
        .resource::<Progression>()
        .ok_or("Missing campaign progression")?;
    Ok(CampaignProgress {
        checkpoint: Checkpoint::Dispatch,
        mission_clears: progression.clears.clone(),
    })
}

fn has_campaign_session(world: &EngineWorld) -> bool {
    world
        .resource::<engine_features::SessionContext>()
        .is_some_and(|context| !context.world_id.is_empty())
}

pub fn resume(data: &CampaignProgress) -> Result<ProgressResources, String> {
    validate(data)?;
    let mut seeds = ProgressResources::new();
    seeds.insert(
        campaign::PROGRESSION,
        Progression {
            clears: data.mission_clears.clone(),
        },
    )?;
    seeds.insert(RESUME, Resume { dispatch: true })?;
    Ok(seeds)
}

pub fn register_resources(builder: &mut EngineBuilder) -> Result<(), String> {
    builder.register_resource(RESUME, Resume::default(), |_| Ok(()))?;
    // Admission happens before physics/features and before dispatch UI reads
    // progress. A changed entry scene cannot silently relocate a player's save.
    builder.add_startup_system(
        SystemDescriptor::new("signal.progress_resume")
            .before("signal.campaign_initialize")
            .reads(RESUME),
        |world, _| {
            if world
                .resource::<Resume>()
                .is_some_and(|value| value.dispatch)
                && (!has_campaign_session(world)
                    || campaign::settings(world)
                        .is_none_or(|settings| settings.role != CampaignRole::Hub))
            {
                return Err(
                    "Saved dispatch checkpoint is unavailable in the current entry scene".into(),
                );
            }
            Ok(())
        },
    )?;
    Ok(())
}

pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    register_resources(builder)?;
    let mut contract = ProgressContract::new(
        GAME_ID,
        2,
        json!({"description":"Mission clear counts; resume at current dispatch with fresh mission state", "checkpoint":{"enum":["dispatch"]}, "mission_clears":{"keys":["district","relay_yard"],"values":"integer 1..1000000"}}),
        validate,
        capture,
        resume,
    )?;
    contract.add_migration(
        1,
        json!({"completed":"unique district/relay_yard mission names"}),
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
    fn migration_preserves_completions_and_rejects_duplicate_credit() {
        assert_eq!(
            migrate_v1(json!({"completed":["district","relay_yard"]})).unwrap(),
            json!({"checkpoint":"dispatch","mission_clears":{"district":1,"relay_yard":1}})
        );
        assert!(migrate_v1(json!({"completed":["district","district"]})).is_err());
        assert!(migrate_v1(json!({"completed":["missing"]})).is_err());
    }
}
