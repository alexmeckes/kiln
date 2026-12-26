//! Deterministic Split-Sum GGX Image-Based Lighting (IBL) precomputation:
//! - 2D Split-Sum GGX BRDF integration LUT (`Rgba8Unorm`: `[scale, bias, 0, 255]`)
//! - Importance-sampled GGX roughness-prefiltered equirectangular mip chains
//! - RGBM fallback packing for adapters without `Rgba16Float` texture filtering

use engine_assets::hdr::{HdrImage, f32_to_f16_bits};
use glam::Vec3;
use std::f32::consts::{PI, TAU};

/// Default side length for the 2D Split-Sum GGX BRDF integration LUT.
pub const BRDF_LUT_SIZE: u32 = 64;
// 32 Hammersley samples per texel preserve RGBA8 Split-Sum accuracy while halving
// cold Wasm `SceneRenderer::new()` CPU startup cost.
const BRDF_LUT_SAMPLES: u32 = 32;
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

    /// Pack all prefiltered mip levels into sRGB-encoded `Rgba8UnormSrgb` byte slices for
    /// 1-tap LDR equirectangular environment specular sampling across all backends (including WebGL2).
    pub fn to_srgb_rgba8_mips(&self) -> Vec<(u32, u32, Vec<u8>)> {
        let to_srgb = |v: f32| -> u8 {
            let x = if v.is_finite() {
                v.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let s = if x <= 0.003_130_8 {
                x * 12.92
            } else {
                1.055 * x.powf(1.0 / 2.4) - 0.055
            };
            (s.clamp(0.0, 1.0) * 255.0).round() as u8
        };
        self.levels
            .iter()
            .map(|mip| {
                let mut bytes = Vec::with_capacity(mip.rgb.len() * 4);
                for &[r, g, b] in &mip.rgb {
                    bytes.extend_from_slice(&[to_srgb(r), to_srgb(g), to_srgb(b), 255]);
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

/// Deterministically precompute the 2D Split-Sum GGX BRDF integration LUT (`NoV` x `roughness`)
/// packed into `Rgba8Unorm` (`[scale, bias, 0, 255]`) for full WebGPU + WebGL2 portability.
pub fn generate_brdf_lut_rgba8(size: u32) -> Vec<u8> {
    let side = size.max(2) as usize;
    let inv_n = 1.0 / BRDF_LUT_SAMPLES as f32;
    let mut out = vec![0u8; side * side * 4];
    for y in 0..side {
        let roughness = ((y as f32 + 0.5) / side as f32).clamp(0.02, 1.0);
        let k = (roughness * roughness) * 0.5;
        for x in 0..side {
            let ndotv = ((x as f32 + 0.5) / side as f32).clamp(0.001, 1.0);
            let v = Vec3::new((1.0 - ndotv * ndotv).max(0.0).sqrt(), 0.0, ndotv);
            let g_v = geometry_schlick_ggx_ibl(ndotv, k);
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
                    let g = g_v * geometry_schlick_ggx_ibl(ndotl, k);
                    let g_vis = (g * vdoth) / (ndoth * ndotv).max(1e-6);
                    let omt = 1.0 - vdoth;
                    let omt2 = omt * omt;
                    let fc = omt2 * omt2 * omt;
                    scale += (1.0 - fc) * g_vis;
                    bias += fc * g_vis;
                }
            }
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
    // Mip 0 retains crisp mirror reflections without pre-blur; moved out of `pyramid` after
    // higher mips finish sampling it to avoid cloning the full-resolution HDR buffer.
    levels.push(PrefilteredMip {
        width: 0,
        height: 0,
        rgb: Vec::new(),
    });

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
    levels[0] = pyramid
        .into_iter()
        .next()
        .expect("pyramid always contains base mip");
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
    // Cap LDR prefilter input at 256x128 so large 2K/4K 2:1 PNG skyboxes prefilter in ~2 ms
    // without allocating multi-megabyte intermediate HDR buffers.
    const MAX_LDR_ENV_WIDTH: u32 = 256;
    const MAX_LDR_ENV_HEIGHT: u32 = 128;
    if width > MAX_LDR_ENV_WIDTH || height > MAX_LDR_ENV_HEIGHT {
        let dst_w = width.min(MAX_LDR_ENV_WIDTH) as usize;
        let dst_h = height.min(MAX_LDR_ENV_HEIGHT) as usize;
        let src_w = width as usize;
        let src_h = height as usize;
        let mut rgb = Vec::with_capacity(dst_w * dst_h);
        for y in 0..dst_h {
            let sy0 = y * src_h / dst_h;
            let sy1 = ((y + 1) * src_h / dst_h).max(sy0 + 1).min(src_h);
            for x in 0..dst_w {
                let sx0 = x * src_w / dst_w;
                let sx1 = ((x + 1) * src_w / dst_w).max(sx0 + 1).min(src_w);
                let mut sum = [0.0f32; 3];
                let mut count = 0.0f32;
                for sy in sy0..sy1 {
                    let row = sy * src_w;
                    for sx in sx0..sx1 {
                        let px = (row + sx) * 4;
                        sum[0] += to_linear(rgba[px]);
                        sum[1] += to_linear(rgba[px + 1]);
                        sum[2] += to_linear(rgba[px + 2]);
                        count += 1.0;
                    }
                }
                let inv = 1.0 / count.max(1.0);
                rgb.push([sum[0] * inv, sum[1] * inv, sum[2] * inv]);
            }
        }
        return Ok(prefilter_ggx_equirect(&HdrImage {
            width: dst_w as u32,
            height: dst_h as u32,
            rgb,
        }));
    }
    let mut rgb = Vec::with_capacity((width * height) as usize);
    for px in rgba.as_chunks::<4>().0 {
        rgb.push([to_linear(px[0]), to_linear(px[1]), to_linear(px[2])]);
    }
    Ok(prefilter_ggx_equirect(&HdrImage { width, height, rgb }))
}

/// Embedded WGSL compute shader for GPU GGX equirectangular IBL prefiltering and SH integration.
#[cfg(any(test, target_arch = "wasm32", feature = "native"))]
pub(crate) const IBL_PREFILTER_WGSL: &str = include_str!("ibl_prefilter.wgsl");

#[cfg(any(target_arch = "wasm32", feature = "native"))]
mod gpu_prefilter {
    use super::*;
    use bytemuck::{Pod, Zeroable};

    const UNIFORM_SLOT_BYTES: usize = 256;
    const MAX_UNIFORM_SLOTS: usize = 48;
    #[cfg(not(target_arch = "wasm32"))]
    const SH_BUFFER_BYTES: u64 = (9 * 4 * std::mem::size_of::<f32>()) as u64;

    #[repr(C)]
    #[derive(Clone, Copy, Pod, Zeroable)]
    struct PrefilterUniformSlot {
        dst_size: [u32; 2],
        sample_count: u32,
        flags: u32,
        roughness: f32,
        src_base_pixels: f32,
        max_src_mip: f32,
        src_sample_mip: f32,
        _pad: [u32; 56],
    }

    impl Default for PrefilterUniformSlot {
        fn default() -> Self {
            Self::zeroed()
        }
    }

    const _: () = assert!(std::mem::size_of::<PrefilterUniformSlot>() == UNIFORM_SLOT_BYTES);

    struct GpuIblPipelines {
        mip_layout: wgpu::BindGroupLayout,
        #[cfg(not(target_arch = "wasm32"))]
        sh_layout: wgpu::BindGroupLayout,
        blit_pipeline: wgpu::ComputePipeline,
        prefilter_pipeline: wgpu::ComputePipeline,
        #[cfg(not(target_arch = "wasm32"))]
        sh_pipeline: wgpu::ComputePipeline,
        sampler: wgpu::Sampler,
        uniform_buffer: wgpu::Buffer,
        #[cfg(not(target_arch = "wasm32"))]
        sh_buffer: wgpu::Buffer,
        #[cfg(not(target_arch = "wasm32"))]
        sh_readback: wgpu::Buffer,
    }

    impl GpuIblPipelines {
        fn new(device: &wgpu::Device, pipeline_cache: Option<&wgpu::PipelineCache>) -> Self {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("GPU GGX IBL prefilter compute shader"),
                source: wgpu::ShaderSource::Wgsl(IBL_PREFILTER_WGSL.into()),
            });
            let uniform_entry = wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(32),
                },
                count: None,
            };
            let src_tex_entry = wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            };
            let sampler_entry = wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            };
            let mip_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("GPU IBL prefilter mip layout"),
                entries: &[
                    uniform_entry,
                    src_tex_entry,
                    sampler_entry,
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::StorageTexture {
                            access: wgpu::StorageTextureAccess::WriteOnly,
                            format: wgpu::TextureFormat::Rgba16Float,
                            view_dimension: wgpu::TextureViewDimension::D2,
                        },
                        count: None,
                    },
                ],
            });
            let mip_pipeline_layout =
                device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("GPU IBL prefilter mip pipeline layout"),
                    bind_group_layouts: &[Some(&mip_layout)],
                    immediate_size: 0,
                });
            let blit_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("GPU IBL linear pyramid downsample"),
                layout: Some(&mip_pipeline_layout),
                module: &shader,
                entry_point: Some("blit_linear_mip"),
                compilation_options: Default::default(),
                cache: pipeline_cache,
            });
            let prefilter_pipeline =
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("GPU IBL GGX roughness mip prefilter"),
                    layout: Some(&mip_pipeline_layout),
                    module: &shader,
                    entry_point: Some("prefilter_ggx_mip"),
                    compilation_options: Default::default(),
                    cache: pipeline_cache,
                });
            #[cfg(not(target_arch = "wasm32"))]
            let (sh_layout, sh_pipeline, sh_buffer, sh_readback) = {
                let sh_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("GPU IBL SH integration layout"),
                    entries: &[
                        uniform_entry,
                        src_tex_entry,
                        sampler_entry,
                        wgpu::BindGroupLayoutEntry {
                            binding: 4,
                            visibility: wgpu::ShaderStages::COMPUTE,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Storage { read_only: false },
                                has_dynamic_offset: false,
                                min_binding_size: wgpu::BufferSize::new(SH_BUFFER_BYTES),
                            },
                            count: None,
                        },
                    ],
                });
                let sh_pipeline_layout =
                    device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("GPU IBL SH integration pipeline layout"),
                        bind_group_layouts: &[Some(&sh_layout)],
                        immediate_size: 0,
                    });
                let sh_pipeline =
                    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                        label: Some("GPU IBL 64x32 SH irradiance"),
                        layout: Some(&sh_pipeline_layout),
                        module: &shader,
                        entry_point: Some("integrate_sh_64x32"),
                        compilation_options: Default::default(),
                        cache: pipeline_cache,
                    });
                let sh_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("GPU IBL SH output storage"),
                    size: SH_BUFFER_BYTES,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                let sh_readback = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("GPU IBL SH readback staging"),
                    size: SH_BUFFER_BYTES,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
                (sh_layout, sh_pipeline, sh_buffer, sh_readback)
            };
            let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("GPU IBL equirectangular linear sampler"),
                address_mode_u: wgpu::AddressMode::Repeat,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            });
            let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("GPU IBL prefilter dynamic uniforms"),
                size: (MAX_UNIFORM_SLOTS * UNIFORM_SLOT_BYTES) as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            Self {
                mip_layout,
                #[cfg(not(target_arch = "wasm32"))]
                sh_layout,
                blit_pipeline,
                prefilter_pipeline,
                #[cfg(not(target_arch = "wasm32"))]
                sh_pipeline,
                sampler,
                uniform_buffer,
                #[cfg(not(target_arch = "wasm32"))]
                sh_buffer,
                #[cfg(not(target_arch = "wasm32"))]
                sh_readback,
            }
        }
    }

    /// Lazy GPU compute GGX equirectangular IBL prefilterer.
    /// Runs entire mip-chain prefiltering in 1 GPU compute submission (~0.3 ms) on native/WebGPU
    /// adapters; WebGL2 transparently retains the CPU fallback.
    pub(crate) struct GpuIblPrefilterer {
        supported: bool,
        pipelines: Option<GpuIblPipelines>,
        pipeline_cache: Option<wgpu::PipelineCache>,
    }

    impl GpuIblPrefilterer {
        pub(crate) fn detect_supported(
            backend: wgpu::Backend,
            downlevel: &wgpu::DownlevelCapabilities,
            device_limits: &wgpu::Limits,
            hdr_filterable: bool,
        ) -> bool {
            backend != wgpu::Backend::Gl
                && hdr_filterable
                && downlevel
                    .flags
                    .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
                && device_limits.max_storage_textures_per_shader_stage >= 1
                && device_limits.max_storage_buffers_per_shader_stage >= 1
                && device_limits.max_compute_workgroup_size_x >= 8
                && device_limits.max_compute_workgroup_size_y >= 8
                && device_limits.min_uniform_buffer_offset_alignment <= UNIFORM_SLOT_BYTES as u32
        }

        pub(crate) fn new(supported: bool) -> Self {
            Self {
                supported,
                pipelines: None,
                pipeline_cache: None,
            }
        }

        pub(crate) fn set_pipeline_cache(&mut self, cache: Option<wgpu::PipelineCache>) {
            self.pipeline_cache = cache;
        }

        #[inline]
        pub(crate) fn is_supported(&self) -> bool {
            self.supported
        }

        fn mip_dimensions(width: u32, height: u32) -> Vec<(u32, u32)> {
            let mut dims = Vec::new();
            let mut w = width.max(1);
            let mut h = height.max(1);
            dims.push((w, h));
            while (w > 1 || h > 1) && dims.len() < 16 {
                w = (w / 2).max(1);
                h = (h / 2).max(1);
                dims.push((w, h));
            }
            dims
        }

        pub(crate) fn rgba16f_mip_chain_bytes(width: u32, height: u32) -> (u32, usize) {
            let dims = Self::mip_dimensions(width, height);
            let bytes: usize = dims
                .iter()
                .map(|&(w, h)| (w as usize) * (h as usize) * 8)
                .sum();
            (dims.len() as u32, bytes)
        }

        /// Prefilter an HDR equirectangular image into a full `Rgba16Float` GGX mip chain
        /// in 1 GPU compute submission.
        pub(crate) fn prefilter_hdr(
            &mut self,
            device: &wgpu::Device,
            queue: &wgpu::Queue,
            hdr: &HdrImage,
        ) -> (wgpu::TextureView, u32, usize) {
            let cache = self.pipeline_cache.as_ref();
            let pipes = self
                .pipelines
                .get_or_insert_with(|| GpuIblPipelines::new(device, cache));
            let dims = Self::mip_dimensions(hdr.width, hdr.height);
            let mip_count = dims.len() as u32;
            let gpu_bytes: usize = dims
                .iter()
                .map(|&(w, h)| (w as usize) * (h as usize) * 8)
                .sum();

            // Pack ONLY mip 0 into Rgba16Float and upload once.
            let alpha_one = f32_to_f16_bits(1.0).to_le_bytes();
            let mut base_bytes = Vec::with_capacity(hdr.rgb.len() * 8);
            for &[r, g, b] in &hdr.rgb {
                base_bytes.extend_from_slice(&f32_to_f16_bits(clamp_f16(r)).to_le_bytes());
                base_bytes.extend_from_slice(&f32_to_f16_bits(clamp_f16(g)).to_le_bytes());
                base_bytes.extend_from_slice(&f32_to_f16_bits(clamp_f16(b)).to_le_bytes());
                base_bytes.extend_from_slice(&alpha_one);
            }

            let src_pyramid = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("GPU IBL HDR source linear pyramid"),
                size: wgpu::Extent3d {
                    width: hdr.width,
                    height: hdr.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: mip_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::STORAGE_BINDING
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &src_pyramid,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &base_bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(hdr.width * 8),
                    rows_per_image: Some(hdr.height),
                },
                wgpu::Extent3d {
                    width: hdr.width,
                    height: hdr.height,
                    depth_or_array_layers: 1,
                },
            );

            let dst_env = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(
                    "Prefiltered HDR equirectangular environment (GPU compute Rgba16Float)",
                ),
                size: wgpu::Extent3d {
                    width: hdr.width,
                    height: hdr.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: mip_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
                view_formats: &[],
            });

            let src_mip_views: Vec<wgpu::TextureView> = (0..mip_count)
                .map(|m| {
                    src_pyramid.create_view(&wgpu::TextureViewDescriptor {
                        base_mip_level: m,
                        mip_level_count: Some(1),
                        ..Default::default()
                    })
                })
                .collect();
            let src_full_view = src_pyramid.create_view(&Default::default());
            let dst_mip_views: Vec<wgpu::TextureView> = (0..mip_count)
                .map(|m| {
                    dst_env.create_view(&wgpu::TextureViewDescriptor {
                        base_mip_level: m,
                        mip_level_count: Some(1),
                        ..Default::default()
                    })
                })
                .collect();

            let max_mip = mip_count.saturating_sub(1) as f32;
            let src_base_pixels = (hdr.width as f32) * (hdr.height as f32);
            let coarse_sample_mip = dims
                .iter()
                .position(|&(w, h)| w <= 64 && h <= 32)
                .unwrap_or(dims.len() - 1) as f32;

            let mut uniform_slots = Vec::with_capacity((mip_count as usize) * 2);
            // Slots for building `src_pyramid` mips `1..mip_count`.
            for &(w, h) in dims.iter().skip(1) {
                uniform_slots.push(PrefilterUniformSlot {
                    dst_size: [w, h],
                    src_sample_mip: 0.0,
                    ..Default::default()
                });
            }
            // Slots for GGX prefiltering `dst_env` mips `0..mip_count`.
            for (m, &(w, h)) in dims.iter().enumerate() {
                let flags = if m == 0 {
                    1
                } else if w == 1 && h == 1 {
                    2
                } else {
                    0
                };
                let roughness = if max_mip > 0.0 {
                    (m as f32 / max_mip).clamp(0.02, 1.0)
                } else {
                    0.02
                };
                let sample_count = if (w as usize) * (h as usize) <= 32_768 {
                    64
                } else {
                    32
                };
                uniform_slots.push(PrefilterUniformSlot {
                    dst_size: [w, h],
                    sample_count,
                    flags,
                    roughness,
                    src_base_pixels,
                    max_src_mip: max_mip,
                    src_sample_mip: coarse_sample_mip,
                    ..Default::default()
                });
            }
            queue.write_buffer(
                &pipes.uniform_buffer,
                0,
                bytemuck::cast_slice(&uniform_slots),
            );

            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("GPU GGX HDR IBL prefilter"),
            });
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("GPU GGX HDR IBL prefilter pass"),
                    timestamp_writes: None,
                });
                let mut slot_idx = 0u32;
                pass.set_pipeline(&pipes.blit_pipeline);
                for (m, &(w, h)) in dims.iter().enumerate().skip(1) {
                    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("GPU IBL pyramid downsample bg"),
                        layout: &pipes.mip_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: &pipes.uniform_buffer,
                                    offset: 0,
                                    size: wgpu::BufferSize::new(32),
                                }),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&src_mip_views[m - 1]),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(&pipes.sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(&src_mip_views[m]),
                            },
                        ],
                    });
                    pass.set_bind_group(0, &bg, &[slot_idx * UNIFORM_SLOT_BYTES as u32]);
                    pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
                    slot_idx += 1;
                }

                pass.set_pipeline(&pipes.prefilter_pipeline);
                for (m, &(w, h)) in dims.iter().enumerate() {
                    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("GPU IBL GGX prefilter mip bg"),
                        layout: &pipes.mip_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: &pipes.uniform_buffer,
                                    offset: 0,
                                    size: wgpu::BufferSize::new(32),
                                }),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&src_full_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(&pipes.sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(&dst_mip_views[m]),
                            },
                        ],
                    });
                    pass.set_bind_group(0, &bg, &[slot_idx * UNIFORM_SLOT_BYTES as u32]);
                    pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
                    slot_idx += 1;
                }
            }
            queue.submit([encoder.finish()]);
            (
                dst_env.create_view(&Default::default()),
                mip_count,
                gpu_bytes,
            )
        }

        /// Lazily prefilter an already-uploaded 2:1 LDR texture (PNG/JPEG/KTX2 BC7/ETC2) directly
        /// from its GPU sRGB view into a capped `<= 256x128` `Rgba16Float` GGX mip chain, and
        /// on native also integrate its 9 Lambertian SH irradiance coefficients on GPU in the
        /// exact same command submission (zero CPU image retention or KTX2 CPU decode!).
        pub(crate) fn prefilter_ldr_from_view(
            &mut self,
            device: &wgpu::Device,
            queue: &wgpu::Queue,
            src_srgb_view: &wgpu::TextureView,
            src_size: [u32; 2],
        ) -> (wgpu::TextureView, f32, Option<[[f32; 4]; 9]>) {
            let cache = self.pipeline_cache.as_ref();
            let pipes = self
                .pipelines
                .get_or_insert_with(|| GpuIblPipelines::new(device, cache));
            let dst_w = src_size[0].clamp(2, 256);
            let dst_h = src_size[1].clamp(2, 128);
            let dims = Self::mip_dimensions(dst_w, dst_h);
            let mip_count = dims.len() as u32;
            let max_mip = mip_count.saturating_sub(1) as f32;

            let src_pyramid = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("GPU IBL LDR source linear pyramid"),
                size: wgpu::Extent3d {
                    width: dst_w,
                    height: dst_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: mip_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
                view_formats: &[],
            });
            let dst_env = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Prefiltered LDR equirectangular environment (GPU compute)"),
                size: wgpu::Extent3d {
                    width: dst_w,
                    height: dst_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: mip_count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING,
                view_formats: &[],
            });
            let src_mip_views: Vec<wgpu::TextureView> = (0..mip_count)
                .map(|m| {
                    src_pyramid.create_view(&wgpu::TextureViewDescriptor {
                        base_mip_level: m,
                        mip_level_count: Some(1),
                        ..Default::default()
                    })
                })
                .collect();
            let src_full_view = src_pyramid.create_view(&Default::default());
            let dst_mip_views: Vec<wgpu::TextureView> = (0..mip_count)
                .map(|m| {
                    dst_env.create_view(&wgpu::TextureViewDescriptor {
                        base_mip_level: m,
                        mip_level_count: Some(1),
                        ..Default::default()
                    })
                })
                .collect();

            let src_base_pixels = (dst_w as f32) * (dst_h as f32);
            let coarse_sample_mip = dims
                .iter()
                .position(|&(w, h)| w <= 64 && h <= 32)
                .unwrap_or(dims.len() - 1) as f32;
            let src_blit_mip = (src_size[0] / dst_w).max(1).ilog2() as f32;

            let mut uniform_slots = Vec::with_capacity((mip_count as usize) * 2 + 2);
            // Slot 0: resample `src_srgb_view` -> `src_pyramid` mip 0.
            uniform_slots.push(PrefilterUniformSlot {
                dst_size: [dst_w, dst_h],
                src_sample_mip: src_blit_mip,
                ..Default::default()
            });
            // Slots 1..mip_count: downsample `src_pyramid` mips `1..mip_count`.
            for &(w, h) in dims.iter().skip(1) {
                uniform_slots.push(PrefilterUniformSlot {
                    dst_size: [w, h],
                    src_sample_mip: 0.0,
                    ..Default::default()
                });
            }
            // Slots for GGX prefilter mips `0..mip_count`.
            for (m, &(w, h)) in dims.iter().enumerate() {
                let flags = if m == 0 {
                    1
                } else if w == 1 && h == 1 {
                    2
                } else {
                    0
                };
                let roughness = if max_mip > 0.0 {
                    (m as f32 / max_mip).clamp(0.02, 1.0)
                } else {
                    0.02
                };
                let sample_count = if (w as usize) * (h as usize) <= 32_768 {
                    64
                } else {
                    32
                };
                uniform_slots.push(PrefilterUniformSlot {
                    dst_size: [w, h],
                    sample_count,
                    flags,
                    roughness,
                    src_base_pixels,
                    max_src_mip: max_mip,
                    src_sample_mip: coarse_sample_mip,
                    ..Default::default()
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            let sh_slot_idx = {
                let idx = uniform_slots.len() as u32;
                uniform_slots.push(PrefilterUniformSlot {
                    dst_size: [64, 32],
                    src_sample_mip: coarse_sample_mip,
                    ..Default::default()
                });
                idx
            };

            queue.write_buffer(
                &pipes.uniform_buffer,
                0,
                bytemuck::cast_slice(&uniform_slots),
            );

            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("GPU GGX lazy LDR IBL prefilter"),
            });
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("GPU GGX lazy LDR IBL prefilter pass"),
                    timestamp_writes: None,
                });
                let mut slot_idx = 0u32;
                pass.set_pipeline(&pipes.blit_pipeline);
                // Mip 0 copy/downsample from source sRGB texture view.
                {
                    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("GPU IBL LDR base blit bg"),
                        layout: &pipes.mip_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: &pipes.uniform_buffer,
                                    offset: 0,
                                    size: wgpu::BufferSize::new(32),
                                }),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(src_srgb_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(&pipes.sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(&src_mip_views[0]),
                            },
                        ],
                    });
                    pass.set_bind_group(0, &bg, &[slot_idx * UNIFORM_SLOT_BYTES as u32]);
                    pass.dispatch_workgroups(dst_w.div_ceil(8), dst_h.div_ceil(8), 1);
                    slot_idx += 1;
                }
                for (m, &(w, h)) in dims.iter().enumerate().skip(1) {
                    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("GPU IBL LDR pyramid downsample bg"),
                        layout: &pipes.mip_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: &pipes.uniform_buffer,
                                    offset: 0,
                                    size: wgpu::BufferSize::new(32),
                                }),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&src_mip_views[m - 1]),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(&pipes.sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(&src_mip_views[m]),
                            },
                        ],
                    });
                    pass.set_bind_group(0, &bg, &[slot_idx * UNIFORM_SLOT_BYTES as u32]);
                    pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
                    slot_idx += 1;
                }

                pass.set_pipeline(&pipes.prefilter_pipeline);
                for (m, &(w, h)) in dims.iter().enumerate() {
                    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("GPU IBL LDR GGX prefilter mip bg"),
                        layout: &pipes.mip_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: &pipes.uniform_buffer,
                                    offset: 0,
                                    size: wgpu::BufferSize::new(32),
                                }),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&src_full_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(&pipes.sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(&dst_mip_views[m]),
                            },
                        ],
                    });
                    pass.set_bind_group(0, &bg, &[slot_idx * UNIFORM_SLOT_BYTES as u32]);
                    pass.dispatch_workgroups(w.div_ceil(8), h.div_ceil(8), 1);
                    slot_idx += 1;
                }

                #[cfg(not(target_arch = "wasm32"))]
                {
                    let sh_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("GPU IBL SH integration bg"),
                        layout: &pipes.sh_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: &pipes.uniform_buffer,
                                    offset: 0,
                                    size: wgpu::BufferSize::new(32),
                                }),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&src_full_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(&pipes.sampler),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: pipes.sh_buffer.as_entire_binding(),
                            },
                        ],
                    });
                    pass.set_pipeline(&pipes.sh_pipeline);
                    pass.set_bind_group(0, &sh_bg, &[sh_slot_idx * UNIFORM_SLOT_BYTES as u32]);
                    pass.dispatch_workgroups(1, 1, 1);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            encoder.copy_buffer_to_buffer(
                &pipes.sh_buffer,
                0,
                &pipes.sh_readback,
                0,
                SH_BUFFER_BYTES,
            );
            queue.submit([encoder.finish()]);

            #[cfg(not(target_arch = "wasm32"))]
            let sh_coeffs = {
                let slice = pipes.sh_readback.slice(..);
                let ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let flag = std::sync::Arc::clone(&ready);
                slice.map_async(wgpu::MapMode::Read, move |res| {
                    if res.is_ok() {
                        flag.store(true, std::sync::atomic::Ordering::Release);
                    }
                });
                let _ = device.poll(wgpu::PollType::wait_indefinitely());
                if ready.load(std::sync::atomic::Ordering::Acquire) {
                    let result = if let Ok(data) = slice.get_mapped_range() {
                        let floats: &[[f32; 4]] = bytemuck::cast_slice(&data);
                        let mut out = [[0.0f32; 4]; 9];
                        out.copy_from_slice(&floats[..9]);
                        Some(out)
                    } else {
                        None
                    };
                    pipes.sh_readback.unmap();
                    result
                } else {
                    None
                }
            };
            #[cfg(target_arch = "wasm32")]
            let sh_coeffs: Option<[[f32; 4]; 9]> = None;

            (dst_env.create_view(&Default::default()), max_mip, sh_coeffs)
        }
    }
}

#[cfg(any(target_arch = "wasm32", feature = "native"))]
pub(crate) use gpu_prefilter::GpuIblPrefilterer;

#[cfg(test)]
#[path = "renderer_ibl_tests.rs"]
mod tests;
