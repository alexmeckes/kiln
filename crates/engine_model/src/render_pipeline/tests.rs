use super::*;
use crate::render_lut::{LutPreset, ToneMapping};
use serde_json::json;

#[test]
fn post_game_feel_defaults_roundtrip_and_bounds() {
    let legacy: PostProcessSettings = serde_json::from_value(json!({})).unwrap();
    assert_eq!(legacy.vignette, 0.0);
    assert_eq!(legacy.chromatic_aberration, 0.0);
    assert_eq!(legacy.film_grain, 0.0);
    assert_eq!(legacy.crt_scanlines, 0.0);
    assert!(legacy.validate().is_ok());
    let serialized = serde_json::to_value(&legacy).unwrap();
    assert!(serialized.get("vignette").is_none());
    assert!(serialized.get("chromatic_aberration").is_none());
    assert!(serialized.get("film_grain").is_none());
    assert!(serialized.get("crt_scanlines").is_none());

    let configured = RenderPipeline::parse_value(json!({
        "post": {
            "vignette": 0.65,
            "chromatic_aberration": 0.4,
            "film_grain": 0.25,
            "crt_scanlines": 0.8
        }
    }))
    .unwrap();
    assert_eq!(configured.post.vignette, 0.65);
    assert_eq!(configured.post.chromatic_aberration, 0.4);
    assert_eq!(configured.post.film_grain, 0.25);
    assert_eq!(configured.post.crt_scanlines, 0.8);
    let roundtrip: RenderPipeline =
        serde_json::from_value(serde_json::to_value(&configured).unwrap()).unwrap();
    assert_eq!(roundtrip, configured);

    for field in [
        "vignette",
        "chromatic_aberration",
        "film_grain",
        "crt_scanlines",
    ] {
        for bad in [json!(-0.01), json!(1.01), json!("high")] {
            let err = RenderPipeline::parse_value(json!({"post": {field: bad}})).unwrap_err();
            assert!(
                err.contains(&format!("/post/{field}")),
                "expected path /post/{field} in error: {err}"
            );
        }
    }
    for bad in [
        PostProcessSettings {
            vignette: f32::NAN,
            ..Default::default()
        },
        PostProcessSettings {
            chromatic_aberration: 1.5,
            ..Default::default()
        },
        PostProcessSettings {
            film_grain: -0.1,
            ..Default::default()
        },
        PostProcessSettings {
            crt_scanlines: f32::INFINITY,
            ..Default::default()
        },
    ] {
        assert!(bad.validate().is_err(), "expected invalid post: {bad:?}");
    }
}

