//! Deterministic Split-Sum GGX Image-Based Lighting (IBL) precomputation:
//! - 2D Split-Sum GGX BRDF integration LUT (`Rgba8Unorm`: `[scale, bias, 0, 255]`)
//! - Importance-sampled GGX roughness-prefiltered equirectangular mip chains
//! - RGBM fallback packing for adapters without `Rgba16Float` texture filtering

use engine_assets::hdr::{HdrImage, f32_to_f16_bits};
use glam::Vec3;
use std::f32::consts::{PI, TAU};

/// Default side length for the 2D Split-Sum GGX BRDF integration LUT.
pub const BRDF_LUT_SIZE: u32 = 64;
const BRDF_LUT_SAMPLES: u32 = 64;
const MAX_F16_FINITE: f32 = 65504.0;
const PARALLEL_PREFILTER_PIXELS: usize = 4096;

/// One roughness-prefiltered equirectangular mip level in linear floating-point RGB.
#[derive(Clone, Debug)]
pub struct PrefilteredMip {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<[f32; 3]>,
}

/// Complete GGX importance-sampled equirectangular mip chain (`mip 0` = mirror sharp,
/// `mip max_mip` = fully rough diffuse-like lobe).
#[derive(Clone, Debug)]
pub struct PrefilteredEnvironment {
    pub levels: Vec<PrefilteredMip>,
}

impl PrefilteredEnvironment {
    pub fn max_mip(&self) -> f32 {
        self.levels.len().saturating_sub(1) as f32
    }

    /// Maximum finite positive RGB radiance across the base mip level.
    pub fn peak_radiance(&self) -> f32 {
        let mut peak = 0.0f32;
        if let Some(base) = self.levels.first() {
            for &[r, g, b] in &base.rgb {
                if r.is_finite() {
                    peak = peak.max(r);
                }
                if g.is_finite() {
                    peak = peak.max(g);
                }
                if b.is_finite() {
                    peak = peak.max(b);
                }
            }
        }
        peak
    }

    /// Pack all prefiltered mip levels into little-endian `Rgba16Float` byte slices.
    pub fn to_rgba16f_mips(&self) -> Vec<(u32, u32, Vec<u8>)> {
        let alpha_one = f32_to_f16_bits(1.0).to_le_bytes();
        self.levels
            .iter()
            .map(|mip| {
                let mut bytes = Vec::with_capacity(mip.rgb.len() * 8);
                for &[r, g, b] in &mip.rgb {
                    bytes.extend_from_slice(&f32_to_f16_bits(clamp_f16(r)).to_le_bytes());
                    bytes.extend_from_slice(&f32_to_f16_bits(clamp_f16(g)).to_le_bytes());
                    bytes.extend_from_slice(&f32_to_f16_bits(clamp_f16(b)).to_le_bytes());
                    bytes.extend_from_slice(&alpha_one);
                }
                (mip.width, mip.height, bytes)
            })
            .collect()
    }

    /// Pack all prefiltered mip levels into linear `Rgba8Unorm` RGBM bytes for restricted
    /// adapters lacking `Rgba16Float` filtering (`rgb_hdr = texel.rgb * (texel.a * range)`).
    pub fn to_rgbm_rgba8_mips(&self, range: f32) -> Vec<(u32, u32, Vec<u8>)> {
        let safe_range = if range.is_finite() && range > 0.0 {
            range
        } else {
            1.0
        };
        let inv_range = 1.0 / safe_range;
        self.levels
            .iter()
            .map(|mip| {
                let mut bytes = Vec::with_capacity(mip.rgb.len() * 4);
                for &[r, g, b] in &mip.rgb {
                    let sr = if r.is_finite() && r > 0.0 { r } else { 0.0 };
                    let sg = if g.is_finite() && g > 0.0 { g } else { 0.0 };
                    let sb = if b.is_finite() && b > 0.0 { b } else { 0.0 };
                    let max_c = sr.max(sg).max(sb);
                    if max_c <= 0.0 {
                        bytes.extend_from_slice(&[0, 0, 0, 0]);
                        continue;
                    }
                    let m = (max_c * inv_range).clamp(0.0, 1.0);
                    let m_byte = (m * 255.0).ceil().clamp(1.0, 255.0) as u8;
                    let denom = (f32::from(m_byte) / 255.0) * safe_range;
                    let inv_denom = 1.0 / denom;
                    let rb = ((sr * inv_denom).clamp(0.0, 1.0) * 255.0).round() as u8;
                    let gb = ((sg * inv_denom).clamp(0.0, 1.0) * 255.0).round() as u8;
                    let bb = ((sb * inv_denom).clamp(0.0, 1.0) * 255.0).round() as u8;
                    bytes.extend_from_slice(&[rb, gb, bb, m_byte]);
                }
                (mip.width, mip.height, bytes)
            })
            .collect()
    }
}

#[inline]
fn clamp_f16(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 {
        v.min(MAX_F16_FINITE)
    } else {
        0.0
    }
}

