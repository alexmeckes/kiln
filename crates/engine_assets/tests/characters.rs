use engine_assets::CharacterAsset;

#[test]
fn licensed_khronos_characters_preserve_skins_and_named_clips() {
    for (name, bytes) in [
        (
            "Fox",
            include_bytes!("../../../test-assets/characters/Fox/Fox.glb").as_slice(),
        ),
        (
            "CesiumMan",
            include_bytes!("../../../test-assets/characters/CesiumMan/CesiumMan.glb").as_slice(),
        ),
    ] {
        let asset =
            CharacterAsset::parse(bytes).unwrap_or_else(|errors| panic!("{name}: {errors:#?}"));
        assert!(!asset.skins.is_empty());
        assert!(!asset.clips.is_empty());
        assert!(asset.primitives.iter().any(|p| p.skin.is_some()));
        assert!(
            asset.primitives.iter().flat_map(|p| &p.vertices).all(|v| (v
                .weights
                .iter()
                .sum::<f32>()
                - 1.)
                .abs()
                < 0.00001)
        );
        assert!(asset.clips.iter().all(|c| {
            c.tracks
                .iter()
                .all(|t| t.samples.len() == c.duration_ticks as usize + 1)
        }));
        println!(
            "{name}: {}",
            serde_json::to_string(&asset.inspect()).unwrap()
        );
    }
}
