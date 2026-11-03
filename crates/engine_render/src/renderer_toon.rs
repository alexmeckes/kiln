//! Bounded immutable toon uniforms. Instance rows stay in the existing vertex
//! buffer; changing an authored row only changes this material binding.
use engine_model::{ToonShading, ToonTextureMode};

/// Floats in the toon uniform: thresholds 8, bands 32, settings 4, palette 4, glint 4,
/// glint colour 4. Earlier lanes keep their offsets; the tail is only ever appended.
pub(super) const PARAMETER_COUNT: usize = 56;
/// Lane of the `settings.y` texture mode (0 none, 1 multiply, 2 row_index).
pub(super) const TEXTURE_MODE_LANE: usize = 41;
/// Material parameter lane of the shading (`occlusion.y`: 0 PBR, 1 unlit, 2 toon), as
/// `material::Values::parameters` writes it.
pub(super) const SHADING_LANE: usize = 9;

/// Whether the material binds its colour map through the undecoded view for `row_index`.
/// Only a toon-shaded material reads the red byte as a row; dormant toon settings on a
/// PBR or unlit material keep the decoded sRGB view.
pub(super) fn row_index_view(key: &super::MaterialKey) -> bool {
    f32::from_bits(key.parameters[SHADING_LANE]) > 1.5
        && f32::from_bits(key.toon_parameters[TEXTURE_MODE_LANE]) > 1.5
}

#[cfg(test)]
pub(super) fn parameters(toon: Option<&ToonShading>) -> [u32; PARAMETER_COUNT] {
    part_parameters(toon, None)
}

/// The authored base row for a primitive: its GLB material's `parts` row if mapped, else `row`.
pub(super) fn base_row(toon: &ToonShading, material_name: Option<&str>) -> u16 {
    material_name
        .and_then(|name| toon.parts.get(name))
        .copied()
        .unwrap_or(toon.row)
}

/// Uniform lanes for a primitive whose GLB material is named `material_name`.
pub(super) fn part_parameters(
    toon: Option<&ToonShading>,
    material_name: Option<&str>,
) -> [u32; PARAMETER_COUNT] {
    let mut values = [0f32; PARAMETER_COUNT];
    if let Some(toon) = toon {
        for (destination, threshold) in values[..8].iter_mut().zip(&toon.thresholds) {
            *destination = *threshold;
        }
        if let Some(bands) = &toon.bands {
            for (index, band) in bands.iter().take(8).enumerate() {
                values[8 + index * 4..11 + index * 4].copy_from_slice(band);
            }
        }
        values[40..48].copy_from_slice(&[
            toon.thresholds.len() as f32,
            match toon.texture_mode {
                ToonTextureMode::None => 0.,
                ToonTextureMode::Multiply => 1.,
                ToonTextureMode::RowIndex => 2.,
            },
            toon.light_scale,
            toon.ambient_scale,
            if toon.palette.is_some() { 1. } else { 0. },
            f32::from(base_row(toon, material_name)),
            f32::from(toon.row_offset),
            0.,
        ]);
        // glint: threshold, shininess, enabled, dither; then its linear colour.
        if let Some(glint) = &toon.glint {
            values[48..52].copy_from_slice(&[glint.threshold, glint.shininess, 1., toon.dither]);
            values[52..55].copy_from_slice(&glint.color);
        } else {
            values[51] = toon.dither;
        }
    }
    values.map(f32::to_bits)
}

/// Whether the authored base row plus `row_offset` already lies past the atlas. Rows
/// that depend on an instance lane or a texel resolve on the GPU and are not counted.
pub(super) fn row_clamped(
    toon: &ToonShading,
    material_name: Option<&str>,
    atlas_height: u32,
) -> bool {
    toon.palette.is_some()
        && toon.texture_mode != ToonTextureMode::RowIndex
        && u32::from(base_row(toon, material_name)) + u32::from(toon.row_offset) >= atlas_height
}