#[inline]
fn radical_inverse_vdc(mut bits: u32) -> f32 {
    bits = bits.rotate_right(16);
    bits = ((bits & 0x5555_5555) << 1) | ((bits & 0xaaaa_aaaa) >> 1);
    bits = ((bits & 0x3333_3333) << 2) | ((bits & 0xcccc_cccc) >> 2);
    bits = ((bits & 0x0f0f_0f0f) << 4) | ((bits & 0xf0f0_f0f0) >> 4);
    bits = ((bits & 0x00ff_00ff) << 8) | ((bits & 0xff00_ff00) >> 8);
    (bits as f32) * 2.328_306_4e-10
}

#[inline]
fn hammersley(i: u32, n: u32) -> (f32, f32) {
    let inv_n = 1.0 / n as f32;
    (
        (i as f32 + 0.5) * inv_n,
        (radical_inverse_vdc(i) + 0.5 * inv_n).min(0.999_99),
    )
}

#[inline]
fn importance_sample_ggx_local(u1: f32, u2: f32, roughness: f32) -> Vec3 {
    let a = roughness * roughness;
    let a2 = a * a;
    let phi = TAU * u1;
    let cos_theta = ((1.0 - u2) / (1.0 + (a2 - 1.0) * u2)).max(0.0).sqrt();
    let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
    Vec3::new(phi.cos() * sin_theta, phi.sin() * sin_theta, cos_theta)
}

#[inline]
fn geometry_schlick_ggx_ibl(ndotx: f32, k: f32) -> f32 {
    ndotx / (ndotx * (1.0 - k) + k).max(1e-6)
}

#[inline]
fn geometry_smith_ibl(ndotv: f32, ndotl: f32, roughness: f32) -> f32 {
    let a = roughness * roughness;
    let k = a * 0.5;
    geometry_schlick_ggx_ibl(ndotv, k) * geometry_schlick_ggx_ibl(ndotl, k)
}

/// Deterministically precompute the 2D Split-Sum GGX BRDF integration LUT (`NoV` x `roughness`)
/// packed into `Rgba8Unorm` (`[scale, bias, 0, 255]`) for full WebGPU + WebGL2 portability.
pub fn generate_brdf_lut_rgba8(size: u32) -> Vec<u8> {
    let side = size.max(2) as usize;
    let mut out = vec![0u8; side * side * 4];
    for y in 0..side {
        let roughness = ((y as f32 + 0.5) / side as f32).clamp(0.02, 1.0);
        for x in 0..side {
            let ndotv = ((x as f32 + 0.5) / side as f32).clamp(0.001, 1.0);
            let v = Vec3::new((1.0 - ndotv * ndotv).max(0.0).sqrt(), 0.0, ndotv);
            let mut scale = 0.0f32;
            let mut bias = 0.0f32;
            for i in 0..BRDF_LUT_SAMPLES {
                let (u1, u2) = hammersley(i, BRDF_LUT_SAMPLES);
                let h = importance_sample_ggx_local(u1, u2, roughness);
                let l = (2.0 * v.dot(h) * h - v).normalize_or_zero();
                let ndotl = l.z.max(0.0);
                let ndoth = h.z.max(0.0);
                let vdoth = v.dot(h).max(0.0);
                if ndotl > 0.0 {
                    let g = geometry_smith_ibl(ndotv, ndotl, roughness);
                    let g_vis = (g * vdoth) / (ndoth * ndotv).max(1e-6);
                    let omt = 1.0 - vdoth;
                    let omt2 = omt * omt;
                    let fc = omt2 * omt2 * omt;
                    scale += (1.0 - fc) * g_vis;
                    bias += fc * g_vis;
                }
            }
            let inv_n = 1.0 / BRDF_LUT_SAMPLES as f32;
            let s = (scale * inv_n).clamp(0.0, 1.0);
            let b = (bias * inv_n).clamp(0.0, 1.0);
            let idx = (y * side + x) * 4;
            out[idx] = (s * 255.0).round() as u8;
            out[idx + 1] = (b * 255.0).round() as u8;
            out[idx + 2] = 0;
            out[idx + 3] = 255;
        }
    }
    out
}

/// Process-wide cached `BRDF_LUT_SIZE x BRDF_LUT_SIZE` Split-Sum BRDF LUT bytes.
#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub(crate) fn cached_brdf_lut_rgba8() -> &'static [u8] {
    static LUT: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    LUT.get_or_init(|| generate_brdf_lut_rgba8(BRDF_LUT_SIZE))
}

#[inline]
fn equirect_uv_to_dir(u: f32, v: f32) -> Vec3 {
    let theta = v * PI;
    let phi = (u - 0.5) * TAU;
    let sin_t = theta.sin();
    Vec3::new(sin_t * phi.cos(), theta.cos(), sin_t * phi.sin())
}

#[inline]
fn dir_to_equirect_uv(dir: Vec3) -> (f32, f32) {
    let u = dir.z.atan2(dir.x) * (1.0 / TAU) + 0.5;
    let v = dir.y.clamp(-1.0, 1.0).acos() * (1.0 / PI);
    (u, v)
}

