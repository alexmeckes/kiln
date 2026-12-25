use crate::pixel_mode::PIXEL_WORLD_SIZE_RANGE;
use serde_json::Value;

pub(super) fn validate_authored_numbers(value: &Value) -> Result<(), String> {
    if let Some(environment) = value.get("environment").filter(|v| !v.is_null()) {
        for (field, path, low, high) in [
            ("light_direction", "/environment/light_direction", -1., 1.),
            ("light_color", "/environment/light_color", 0., 100.),
            ("ambient", "/environment/ambient", 0., 100.),
            ("fog_color", "/environment/fog_color", 0., 1.),
            ("clear_color", "/environment/clear_color", 0., 1.),
        ] {
            if let Some(numbers) = environment.get(field).and_then(Value::as_array) {
                for number in numbers {
                    authored_number(Some(number), low, high, path)?;
                }
            }
        }
        if let Some(direction) = environment.get("light_direction").and_then(Value::as_array)
            && direction.len() == 3
            && direction.iter().all(Value::is_number)
            && direction
                .iter()
                .map(|value| value.as_f64().unwrap().powi(2))
                .sum::<f64>()
                < 0.000001
        {
            return Err("/environment/light_direction must have length at least 0.001".into());
        }
        authored_number(
            environment.get("exposure"),
            0.01,
            20.,
            "/environment/exposure",
        )?;
        authored_number(
            environment.get("fog_density"),
            0.,
            1.,
            "/environment/fog_density",
        )?;
        authored_number(
            environment.get("ibl_specular"),
            0.,
            4.,
            "/environment/ibl_specular",
        )?;
        authored_number(
            environment.get("hemisphere_ambient"),
            0.,
            1.,
            "/environment/hemisphere_ambient",
        )?;
        authored_number(
            environment.get("specular_aa"),
            0.,
            1.,
            "/environment/specular_aa",
        )?;
        authored_number(
            environment.get("contact_shadow"),
            0.,
            1.,
            "/environment/contact_shadow",
        )?;
        authored_number(
            environment.get("edge_glow"),
            0.,
            1.,
            "/environment/edge_glow",
        )?;
        if let Some(fog) = environment.get("fog") {
            authored_number(
                fog.get("height_falloff"),
                0.,
                2.,
                "/environment/fog/height_falloff",
            )?;
            authored_number(
                fog.get("base_height"),
                -10000.,
                10000.,
                "/environment/fog/base_height",
            )?;
            authored_number(
                fog.get("sun_scatter"),
                0.,
                2.,
                "/environment/fog/sun_scatter",
            )?;
            authored_number(
                fog.get("start_distance"),
                0.,
                10000.,
                "/environment/fog/start_distance",
            )?;
        }
        if let Some(sky) = environment.get("sky") {
            for (field, path) in [
                ("zenith_color", "/environment/sky/zenith_color"),
                ("horizon_color", "/environment/sky/horizon_color"),
                ("ground_color", "/environment/sky/ground_color"),
            ] {
                if let Some(numbers) = sky.get(field).and_then(Value::as_array) {
                    for number in numbers {
                        authored_number(Some(number), 0., 1., path)?;
                    }
                }
            }
            authored_number(
                sky.get("sun_disc_size"),
                0.,
                15.,
                "/environment/sky/sun_disc_size",
            )?;
            authored_number(
                sky.get("sun_disc_intensity"),
                0.,
                20.,
                "/environment/sky/sun_disc_intensity",
            )?;
            authored_number(
                sky.get("cloud_coverage"),
                0.,
                1.,
                "/environment/sky/cloud_coverage",
            )?;
            authored_number(
                sky.get("cloud_density"),
                0.,
                2.,
                "/environment/sky/cloud_density",
            )?;
            authored_number(
                sky.get("cloud_speed"),
                0.,
                2.,
                "/environment/sky/cloud_speed",
            )?;
            authored_number(
                sky.get("star_intensity"),
                0.,
                4.,
                "/environment/sky/star_intensity",
            )?;
        }
        if let Some(shadow) = environment.get("shadow") {
            authored_number(
                shadow.get("pcf_radius"),
                0.,
                4.,
                "/environment/shadow/pcf_radius",
            )?;
            authored_number(
                shadow.get("cascades"),
                1.,
                2.,
                "/environment/shadow/cascades",
            )?;
            authored_number(
                shadow.get("cascade_split"),
                0.1,
                0.9,
                "/environment/shadow/cascade_split",
            )?;
            authored_number(
                shadow.get("cascade_blend"),
                0.,
                0.5,
                "/environment/shadow/cascade_blend",
            )?;
            if let Some(bounds) = shadow.get("bounds") {
                if let Some(center) = bounds.get("center").and_then(Value::as_array) {
                    for number in center {
                        authored_number(
                            Some(number),
                            -crate::SHADOW_CENTER_LIMIT,
                            crate::SHADOW_CENTER_LIMIT,
                            "/environment/shadow/bounds/center",
                        )?;
                    }
                }
                authored_number(
                    bounds.get("radius"),
                    crate::SHADOW_RADIUS_RANGE.0,
                    crate::SHADOW_RADIUS_RANGE.1,
                    "/environment/shadow/bounds/radius",
                )?;
            }
        }
    }
    if let Some(post) = value.get("post") {
        authored_number(post.get("exposure"), 0., 16., "/post/exposure")?;
        authored_number(post.get("saturation"), 0., 4., "/post/saturation")?;
        authored_number(post.get("contrast"), 0., 4., "/post/contrast")?;
        authored_number(post.get("vignette"), 0., 1., "/post/vignette")?;
        authored_number(
            post.get("chromatic_aberration"),
            0.,
            1.,
            "/post/chromatic_aberration",
        )?;
        authored_number(post.get("film_grain"), 0., 1., "/post/film_grain")?;
        authored_number(post.get("crt_scanlines"), 0., 1., "/post/crt_scanlines")?;
        authored_number(post.get("sharpen"), 0., 1., "/post/sharpen")?;
        if let Some(bloom) = post.get("bloom") {
            authored_number(bloom.get("strength"), 0., 4., "/post/bloom/strength")?;
            authored_number(bloom.get("threshold"), 0., 64., "/post/bloom/threshold")?;
            authored_number(bloom.get("radius"), 0.5, 8., "/post/bloom/radius")?;
            authored_number(bloom.get("knee"), 0., 1., "/post/bloom/knee")?;
        }
        if let Some(ssao) = post.get("ssao") {
            authored_number(ssao.get("radius"), 0.05, 4., "/post/ssao/radius")?;
            authored_number(ssao.get("bias"), 0., 0.5, "/post/ssao/bias")?;
            authored_number(ssao.get("intensity"), 0., 2., "/post/ssao/intensity")?;
        }
        if let Some(lut) = post.get("lut") {
            authored_number(lut.get("blend"), 0., 1., "/post/lut/blend")?;
        }
        if let Some(tint) = post.get("tint").and_then(Value::as_array) {
            for number in tint {
                authored_number(Some(number), 0., 4., "/post/tint")?;
            }
        }
    }
    if let Some(pixel) = value.get("pixel").filter(|v| !v.is_null()) {
        authored_number(
            pixel.get("pixel_world_size"),
            PIXEL_WORLD_SIZE_RANGE.0,
            PIXEL_WORLD_SIZE_RANGE.1,
            "/pixel/pixel_world_size",
        )?;
        if let Some(backdrop) = pixel.get("backdrop").and_then(Value::as_array) {
            for number in backdrop {
                authored_number(Some(number), 0., 1., "/pixel/backdrop")?;
            }
        }
        if let Some(outlines) = pixel.get("outlines") {
            for (field, path, high) in [
                ("depth_threshold", "/pixel/outlines/depth_threshold", 100.),
                ("depth_slope", "/pixel/outlines/depth_slope", 1.),
                ("normal_threshold", "/pixel/outlines/normal_threshold", 2.),
            ] {
                authored_number(outlines.get(field), 0., high, path)?;
            }
        }
    }
    if let Some(views) = value.get("views").and_then(Value::as_array) {
        for (index, view) in views.iter().enumerate() {
            authored_number_lazy(view.get("opacity"), 0., 1., || {
                format!("/views/{index}/opacity")
            })?;
            if let Some(rect) = view.get("rect").and_then(Value::as_array) {
                for number in rect {
                    authored_number_lazy(Some(number), 0., 1., || format!("/views/{index}/rect"))?;
                }
                if rect.len() == 4
                    && (rect[0].as_f64().unwrap() + rect[2].as_f64().unwrap() > 1.
                        || rect[1].as_f64().unwrap() + rect[3].as_f64().unwrap() > 1.)
                {
                    return Err(format!(
                        "/views/{index}/rect exceeds the normalized view bounds"
                    ));
                }
            }
            if let Some(camera) = view.get("camera") {
                for (field, low, high) in [
                    ("yaw", -100000., 100000.),
                    ("pitch", -1.54, 1.54),
                    ("distance", 0.1, 1800.),
                    ("ortho_height", 0.1, 4000.),
                    ("fov_y", 0.1, 2.5),
                    ("near", 0.001, 10.),
                    ("far", 0.001, 100000.),
                ] {
                    authored_number_lazy(camera.get(field), low, high, || {
                        format!("/views/{index}/camera/{field}")
                    })?;
                }
                if let Some(target) = camera.get("target").and_then(Value::as_array) {
                    for number in target {
                        authored_number_lazy(Some(number), -100000., 100000., || {
                            format!("/views/{index}/camera/target")
                        })?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn authored_number_lazy(
    value: Option<&Value>,
    low: f64,
    high: f64,
    path: impl FnOnce() -> String,
) -> Result<(), String> {
    if value.is_some_and(|value| {
        !value
            .as_f64()
            .is_some_and(|number| number.is_finite() && (low..=high).contains(&number))
    }) {
        return Err(format!(
            "{} requires a finite authored number within {low}..{high}",
            path()
        ));
    }
    Ok(())
}

fn authored_number(value: Option<&Value>, low: f64, high: f64, path: &str) -> Result<(), String> {
    if value.is_some_and(|value| {
        !value
            .as_f64()
            .is_some_and(|number| number.is_finite() && (low..=high).contains(&number))
    }) {
        return Err(format!(
            "{path} requires a finite authored number within {low}..{high}"
        ));
    }
    Ok(())
}
