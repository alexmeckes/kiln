//! Independent project fixture: only `active` is used at startup. The other
//! declared references must still be discoverable, validated and exported.
use engine_core::{Component, EngineBuilder, EngineWorld, SystemDescriptor};
use engine_model::{AssetKind, AssetPathSegment as Path, AssetReferenceDeclaration as Reference};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Component, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Media {
    active: String,
    optional: Option<String>,
    variants: BTreeMap<String, Vec<String>>,
    sound: String,
    ordinary_string: String,
}

pub fn application() -> Result<EngineBuilder, String> {
    let mut builder = EngineBuilder::new();
    builder.register_component::<Media>(
        "fixture.media@1",
        json!({"description":"Authored custom media; dormant references remain dependencies"}),
        |_| Ok(()),
    )?;
    builder.register_component_asset_references(
        "fixture.media@1",
        vec![
            Reference::new(AssetKind::Texture, [Path::field("active")]),
            Reference::new(AssetKind::Texture, [Path::optional_field("optional")]),
            Reference::new(
                AssetKind::Texture,
                [
                    Path::field("variants"),
                    Path::object_values(8),
                    Path::array_items(8),
                ],
            ),
            Reference::new(AssetKind::Audio, [Path::field("sound")]),
        ],
    )?;
    builder.add_startup_system(
        SystemDescriptor::new("fixture.show_active")
            .reads("fixture.media@1")
            .writes("engine.sprite@1"),
        show_active,
    )?;
    builder.set_application_identity(
        option_env!("ENGINE_PROJECT_BUILD_ID")
            .ok_or("Build this fixture through its engine.toml project")?,
    )?;
    builder.set_authoring_identity(
        option_env!("ENGINE_PROJECT_AUTHORING_ID")
            .ok_or("Build this fixture through its engine.toml project")?,
    )?;
    Ok(builder)
}

fn show_active(world: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
    let id = world
        .query::<Media>()
        .into_iter()
        .next()
        .ok_or("Missing media configuration")?;
    let media = world.get::<Media>(&id).ok_or("Missing media")?;
    let entity = serde_json::from_value(json!({
        "label":"Spawned from custom asset field", "parent":null,
        "components":{
            "engine.transform3d@1":engine_core::Transform::default(),
            "engine.sprite@1":{"texture":media.active,"size":[4,4],"anchor":[0.5,0.5],
                "uv_rect":[0,0,1,1],"tint":[1,1,1,1],"layer":0,"filter":"nearest"}
        }
    }))
    .map_err(|error| error.to_string())?;
    world.spawn("98000000-0000-4000-8000-000000000004", entity)
}
