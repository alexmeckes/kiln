//! Pure bounded image integration and static probe selection, shared by both backends.
use super::texture::Image;
use engine_core::RenderEntity;
use glam::Vec3;
#[derive(Clone, Debug)]
pub(super) struct ImageLighting {
    pub coefficients: [[f32; 4]; 9],
    pub max_mip: f32,
    pub equirectangular: bool,
    pub prefiltered_ggx: bool,
    pub rgbm_range: f32,
}
pub(super) fn basis(n: Vec3) -> [f32; 9] {
    [
        0.282095,
        0.488603 * n.y,
        0.488603 * n.z,
        0.488603 * n.x,
        1.092548 * n.x * n.y,
        1.092548 * n.y * n.z,
        0.315392 * (3. * n.z * n.z - 1.),
        1.092548 * n.x * n.z,
        0.546274 * (n.x * n.x - n.y * n.y),
    ]
}
/// Integrate at most64x32 equal-longitude cells. Weight their exact solid angle;
/// linearize sRGB BEFORE integration. The coefficients include Lambert /pi.
pub(super) fn analyze(image: &Image) -> ImageLighting {
    let first = &image.levels[0];
    let equirectangular = first.width == first.height * 2 && first.height >= 2;
    if !equirectangular {
        return ImageLighting {
            coefficients: [[0.; 4]; 9],
            max_mip: image.mip_count.saturating_sub(1) as f32,
            equirectangular,
            prefiltered_ggx: false,
            rgbm_range: 0.0,
        };
    }
    let mip = image
        .levels
        .iter()
        .find(|m| m.width <= 64 && m.height <= 32)
        .unwrap_or(image.levels.last().unwrap());
    let box_filter = mip.width > 64 || mip.height > 32;
    let mut coefficients = [[0.; 4]; 9];
    for y in 0..32 {
        let t0 = y as f32 / 32. * std::f32::consts::PI;
        let t1 = (y + 1) as f32 / 32. * std::f32::consts::PI;
        let theta = (t0 + t1) * 0.5;
        let omega = (t0.cos() - t1.cos()) * std::f32::consts::TAU / 64.;
        for x in 0..64 {
            let phi = ((x as f32 + 0.5) / 64. - 0.5) * std::f32::consts::TAU;
            let n = Vec3::new(
                theta.sin() * phi.cos(),
                theta.cos(),
                theta.sin() * phi.sin(),
            );
            let color = if box_filter {
                let w = mip.width as usize;
                let h = mip.height as usize;
                let sy0 = y as usize * h / 32;
                let sy1 = ((y as usize + 1) * h / 32).max(sy0 + 1).min(h);
                let sx0 = x as usize * w / 64;
                let sx1 = ((x as usize + 1) * w / 64).max(sx0 + 1).min(w);
                let mut sum = Vec3::ZERO;
                let mut count = 0u32;
                for sy in sy0..sy1 {
                    let row_off = sy * w;
                    for sx in sx0..sx1 {
                        let pixel = (row_off + sx) * 4;
                        sum += Vec3::new(
                            super::texture::srgb_to_linear(mip.rgba[pixel]),
                            super::texture::srgb_to_linear(mip.rgba[pixel + 1]),
                            super::texture::srgb_to_linear(mip.rgba[pixel + 2]),
                        );
                        count += 1;
                    }
                }
                sum / count.max(1) as f32
            } else {
                let pixel = (((y * mip.height / 32) * mip.width + x * mip.width / 64) * 4) as usize;
                Vec3::from_array(std::array::from_fn(|c| {
                    super::texture::srgb_to_linear(mip.rgba[pixel + c])
                }))
            };
            for (i, weight) in basis(n).into_iter().enumerate() {
                let convolution = if i == 0 {
                    1.
                } else if i < 4 {
                    2. / 3.
                } else {
                    0.25
                };
                for c in 0..3 {
                    coefficients[i][c] += color[c] * weight * omega * convolution;
                }
            }
        }
    }
    ImageLighting {
        coefficients,
        max_mip: image.mip_count.saturating_sub(1) as f32,
        equirectangular,
        prefiltered_ggx: false,
        rgbm_range: 0.0,
    }
}

