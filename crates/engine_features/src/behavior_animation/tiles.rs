//! Behavior commands retain the tile subsystem's clock and source authority.
use crate::{
    BehaviorCapabilityDescriptor, BehaviorRegistry, BehaviorValueType, LEVEL_MAP, LevelMap,
    TILE_ANIMATION_STATE,
};
use engine_core::EngineWorld;
use engine_model::Scene;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Seek {
    position_ticks: u64,
}

fn descriptor(name: &str, description: &str, seek: bool) -> BehaviorCapabilityDescriptor {
    BehaviorCapabilityDescriptor {
        name: name.into(),
        version: 1,
        description: description.into(),
        arguments: if seek {
            [("position_ticks".into(), BehaviorValueType::Integer)].into()
        } else {
            Default::default()
        },
        required_component: Some(LEVEL_MAP.into()),
        reads: vec![LEVEL_MAP.into(), TILE_ANIMATION_STATE.into()],
        writes: vec![TILE_ANIMATION_STATE.into()],
    }
}

fn map(scene: &Scene, id: &str) -> Result<LevelMap, String> {
    let map: LevelMap = serde_json::from_value(
        scene
            .entities
            .get(id)
            .and_then(|entity| entity.components.get(LEVEL_MAP))
            .ok_or("Tile animation behavior requires a level map")?
            .clone(),
    )
    .map_err(|e| e.to_string())?;
    crate::validate_level_map(&map).map_err(|e| e.to_string())?;
    if map.tileset.frame_animations.is_empty() {
        return Err("Tile animation behavior requires nonempty frame_animations".into());
    }
    Ok(map)
}

pub(super) fn register(registry: &mut BehaviorRegistry) -> Result<(), String> {
    for (name, description, control) in [
        (
            "tiles.play",
            "Resume the shared map clock; completed all-nonloop maps stay complete.",
            crate::tile_animation_play as fn(&mut EngineWorld, &str) -> Result<(), String>,
        ),
        (
            "tiles.pause",
            "Pause the shared tile-animation clock without changing phase.",
            crate::tile_animation_pause,
        ),
        (
            "tiles.restart",
            "Restart every map animation at zero and play, explicitly adopting a valid changed source.",
            crate::tile_animation_restart,
        ),
    ] {
        registry.register_command(
            descriptor(name, description, false),
            |_: &Empty| Ok(()),
            |scene, id, _| map(scene, id).map(|_| ()),
            move |world, id, _, _| control(world, id),
        )?;
    }
    registry.register_command(
        descriptor("tiles.seek", "Set the shared map clock to a bounded integer position without emitting events. All-nonloop maps may seek through their longest duration; terminal seeks pause.", true),
        |args: &Seek| {
            if args.position_ticks > engine_core::MAX_TICK { Err("Tile seek exceeds engine integer clock bound".into()) } else { Ok(()) }
        },
        |scene, id, args| crate::tile_animation::validate_seek_position(&map(scene,id)?, args.position_ticks),
        |world, id, args, _| crate::tile_animation_seek(world,id,args.position_ticks),
    )?;
    Ok(())
}
