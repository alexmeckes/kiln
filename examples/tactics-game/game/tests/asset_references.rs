use engine_model::AssetKind;
use std::collections::BTreeMap;

#[test]
fn campaign_declares_assets_used_by_runtime_spawned_sprites_and_audio() {
    let builder = game::build().unwrap();
    let scene = game::scene(&builder).unwrap();
    let campaign = &scene.entities[game::CONTROLLER].components[game::CAMPAIGN];
    let references = builder
        .model_registry()
        .component_asset_references(game::CAMPAIGN, campaign)
        .unwrap();
    let found = references
        .into_iter()
        .map(|item| (item.field, (item.asset_id, item.kind)))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        found,
        BTreeMap::from([
            (
                "/texture".into(),
                (
                    campaign["texture"].as_str().unwrap().into(),
                    AssetKind::Texture
                ),
            ),
            (
                "/sound".into(),
                (campaign["sound"].as_str().unwrap().into(), AssetKind::Audio),
            ),
        ])
    );
    assert_eq!(
        builder.catalog()["components"][game::CAMPAIGN]["asset_references"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}