#[test]
fn wave23_shadow_cascade_settings_defaults_roundtrip_and_bounds() {
    let base = RenderPipeline::parse_value(json!({
        "environment": {
            "shadow": {
                "bounds": {"center": [0, 0, 0], "radius": 24},
                "map_size": 1024
            }
        }
    }))
    .unwrap();
    let shadow = base.environment.as_ref().unwrap().shadow.unwrap();
    assert_eq!(shadow.cascades, 1);
    assert_eq!(shadow.cascade_split, 0.35);
    assert_eq!(shadow.cascade_blend, 0.1);
    let serialized = serde_json::to_value(&base).unwrap();
    let shadow_json = &serialized["environment"]["shadow"];
    assert!(shadow_json.get("cascades").is_none());
    assert!(shadow_json.get("cascade_split").is_none());
    assert!(shadow_json.get("cascade_blend").is_none());

    let configured = RenderPipeline::parse_value(json!({
        "environment": {
            "shadow": {
                "bounds": {"center": [2, 0, -4], "radius": 32},
                "map_size": 1024,
                "cascades": 2,
                "cascade_split": 0.45,
                "cascade_blend": 0.2
            }
        }
    }))
    .unwrap();
    let cfg_shadow = configured.environment.as_ref().unwrap().shadow.unwrap();
    assert_eq!(cfg_shadow.cascades, 2);
    assert_eq!(cfg_shadow.cascade_split, 0.45);
    assert_eq!(cfg_shadow.cascade_blend, 0.2);
    let roundtrip: RenderPipeline =
        serde_json::from_value(serde_json::to_value(&configured).unwrap()).unwrap();
    assert_eq!(roundtrip, configured);

    for (doc, expected_path) in [
        (
            json!({"environment": {"shadow": {"bounds": {"center": [0, 0, 0], "radius": 10}, "map_size": 1024, "cascades": 0}}}),
            "/environment/shadow/cascades",
        ),
        (
            json!({"environment": {"shadow": {"bounds": {"center": [0, 0, 0], "radius": 10}, "map_size": 1024, "cascades": 3}}}),
            "/environment/shadow/cascades",
        ),
        (
            json!({"environment": {"shadow": {"bounds": {"center": [0, 0, 0], "radius": 10}, "map_size": 1024, "cascade_split": 0.05}}}),
            "/environment/shadow/cascade_split",
        ),
        (
            json!({"environment": {"shadow": {"bounds": {"center": [0, 0, 0], "radius": 10}, "map_size": 1024, "cascade_split": 0.95}}}),
            "/environment/shadow/cascade_split",
        ),
        (
            json!({"environment": {"shadow": {"bounds": {"center": [0, 0, 0], "radius": 10}, "map_size": 1024, "cascade_blend": -0.05}}}),
            "/environment/shadow/cascade_blend",
        ),
        (
            json!({"environment": {"shadow": {"bounds": {"center": [0, 0, 0], "radius": 10}, "map_size": 1024, "cascade_blend": 0.55}}}),
            "/environment/shadow/cascade_blend",
        ),
    ] {
        let err = RenderPipeline::parse_value(doc).unwrap_err();
        assert!(
            err.contains(expected_path),
            "expected {expected_path} in error: {err}"
        );
    }
}

#[test]
fn wave26_agx_and_reinhard_tone_mapping_roundtrip_and_default_omission() {
    assert!(RenderPipeline::parse_value(json!({"post": {"tone_mapping": "filmic"}})).is_err());
    for (raw, mode) in [
        ("agx", ToneMapping::Agx),
        ("reinhard", ToneMapping::Reinhard),
        ("none", ToneMapping::None),
    ] {
        let parsed = RenderPipeline::parse_value(json!({"post": {"tone_mapping": raw}})).unwrap();
        assert_eq!(parsed.post.tone_mapping, mode);
        let serialized = serde_json::to_value(&parsed).unwrap();
        assert_eq!(serialized["post"]["tone_mapping"], json!(raw));
        let rt: RenderPipeline = serde_json::from_value(serialized).unwrap();
        assert_eq!(rt, parsed);
    }
    let default_pipe =
        RenderPipeline::parse_value(json!({"post": {"tone_mapping": "aces"}})).unwrap();
    assert_eq!(default_pipe.post.tone_mapping, ToneMapping::Aces);
    assert!(
        serde_json::to_value(&default_pipe).unwrap()["post"]
            .get("tone_mapping")
            .is_none()
    );
}

