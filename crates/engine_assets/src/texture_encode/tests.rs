use super::*;
use crate::moldpack::{CompressedTextureFormat, decode_ktx2_mip_to_rgba8, is_ktx2, parse_ktx2};

fn make_smooth_rgba_gradient(width: u32, height: u32, with_alpha: bool) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let u = (x as f32) / (width.saturating_sub(1).max(1) as f32);
            let v = (y as f32) / (height.saturating_sub(1).max(1) as f32);
            let r = (u * 235.0 + 10.0) as u8;
            let g = (v * 235.0 + 10.0) as u8;
            let b = (((1.0 - u) * 0.5 + v * 0.5) * 220.0 + 15.0) as u8;
            let a = if with_alpha {
                ((u * 0.6 + (1.0 - v) * 0.4) * 255.0) as u8
            } else {
                255
            };
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    rgba
}

fn make_alpha_cutout_sprite(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    let cx = (width as f32) * 0.5;
    let cy = (height as f32) * 0.5;
    let radius = (width.min(height) as f32) * 0.35;
    for y in 0..height {
        for x in 0..width {
            let dx = (x as f32) + 0.5 - cx;
            let dy = (y as f32) + 0.5 - cy;
            let dist = libm::sqrtf(dx * dx + dy * dy);
            let alpha = if dist < radius - 1.5 {
                255u8
            } else if dist > radius + 1.5 {
                0u8
            } else {
                let t = ((radius + 1.5 - dist) / 3.0).clamp(0.0, 1.0);
                (t * 255.0 + 0.5) as u8
            };
            let r = ((x * 255) / width.max(1)) as u8;
            let g = ((y * 255) / height.max(1)) as u8;
            let b = 180u8;
            rgba.extend_from_slice(&[r, g, b, alpha]);
        }
    }
    rgba
}

