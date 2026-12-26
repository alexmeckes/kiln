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

#[cfg(test)]
#[path = "renderer_ibl_tests.rs"]
mod tests;