#[test]
fn wave32_post_sharpen_defaults_roundtrip_and_bounds() {
    let legacy: PostProcessSettings = serde_json::from_value(json!({})).unwrap();
    assert_eq!(legacy.sharpen, 0.0);
    assert!(legacy.validate().is_ok());
    let serialized = serde_json::to_value(&legacy).unwrap();
    assert!(
        serialized.get("sharpen").is_none(),
        "zero sharpen must be omitted when serialized"
    );

    for value in [0.0f32, 0.5, 1.0] {
        let parsed = RenderPipeline::parse_value(json!({
            "post": { "sharpen": value }
        }))
        .unwrap();
        assert_eq!(parsed.post.sharpen, value);
        let serialized = serde_json::to_value(&parsed).unwrap();
        if value == 0.0 {
            assert!(serialized["post"].get("sharpen").is_none());
        } else {
            assert_eq!(serialized["post"]["sharpen"], json!(value));
        }
        let roundtrip: RenderPipeline = serde_json::from_value(serialized).unwrap();
        assert_eq!(roundtrip, parsed);
    }

    for bad in [json!(-0.1), json!(1.1), json!("crisp")] {
        let err = RenderPipeline::parse_value(json!({ "post": { "sharpen": bad } })).unwrap_err();
        assert!(
            err.contains("/post/sharpen"),
            "expected /post/sharpen in error: {err}"
        );
    }
    for bad in [-0.1, 1.1, f32::NAN, f32::INFINITY] {
        let err = PostProcessSettings {
            sharpen: bad,
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(
            err.contains("sharpen 0..1"),
            "expected sharpen 0..1 in validate error: {err}"
        );
    }
}

#[test]
fn wave33_post_dither_defaults_and_roundtrip() {
    let legacy: PostProcessSettings = serde_json::from_value(json!({})).unwrap();
    assert!(!legacy.dither);
    assert!(legacy.validate().is_ok());
    let serialized = serde_json::to_value(&legacy).unwrap();
    assert!(
        serialized.get("dither").is_none(),
        "dither=false must be omitted when serialized"
    );

    let off = RenderPipeline::parse_value(json!({
        "post": { "dither": false }
    }))
    .unwrap();
    assert!(!off.post.dither);
    assert!(
        serde_json::to_value(&off).unwrap()["post"]
            .get("dither")
            .is_none()
    );

    let on = RenderPipeline::parse_value(json!({
        "post": { "dither": true }
    }))
    .unwrap();
    assert!(on.post.dither);
    let on_json = serde_json::to_value(&on).unwrap();
    assert_eq!(on_json["post"]["dither"], json!(true));
    let roundtrip: RenderPipeline = serde_json::from_value(on_json).unwrap();
    assert_eq!(roundtrip, on);
}

#[test]
fn wave34_bloom_knee_defaults_roundtrip_and_bounds() {
    let legacy: BloomSettings = serde_json::from_value(json!({})).unwrap();
    assert_eq!(legacy.knee, 0.0);
    assert!(legacy.validate().is_ok());
    let serialized = serde_json::to_value(&legacy).unwrap();
    assert!(
        serialized.get("knee").is_none(),
        "zero bloom.knee must be omitted when serialized"
    );

    for value in [0.0f32, 0.5, 1.0] {
        let parsed = RenderPipeline::parse_value(json!({
            "post": {
                "bloom": { "enabled": true, "knee": value }
            }
        }))
        .unwrap();
        assert_eq!(parsed.post.bloom.knee, value);
        let serialized = serde_json::to_value(&parsed).unwrap();
        if value == 0.0 {
            assert!(serialized["post"]["bloom"].get("knee").is_none());
        } else {
            assert_eq!(serialized["post"]["bloom"]["knee"], json!(value));
        }
        let roundtrip: RenderPipeline = serde_json::from_value(serialized).unwrap();
        assert_eq!(roundtrip, parsed);
    }

    for bad in [json!(-0.1), json!(1.1), json!("soft")] {
        let err = RenderPipeline::parse_value(json!({
            "post": { "bloom": { "knee": bad } }
        }))
        .unwrap_err();
        assert!(
            err.contains("/post/bloom/knee"),
            "expected /post/bloom/knee in error: {err}"
        );
    }
    for bad in [-0.1, 1.1, f32::NAN, f32::INFINITY] {
        let err = BloomSettings {
            knee: bad,
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(
            err.contains("knee 0..1"),
            "expected knee 0..1 in BloomSettings::validate error: {err}"
        );
    }
}

#[test]
fn wave43_lut_preset_defaults_roundtrip_and_mutual_exclusion() {
    let legacy: PostProcessSettings = serde_json::from_value(json!({})).unwrap();
    assert_eq!(legacy.lut_preset, LutPreset::None);
    assert!(legacy.lut_preset.is_none());
    assert!(legacy.validate().is_ok());
    assert!(
        serde_json::to_value(&legacy)
            .unwrap()
            .get("lut_preset")
            .is_none(),
        "LutPreset::None must be omitted when serialized"
    );

    for (raw, expected) in [
        ("none", LutPreset::None),
        ("cinematic_warm", LutPreset::CinematicWarm),
        ("cool_noir", LutPreset::CoolNoir),
        ("vibrant_arcade", LutPreset::VibrantArcade),
        ("golden_hour", LutPreset::GoldenHour),
        ("crisp_daylight", LutPreset::CrispDaylight),
    ] {
        assert_eq!(expected.as_str(), raw);
        let parsed = RenderPipeline::parse_value(json!({
            "post": { "lut_preset": raw }
        }))
        .unwrap();
        assert_eq!(parsed.post.lut_preset, expected);
        let serialized = serde_json::to_value(&parsed).unwrap();
        if expected.is_none() {
            assert!(serialized["post"].get("lut_preset").is_none());
        } else {
            assert_eq!(serialized["post"]["lut_preset"], json!(raw));
        }
        let roundtrip: RenderPipeline = serde_json::from_value(serialized).unwrap();
        assert_eq!(roundtrip, parsed);
    }

    assert!(RenderPipeline::parse_value(json!({"post": {"lut_preset": "sepia"}})).is_err());

    // Explicit post.lut with default lut_preset="none" is valid.
    let tex = "a".repeat(64);
    let explicit_only = RenderPipeline::parse_value(json!({
        "post": {
            "lut": { "texture": tex, "size": 16 },
            "lut_preset": "none"
        }
    }));
    assert!(explicit_only.is_ok());

    // Specifying both explicit post.lut and a non-none post.lut_preset is rejected.
    let conflict = RenderPipeline::parse_value(json!({
        "post": {
            "lut": { "texture": "a".repeat(64), "size": 16 },
            "lut_preset": "cinematic_warm"
        }
    }))
    .unwrap_err();
    assert!(
        conflict.contains("post.lut") && conflict.contains("post.lut_preset"),
        "expected unambiguous conflict error, got: {conflict}"
    );
}

#[test]
fn wave17_msaa_defaults_roundtrip_and_validation() {
    let default_pipe = RenderPipeline::default();
    assert_eq!(default_pipe.msaa, 1);
    assert!(default_pipe.validate().is_ok());
    let default_json = serde_json::to_value(&default_pipe).unwrap();
    assert!(
        default_json.get("msaa").is_none(),
        "msaa == 1 must be omitted from serialized JSON"
    );

    let legacy = RenderPipeline::parse_value(json!({})).unwrap();
    assert_eq!(legacy.msaa, 1);
    assert!(serde_json::to_value(&legacy).unwrap().get("msaa").is_none());

    let msaa1 = RenderPipeline::parse_value(json!({"msaa": 1})).unwrap();
    assert_eq!(msaa1.msaa, 1);
    assert!(serde_json::to_value(&msaa1).unwrap().get("msaa").is_none());

    let msaa4 = RenderPipeline::parse_value(json!({"msaa": 4})).unwrap();
    assert_eq!(msaa4.msaa, 4);
    let msaa4_json = serde_json::to_value(&msaa4).unwrap();
    assert_eq!(msaa4_json["msaa"], json!(4));
    let roundtrip: RenderPipeline = serde_json::from_value(msaa4_json).unwrap();
    assert_eq!(roundtrip, msaa4);

    for bad in [
        json!(0),
        json!(2),
        json!(8),
        json!(16),
        json!(-4),
        json!("4x"),
    ] {
        assert!(
            RenderPipeline::parse_value(json!({"msaa": bad})).is_err(),
            "expected msaa={bad} to be rejected"
        );
    }

    let pixel_err = RenderPipeline::parse_value(json!({
        "msaa": 4,
        "pixel": {
            "pixel_world_size": 0.05,
            "min_internal": [160, 90],
            "max_internal": [320, 180]
        }
    }))
    .unwrap_err();
    assert!(
        pixel_err.contains("Pixel mode requires msaa 1"),
        "unexpected pixel+msaa error: {pixel_err}"
    );

    let oit_err = RenderPipeline::parse_value(json!({
        "msaa": 4,
        "transparency": "weighted"
    }))
    .unwrap_err();
    assert!(
        oit_err.contains("Weighted transparency requires msaa 1"),
        "unexpected weighted+msaa error: {oit_err}"
    );
}
