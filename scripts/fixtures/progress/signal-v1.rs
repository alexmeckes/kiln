// Compiled upgrade fixture: schema-1 capture/resume contract. The upgrade harness
// replaces only `register` in a scratch copy of the current game module.
pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    register_resources(builder)?;
    let contract = ProgressContract::new(GAME_ID, 1,
        json!({"completed":"unique district/relay_yard mission names"}), validate_legacy,
        |world| Ok(LegacyProgress { completed: capture(world)?.mission_clears.keys().copied().collect() }),
        |old| {
            let data: CampaignProgress = serde_json::from_value(migrate_v1(json!(old))?).map_err(|e|e.to_string())?;
            resume(&data)
        })?;
    builder.register_progress(contract)?;
    Ok(())
}
