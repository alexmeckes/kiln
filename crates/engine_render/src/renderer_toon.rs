//! Bounded immutable toon uniforms. Instance rows stay in the existing vertex
//! buffer; changing an authored row only changes this material binding.
use engine_model::{ToonShading, ToonTextureMode};

pub(super) const PARAMETER_COUNT: usize = 48;

pub(super) fn parameters(toon: Option<&ToonShading>) -> [u32; PARAMETER_COUNT] {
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
            if toon.texture_mode == ToonTextureMode::Multiply {
                1.
            } else {
                0.
            },
            toon.light_scale,
            toon.ambient_scale,
            if toon.palette.is_some() { 1. } else { 0. },
            f32::from(toon.row),
            f32::from(toon.row_offset),
            0.,
        ]);
    }
    values.map(f32::to_bits)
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
    #[test]
    fn palette_admission_checks_exact_width_and_bounded_height() {
        assert!(validate_palette([4, 1], 4).is_ok());
        assert!(validate_palette([4, 256], 4).is_ok());
        assert!(validate_palette([3, 8], 4).is_err());
        assert!(validate_palette([4, 257], 4).is_err());
        assert!(validate_palette([4, 0], 4).is_err());
    }
}