pub(super) fn validate_palette(size: [u32; 2], bands: usize) -> Result<(), String> {
    if size[0] != bands as u32 || !(1..=256).contains(&size[1]) {
        return Err(format!(
            "Toon palette requires width {bands} and height 1..256; got {}x{}",
            size[0], size[1]
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uniforms_preserve_default_zeros_and_exact_band_row_lanes() {
        assert_eq!(parameters(None), [0; PARAMETER_COUNT]);
        let inline: ToonShading = serde_json::from_value(serde_json::json!({
            "thresholds": [0., 0.5, 1.],
            "bands": [[0.01,0.02,0.03],[0.1,0.2,0.3],[0.4,0.5,0.6]],
            "texture_mode": "multiply", "light_scale": 0.25, "ambient_scale": 2.
        }))
        .unwrap();
        let values = parameters(Some(&inline)).map(f32::from_bits);
        assert_eq!(&values[..8], &[0., 0.5, 1., 0., 0., 0., 0., 0.]);
        assert_eq!(&values[8..12], &[0.01, 0.02, 0.03, 0.]);
        assert_eq!(&values[40..48], &[3., 1., 0.25, 2., 0., 0., 0., 0.]);
        let atlas: ToonShading = serde_json::from_value(serde_json::json!({
            "thresholds": [0.,0.5],"palette": "a".repeat(64),"row":3,"row_offset":7
        }))
        .unwrap();
        assert_eq!(
            &parameters(Some(&atlas)).map(f32::from_bits)[44..48],
            &[1., 3., 7., 0.]
        );
    }
    /// CPU reference for `toon.wgsl`; the GPU cases in the pixel presentation example
    /// repeat it independently.
    fn bayer(x: u32, y: u32) -> f32 {
        const MATRIX: [[u32; 4]; 4] =
            [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
        (MATRIX[(y % 4) as usize][(x % 4) as usize] as f32 + 0.5) / 16.
    }
    fn reference_band(thresholds: &[f32], intensity: f32, dither: f32, x: u32, y: u32) -> usize {
        let slide = (bayer(x, y) - 0.5) * dither;
        let mut band = 0;
        for index in 1..thresholds.len() {
            let mut threshold = thresholds[index];
            if dither > 0. {
                // Down by the band below's width, up by the band above's (the top
                // boundary has none and uses the band below's).
                let upper = index + 1 < thresholds.len() && slide > 0.;
                threshold += slide
                    * if upper {
                        thresholds[index + 1] - thresholds[index]
                    } else {
                        thresholds[index] - thresholds[index - 1]
                    };
            }
            if intensity >= threshold {
                band = index;
            }
        }
        band
    }
    fn reference_glint(
        light_scale: f32,
        sun: f32,
        n_dot_h: f32,
        shininess: f32,
        shadow: f32,
    ) -> f32 {
        light_scale * sun * n_dot_h.max(0.).powf(shininess) * shadow
    }
    fn upper_cells(thresholds: &[f32], intensity: f32, dither: f32) -> usize {
        (0..16)
            .filter(|cell| reference_band(thresholds, intensity, dither, cell % 4, cell / 4) == 1)
            .count()
    }

    #[test]
    fn folded_fields_fill_their_own_lanes_and_leave_the_old_ones() {
        let toon: ToonShading = serde_json::from_value(serde_json::json!({
            "thresholds": [0., 0.5, 1.], "palette": "a".repeat(64), "row": 1, "row_offset": 2,
            "parts": {"body": 3, "trim": 200}, "texture_mode": "row_index", "dither": 0.25,
            "glint": {"threshold": 0.75, "color": [1., 0.5, 0.25], "shininess": 87.}
        }))
        .unwrap();
        let plain = parameters(Some(&ToonShading {
            parts: Default::default(),
            glint: None,
            dither: 0.,
            texture_mode: ToonTextureMode::None,
            ..toon.clone()
        }))
        .map(f32::from_bits);
        let body = part_parameters(Some(&toon), Some("body")).map(f32::from_bits);
        let other = part_parameters(Some(&toon), Some("unlisted")).map(f32::from_bits);
        // row lane: the part's row, else the authored row; offset unchanged.
        assert_eq!((body[45], body[46]), (3., 2.));
        assert_eq!(other[45], 1.);
        assert_eq!(
            part_parameters(Some(&toon), Some("trim")).map(f32::from_bits)[45],
            200.
        );
        assert_eq!(body[TEXTURE_MODE_LANE], 2.);
        assert_eq!(&body[48..52], &[0.75, 87., 1., 0.25]);
        assert_eq!(&body[52..55], &[1., 0.5, 0.25]);
        // Everything an old document sets keeps its lane and value.
        assert_eq!(&plain[..41], &body[..41]);
        assert_eq!(&plain[42..45], &body[42..45]);
        assert_eq!(&plain[48..], &[0.; 8]);
    }
    #[test]
    fn dither_covers_the_bayer_pattern_around_each_boundary() {
        let thresholds = [0., 0.5];
        // Zero dither is the plain step, wherever the pixel is.
        for cell in 0..16 {
            assert_eq!(
                reference_band(&thresholds, 0.4999, 0., cell % 4, cell / 4),
                0
            );
            assert_eq!(reference_band(&thresholds, 0.5, 0., cell % 4, cell / 4), 1);
        }
        // Full dither slides the boundary over half the band's width either way:
        // 0 cells below 0.25, 4 at 0.375, 8 at the boundary, 12 at 0.625, all at 0.75.
        for (intensity, cells) in [(0.2499, 0), (0.375, 4), (0.5, 8), (0.625, 12), (0.75, 16)] {
            assert_eq!(
                upper_cells(&thresholds, intensity, 1.),
                cells,
                "{intensity}"
            );
        }
        // Half dither halves the zone: 0.375..0.625 spans 16 cells.
        assert_eq!(
            (
                upper_cells(&thresholds, 0.4375, 0.5),
                upper_cells(&thresholds, 0.5625, 0.5)
            ),
            (4, 12)
        );
        // The cells that cross first are Bayer ranks 0..3: (0,0), (2,0), (0,2), (2,2).
        let upper: Vec<u32> = (0..16)
            .filter(|cell| reference_band(&thresholds, 0.375, 1., cell % 4, cell / 4) == 1)
            .collect();
        assert_eq!(upper, [0, 2, 8, 10]);
    }
    #[test]
    fn dither_on_an_uneven_ramp_stays_within_one_band() {
        let plain =
            |thresholds: &[f32], intensity: f32| reference_band(thresholds, intensity, 0., 0, 0);
        for thresholds in [
            &[0., 1., 1.1][..],
            &[0., 0.1, 0.4, 0.5],
            &[0., 0.05, 2., 2.01],
        ] {
            for step in 0..=1200 {
                let intensity = step as f32 * 0.002;
                let undithered = plain(thresholds, intensity);
                for cell in 0..16 {
                    let band = reference_band(thresholds, intensity, 1., cell % 4, cell / 4);
                    assert!(
                        band.abs_diff(undithered) <= 1,
                        "{thresholds:?} at {intensity}: cell {cell} band {band}, plain {undithered}"
                    );
                }
            }
        }
        // Above every threshold of [0, 1, 1.1] no cell falls to band 0.
        let bands: Vec<usize> = (0..16)
            .map(|cell| reference_band(&[0., 1., 1.1], 1.12, 1., cell % 4, cell / 4))
            .collect();
        assert!(bands.iter().all(|band| *band >= 1), "{bands:?}");
        // The GPU case: [0, 0.1, 0.4, 0.5] at 0.51875 puts Bayer ranks 0..10 in band 3
        // and ranks 11..15 in band 2; the 0.4 boundary slides up by at most half of 0.1.
        let thresholds = [0., 0.1, 0.4, 0.5];
        let bands: Vec<usize> = (0..16)
            .map(|cell| reference_band(&thresholds, 0.51875, 1., cell % 4, cell / 4))
            .collect();
        assert_eq!(bands.iter().filter(|band| **band == 3).count(), 11);
        assert_eq!(bands.iter().filter(|band| **band == 2).count(), 5);
    }
    #[test]
    fn only_toon_shading_binds_the_undecoded_colour_view() {
        use engine_model::MaterialShading;
        let key = |shading, mode: f32| {
            let values = super::super::material::Values {
                shading,
                ..Default::default()
            };
            let mut key = super::super::MaterialKey::new(
                std::array::from_fn(|_| super::super::TextureKey::White),
                values.parameters(false),
            );
            key.toon_parameters[TEXTURE_MODE_LANE] = mode.to_bits();
            key
        };
        assert!(row_index_view(&key(MaterialShading::Toon, 2.)));
        assert!(!row_index_view(&key(MaterialShading::Toon, 1.)));
        assert!(!row_index_view(&key(MaterialShading::Pbr, 2.)));
        assert!(!row_index_view(&key(MaterialShading::Unlit, 2.)));
    }
    #[test]
    fn glint_wins_at_or_above_its_threshold() {
        let (scale, sun) = (2., 1.);
        // N.H = 0.5: shininess 1 gives 1.0, shininess 4 gives 0.125.
        assert!(reference_glint(scale, sun, 0.5, 1., 1.) >= 0.75);
        assert!(reference_glint(scale, sun, 0.5, 4., 1.) < 0.75);
        assert_eq!(reference_glint(scale, sun, -0.3, 8., 1.), 0.);
        assert_eq!(reference_glint(scale, sun, 0.9, 8., 0.), 0.);
    }
    #[test]
    fn parts_replace_the_authored_row_and_only_atlas_overruns_count_as_clamped() {
        let mut toon: ToonShading = serde_json::from_value(serde_json::json!({
            "thresholds": [0., 1.], "palette": "a".repeat(64), "row": 1, "row_offset": 1,
            "parts": {"body": 2}
        }))
        .unwrap();
        assert_eq!(
            (
                base_row(&toon, Some("body")),
                base_row(&toon, Some("x")),
                base_row(&toon, None)
            ),
            (2, 1, 1)
        );
        // Atlas of 4 rows: 2 + 1 = 3 fits, 1 + 1 fits; 4 rows with offset 2 does not for body.
        assert!(!row_clamped(&toon, Some("body"), 4) && !row_clamped(&toon, None, 4));
        toon.row_offset = 2;
        assert!(row_clamped(&toon, Some("body"), 4) && !row_clamped(&toon, None, 4));
        // Row-indexed rows are chosen per texel on the GPU and inline bands have one row.
        toon.texture_mode = ToonTextureMode::RowIndex;
        assert!(!row_clamped(&toon, Some("body"), 4));
        toon.texture_mode = ToonTextureMode::None;
        toon.palette = None;
        assert!(!row_clamped(&toon, Some("body"), 4));
    }
    #[test]
    fn palette_admission_checks_exact_width_and_bounded_height() {
        assert!(validate_palette([4, 1], 4).is_ok());
        assert!(validate_palette([4, 256], 4).is_ok());
        assert!(validate_palette([3, 8], 4).is_err());
        assert!(validate_palette([4, 257], 4).is_err());
        assert!(validate_palette([4, 0], 4).is_err());
    }
}