fn make_normal_map(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let u = (x as f32) / (width as f32) * core::f32::consts::TAU;
            let v = (y as f32) / (height as f32) * core::f32::consts::TAU;
            let nx = libm::sinf(u) * 0.55;
            let ny = libm::cosf(v) * 0.55;
            let nz = libm::sqrtf((1.0 - nx * nx - ny * ny).max(0.0));
            let r = ((nx * 0.5 + 0.5) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            let g = ((ny * 0.5 + 0.5) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            let b = ((nz * 0.5 + 0.5) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    rgba
}

fn make_grayscale_mask(width: u32, height: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let v = if x < 8 && y < 8 {
                0
            } else if x >= width - 8 && y >= height - 8 {
                255
            } else {
                (((x * 3 + y * 5) * 255) / ((width * 3 + height * 5).max(1))) as u8
            };
            rgba.extend_from_slice(&[v, v, v, 255]);
        }
    }
    rgba
}

#[test]
fn bc7_opaque_and_alpha_roundtrip_high_psnr_and_deterministic() {
    let w = 64;
    let h = 64;

    // 1) Smooth opaque sRGB gradient
    let opaque = make_smooth_rgba_gradient(w, h, false);
    let ktx_a = encode_bc7_ktx2(w, h, &opaque, true).expect("encode bc7 opaque");
    let ktx_b = encode_bc7_ktx2(w, h, &opaque, true).expect("encode bc7 opaque repeat");
    assert_eq!(
        ktx_a, ktx_b,
        "BC7 opaque encoder must be byte-deterministic"
    );
    assert!(is_ktx2(&ktx_a));
    let parsed = parse_ktx2(&ktx_a).expect("parse bc7 opaque");
    assert_eq!(parsed.format, CompressedTextureFormat::Bc7RgbaUnormSrgb);
    assert_eq!(parsed.levels.len(), full_mip_count(w, h));
    let decoded = decode_ktx2_mip_to_rgba8(parsed.format, &parsed.levels[0]).unwrap();
    let (psnr_opaque, rms_opaque) = compute_rgba_psnr_and_rms(&opaque, &decoded);
    assert!(
        psnr_opaque > 38.0,
        "BC7 opaque gradient PSNR too low: {psnr_opaque:.2} dB (RMS {rms_opaque:.2})"
    );

    // 2) Smooth RGBA gradient with varying alpha
    let alpha_grad = make_smooth_rgba_gradient(w, h, true);
    let ktx_alpha = encode_bc7_ktx2(w, h, &alpha_grad, true).expect("encode bc7 alpha gradient");
    let parsed_alpha = parse_ktx2(&ktx_alpha).expect("parse bc7 alpha gradient");
    let decoded_alpha =
        decode_ktx2_mip_to_rgba8(parsed_alpha.format, &parsed_alpha.levels[0]).unwrap();
    let (psnr_grad_rgba, rms_grad_rgba) = compute_rgba_psnr_and_rms(&alpha_grad, &decoded_alpha);
    assert!(
        psnr_grad_rgba > 36.0,
        "BC7 RGBA gradient PSNR too low: {psnr_grad_rgba:.2} dB (RMS {rms_grad_rgba:.2})"
    );

    // 3) Sharp alpha cutout sprite (foliage/UI edge crossing color gradient -> exercises Mode 5 + Mode 6)
    let cutout = make_alpha_cutout_sprite(w, h);
    let ktx_cutout = encode_bc7_ktx2(w, h, &cutout, true).expect("encode bc7 alpha cutout");
    let parsed_cutout = parse_ktx2(&ktx_cutout).expect("parse bc7 alpha cutout");
    let decoded_cutout =
        decode_ktx2_mip_to_rgba8(parsed_cutout.format, &parsed_cutout.levels[0]).unwrap();
    let (psnr_cutout, rms_cutout) = compute_rgba_psnr_and_rms(&cutout, &decoded_cutout);
    assert!(
        psnr_cutout > 34.0,
        "BC7 alpha cutout PSNR too low: {psnr_cutout:.2} dB (RMS {rms_cutout:.2})"
    );
    // Verify alpha corners stay transparent (0) and center stays opaque (255).
    assert!(
        decoded_cutout[3] <= 4,
        "corner alpha should stay transparent"
    );
    let center_off = ((h / 2) * w + (w / 2)) as usize * 4;
    assert!(
        decoded_cutout[center_off + 3] >= 251,
        "center alpha should stay opaque"
    );

    // 4) Linear UNORM mode
    let ktx_unorm = encode_bc7_ktx2(w, h, &opaque, false).expect("encode bc7 unorm");
    assert_eq!(
        parse_ktx2(&ktx_unorm).unwrap().format,
        CompressedTextureFormat::Bc7RgbaUnorm
    );
}

#[test]
fn bc1_roundtrip_high_psnr_and_deterministic() {
    let w = 64;
    let h = 64;
    let rgba = make_smooth_rgba_gradient(w, h, false);
    let ktx_a = encode_bc1_ktx2(w, h, &rgba, true).expect("encode bc1");
    let ktx_b = encode_bc1_ktx2(w, h, &rgba, true).expect("encode bc1 repeat");
    assert_eq!(ktx_a, ktx_b, "BC1 encoder must be byte-deterministic");
    let parsed = parse_ktx2(&ktx_a).expect("parse bc1");
    assert_eq!(parsed.format, CompressedTextureFormat::Bc1RgbaUnormSrgb);
    assert_eq!(parsed.levels.len(), full_mip_count(w, h));
    let decoded = decode_ktx2_mip_to_rgba8(parsed.format, &parsed.levels[0]).unwrap();
    let (psnr, rms) = compute_rgb_psnr_and_rms(&rgba, &decoded);
    assert!(
        psnr > 34.0,
        "BC1 gradient PSNR too low: {psnr:.2} dB (RMS {rms:.2})"
    );
}

#[test]
fn bc4_and_bc5_roundtrip_high_psnr_and_deterministic() {
    let w = 64;
    let h = 64;

    // BC4 grayscale mask with 0 & 255 extremes
    let mask = make_grayscale_mask(w, h);
    let ktx_bc4_a = encode_bc4_ktx2(w, h, &mask).expect("encode bc4");
    let ktx_bc4_b = encode_bc4_ktx2(w, h, &mask).expect("encode bc4 repeat");
    assert_eq!(
        ktx_bc4_a, ktx_bc4_b,
        "BC4 encoder must be byte-deterministic"
    );
    let parsed_bc4 = parse_ktx2(&ktx_bc4_a).expect("parse bc4");
    assert_eq!(parsed_bc4.format, CompressedTextureFormat::Bc4RUnorm);
    assert_eq!(parsed_bc4.levels.len(), full_mip_count(w, h));
    let decoded_bc4 = decode_ktx2_mip_to_rgba8(parsed_bc4.format, &parsed_bc4.levels[0]).unwrap();
    let (psnr_bc4, rms_bc4) = compute_rgb_psnr_and_rms(&mask, &decoded_bc4);
    assert!(
        psnr_bc4 > 45.0,
        "BC4 mask PSNR too low: {psnr_bc4:.2} dB (RMS {rms_bc4:.2})"
    );

    // BC5 normal map
    let normals = make_normal_map(w, h);
    let ktx_bc5_a = encode_bc5_ktx2(w, h, &normals).expect("encode bc5");
    let ktx_bc5_b = encode_bc5_ktx2(w, h, &normals).expect("encode bc5 repeat");
    assert_eq!(
        ktx_bc5_a, ktx_bc5_b,
        "BC5 encoder must be byte-deterministic"
    );
    let parsed_bc5 = parse_ktx2(&ktx_bc5_a).expect("parse bc5");
    assert_eq!(parsed_bc5.format, CompressedTextureFormat::Bc5RgUnorm);
    assert_eq!(parsed_bc5.levels.len(), full_mip_count(w, h));
    let decoded_bc5 = decode_ktx2_mip_to_rgba8(parsed_bc5.format, &parsed_bc5.levels[0]).unwrap();
    let (psnr_bc5, rms_bc5) = compute_rgb_psnr_and_rms(&normals, &decoded_bc5);
    assert!(
        psnr_bc5 > 42.0,
        "BC5 normal map PSNR too low: {psnr_bc5:.2} dB (RMS {rms_bc5:.2})"
    );
}

#[test]
fn etc2_roundtrip_high_psnr_and_deterministic() {
    let w = 64;
    let h = 64;
    let rgba = make_smooth_rgba_gradient(w, h, false);
    let ktx_a = encode_etc2_ktx2(w, h, &rgba, true).expect("encode etc2");
    let ktx_b = encode_etc2_ktx2(w, h, &rgba, true).expect("encode etc2 repeat");
    assert_eq!(ktx_a, ktx_b, "ETC2 encoder must be byte-deterministic");
    let parsed = parse_ktx2(&ktx_a).expect("parse etc2");
    assert_eq!(parsed.format, CompressedTextureFormat::Etc2Rgb8UnormSrgb);
    assert_eq!(parsed.levels.len(), full_mip_count(w, h));
    let decoded = decode_ktx2_mip_to_rgba8(parsed.format, &parsed.levels[0]).unwrap();
    let (psnr, rms) = compute_rgb_psnr_and_rms(&rgba, &decoded);
    assert!(
        psnr > 34.0,
        "ETC2 gradient PSNR too low: {psnr:.2} dB (RMS {rms:.2})"
    );

    // Also test a high-contrast checkerboard/striped pattern (exercises Differential & Individual).
    let mut pattern = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let bright = ((x / 2) + (y / 2)) % 2 == 0;
            let px = if bright {
                [230u8, 70, 30, 255]
            } else {
                [30u8, 190, 210, 255]
            };
            pattern.extend_from_slice(&px);
        }
    }
    let ktx_pat = encode_etc2_ktx2(w, h, &pattern, false).expect("encode etc2 pattern");
    let parsed_pat = parse_ktx2(&ktx_pat).unwrap();
    assert_eq!(parsed_pat.format, CompressedTextureFormat::Etc2Rgb8Unorm);
    let decoded_pat = decode_ktx2_mip_to_rgba8(parsed_pat.format, &parsed_pat.levels[0]).unwrap();
    let (psnr_pat, rms_pat) = compute_rgb_psnr_and_rms(&pattern, &decoded_pat);
    assert!(
        psnr_pat > 28.0,
        "ETC2 pattern PSNR too low: {psnr_pat:.2} dB (RMS {rms_pat:.2})"
    );
}