/// Integrate 64x32 solid-angle cells directly from linear floating-point HDR radiance,
/// preserving high dynamic range sun intensities (> 1.0) without sRGB clamping.
#[cfg(any(target_arch = "wasm32", feature = "native", test))]
pub(super) fn analyze_hdr(
    hdr: &engine_assets::hdr::HdrImage,
    max_mip: f32,
    rgbm_range: f32,
) -> ImageLighting {
    let equirectangular = hdr.width == hdr.height * 2 && hdr.height >= 2;
    if !equirectangular {
        return ImageLighting {
            coefficients: [[0.; 4]; 9],
            max_mip,
            equirectangular: false,
            prefiltered_ggx: false,
            rgbm_range: 0.0,
        };
    }
    let w = hdr.width as usize;
    let h = hdr.height as usize;
    let mut coefficients = [[0.; 4]; 9];
    for y in 0..32usize {
        let t0 = y as f32 / 32. * std::f32::consts::PI;
        let t1 = (y + 1) as f32 / 32. * std::f32::consts::PI;
        let theta = (t0 + t1) * 0.5;
        let omega = (t0.cos() - t1.cos()) * std::f32::consts::TAU / 64.;
        let sy0 = y * h / 32;
        let sy1 = ((y + 1) * h / 32).max(sy0 + 1).min(h);
        for x in 0..64usize {
            let phi = ((x as f32 + 0.5) / 64. - 0.5) * std::f32::consts::TAU;
            let n = Vec3::new(
                theta.sin() * phi.cos(),
                theta.cos(),
                theta.sin() * phi.sin(),
            );
            let sx0 = x * w / 64;
            let sx1 = ((x + 1) * w / 64).max(sx0 + 1).min(w);
            let mut color = Vec3::ZERO;
            let mut count = 0.0f32;
            for sy in sy0..sy1 {
                for sx in sx0..sx1 {
                    let px = hdr.rgb[sy * w + sx];
                    color += Vec3::new(
                        if px[0].is_finite() && px[0] > 0.0 {
                            px[0]
                        } else {
                            0.0
                        },
                        if px[1].is_finite() && px[1] > 0.0 {
                            px[1]
                        } else {
                            0.0
                        },
                        if px[2].is_finite() && px[2] > 0.0 {
                            px[2]
                        } else {
                            0.0
                        },
                    );
                    count += 1.0;
                }
            }
            color /= count.max(1.0);
            for (i, weight) in basis(n).into_iter().enumerate() {
                let convolution = if i == 0 {
                    1.
                } else if i < 4 {
                    2. / 3.
                } else {
                    0.25
                };
                for c in 0..3 {
                    coefficients[i][c] += color[c] * weight * omega * convolution;
                }
            }
        }
    }
    ImageLighting {
        coefficients,
        max_mip,
        equirectangular: true,
        prefiltered_ggx: true,
        rgbm_range,
    }
}
#[derive(Clone, Copy)]
pub(super) struct Selection<'a> {
    pub entity: &'a str,
    pub texture: &'a str,
    pub intensity: f32,
    pub rotation: f32,
}
#[derive(Clone, Copy)]
pub(super) struct Probe<'a> {
    source: Selection<'a>,
    center: Vec3,
    radius: f32,
    priority: i16,
}
#[derive(Default)]
pub(super) struct Frame<'a> {
    global: Option<Selection<'a>>,
    probes: Vec<Probe<'a>>,
}
impl<'a> Frame<'a> {
    pub fn into_probes(self) -> Vec<Probe<'a>> {
        self.probes
    }
    #[inline]
    pub fn has_probes(&self) -> bool {
        !self.probes.is_empty()
    }
}
pub(super) fn frame(entities: &[RenderEntity]) -> Result<Frame<'_>, String> {
    frame_with_probes(entities, Vec::new())
}
pub(super) fn frame_with_probes<'a>(
    entities: &'a [RenderEntity],
    mut probes: Vec<Probe<'a>>,
) -> Result<Frame<'a>, String> {
    let mut global = None;
    probes.clear();
    for e in entities {
        if let Some(v) = &e.environment_lighting {
            v.validate()?;
            if e.active && v.enabled {
                if global.is_some() {
                    return Err("At most one active environment is supported".into());
                }
                global = Some(Selection {
                    entity: &e.id,
                    texture: &v.texture,
                    intensity: v.intensity,
                    rotation: v.rotation,
                });
            }
        }
        if let Some(v) = &e.reflection_probe {
            v.validate()?;
            let center = super::transform::entity_matrix(e).transform_point3(Vec3::ZERO);
            if !center.is_finite() {
                return Err("Probe center must be finite".into());
            }
            if e.active && v.enabled {
                probes.push(Probe {
                    source: Selection {
                        entity: &e.id,
                        texture: &v.texture,
                        intensity: v.intensity,
                        rotation: v.rotation,
                    },
                    center,
                    radius: v.radius,
                    priority: v.priority,
                });
            }
        }
        if let Some(v) = &e.lightmap {
            v.validate()?;
            if e.mesh_id.is_none()
                && e.terrain.is_none()
                && !["box", "sphere", "capsule", "cylinder", "ring"].contains(&e.kind.as_str())
            {
                return Err("Lightmap requires3D geometry".into());
            }
            if v.transform.tex_coord == 1 && e.mesh_id.is_none() {
                return Err("Generated lightmap geometry only has UV0".into());
            }
        }
    }
    if probes.len() > engine_model::MAX_REFLECTION_PROBES {
        return Err("At most eight active reflection probes are supported".into());
    }
    Ok(Frame { global, probes })
}
impl<'a> Frame<'a> {
    pub fn select(&self, position: Vec3) -> Option<Selection<'a>> {
        self.probes
            .iter()
            .filter(|p| p.center.distance_squared(position) <= p.radius * p.radius)
            .min_by(|a, b| {
                b.priority
                    .cmp(&a.priority)
                    .then_with(|| {
                        a.center
                            .distance_squared(position)
                            .total_cmp(&b.center.distance_squared(position))
                    })
                    .then_with(|| a.source.entity.cmp(b.source.entity))
            })
            .map(|p| p.source)
            .or(self.global)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn irradiance(image: &ImageLighting, n: Vec3) -> Vec3 {
        basis(n)
            .into_iter()
            .enumerate()
            .fold(Vec3::ZERO, |sum, (i, w)| {
                sum + Vec3::from_array(image.coefficients[i][..3].try_into().unwrap()) * w
            })
    }
    #[test]
    fn constant_images_integrate_in_linear_light_at_small_and_large_sizes() {
        for (w, h) in [(4, 2), (64, 32)] {
            let image = super::super::texture::from_rgba(
                w,
                h,
                [128, 128, 128, 255].repeat((w * h) as usize),
            );
            let analyzed = analyze(&image);
            assert!(analyzed.equirectangular);
            for direction in [Vec3::X, Vec3::Y, Vec3::Z, Vec3::NEG_Y] {
                let color = irradiance(&analyzed, direction);
                assert!((color.x - 0.21586).abs() < 0.001, "{w}x{h} {color:?}");
            }
        }
    }
    #[test]
    fn base_only_equirectangular_analysis_matches_cpu_mip_chain() {
        let (w, h) = (128u32, 64u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                // Put a bright sun patch in one small region so point-sampling would alias.
                let sun = (20..24).contains(&x) && (10..14).contains(&y);
                let px = if sun {
                    [255, 240, 200, 255]
                } else {
                    [40, 80, 140, 255]
                };
                rgba[idx..idx + 4].copy_from_slice(&px);
            }
        }
        let cpu_mips = super::super::texture::from_rgba(w, h, rgba.clone());
        let base_only = super::super::texture::from_rgba_base_only(w, h, rgba);
        assert!(base_only.needs_gpu_mipmaps());
        let a = analyze(&cpu_mips);
        let b = analyze(&base_only);
        assert!(a.equirectangular && b.equirectangular);
        assert_eq!(a.max_mip, b.max_mip);
        for direction in [Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y, Vec3::Z] {
            let ca = irradiance(&a, direction);
            let cb = irradiance(&b, direction);
            assert!(
                (ca - cb).abs().max_element() < 0.005,
                "base-only SH irradiance diverged for {direction:?}: cpu={ca:?}, base_only={cb:?}"
            );
        }
    }
    fn entity(id: &str, components: serde_json::Value) -> RenderEntity {
        serde_json::from_value(json!({"id":id,"label":"probe","kind":"none","translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"color":[1,1,1],"role":"object","active":true,"reflection_probe":components})).unwrap()
    }
    #[test]
    fn probe_priority_distance_uuid_and_capacity_are_explicit() {
        let source = json!({"texture":"a".repeat(64),"radius":5});
        let mut a = entity("a", source.clone());
        let b = entity("b", source);
        assert_eq!(
            frame(&[b.clone(), a.clone()])
                .unwrap()
                .select(Vec3::ZERO)
                .unwrap()
                .entity,
            "a"
        );
        a.translation = [1., 0., 0.];
        assert_eq!(
            frame(&[a.clone(), b.clone()])
                .unwrap()
                .select(Vec3::ZERO)
                .unwrap()
                .entity,
            "b"
        );
        a.reflection_probe.as_mut().unwrap().priority = 1;
        assert_eq!(
            frame(&[a, b.clone()])
                .unwrap()
                .select(Vec3::ZERO)
                .unwrap()
                .entity,
            "a"
        );
        assert!(
            frame(std::slice::from_ref(&b))
                .unwrap()
                .select(Vec3::splat(20.))
                .is_none()
        );
        assert!(frame(&vec![b; 9]).is_err());
    }
    #[test]
    fn hdr_sh_integration_preserves_radiance_above_one() {
        let hdr = engine_assets::hdr::HdrImage {
            width: 32,
            height: 16,
            rgb: vec![[10.0, 5.0, 2.5]; 32 * 16],
        };
        let analyzed = analyze_hdr(&hdr, 5.0, 0.0);
        assert!(analyzed.equirectangular);
        assert!(analyzed.prefiltered_ggx);
        for direction in [Vec3::X, Vec3::Y, Vec3::Z, Vec3::NEG_Y] {
            let color = irradiance(&analyzed, direction);
            assert!(
                (color.x - 10.0).abs() < 0.05
                    && (color.y - 5.0).abs() < 0.05
                    && (color.z - 2.5).abs() < 0.05,
                "HDR SH irradiance should preserve >1.0 radiance, got {color:?}"
            );
        }
    }
}
