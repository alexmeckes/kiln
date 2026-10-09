// Compiled upgrade fixture: historical mission indexes, before stable IDs.
pub fn register(builder: &mut EngineBuilder) -> Result<(), String> {
    register_resources(builder)?;
    let contract = ProgressContract::new(GAME_ID, 1,
        json!({"level":"integer 0..2","missions_completed":"integer 0..3"}), validate_legacy,
        |world| {
            let state = world.resource::<TacticsState>().ok_or("Missing tactics state")?;
            Ok(LegacyProgress { level: state.level, missions_completed: state.missions_completed })
        },
        |old| {
            let data: MissionProgress = serde_json::from_value(migrate_v1(json!(old))?).map_err(|e|e.to_string())?;
            resume(&data)
        })?;
    builder.register_progress(contract)?;
    Ok(())
}