#[test]
fn resize_rgba_for_compression_handles_odd_max_dim_pot_and_normals() {
    // 1) 513x257 -> 512x256 with resize_to_block
    let odd = make_smooth_rgba_gradient(513, 257, true);
    let r1 = resize_rgba_for_compression(513, 257, &odd, true, false, None, true, false).unwrap();
    let r1_rep =
        resize_rgba_for_compression(513, 257, &odd, true, false, None, true, false).unwrap();
    assert_eq!(r1, r1_rep, "resizer must be byte-deterministic");
    assert_eq!((r1.width, r1.height), (512, 256));
    assert_eq!(r1.resized_from, Some((513, 257)));
    assert_eq!(r1.rgba.len(), 512 * 256 * 4);

    // 2) 854x480 -> block-aligned 856x480 (upscale X by 2, unchanged Y)
    let video = make_smooth_rgba_gradient(854, 480, false);
    let r2 = resize_rgba_for_compression(854, 480, &video, true, false, None, true, false).unwrap();
    assert_eq!((r2.width, r2.height), (856, 480));
    assert_eq!(r2.resized_from, Some((854, 480)));

    // 3) max_dim = 128 preserving aspect ratio
    let r3 =
        resize_rgba_for_compression(513, 257, &odd, true, false, Some(128), true, false).unwrap();
    assert_eq!((r3.width, r3.height), (128, 64));
    assert_eq!(r3.resized_from, Some((513, 257)));

    // 4) power_of_two on 300x190 -> 256x128 (or 256x256) both POT & >= 4
    let rect = make_smooth_rgba_gradient(300, 190, false);
    let r4 = resize_rgba_for_compression(300, 190, &rect, true, false, None, true, true).unwrap();
    assert!(r4.width.is_power_of_two() && r4.width >= 4);
    assert!(r4.height.is_power_of_two() && r4.height >= 4);
    assert_eq!(r4.resized_from, Some((300, 190)));

    // 5) Already block-aligned 100x100 -> no-op
    let aligned = make_smooth_rgba_gradient(100, 100, false);
    let r5 =
        resize_rgba_for_compression(100, 100, &aligned, true, false, None, true, false).unwrap();
    assert_eq!((r5.width, r5.height), (100, 100));
    assert_eq!(r5.resized_from, None);
    assert_eq!(r5.rgba, aligned);

    // 6) Normal map resize keeps unit length normals
    let normals = make_normal_map(66, 66);
    let rn =
        resize_rgba_for_compression(66, 66, &normals, false, true, Some(32), true, false).unwrap();
    assert_eq!((rn.width, rn.height), (32, 32));
    for px in rn.rgba.as_chunks::<4>().0 {
        let nx = (f32::from(px[0]) / 255.0) * 2.0 - 1.0;
        let ny = (f32::from(px[1]) / 255.0) * 2.0 - 1.0;
        let nz = (f32::from(px[2]) / 255.0) * 2.0 - 1.0;
        let len = libm::sqrtf(nx * nx + ny * ny + nz * nz);
        assert!(
            (len - 1.0).abs() < 0.04,
            "resized normal should stay unit length, got {len} for {px:?}"
        );
    }
}