fn build_linear_pyramid(base: &HdrImage) -> Vec<PrefilteredMip> {
    let max_dim = base.width.max(base.height).max(1);
    let mut levels = Vec::with_capacity(max_dim.ilog2() as usize + 1);
    levels.push(PrefilteredMip {
        width: base.width,
        height: base.height,
        rgb: base.rgb.clone(),
    });
    while levels.last().unwrap().width > 1 || levels.last().unwrap().height > 1 {
        let prev = levels.last().unwrap();
        let pw = prev.width as usize;
        let ph = prev.height as usize;
        let w = (prev.width / 2).max(1) as usize;
        let h = (prev.height / 2).max(1) as usize;
        let mut rgb = vec![[0.0f32; 3]; w * h];
        for y in 0..h {
            let py0 = (y * 2).min(ph - 1);
            let py1 = (y * 2 + 1).min(ph - 1);
            for x in 0..w {
                let px0 = (x * 2).min(pw - 1);
                let px1 = (x * 2 + 1).min(pw - 1);
                let a = prev.rgb[py0 * pw + px0];
                let b = prev.rgb[py0 * pw + px1];
                let c = prev.rgb[py1 * pw + px0];
                let d = prev.rgb[py1 * pw + px1];
                rgb[y * w + x] = [
                    (a[0] + b[0] + c[0] + d[0]) * 0.25,
                    (a[1] + b[1] + c[1] + d[1]) * 0.25,
                    (a[2] + b[2] + c[2] + d[2]) * 0.25,
                ];
            }
        }
        levels.push(PrefilteredMip {
            width: w as u32,
            height: h as u32,
            rgb,
        });
    }
    levels
}

