use super::*;
use serde_json::json;

#[test]
fn wave21_3d_fx_defaults_roundtrip_and_bounds() {
    // Legacy JSON omits ssao, fog, ibl_specular, and pcf_radius identically.
    let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
    assert!(!legacy.post.ssao.enabled);
    assert_eq!(legacy.post.ssao.radius, 0.5);
    assert_eq!(legacy.post.ssao.bias, 0.025);
    assert_eq!(legacy.post.ssao.intensity, 1.0);
    let env = legacy.environment.as_ref().unwrap();
    assert_eq!(env.fog.height_falloff, 0.0);
    assert_eq!(env.fog.base_height, 0.0);
    assert_eq!(env.ibl_specular, 0.0);
    let serialized = serde_json::to_value(&legacy).unwrap();
    assert!(serialized["post"].get("ssao").is_none());
    assert!(serialized["environment"].get("fog").is_none());
    assert!(serialized["environment"].get("ibl_specular").is_none());

    // Configured Wave 21 3D visuals round-trip cleanly.
    let configured = RenderPipeline::parse_value(json!({
        "environment": {
            "fog_density": 0.08,
            "fog": { "height_falloff": 0.45, "base_height": 1.25 },
            "ibl_specular": 1.5,
            "shadow": {
                "bounds": { "center": [0, 0, 0], "radius": 12 },
                "map_size": 1024,
                "pcf_radius": 2.25
            }
        },
        "post": {
            "ssao": { "enabled": true, "radius": 0.8, "bias": 0.04, "intensity": 1.4 }
        }
    }))
    .unwrap();
    let cfg_env = configured.environment.as_ref().unwrap();
    assert_eq!(cfg_env.fog.height_falloff, 0.45);
    assert_eq!(cfg_env.fog.base_height, 1.25);
    assert_eq!(cfg_env.ibl_specular, 1.5);
    assert_eq!(cfg_env.shadow.unwrap().pcf_radius, 2.25);
    assert!(configured.post.ssao.enabled);
    assert_eq!(configured.post.ssao.radius, 0.8);
    assert_eq!(configured.post.ssao.bias, 0.04);
    assert_eq!(configured.post.ssao.intensity, 1.4);
    let roundtrip: RenderPipeline =
        serde_json::from_value(serde_json::to_value(&configured).unwrap()).unwrap();
    assert_eq!(roundtrip, configured);

    // Bounds rejection for all authored pointers.
    for (doc, expected_path) in [
        (
            json!({"post": {"ssao": {"radius": 0.01}}}),
            "/post/ssao/radius",
        ),
        (
            json!({"post": {"ssao": {"radius": 4.5}}}),
            "/post/ssao/radius",
        ),
        (
            json!({"post": {"ssao": {"bias": -0.01}}}),
            "/post/ssao/bias",
        ),
        (json!({"post": {"ssao": {"bias": 0.6}}}), "/post/ssao/bias"),
        (
            json!({"post": {"ssao": {"intensity": -0.1}}}),
            "/post/ssao/intensity",
        ),
        (
            json!({"post": {"ssao": {"intensity": 2.5}}}),
            "/post/ssao/intensity",
        ),
        (
            json!({"environment": {"fog": {"height_falloff": -0.1}}}),
            "/environment/fog/height_falloff",
        ),
        (
            json!({"environment": {"fog": {"height_falloff": 2.5}}}),
            "/environment/fog/height_falloff",
        ),
        (
            json!({"environment": {"fog": {"base_height": 20000.0}}}),
            "/environment/fog/base_height",
        ),
        (
            json!({"environment": {"ibl_specular": -0.1}}),
            "/environment/ibl_specular",
        ),
        (
            json!({"environment": {"ibl_specular": 4.5}}),
            "/environment/ibl_specular",
        ),
        (
            json!({"environment": {"shadow": {"bounds": {"center": [0, 0, 0], "radius": 10}, "map_size": 1024, "pcf_radius": 5.0}}}),
            "/environment/shadow/pcf_radius",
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
fn wave22_sky_settings_defaults_roundtrip_and_bounds() {
    let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
    let env = legacy.environment.as_ref().unwrap();
    assert!(!env.sky.enabled);
    assert_eq!(env.sky.zenith_color, [0.12, 0.30, 0.68]);
    assert_eq!(env.sky.horizon_color, [0.58, 0.76, 0.94]);
    assert_eq!(env.sky.ground_color, [0.18, 0.16, 0.14]);
    assert_eq!(env.sky.sun_disc_size, 1.5);
    assert_eq!(env.sky.sun_disc_intensity, 4.0);
    assert!(
        serde_json::to_value(&legacy).unwrap()["environment"]
            .get("sky")
            .is_none()
    );

    let configured = RenderPipeline::parse_value(json!({
        "environment": {
            "sky": {
                "enabled": true,
                "zenith_color": [0.05, 0.15, 0.45],
                "horizon_color": [0.95, 0.55, 0.25],
                "ground_color": [0.12, 0.1, 0.08],
                "sun_disc_size": 3.0,
                "sun_disc_intensity": 8.5
            }
        }
    }))
    .unwrap();
    let sky = configured.environment.as_ref().unwrap().sky;
    assert!(sky.enabled);
    assert_eq!(sky.zenith_color, [0.05, 0.15, 0.45]);
    assert_eq!(sky.horizon_color, [0.95, 0.55, 0.25]);
    assert_eq!(sky.ground_color, [0.12, 0.1, 0.08]);
    assert_eq!(sky.sun_disc_size, 3.0);
    assert_eq!(sky.sun_disc_intensity, 8.5);
    let roundtrip: RenderPipeline =
        serde_json::from_value(serde_json::to_value(&configured).unwrap()).unwrap();
    assert_eq!(roundtrip, configured);

    for (doc, expected_path) in [
        (
            json!({"environment": {"sky": {"zenith_color": [1.2, 0.0, 0.0]}}}),
            "/environment/sky/zenith_color",
        ),
        (
            json!({"environment": {"sky": {"horizon_color": [-0.1, 0.5, 0.5]}}}),
            "/environment/sky/horizon_color",
        ),
        (
            json!({"environment": {"sky": {"ground_color": [0.2, 1.5, 0.2]}}}),
            "/environment/sky/ground_color",
        ),
        (
            json!({"environment": {"sky": {"sun_disc_size": -0.1}}}),
            "/environment/sky/sun_disc_size",
        ),
        (
            json!({"environment": {"sky": {"sun_disc_size": 16.0}}}),
            "/environment/sky/sun_disc_size",
        ),
        (
            json!({"environment": {"sky": {"sun_disc_intensity": -0.5}}}),
            "/environment/sky/sun_disc_intensity",
        ),
        (
            json!({"environment": {"sky": {"sun_disc_intensity": 25.0}}}),
            "/environment/sky/sun_disc_intensity",
        ),
    ] {
        let err = RenderPipeline::parse_value(doc).unwrap_err();
        assert!(
            err.contains(expected_path),
            "expected {expected_path} in error: {err}"
        );
    }
    assert!(
        SkySettings {
            sun_disc_size: f32::NAN,
            ..Default::default()
        }
        .validate()
        .is_err()
    );
}

#[test]
fn wave30_fog_sun_scatter_defaults_roundtrip_and_bounds() {
    let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
    let env = legacy.environment.as_ref().unwrap();
    assert_eq!(env.fog.sun_scatter, 0.0);
    assert!(env.fog.is_default());
    assert!(
        serde_json::to_value(&legacy).unwrap()["environment"]
            .get("fog")
            .is_none()
    );

    let configured = RenderPipeline::parse_value(json!({
        "environment": {
            "fog_density": 0.05,
            "fog": {
                "height_falloff": 0.25,
                "base_height": 1.0,
                "sun_scatter": 1.35
            }
        }
    }))
    .unwrap();
    let fog = configured.environment.as_ref().unwrap().fog;
    assert_eq!(fog.sun_scatter, 1.35);
    assert!(!fog.is_default());
    let roundtrip: RenderPipeline =
        serde_json::from_value(serde_json::to_value(&configured).unwrap()).unwrap();
    assert_eq!(roundtrip, configured);

    let only_scatter = RenderPipeline::parse_value(json!({
        "environment": {
            "fog": { "sun_scatter": 0.75 }
        }
    }))
    .unwrap();
    let only_scatter_json = serde_json::to_value(&only_scatter).unwrap();
    assert_eq!(
        only_scatter_json["environment"]["fog"]["sun_scatter"],
        json!(0.75)
    );
    assert!(
        only_scatter_json["environment"]["fog"]
            .get("height_falloff")
            .is_none()
    );

    for bad in [
        json!({"environment": {"fog": {"sun_scatter": -0.05}}}),
        json!({"environment": {"fog": {"sun_scatter": 2.05}}}),
    ] {
        let err = RenderPipeline::parse_value(bad).unwrap_err();
        assert!(
            err.contains("/environment/fog/sun_scatter"),
            "expected /environment/fog/sun_scatter in error: {err}"
        );
    }
    assert!(
        FogSettings {
            sun_scatter: f32::NAN,
            ..Default::default()
        }
        .validate()
        .is_err()
    );
}

#[test]
fn wave39_sky_cloud_defaults_roundtrip_and_bounds() {
    let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
    let legacy_sky = legacy.environment.as_ref().unwrap().sky;
    assert_eq!(legacy_sky.cloud_coverage, 0.0);
    assert_eq!(legacy_sky.cloud_density, 0.75);
    assert_eq!(legacy_sky.cloud_speed, 0.0);
    assert!(legacy_sky.is_default());
    assert!(
        serde_json::to_value(&legacy).unwrap()["environment"]
            .get("sky")
            .is_none()
    );

    let coverage_only = RenderPipeline::parse_value(json!({
        "environment": {
            "sky": {
                "enabled": true,
                "cloud_coverage": 0.45
            }
        }
    }))
    .unwrap();
    let cov_sky = coverage_only.environment.as_ref().unwrap().sky;
    assert_eq!(cov_sky.cloud_coverage, 0.45);
    assert_eq!(cov_sky.cloud_density, 0.75);
    assert_eq!(cov_sky.cloud_speed, 0.0);
    let cov_json = serde_json::to_value(&coverage_only).unwrap();
    let cov_sky_json = &cov_json["environment"]["sky"];
    assert_eq!(cov_sky_json["cloud_coverage"], json!(0.45f32));
    assert!(
        cov_sky_json.get("cloud_density").is_none(),
        "default cloud_density (0.75) must be omitted when serialized"
    );
    assert!(
        cov_sky_json.get("cloud_speed").is_none(),
        "zero cloud_speed must be omitted when serialized"
    );

    let configured = RenderPipeline::parse_value(json!({
        "environment": {
            "sky": {
                "enabled": true,
                "cloud_coverage": 0.65,
                "cloud_density": 1.25,
                "cloud_speed": 0.5
            }
        }
    }))
    .unwrap();
    let sky = configured.environment.as_ref().unwrap().sky;
    assert_eq!(sky.cloud_coverage, 0.65);
    assert_eq!(sky.cloud_density, 1.25);
    assert_eq!(sky.cloud_speed, 0.5);
    let roundtrip: RenderPipeline =
        serde_json::from_value(serde_json::to_value(&configured).unwrap()).unwrap();
    assert_eq!(roundtrip, configured);

    for (doc, expected_path) in [
        (
            json!({"environment": {"sky": {"cloud_coverage": -0.05}}}),
            "/environment/sky/cloud_coverage",
        ),
        (
            json!({"environment": {"sky": {"cloud_coverage": 1.05}}}),
            "/environment/sky/cloud_coverage",
        ),
        (
            json!({"environment": {"sky": {"cloud_coverage": "overcast"}}}),
            "/environment/sky/cloud_coverage",
        ),
        (
            json!({"environment": {"sky": {"cloud_density": -0.05}}}),
            "/environment/sky/cloud_density",
        ),
        (
            json!({"environment": {"sky": {"cloud_density": 2.05}}}),
            "/environment/sky/cloud_density",
        ),
        (
            json!({"environment": {"sky": {"cloud_speed": -0.05}}}),
            "/environment/sky/cloud_speed",
        ),
        (
            json!({"environment": {"sky": {"cloud_speed": 2.05}}}),
            "/environment/sky/cloud_speed",
        ),
    ] {
        let err = RenderPipeline::parse_value(doc).unwrap_err();
        assert!(
            err.contains(expected_path),
            "expected {expected_path} in error: {err}"
        );
    }

    for bad in [
        SkySettings {
            cloud_coverage: f32::NAN,
            ..Default::default()
        },
        SkySettings {
            cloud_density: f32::INFINITY,
            ..Default::default()
        },
        SkySettings {
            cloud_speed: -0.1,
            ..Default::default()
        },
    ] {
        assert!(bad.validate().is_err(), "expected invalid sky: {bad:?}");
    }
}

#[test]
fn wave40_sky_star_intensity_defaults_roundtrip_and_bounds() {
    let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
    let legacy_sky = legacy.environment.as_ref().unwrap().sky;
    assert_eq!(legacy_sky.star_intensity, 0.0);
    assert!(legacy_sky.is_default());
    assert!(
        serde_json::to_value(&legacy).unwrap()["environment"]
            .get("sky")
            .is_none()
    );

    let zero_stars = RenderPipeline::parse_value(json!({
        "environment": {
            "sky": {
                "enabled": true,
                "star_intensity": 0.0
            }
        }
    }))
    .unwrap();
    assert_eq!(
        zero_stars.environment.as_ref().unwrap().sky.star_intensity,
        0.0
    );
    assert!(
        serde_json::to_value(&zero_stars).unwrap()["environment"]["sky"]
            .get("star_intensity")
            .is_none(),
        "zero star_intensity must be omitted when serialized"
    );

    let configured = RenderPipeline::parse_value(json!({
        "environment": {
            "sky": {
                "enabled": true,
                "star_intensity": 2.25
            }
        }
    }))
    .unwrap();
    let sky = configured.environment.as_ref().unwrap().sky;
    assert_eq!(sky.star_intensity, 2.25);
    assert!(!sky.is_default());
    let serialized = serde_json::to_value(&configured).unwrap();
    assert_eq!(
        serialized["environment"]["sky"]["star_intensity"],
        json!(2.25f32)
    );
    let roundtrip: RenderPipeline = serde_json::from_value(serialized).unwrap();
    assert_eq!(roundtrip, configured);

    for bad in [json!(-0.05), json!(4.05), json!("bright")] {
        let err = RenderPipeline::parse_value(json!({
            "environment": { "sky": { "star_intensity": bad } }
        }))
        .unwrap_err();
        assert!(
            err.contains("/environment/sky/star_intensity"),
            "expected /environment/sky/star_intensity in error: {err}"
        );
    }

    for bad in [-0.1, 4.1, f32::NAN, f32::INFINITY] {
        let err = SkySettings {
            star_intensity: bad,
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(
            err.contains("star_intensity 0..4"),
            "expected star_intensity 0..4 in SkySettings::validate error: {err}"
        );
    }
}

#[test]
fn wave41_fog_start_distance_defaults_roundtrip_and_bounds() {
    let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
    let legacy_fog = legacy.environment.as_ref().unwrap().fog;
    assert_eq!(legacy_fog.start_distance, 0.0);
    assert!(legacy_fog.is_default());
    assert!(
        serde_json::to_value(&legacy).unwrap()["environment"]
            .get("fog")
            .is_none()
    );

    let zero_start = RenderPipeline::parse_value(json!({
        "environment": { "fog": { "start_distance": 0.0 } }
    }))
    .unwrap();
    assert_eq!(
        zero_start.environment.as_ref().unwrap().fog.start_distance,
        0.0
    );
    assert!(
        serde_json::to_value(&zero_start).unwrap()["environment"]
            .get("fog")
            .is_none(),
        "zero start_distance must omit default fog block when serialized"
    );

    let configured = RenderPipeline::parse_value(json!({
        "environment": {
            "fog_density": 0.06,
            "fog": { "start_distance": 15.5 }
        }
    }))
    .unwrap();
    let fog = configured.environment.as_ref().unwrap().fog;
    assert_eq!(fog.start_distance, 15.5);
    assert!(!fog.is_default());
    let serialized = serde_json::to_value(&configured).unwrap();
    assert_eq!(
        serialized["environment"]["fog"]["start_distance"],
        json!(15.5f32)
    );
    let roundtrip: RenderPipeline = serde_json::from_value(serialized).unwrap();
    assert_eq!(roundtrip, configured);

    for bad in [json!(-0.1), json!(10000.5), json!("near")] {
        let err = RenderPipeline::parse_value(json!({
            "environment": { "fog": { "start_distance": bad } }
        }))
        .unwrap_err();
        assert!(
            err.contains("/environment/fog/start_distance"),
            "expected /environment/fog/start_distance in error: {err}"
        );
    }

    for bad in [-1.0, 10001.0, f32::NAN, f32::INFINITY] {
        let err = FogSettings {
            start_distance: bad,
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(
            err.contains("start_distance 0..10000"),
            "expected start_distance 0..10000 in FogSettings::validate error: {err}"
        );
    }
}

#[test]
fn wave45_hemisphere_ambient_and_specular_aa_defaults_roundtrip_and_bounds() {
    let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
    let env = legacy.environment.as_ref().unwrap();
    assert_eq!(env.hemisphere_ambient, 0.0);
    assert_eq!(env.specular_aa, 0.0);
    assert!(env.validate().is_ok());
    let serialized = serde_json::to_value(&legacy).unwrap();
    assert!(
        serialized["environment"]
            .get("hemisphere_ambient")
            .is_none(),
        "zero hemisphere_ambient must be omitted when serialized"
    );
    assert!(
        serialized["environment"].get("specular_aa").is_none(),
        "zero specular_aa must be omitted when serialized"
    );

    // Explicit 0.0 serializes identically to omitted defaults.
    let explicit_zero = RenderPipeline::parse_value(json!({
        "environment": {
            "hemisphere_ambient": 0.0,
            "specular_aa": 0.0
        }
    }))
    .unwrap();
    assert_eq!(explicit_zero, legacy);
    assert_eq!(serde_json::to_value(&explicit_zero).unwrap(), serialized);

    // Non-zero values roundtrip cleanly.
    let configured = RenderPipeline::parse_value(json!({
        "environment": {
            "hemisphere_ambient": 0.85,
            "specular_aa": 0.6
        }
    }))
    .unwrap();
    let cfg_env = configured.environment.as_ref().unwrap();
    assert_eq!(cfg_env.hemisphere_ambient, 0.85);
    assert_eq!(cfg_env.specular_aa, 0.6);
    let cfg_json = serde_json::to_value(&configured).unwrap();
    assert_eq!(
        cfg_json["environment"]["hemisphere_ambient"],
        json!(0.85_f32)
    );
    assert_eq!(cfg_json["environment"]["specular_aa"], json!(0.6_f32));
    let roundtrip: RenderPipeline = serde_json::from_value(cfg_json).unwrap();
    assert_eq!(roundtrip, configured);

    // Range and type validation via authored JSON pointers.
    for (field, path) in [
        ("hemisphere_ambient", "/environment/hemisphere_ambient"),
        ("specular_aa", "/environment/specular_aa"),
    ] {
        for bad in [json!(-0.01), json!(1.01), json!("full")] {
            let err = RenderPipeline::parse_value(json!({
                "environment": { field: bad }
            }))
            .unwrap_err();
            assert!(
                err.contains(path),
                "expected {path} in parse_value error, got: {err}"
            );
        }
    }

    // Direct Rust struct validation rejects NaN, Inf, negative, and > 1.
    for bad in [
        EnvironmentSettings {
            hemisphere_ambient: f32::NAN,
            ..Default::default()
        },
        EnvironmentSettings {
            hemisphere_ambient: -0.05,
            ..Default::default()
        },
        EnvironmentSettings {
            hemisphere_ambient: 1.1,
            ..Default::default()
        },
        EnvironmentSettings {
            specular_aa: f32::INFINITY,
            ..Default::default()
        },
        EnvironmentSettings {
            specular_aa: -0.1,
            ..Default::default()
        },
        EnvironmentSettings {
            specular_aa: 1.5,
            ..Default::default()
        },
    ] {
        let err = bad.validate().unwrap_err();
        assert!(
            err.contains("hemisphere_ambient 0..1") && err.contains("specular_aa 0..1"),
            "expected bounds message in validate error, got: {err}"
        );
    }
}

#[test]
fn wave48_contact_shadow_defaults_roundtrip_and_bounds() {
    let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
    let env = legacy.environment.as_ref().unwrap();
    assert_eq!(env.contact_shadow, 0.0);
    assert!(env.validate().is_ok());
    let serialized = serde_json::to_value(&legacy).unwrap();
    assert!(
        serialized["environment"].get("contact_shadow").is_none(),
        "zero contact_shadow must be omitted when serialized"
    );

    let explicit_zero = RenderPipeline::parse_value(json!({
        "environment": { "contact_shadow": 0.0 }
    }))
    .unwrap();
    assert_eq!(explicit_zero, legacy);
    assert_eq!(serde_json::to_value(&explicit_zero).unwrap(), serialized);

    let configured = RenderPipeline::parse_value(json!({
        "environment": { "contact_shadow": 0.75 }
    }))
    .unwrap();
    assert_eq!(
        configured.environment.as_ref().unwrap().contact_shadow,
        0.75
    );
    let cfg_json = serde_json::to_value(&configured).unwrap();
    assert_eq!(cfg_json["environment"]["contact_shadow"], json!(0.75_f32));
    let roundtrip: RenderPipeline = serde_json::from_value(cfg_json).unwrap();
    assert_eq!(roundtrip, configured);

    for bad in [json!(-0.01), json!(1.01), json!("strong")] {
        let err = RenderPipeline::parse_value(json!({
            "environment": { "contact_shadow": bad }
        }))
        .unwrap_err();
        assert!(
            err.contains("/environment/contact_shadow"),
            "expected /environment/contact_shadow in error, got: {err}"
        );
    }

    for bad in [f32::NAN, f32::INFINITY, -0.05, 1.25] {
        let err = EnvironmentSettings {
            contact_shadow: bad,
            ..Default::default()
        }
        .validate()
        .unwrap_err();
        assert!(
            err.contains("contact_shadow 0..1"),
            "expected contact_shadow 0..1 in validate error, got: {err}"
        );
    }
}

#[test]
fn wave17_post_dof_and_contact_shadows_defaults_roundtrip_and_bounds() {
    // Legacy JSON omits post.dof and post.contact_shadows identically.
    let legacy = RenderPipeline::parse_value(json!({})).unwrap();
    assert!(!legacy.post.dof.enabled);
    assert_eq!(legacy.post.dof.focus_distance, 8.0);
    assert_eq!(legacy.post.dof.focus_range, 4.0);
    assert_eq!(legacy.post.dof.max_blur, 4.0);
    assert!(legacy.post.dof.is_default());
    assert!(!legacy.post.contact_shadows.enabled);
    assert_eq!(legacy.post.contact_shadows.length, 0.45);
    assert_eq!(legacy.post.contact_shadows.thickness, 0.08);
    assert_eq!(legacy.post.contact_shadows.intensity, 0.75);
    assert!(legacy.post.contact_shadows.is_default());
    let serialized = serde_json::to_value(&legacy).unwrap();
    assert!(
        serialized["post"].get("dof").is_none(),
        "default post.dof must be omitted when serialized"
    );
    assert!(
        serialized["post"].get("contact_shadows").is_none(),
        "default post.contact_shadows must be omitted when serialized"
    );

    // Explicit defaults serialize identically to omitted defaults.
    let explicit_default = RenderPipeline::parse_value(json!({
        "post": {
            "dof": {
                "enabled": false,
                "focus_distance": 8.0,
                "focus_range": 4.0,
                "max_blur": 4.0
            },
            "contact_shadows": {
                "enabled": false,
                "length": 0.45,
                "thickness": 0.08,
                "intensity": 0.75
            }
        }
    }))
    .unwrap();
    assert_eq!(explicit_default, legacy);
    assert_eq!(serde_json::to_value(&explicit_default).unwrap(), serialized);

    // Non-default DoF and contact shadow settings round-trip cleanly.
    let configured = RenderPipeline::parse_value(json!({
        "post": {
            "dof": {
                "enabled": true,
                "focus_distance": 12.5,
                "focus_range": 3.0,
                "max_blur": 6.5
            },
            "contact_shadows": {
                "enabled": true,
                "length": 0.8,
                "thickness": 0.12,
                "intensity": 0.9
            }
        }
    }))
    .unwrap();
    assert!(configured.post.dof.enabled);
    assert_eq!(configured.post.dof.focus_distance, 12.5);
    assert_eq!(configured.post.dof.focus_range, 3.0);
    assert_eq!(configured.post.dof.max_blur, 6.5);
    assert!(configured.post.contact_shadows.enabled);
    assert_eq!(configured.post.contact_shadows.length, 0.8);
    assert_eq!(configured.post.contact_shadows.thickness, 0.12);
    assert_eq!(configured.post.contact_shadows.intensity, 0.9);
    let cfg_json = serde_json::to_value(&configured).unwrap();
    assert!(cfg_json["post"].get("dof").is_some());
    assert!(cfg_json["post"].get("contact_shadows").is_some());
    let roundtrip: RenderPipeline = serde_json::from_value(cfg_json).unwrap();
    assert_eq!(roundtrip, configured);

    // Unknown fields are rejected by deny_unknown_fields.
    assert!(RenderPipeline::parse_value(json!({"post": {"dof": {"aperture": 2.8}}})).is_err());
    assert!(
        RenderPipeline::parse_value(json!({"post": {"contact_shadows": {"steps": 16}}})).is_err()
    );

    // Range validation via JSON parsing.
    for doc in [
        json!({"post": {"dof": {"focus_distance": 0.05}}}),
        json!({"post": {"dof": {"focus_distance": 10001.0}}}),
        json!({"post": {"dof": {"focus_range": 0.05}}}),
        json!({"post": {"dof": {"focus_range": 10001.0}}}),
        json!({"post": {"dof": {"max_blur": -0.1}}}),
        json!({"post": {"dof": {"max_blur": 16.5}}}),
        json!({"post": {"contact_shadows": {"length": 0.01}}}),
        json!({"post": {"contact_shadows": {"length": 4.5}}}),
        json!({"post": {"contact_shadows": {"thickness": 0.001}}}),
        json!({"post": {"contact_shadows": {"thickness": 1.2}}}),
        json!({"post": {"contact_shadows": {"intensity": -0.05}}}),
        json!({"post": {"contact_shadows": {"intensity": 1.1}}}),
    ] {
        assert!(
            RenderPipeline::parse_value(doc.clone()).is_err(),
            "expected out-of-range doc to fail validation: {doc}"
        );
    }

    // Direct struct validation rejects NaN and Inf.
    for bad in [
        post_process::DofSettings {
            focus_distance: f32::NAN,
            ..Default::default()
        },
        post_process::DofSettings {
            focus_range: f32::INFINITY,
            ..Default::default()
        },
        post_process::DofSettings {
            max_blur: f32::NEG_INFINITY,
            ..Default::default()
        },
    ] {
        assert!(bad.validate().is_err());
    }
    for bad in [
        post_process::ContactShadowSettings {
            length: f32::NAN,
            ..Default::default()
        },
        post_process::ContactShadowSettings {
            thickness: f32::INFINITY,
            ..Default::default()
        },
        post_process::ContactShadowSettings {
            intensity: f32::NAN,
            ..Default::default()
        },
    ] {
        assert!(bad.validate().is_err());
    }
}

#[test]
fn edge_glow_defaults_roundtrip_and_bounds() {
    let legacy = RenderPipeline::parse_value(json!({"environment": {}})).unwrap();
    let env = legacy.environment.as_ref().unwrap();
    assert_eq!(env.edge_glow, 0.0);
    assert!(env.validate().is_ok());
    let serialized = serde_json::to_value(&legacy).unwrap();
    assert!(
        serialized["environment"].get("edge_glow").is_none(),
        "zero edge_glow must be omitted when serialized"
    );

    let explicit_zero = RenderPipeline::parse_value(json!({
        "environment": { "edge_glow": 0.0 }
    }))
    .unwrap();
    assert_eq!(explicit_zero, legacy);
    assert_eq!(serde_json::to_value(&explicit_zero).unwrap(), serialized);

    let configured = RenderPipeline::parse_value(json!({
        "environment": { "edge_glow": 0.65 }
    }))
    .unwrap();
    assert_eq!(configured.environment.as_ref().unwrap().edge_glow, 0.65);
    let cfg_json = serde_json::to_value(&configured).unwrap();
    assert_eq!(cfg_json["environment"]["edge_glow"], json!(0.65_f32));
    let roundtrip: RenderPipeline = serde_json::from_value(cfg_json).unwrap();
    assert_eq!(roundtrip, configured);

    for bad in [json!(-0.01), json!(1.01), json!("bright")] {
        let err = RenderPipeline::parse_value(json!({
            "environment": { "edge_glow": bad }
        }))
        .unwrap_err();
        assert!(
            err.contains("/environment/edge_glow"),
            "expected /environment/edge_glow in parse_value error, got: {err}"
        );
    }

    for bad in [
        EnvironmentSettings {
            edge_glow: f32::NAN,
            ..Default::default()
        },
        EnvironmentSettings {
            edge_glow: f32::INFINITY,
            ..Default::default()
        },
        EnvironmentSettings {
            edge_glow: -0.05,
            ..Default::default()
        },
        EnvironmentSettings {
            edge_glow: 1.25,
            ..Default::default()
        },
    ] {
        let err = bad.validate().unwrap_err();
        assert!(
            err.contains("edge_glow 0..1"),
            "expected edge_glow 0..1 in validate error, got: {err}"
        );
    }
}
