use engine_assets::{rig_mapping::*, *};
#[cfg_attr(target_arch = "wasm32", wasm_bindgen::prelude::wasm_bindgen)]
pub fn run_rig_mapping() -> String {
    let asset = CharacterAsset::parse(include_bytes!(
        "../../../test-assets/characters/CesiumMan/CesiumMan.glb"
    ))
    .unwrap();
    let source = RigMappingSource {
        nodes: asset.nodes.clone(),
        joints: asset.skins[0].joints.clone(),
    };
    let mut target = source.clone();
    target.joints.reverse();
    for node in &mut target.nodes {
        node.name = format!("target:{}", node.name.to_ascii_uppercase());
    }
    let proposal = propose(&source, &target).unwrap();
    assert!(proposal.unresolved.is_empty());
    let clip = asset.clips[0].name.clone();
    let retarget = RetargetSource::from(asset)
        .retarget(
            &target.nodes,
            &RetargetRequest {
                calibration: Vec::new(),
                mapping: proposal.mapping.clone(),
                translation: TranslationPolicy::Rest,
                clips: std::collections::BTreeMap::from([(
                    "move".into(),
                    RetargetClipSelection {
                        source: Some(clip),
                        looped: true,
                    },
                )]),
            },
        )
        .unwrap();
    serde_json::json!({"proposal":proposal,"retarget":retarget}).to_string()
}
fn main() {
    println!("{}", run_rig_mapping());
}