#[inline]
fn sample_bilinear(mip: &PrefilteredMip, u: f32, v: f32) -> Vec3 {
    let w = mip.width as usize;
    let h = mip.height as usize;
    let u_wrap = u.rem_euclid(1.0);
    let v_clamp = v.clamp(0.0, 1.0);
    let fx = u_wrap * w as f32 - 0.5;
    let fy = (v_clamp * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
    let x0 = (fx.floor() as isize).rem_euclid(w as isize) as usize;
    let x1 = (x0 + 1) % w;
    let y0 = (fy.floor() as usize).min(h - 1);
    let y1 = (y0 + 1).min(h - 1);
    let tx = fx - fx.floor();
    let ty = fy - fy.floor();

    let c00 = Vec3::from_array(mip.rgb[y0 * w + x0]);
    let c10 = Vec3::from_array(mip.rgb[y0 * w + x1]);
    let c01 = Vec3::from_array(mip.rgb[y1 * w + x0]);
    let c11 = Vec3::from_array(mip.rgb[y1 * w + x1]);
    let top = c00.lerp(c10, tx);
    let bot = c01.lerp(c11, tx);
    top.lerp(bot, ty)
}

#[inline]
fn sample_pyramid_trilinear(pyramid: &[PrefilteredMip], u: f32, v: f32, lod: f32) -> Vec3 {
    let max_idx = (pyramid.len() - 1) as f32;
    let clamped = lod.clamp(0.0, max_idx);
    let lo = clamped.floor() as usize;
    let hi = (lo + 1).min(pyramid.len() - 1);
    let frac = clamped - lo as f32;
    let a = sample_bilinear(&pyramid[lo], u, v);
    if lo == hi || frac <= 0.0001 {
        a
    } else {
        a.lerp(sample_bilinear(&pyramid[hi], u, v), frac)
    }
}

#[inline]
fn ggx_distribution(ndoth: f32, roughness: f32) -> f32 {
    let a = roughness * roughness;
    let a2 = a * a;
    let denom = ndoth * ndoth * (a2 - 1.0) + 1.0;
    a2 / (PI * denom * denom).max(1e-6)
}

fn convolve_ggx_band(
    pyramid: &[PrefilteredMip],
    dims: [usize; 2],
    roughness: f32,
    sample_count: u32,
    start_y: usize,
    dst_band: &mut [[f32; 3]],
) {
    let [w, h] = dims;
    let band_rows = dst_band.len() / w;
    let base_pixels = (pyramid[0].width as f32) * (pyramid[0].height as f32);
    let omega_p = (4.0 * PI) / base_pixels.max(1.0);
    let inv_samples = 1.0 / sample_count as f32;

    for row_offset in 0..band_rows {
        let y = start_y + row_offset;
        let v = (y as f32 + 0.5) / h as f32;
        let row_out = &mut dst_band[row_offset * w..(row_offset + 1) * w];
        for (x, slot) in row_out.iter_mut().enumerate() {
            let u = (x as f32 + 0.5) / w as f32;
            let n = equirect_uv_to_dir(u, v).normalize();
            let up = if n.y.abs() > 0.99 { Vec3::X } else { Vec3::Y };
            let tangent = up.cross(n).normalize();
            let bitangent = n.cross(tangent);

            let mut acc = Vec3::ZERO;
            let mut total_weight = 0.0f32;
            for i in 0..sample_count {
                let (u1, u2) = hammersley(i, sample_count);
                let h_local = importance_sample_ggx_local(u1, u2, roughness);
                let half_vec =
                    (tangent * h_local.x + bitangent * h_local.y + n * h_local.z).normalize();
                let l = (2.0 * n.dot(half_vec) * half_vec - n).normalize();
                let ndotl = n.dot(l);
                if ndotl > 0.0 {
                    let ndoth = n.dot(half_vec).max(0.0);
                    let d = ggx_distribution(ndoth, roughness);
                    // Since V == N, vdoth == ndoth, so pdf = D * ndoth / (4 * ndoth) = D / 4.
                    let pdf = (d * 0.25).max(1e-5);
                    let omega_s = inv_samples / pdf;
                    let mip_level = (0.5 * (omega_s / omega_p).max(1.0).log2()).max(0.0);
                    let (su, sv) = dir_to_equirect_uv(l);
                    let sample = sample_pyramid_trilinear(pyramid, su, sv, mip_level);
                    acc += sample * ndotl;
                    total_weight += ndotl;
                }
            }
            let out_rgb = if total_weight > 1e-6 {
                acc / total_weight
            } else {
                sample_bilinear(&pyramid[0], u, v)
            };
            *slot = out_rgb.to_array();
        }
    }
}

fn sphere_mean_radiance(hdr: &HdrImage) -> [f32; 3] {
    let w = hdr.width as usize;
    let h = hdr.height as usize;
    let mut sum = [0.0f64; 3];
    let mut total_omega = 0.0f64;
    for y in 0..h {
        let t0 = y as f64 / h as f64 * std::f64::consts::PI;
        let t1 = (y + 1) as f64 / h as f64 * std::f64::consts::PI;
        let row_omega = (t0.cos() - t1.cos()).max(0.0);
        for x in 0..w {
            let px = hdr.rgb[y * w + x];
            for c in 0..3 {
                if px[c].is_finite() && px[c] > 0.0 {
                    sum[c] += f64::from(px[c]) * row_omega;
                }
            }
            total_omega += row_omega;
        }
    }
    if total_omega > 0.0 {
        [
            (sum[0] / total_omega) as f32,
            (sum[1] / total_omega) as f32,
            (sum[2] / total_omega) as f32,
        ]
    } else {
        [0.0; 3]
    }
}

/// Pre-convolve an equirectangular HDR image into a roughness-prefiltered GGX mip chain.
///
/// Mip 0 keeps the exact mirror-sharp input; each subsequent mip `m in 1..=max_mip` is
/// importance-sampled with GGX roughness `m / max_mip` using deterministic Hammersley points.
/// The terminal `1x1` mip stores the isotropic solid-angle-weighted spherical mean.
pub fn prefilter_ggx_equirect(hdr: &HdrImage) -> PrefilteredEnvironment {
    let pyramid = build_linear_pyramid(hdr);
    let level_count = pyramid.len();
    if level_count <= 1 {
        return PrefilteredEnvironment { levels: pyramid };
    }
    let max_mip = (level_count - 1) as f32;
    let use_pool = crate::parallel::worker_count() > 1;
    let mut levels = Vec::with_capacity(level_count);
    // Mip 0 retains crisp mirror reflections without pre-blur.
    levels.push(pyramid[0].clone());

    for (mip_idx, target) in pyramid.iter().enumerate().skip(1) {
        let w = target.width as usize;
        let h = target.height as usize;
        if w == 1 && h == 1 {
            levels.push(PrefilteredMip {
                width: 1,
                height: 1,
                rgb: vec![sphere_mean_radiance(hdr)],
            });
            continue;
        }
        let roughness = (mip_idx as f32 / max_mip).clamp(0.02, 1.0);
        let sample_count = if w * h <= 32_768 { 64 } else { 32 };
        let mut rgb = vec![[0.0f32; 3]; w * h];
        if use_pool && w * h >= PARALLEL_PREFILTER_PIXELS && h >= 8 {
            let min_rows = (2048 / w.max(1)).clamp(2, 16);
            let row_bytes = w * std::mem::size_of::<[f32; 3]>();
            crate::parallel::for_each_row_band_mut(
                bytemuck::cast_slice_mut(&mut rgb),
                h,
                row_bytes,
                min_rows,
                |start_y, band_bytes| {
                    let band: &mut [[f32; 3]] = bytemuck::cast_slice_mut(band_bytes);
                    convolve_ggx_band(&pyramid, [w, h], roughness, sample_count, start_y, band);
                },
            );
        } else {
            convolve_ggx_band(&pyramid, [w, h], roughness, sample_count, 0, &mut rgb);
        }
        levels.push(PrefilteredMip {
            width: target.width,
            height: target.height,
            rgb,
        });
    }
    PrefilteredEnvironment { levels }
}

/// Linearize an 8-bit sRGB equirectangular RGBA buffer and build a GGX prefiltered mip chain.
pub fn prefilter_ggx_equirect_rgba8(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<PrefilteredEnvironment, String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "Equirectangular dimensions overflow".to_string())?;
    if rgba.len() != expected || width == 0 || height == 0 {
        return Err("Invalid RGBA buffer length for equirectangular GGX prefilter".into());
    }
    let to_linear = |c: u8| -> f32 {
        let x = f32::from(c) / 255.0;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    let mut rgb = Vec::with_capacity((width * height) as usize);
    for px in rgba.as_chunks::<4>().0 {
        rgb.push([to_linear(px[0]), to_linear(px[1]), to_linear(px[2])]);
    }
    Ok(prefilter_ggx_equirect(&HdrImage { width, height, rgb }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brdf_lut_has_grazing_fresnel_bias_and_conserves_energy() {
        let size = 32u32;
        let lut_a = generate_brdf_lut_rgba8(size);
        let lut_b = generate_brdf_lut_rgba8(size);
        assert_eq!(lut_a, lut_b, "BRDF LUT generation must be deterministic");
        assert_eq!(lut_a.len(), (size * size * 4) as usize);

        let sample = |x: u32, y: u32| -> (f32, f32) {
            let idx = ((y * size + x) * 4) as usize;
            assert_eq!(lut_a[idx + 2], 0);
            assert_eq!(lut_a[idx + 3], 255);
            (
                f32::from(lut_a[idx]) / 255.0,
                f32::from(lut_a[idx + 1]) / 255.0,
            )
        };

        for y in 0..size {
            for x in 0..size {
                let (scale, bias) = sample(x, y);
                assert!(
                    scale + bias <= 1.05,
                    "energy conservation violated at ({x},{y}): scale={scale}, bias={bias}"
                );
            }
        }

        // Smooth straight-on (NoV near 1, roughness near 0): high scale, low bias.
        let (front_scale, front_bias) = sample(size - 1, 0);
        assert!(
            front_scale > 0.90 && front_bias < 0.05,
            "smooth front-on expected scale>0.90 & bias<0.05, got ({front_scale}, {front_bias})"
        );

        // Smooth grazing (NoV near 0, roughness near 0): elevated Fresnel bias.
        let (grazing_scale, grazing_bias) = sample(0, 0);
        assert!(
            grazing_bias > front_bias + 0.45 && grazing_scale < front_scale,
            "smooth grazing expected strong Fresnel bias: grazing=({grazing_scale},{grazing_bias}), front=({front_scale},{front_bias})"
        );
    }

    #[test]
    fn ggx_prefilter_conserves_constant_energy_and_blurs_monotonically() {
        // 1. Constant HDR radiance must stay energy-conserving across every mip.
        let constant = HdrImage {
            width: 32,
            height: 16,
            rgb: vec![[6.0, 3.0, 1.5]; 32 * 16],
        };
        let prefiltered_const = prefilter_ggx_equirect(&constant);
        assert_eq!(prefiltered_const.levels.len(), 6);
        for (mip_idx, mip) in prefiltered_const.levels.iter().enumerate() {
            for px in &mip.rgb {
                assert!(
                    (px[0] - 6.0).abs() < 0.05
                        && (px[1] - 3.0).abs() < 0.05
                        && (px[2] - 1.5).abs() < 0.05,
                    "constant HDR energy drifted at mip {mip_idx}: {px:?}"
                );
            }
        }

        // 2. Bright HDR polar sun cap on dark sky: mip 0 is sharpest (highest peak & variance),
        // higher mips smooth monotonically down to the isotropic 1x1 spherical mean.
        let w = 64u32;
        let h = 32u32;
        let mut sky = vec![[0.05f32, 0.05, 0.1]; (w * h) as usize];
        for y in 0..6 {
            for x in 0..w {
                sky[(y * w + x) as usize] = [40.0, 32.0, 20.0];
            }
        }
        let sun_hdr = HdrImage {
            width: w,
            height: h,
            rgb: sky,
        };
        let prefiltered_sun = prefilter_ggx_equirect(&sun_hdr);
        let peaks: Vec<f32> = prefiltered_sun
            .levels
            .iter()
            .map(|mip| mip.rgb.iter().map(|c| c[0]).fold(0.0f32, f32::max))
            .collect();
        let variances: Vec<f32> = prefiltered_sun
            .levels
            .iter()
            .map(|mip| {
                let n = mip.rgb.len() as f32;
                let mean = mip.rgb.iter().map(|c| c[0]).sum::<f32>() / n;
                mip.rgb
                    .iter()
                    .map(|c| {
                        let d = c[0] - mean;
                        d * d
                    })
                    .sum::<f32>()
                    / n
            })
            .collect();
        assert!(
            (peaks[0] - 40.0).abs() < 1e-3,
            "mip 0 must preserve exact crisp sun peak: {}",
            peaks[0]
        );
        // Across every directional multi-row mip (64x32 -> 32x16 -> 16x8 -> 8x4 -> 4x2),
        // peak radiance and spatial variance decrease monotonically with roughness.
        for i in 1..(peaks.len() - 2) {
            assert!(
                peaks[i] < peaks[i - 1] + 0.05,
                "prefiltered peaks must decrease monotonically across directional mips: {peaks:?}"
            );
            assert!(
                variances[i] <= variances[i - 1] + 1e-3,
                "prefiltered spatial variance must decrease monotonically: {variances:?}"
            );
        }
        let mean_1x1 = prefiltered_sun.levels.last().unwrap().rgb[0][0];
        let expected_mean = sphere_mean_radiance(&sun_hdr)[0];
        assert!(
            (mean_1x1 - expected_mean).abs() < 1e-4 && mean_1x1 > 1.0 && mean_1x1 < peaks[0] * 0.25,
            "1x1 mip must match isotropic spherical mean: got {mean_1x1}, expected {expected_mean}"
        );

        // RGBM round-trip check
        let range = prefiltered_sun.peak_radiance().clamp(1.0, 1024.0);
        let rgbm = prefiltered_sun.to_rgbm_rgba8_mips(range);
        let (_, _, ref base_bytes) = rgbm[0];
        let sun_idx = ((2 * w + 10) * 4) as usize;
        let decoded_r = (f32::from(base_bytes[sun_idx]) / 255.0)
            * (f32::from(base_bytes[sun_idx + 3]) / 255.0)
            * range;
        assert!(
            (decoded_r - 40.0).abs() < 0.5,
            "RGBM encode/decode must preserve HDR radiance: got {decoded_r}"
        );
    }

    #[test]
    fn arena_wgsl_with_ibl_translucency_transmission_translates_to_webgl2_glsl_es_300() {
        let default = engine_assets::default_surface_program_wgsl();
        const FALLBACKS: &str = concat!(
            "@group(2) @binding(12) var _engine_program_texture_0: texture_2d<f32>;\n",
            "@group(2) @binding(13) var _engine_program_sampler_0: sampler;\n",
            "@group(2) @binding(14) var _engine_program_texture_1: texture_2d<f32>;\n",
            "@group(2) @binding(15) var _engine_program_sampler_1: sampler;\n",
            "@group(2) @binding(16) var _engine_program_texture_2: texture_2d<f32>;\n",
            "@group(2) @binding(17) var _engine_program_sampler_2: sampler;\n",
            "@group(2) @binding(18) var _engine_program_texture_3: texture_2d<f32>;\n",
            "@group(2) @binding(19) var _engine_program_sampler_3: sampler;\n",
            "fn _engine_finite(value:f32, fallback:f32, low:f32, high:f32)->f32 { return select(fallback,clamp(value,low,high),value==value && abs(value)<=1e20); }\n",
            "fn _engine_radiance_channel(value:f32)->f32 { return select(0.,clamp(value,0.,65504.),value==value); }\n",
            "fn _engine_radiance(value:vec3<f32>)->vec3<f32> { return vec3<f32>(_engine_radiance_channel(value.r),_engine_radiance_channel(value.g),_engine_radiance_channel(value.b)); }\n",
            "fn _engine_material(input:MaterialInput)->MaterialOutput { return material_default(input); }\n",
            include_str!("oit-output.wgsl"),
        );
        let mut source = include_str!("arena.wgsl").replace(
            "// ENGINE_MATERIAL_PROGRAM",
            &format!("{default}\n{FALLBACKS}"),
        );
        source.push_str(include_str!("toon.wgsl"));
        source.push('\n');
        source.push_str(include_str!("outline_prepass.wgsl"));

        let module = naga::front::wgsl::parse_str(&source)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .expect("arena.wgsl must pass naga validation");

        for entry in &module.entry_points {
            let mut glsl = String::new();
            let options = naga::back::glsl::Options {
                version: naga::back::glsl::Version::Embedded {
                    version: 300,
                    is_webgl: true,
                },
                writer_flags: naga::back::glsl::WriterFlags::ADJUST_COORDINATE_SPACE,
                binding_map: Default::default(),
                zero_initialize_workgroup_memory: true,
            };
            let pipeline = naga::back::glsl::PipelineOptions {
                shader_stage: entry.stage,
                entry_point: entry.name.clone(),
                multiview: None,
            };
            let mut writer = naga::back::glsl::Writer::new(
                &mut glsl,
                &module,
                &info,
                &options,
                &pipeline,
                naga::proc::BoundsCheckPolicies::default(),
            )
            .expect("naga GLSL ES 300 writer init");
            writer.write().expect("naga GLSL ES 300 translation");
            assert!(
                !glsl.is_empty(),
                "GLSL ES 300 output for {} must be non-empty",
                entry.name
            );
        }
    }

    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    mod gpu_tests {
        use crate::SceneRenderer;
        use engine_assets::hdr::{HdrImage, encode_hdr_uncompressed};
        use engine_core::RenderEntity;
        use serde_json::json;

        fn sha256_hex(bytes: &[u8]) -> String {
            use sha2::Digest;
            let digest = sha2::Sha256::digest(bytes);
            let mut out = String::with_capacity(64);
            for byte in digest {
                out.push_str(&format!("{byte:02x}"));
            }
            out
        }

        fn luma_at(frame: &crate::CapturedFrame, x: usize, y: usize) -> f32 {
            let idx = (y * frame.width as usize + x) * 4;
            0.2126 * f32::from(frame.rgba[idx])
                + 0.7152 * f32::from(frame.rgba[idx + 1])
                + 0.0722 * f32::from(frame.rgba[idx + 2])
        }

        fn mean_sphere_luma(frame: &crate::CapturedFrame) -> f32 {
            let w = frame.width as usize;
            let h = frame.height as usize;
            let mut sum = 0.0f32;
            let mut count = 0.0f32;
            for y in (h / 2 - 14)..=(h / 2 + 14) {
                for x in (w / 2 - 14)..=(w / 2 + 14) {
                    sum += luma_at(frame, x, y);
                    count += 1.0;
                }
            }
            sum / count
        }

        fn make_sphere(
            material_features: Option<serde_json::Value>,
            color: [f32; 3],
            roughness: f32,
            metallic: f32,
        ) -> RenderEntity {
            let mut value = json!({
                "id": "w1700000-0000-4000-8000-000000000001",
                "label": "sphere",
                "kind": "sphere",
                "translation": [0.0, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.8, 1.8, 1.8],
                "color": color,
                "roughness": roughness,
                "metallic": metallic,
                "role": "object",
                "active": true
            });
            if let Some(features) = material_features {
                value["material_features"] = features;
            }
            serde_json::from_value(value).expect("valid sphere RenderEntity")
        }

        fn make_env_entity(texture_id: &str) -> RenderEntity {
            serde_json::from_value(json!({
                "id": "w1700000-0000-4000-8000-000000000002",
                "label": "hdr_env",
                "kind": "none",
                "translation": [0.0, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0],
                "color": [1.0, 1.0, 1.0],
                "role": "object",
                "active": true,
                "environment_lighting": {
                    "texture": texture_id,
                    "intensity": 1.0,
                    "rotation": 0.0,
                    "enabled": true
                }
            }))
            .expect("valid environment RenderEntity")
        }

        fn configure_renderer(
            renderer: &mut SceneRenderer,
            light_dir: [f32; 3],
            light_color: [f32; 3],
            ambient: [f32; 3],
            shadows: bool,
        ) {
            renderer.set_grid(false);
            renderer.set_gizmos(false);
            renderer
                .set_camera(
                    &json!({
                        "projection": "perspective",
                        "target": [0.0, 0.0, 0.0],
                        "yaw": 0.0,
                        "pitch": 0.0,
                        "distance": 4.2,
                        "ortho_height": 4.0,
                        "fov_y": std::f32::consts::FRAC_PI_4,
                        "near": 0.1,
                        "far": 100.0
                    })
                    .to_string(),
                )
                .unwrap();
            renderer
                .set_environment(
                    &json!({
                        "light_direction": light_dir,
                        "light_color": light_color,
                        "ambient": ambient,
                        "fog_color": [0.0, 0.0, 0.0],
                        "fog_density": 0.0,
                        "exposure": 1.0,
                        "shadows": shadows
                    })
                    .to_string(),
                )
                .unwrap();
        }

        #[test]
        fn wave17_hdr_radiance_environment_illuminates_metallic_sphere_brighter_than_ldr_on_gpu() {
            let mut renderer =
                pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
                    .expect("native offscreen renderer");
            // Zero directional & ambient light so 100% of illumination comes from the HDR IBL,
            // with exposure 0.25 so maximum LDR (1.0) stays mid-grey while HDR (> 1.0) shines brightly!
            configure_renderer(
                &mut renderer,
                [0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0],
                [0.0, 0.0, 0.0],
                false,
            );
            renderer
                .set_environment(&json!({ "exposure": 0.15 }).to_string())
                .unwrap();

            let ldr_hdr = HdrImage {
                width: 32,
                height: 16,
                rgb: vec![[1.0, 1.0, 1.0]; 32 * 16],
            };
            let bright_hdr = HdrImage {
                width: 32,
                height: 16,
                rgb: vec![[12.0, 10.0, 8.0]; 32 * 16],
            };
            let ldr_bytes = encode_hdr_uncompressed(&ldr_hdr);
            let bright_bytes = encode_hdr_uncompressed(&bright_hdr);
            let ldr_id = sha256_hex(&ldr_bytes);
            let bright_id = sha256_hex(&bright_bytes);

            renderer
                .admit_hdr_environment(&ldr_id, &ldr_bytes)
                .expect("admit LDR-range HDR env");
            renderer
                .admit_hdr_environment(&bright_id, &bright_bytes)
                .expect("admit high-radiance HDR env");

            let sphere = make_sphere(None, [0.95, 0.95, 0.95], 0.15, 1.0);
            renderer
                .draw_entities(&[make_env_entity(&ldr_id), sphere.clone()], &[])
                .unwrap();
            let frame_ldr = renderer.capture_rgba().unwrap();

            renderer
                .draw_entities(&[make_env_entity(&bright_id), sphere], &[])
                .unwrap();
            let frame_hdr = renderer.capture_rgba().unwrap();

            let luma_ldr = mean_sphere_luma(&frame_ldr);
            let luma_hdr = mean_sphere_luma(&frame_hdr);
            assert!(
                luma_hdr > luma_ldr + 70.0 && luma_hdr > 220.0,
                "HDR radiance (> 1.0) environment must reflect significantly brighter on metallic sphere than max LDR 1.0: ldr={luma_ldr:.2}, hdr={luma_hdr:.2}"
            );
        }

        #[test]
        fn wave17_backlit_translucency_brightens_shadow_side_and_stays_bit_exact_at_zero_on_gpu() {
            let mut renderer =
                pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
                    .expect("native offscreen renderer");
            // Camera sits on +Z looking at origin; light direction -Z points BEHIND the sphere!
            configure_renderer(
                &mut renderer,
                [0.0, 0.0, -1.0],
                [6.0, 5.5, 4.5],
                [0.05, 0.05, 0.06],
                true,
            );

            let base_sphere = make_sphere(None, [0.25, 0.85, 0.2], 0.6, 0.0);
            let zero_sphere = make_sphere(
                Some(json!({ "translucency": 0.0, "transmission": 0.0, "ior": 1.5 })),
                [0.25, 0.85, 0.2],
                0.6,
                0.0,
            );
            let sss_sphere = make_sphere(
                Some(json!({ "translucency": 0.85 })),
                [0.25, 0.85, 0.2],
                0.6,
                0.0,
            );

            renderer.draw_entities(&[base_sphere], &[]).unwrap();
            let frame_omitted = renderer.capture_rgba().unwrap();

            renderer.draw_entities(&[zero_sphere], &[]).unwrap();
            let frame_zero = renderer.capture_rgba().unwrap();
            assert_eq!(
                frame_omitted.rgba, frame_zero.rgba,
                "translucency=0, transmission=0, ior=1.5 must be 100% pixel-identical to legacy PBR"
            );

            renderer.draw_entities(&[sss_sphere], &[]).unwrap();
            let frame_sss = renderer.capture_rgba().unwrap();

            let luma_zero = mean_sphere_luma(&frame_zero);
            let luma_sss = mean_sphere_luma(&frame_sss);
            assert!(
                luma_sss > luma_zero + 30.0,
                "backlit translucency=0.85 sphere must be measurably brighter on camera-facing shadow side: zero={luma_zero:.2}, sss={luma_sss:.2}"
            );
        }

        #[test]
        fn wave17_refractive_glass_transmission_refracts_environment_and_stays_bit_exact_at_zero_on_gpu()
         {
            let mut renderer =
                pollster::block_on(SceneRenderer::create_native_offscreen([128, 128]))
                    .expect("native offscreen renderer");
            configure_renderer(
                &mut renderer,
                [0.3, 0.8, 0.5],
                [1.5, 1.5, 1.5],
                [0.08, 0.08, 0.1],
                false,
            );

            // Distinct directional HDR environment (bright warm sky behind the sphere on -Z)
            let w = 32u32;
            let h = 16u32;
            let mut rgb = vec![[0.15f32, 0.25, 0.5]; (w * h) as usize];
            for y in 4..12 {
                for x in 4..12 {
                    rgb[(y * w + x) as usize] = [8.0, 5.0, 1.5];
                }
            }
            let env_hdr = HdrImage {
                width: w,
                height: h,
                rgb,
            };
            let env_bytes = encode_hdr_uncompressed(&env_hdr);
            let env_id = sha256_hex(&env_bytes);
            renderer
                .admit_hdr_environment(&env_id, &env_bytes)
                .expect("admit HDR env for glass test");
            let env_entity = make_env_entity(&env_id);

            let legacy = make_sphere(None, [0.75, 0.92, 1.0], 0.05, 0.0);
            let explicit_default = make_sphere(
                Some(json!({ "translucency": 0.0, "transmission": 0.0, "ior": 1.5 })),
                [0.75, 0.92, 1.0],
                0.05,
                0.0,
            );
            let glass = make_sphere(
                Some(json!({ "transmission": 0.9, "ior": 1.5 })),
                [0.75, 0.92, 1.0],
                0.05,
                0.0,
            );

            renderer
                .draw_entities(&[env_entity.clone(), legacy], &[])
                .unwrap();
            let frame_legacy = renderer.capture_rgba().unwrap();

            renderer
                .draw_entities(&[env_entity.clone(), explicit_default], &[])
                .unwrap();
            let frame_default = renderer.capture_rgba().unwrap();
            assert_eq!(
                frame_legacy.rgba, frame_default.rgba,
                "explicit default translucency/transmission/ior must be 100% pixel-identical to legacy PBR"
            );

            renderer.draw_entities(&[env_entity, glass], &[]).unwrap();
            let frame_glass = renderer.capture_rgba().unwrap();

            assert_ne!(
                frame_glass.rgba, frame_default.rgba,
                "refractive glass sphere (transmission=0.9, ior=1.5) must differ visibly from opaque transmission=0.0"
            );
            let mut diff_sum = 0u64;
            for (&a, &b) in frame_glass.rgba.iter().zip(&frame_default.rgba) {
                diff_sum += u64::from(a.abs_diff(b));
            }
            assert!(
                diff_sum > 25_000,
                "refractive glass transmission must produce substantial pixel delta against opaque base: diff_sum={diff_sum}"
            );
        }
    }
}