#[test]
fn unified_api_auto_selection_and_validation() {
    // 1) Grayscale linear mask -> Auto picks BC4
    let mask = make_grayscale_mask(32, 32);
    let out_mask = encode_rgba_to_ktx2(
        32,
        32,
        &mask,
        TextureEncodeOptions {
            format: TextureEncodeFormat::Auto,
            srgb: false,
            is_normal_map: false,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(out_mask.format, CompressedTextureFormat::Bc4RUnorm);
    assert!(!out_mask.has_alpha);
    assert_eq!(out_mask.mip_levels, 6);

    // 2) Normal map -> Auto picks BC7 UNORM (even if caller accidentally passed srgb: true!)
    let normals = make_normal_map(35, 35);
    let out_norm = encode_rgba_to_ktx2(
        35,
        35,
        &normals,
        TextureEncodeOptions {
            format: TextureEncodeFormat::Auto,
            srgb: true,
            is_normal_map: true,
            resize_to_block: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(out_norm.format, CompressedTextureFormat::Bc7RgbaUnorm);
    assert_eq!((out_norm.width, out_norm.height), (36, 36));
    assert_eq!(out_norm.resized_from, Some((35, 35)));

    // 3) Alpha sRGB sprite -> Auto picks BC7 sRGB with has_alpha = true
    let cutout = make_alpha_cutout_sprite(32, 32);
    let out_alpha = encode_rgba_to_ktx2(
        32,
        32,
        &cutout,
        TextureEncodeOptions {
            format: TextureEncodeFormat::Auto,
            srgb: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(out_alpha.format, CompressedTextureFormat::Bc7RgbaUnormSrgb);
    assert!(out_alpha.has_alpha);

    // 4) Non-block-aligned with resize_to_block = false fails cleanly
    let odd = make_smooth_rgba_gradient(13, 13, false);
    assert!(
        encode_rgba_to_ktx2(
            13,
            13,
            &odd,
            TextureEncodeOptions {
                resize_to_block: false,
                ..Default::default()
            }
        )
        .is_err()
    );
}

#[test]
fn large_parallel_encoding_is_deterministic_and_reports_psnr() {
    let w = 128;
    let h = 128;
    let grad = make_smooth_rgba_gradient(w, h, true);
    let cutout = make_alpha_cutout_sprite(w, h);
    let mask = make_grayscale_mask(w, h);
    let normals = make_normal_map(w, h);

    // BC7 RGBA gradient + alpha cutout (triggers parallel block rows)
    let bc7_a = encode_bc7_ktx2(w, h, &grad, true).unwrap();
    let bc7_b = encode_bc7_ktx2(w, h, &grad, true).unwrap();
    assert_eq!(bc7_a, bc7_b);
    let bc7_dec = decode_ktx2_mip_to_rgba8(
        CompressedTextureFormat::Bc7RgbaUnormSrgb,
        &parse_ktx2(&bc7_a).unwrap().levels[0],
    )
    .unwrap();
    let (bc7_psnr, _) = compute_rgba_psnr_and_rms(&grad, &bc7_dec);

    let bc7_cut = encode_bc7_ktx2(w, h, &cutout, true).unwrap();
    let bc7_cut_dec = decode_ktx2_mip_to_rgba8(
        CompressedTextureFormat::Bc7RgbaUnormSrgb,
        &parse_ktx2(&bc7_cut).unwrap().levels[0],
    )
    .unwrap();
    let (bc7_cut_psnr, _) = compute_rgba_psnr_and_rms(&cutout, &bc7_cut_dec);

    // BC1
    let bc1_a = encode_bc1_ktx2(w, h, &grad, true).unwrap();
    let bc1_b = encode_bc1_ktx2(w, h, &grad, true).unwrap();
    assert_eq!(bc1_a, bc1_b);
    let bc1_dec = decode_ktx2_mip_to_rgba8(
        CompressedTextureFormat::Bc1RgbaUnormSrgb,
        &parse_ktx2(&bc1_a).unwrap().levels[0],
    )
    .unwrap();
    let (bc1_psnr, _) = compute_rgb_psnr_and_rms(&grad, &bc1_dec);

    // BC4
    let bc4_a = encode_bc4_ktx2(w, h, &mask).unwrap();
    let bc4_b = encode_bc4_ktx2(w, h, &mask).unwrap();
    assert_eq!(bc4_a, bc4_b);
    let bc4_dec = decode_ktx2_mip_to_rgba8(
        CompressedTextureFormat::Bc4RUnorm,
        &parse_ktx2(&bc4_a).unwrap().levels[0],
    )
    .unwrap();
    let (bc4_psnr, _) = compute_rgb_psnr_and_rms(&mask, &bc4_dec);

    // BC5
    let bc5_a = encode_bc5_ktx2(w, h, &normals).unwrap();
    let bc5_b = encode_bc5_ktx2(w, h, &normals).unwrap();
    assert_eq!(bc5_a, bc5_b);
    let bc5_dec = decode_ktx2_mip_to_rgba8(
        CompressedTextureFormat::Bc5RgUnorm,
        &parse_ktx2(&bc5_a).unwrap().levels[0],
    )
    .unwrap();
    let (bc5_psnr, _) = compute_rgb_psnr_and_rms(&normals, &bc5_dec);

    // ETC2
    let etc2_a = encode_etc2_ktx2(w, h, &grad, true).unwrap();
    let etc2_b = encode_etc2_ktx2(w, h, &grad, true).unwrap();
    assert_eq!(etc2_a, etc2_b);
    let etc2_dec = decode_ktx2_mip_to_rgba8(
        CompressedTextureFormat::Etc2Rgb8UnormSrgb,
        &parse_ktx2(&etc2_a).unwrap().levels[0],
    )
    .unwrap();
    let (etc2_psnr, _) = compute_rgb_psnr_and_rms(&grad, &etc2_dec);

    eprintln!(
        "PSNR summary (128x128): BC7_RGBA={bc7_psnr:.2}dB BC7_Cutout={bc7_cut_psnr:.2}dB BC1={bc1_psnr:.2}dB BC4={bc4_psnr:.2}dB BC5={bc5_psnr:.2}dB ETC2={etc2_psnr:.2}dB"
    );
    assert!(bc7_psnr > 36.0);
    assert!(bc7_cut_psnr > 34.0);
    assert!(bc1_psnr > 34.0);
    assert!(bc4_psnr > 45.0);
    assert!(bc5_psnr > 42.0);
    assert!(etc2_psnr > 34.0);
}
