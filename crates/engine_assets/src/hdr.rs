//! Pure-Rust Radiance `.hdr` (RGBE) image decoder and binary16/RGBE encoder.
//!
//! Supports `#?RADIANCE` and `#?RGBE` headers, `FORMAT=32-bit_rle_rgbe`,
//! optional `EXPOSURE=` scaling, `-Y <h> +X <w>` scanline layout, uncompressed
//! RGBE, legacy old-style RLE, and adaptive new-style RLE scanlines.
//! Uses deterministic bit-exact exponent arithmetic and `libm` only.

/// Maximum accepted `.hdr` file size in bytes (32 MiB).
pub const MAX_HDR_BYTES: usize = 32 * 1024 * 1024;
/// Maximum accepted `.hdr` image width in pixels.
pub const MAX_HDR_WIDTH: u32 = 4096;
/// Maximum accepted `.hdr` image height in pixels.
pub const MAX_HDR_HEIGHT: u32 = 2048;
/// Maximum header section size in bytes before the resolution line.
const MAX_HEADER_BYTES: usize = 64 * 1024;
/// Maximum finite IEEE 754 binary16 value (used when packing GPU `Rgba16Float` textures).
const MAX_F16_FINITE: f32 = 65504.0;

/// Linear-light floating-point RGB HDR image decoded from a Radiance `.hdr` file.
#[derive(Clone, Debug, PartialEq)]
pub struct HdrImage {
    pub width: u32,
    pub height: u32,
    /// Row-major top-to-bottom, left-to-right linear RGB radiance values (`len == width * height`).
    pub rgb: Vec<[f32; 3]>,
}

impl HdrImage {
    /// Pack the image into tightly-packed little-endian `Rgba16Float` bytes (`width * height * 8`).
    ///
    /// Non-finite or negative channels clamp to `0.0`; finite channels clamp to `65504.0`
    /// so GPU texture sampling never produces `Inf` or `NaN`. Alpha is always `1.0`.
    pub fn to_rgba16f_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.rgb.len() * 8);
        let alpha_one = f32_to_f16_bits(1.0).to_le_bytes();
        for &[r, g, b] in &self.rgb {
            let rh = f32_to_f16_bits(sanitize_hdr_channel(r)).to_le_bytes();
            let gh = f32_to_f16_bits(sanitize_hdr_channel(g)).to_le_bytes();
            let bh = f32_to_f16_bits(sanitize_hdr_channel(b)).to_le_bytes();
            out.extend_from_slice(&rh);
            out.extend_from_slice(&gh);
            out.extend_from_slice(&bh);
            out.extend_from_slice(&alpha_one);
        }
        out
    }
}

#[inline]
fn sanitize_hdr_channel(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value.min(MAX_F16_FINITE)
    } else {
        0.0
    }
}

/// Returns `true` when `bytes` begins with a Radiance `.hdr` magic signature.
pub fn is_hdr(bytes: &[u8]) -> bool {
    bytes.starts_with(b"#?RADIANCE") || bytes.starts_with(b"#?RGBE")
}

/// Deterministic IEEE 754 binary32 -> binary16 conversion (round-to-nearest-even).
pub fn f32_to_f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mantissa = bits & 0x007f_ffff;

    if exp == 0xff {
        // Inf or NaN
        if mantissa == 0 {
            return sign | 0x7c00;
        }
        let payload = ((mantissa >> 13) as u16) | 1;
        return sign | 0x7e00 | payload;
    }

    let unbiased = exp - 127;
    if unbiased > 15 {
        // Overflow to signed infinity
        return sign | 0x7c00;
    }
    if unbiased >= -14 {
        // Normal binary16 number
        let half_exp = ((unbiased + 15) as u32) << 10;
        let shifted = mantissa >> 13;
        let round_bit = (mantissa >> 12) & 1;
        let sticky = mantissa & 0x0fff;
        let round_up = u32::from(round_bit != 0 && (sticky != 0 || (shifted & 1) != 0));
        let packed = half_exp + shifted + round_up;
        return sign | (packed as u16);
    }
    if unbiased < -25 {
        // Underflow to signed zero
        return sign;
    }

    // Subnormal binary16 number (exponent -25..=-15)
    let full_mantissa = mantissa | 0x0080_0000;
    let shift = (-14 - unbiased) as u32 + 13;
    let shifted = full_mantissa >> shift;
    let halfway = 1u32 << (shift - 1);
    let remainder = full_mantissa & ((1u32 << shift) - 1);
    let round_up = u32::from(remainder > halfway || (remainder == halfway && (shifted & 1) != 0));
    sign | ((shifted + round_up) as u16)
}

/// Exact power of two `2^(e - 136)` for RGBE exponent byte `e in 1..=255` without transcendentals.
#[inline]
fn rgbe_exponent_scale(exponent: u8) -> f32 {
    let exp = i32::from(exponent) - 136; // range: -135..=119
    if exp >= -126 {
        f32::from_bits(((exp + 127) as u32) << 23)
    } else {
        // Exact IEEE 754 binary32 subnormal: 2^exp for exp in -135..=-127
        f32::from_bits(1u32 << ((exp + 149) as u32))
    }
}

#[inline]
fn rgbe_to_rgb(rgbe: [u8; 4], inv_exposure: f32) -> Result<[f32; 3], String> {
    if rgbe[3] == 0 {
        return Ok([0.0, 0.0, 0.0]);
    }
    let scale = rgbe_exponent_scale(rgbe[3]) * inv_exposure;
    let r = f32::from(rgbe[0]) * scale;
    let g = f32::from(rgbe[1]) * scale;
    let b = f32::from(rgbe[2]) * scale;
    if !r.is_finite() || !g.is_finite() || !b.is_finite() || r < 0.0 || g < 0.0 || b < 0.0 {
        return Err("HDR pixel decoded to non-finite or negative radiance".into());
    }
    Ok([r, g, b])
}

fn read_line<'a>(bytes: &'a [u8], cursor: &mut usize) -> Result<&'a str, String> {
    let start = *cursor;
    if start >= bytes.len() {
        return Err("Unexpected end of HDR header".into());
    }
    let rel_end = bytes[start..]
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(|| "Unterminated line in HDR header".to_string())?;
    let mut end = start + rel_end;
    *cursor = end + 1;
    if end > start && bytes[end - 1] == b'\r' {
        end -= 1;
    }
    std::str::from_utf8(&bytes[start..end])
        .map_err(|_| "HDR header contains non-UTF-8 bytes".to_string())
}

fn parse_resolution_line(line: &str) -> Result<(u32, u32), String> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.len() != 4 || tokens[0] != "-Y" || tokens[2] != "+X" {
        return Err("HDR resolution line must have `-Y <height> +X <width>` format".into());
    }
    let height: u32 = tokens[1]
        .parse()
        .map_err(|_| "Invalid HDR height in resolution line".to_string())?;
    let width: u32 = tokens[3]
        .parse()
        .map_err(|_| "Invalid HDR width in resolution line".to_string())?;
    if width == 0 || height == 0 || width > MAX_HDR_WIDTH || height > MAX_HDR_HEIGHT {
        return Err(format!(
            "HDR dimensions {width}x{height} exceed supported bounds 1..={MAX_HDR_WIDTH} x 1..={MAX_HDR_HEIGHT}"
        ));
    }
    Ok((width, height))
}

fn decode_adaptive_rle_scanline(
    bytes: &[u8],
    cursor: &mut usize,
    width: usize,
    scanline: &mut [[u8; 4]],
) -> Result<(), String> {
    for channel in 0..4usize {
        let mut x = 0usize;
        while x < width {
            if *cursor >= bytes.len() {
                return Err("Truncated HDR adaptive RLE scanline".into());
            }
            let code = bytes[*cursor];
            *cursor += 1;
            if code > 128 {
                let count = usize::from(code - 128);
                if x + count > width || *cursor >= bytes.len() {
                    return Err("Malformed or truncated HDR adaptive RLE run".into());
                }
                let value = bytes[*cursor];
                *cursor += 1;
                for slot in &mut scanline[x..x + count] {
                    slot[channel] = value;
                }
                x += count;
            } else {
                let count = usize::from(code);
                if count == 0 || x + count > width || *cursor + count > bytes.len() {
                    return Err("Malformed or truncated HDR adaptive RLE literal".into());
                }
                for (i, &value) in bytes[*cursor..*cursor + count].iter().enumerate() {
                    scanline[x + i][channel] = value;
                }
                *cursor += count;
                x += count;
            }
        }
    }
    Ok(())
}

fn decode_legacy_or_raw_scanline(
    bytes: &[u8],
    cursor: &mut usize,
    width: usize,
    scanline: &mut [[u8; 4]],
) -> Result<(), String> {
    let mut x = 0usize;
    let mut rshift = 0u32;
    let mut prev = [0u8; 4];
    while x < width {
        if *cursor + 4 > bytes.len() {
            return Err("Truncated HDR RGBE scanline".into());
        }
        let tuple = [
            bytes[*cursor],
            bytes[*cursor + 1],
            bytes[*cursor + 2],
            bytes[*cursor + 3],
        ];
        *cursor += 4;
        if tuple[0] == 1 && tuple[1] == 1 && tuple[2] == 1 {
            if x == 0 || rshift >= 24 {
                return Err("Malformed legacy RLE repeat in HDR scanline".into());
            }
            let count = usize::from(tuple[3]) << rshift;
            if count == 0 || x + count > width {
                return Err("Legacy RLE repeat exceeds HDR scanline width".into());
            }
            for slot in &mut scanline[x..x + count] {
                *slot = prev;
            }
            x += count;
            rshift += 8;
        } else {
            scanline[x] = tuple;
            prev = tuple;
            x += 1;
            rshift = 0;
        }
    }
    Ok(())
}

/// Decode a Radiance `.hdr` (RGBE) file into linear floating-point RGB pixels.
pub fn decode_hdr(bytes: &[u8]) -> Result<HdrImage, String> {
    if bytes.is_empty() {
        return Err("HDR input is empty".into());
    }
    if bytes.len() > MAX_HDR_BYTES {
        return Err(format!(
            "HDR input exceeds maximum allowed size of {} MiB",
            MAX_HDR_BYTES / (1024 * 1024)
        ));
    }
    let mut cursor = 0usize;
    let magic = read_line(bytes, &mut cursor)?;
    if magic != "#?RADIANCE" && magic != "#?RGBE" {
        return Err("HDR input must start with `#?RADIANCE` or `#?RGBE`".into());
    }

    let mut format_ok = false;
    let mut exposure = 1.0f32;
    loop {
        if cursor > MAX_HEADER_BYTES {
            return Err("HDR header exceeds 64 KiB limit".into());
        }
        let line = read_line(bytes, &mut cursor)?;
        if line.is_empty() {
            break;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(fmt) = line.strip_prefix("FORMAT=") {
            if fmt.trim() != "32-bit_rle_rgbe" {
                return Err(format!(
                    "Unsupported HDR FORMAT `{}`; only `32-bit_rle_rgbe` is supported",
                    fmt.trim()
                ));
            }
            format_ok = true;
        } else if let Some(exp_str) = line.strip_prefix("EXPOSURE=") {
            let value: f32 = exp_str
                .trim()
                .parse()
                .map_err(|_| "Invalid HDR EXPOSURE value".to_string())?;
            if !value.is_finite() || value <= 0.0 {
                return Err("HDR EXPOSURE must be finite and strictly positive".into());
            }
            exposure *= value;
            if !exposure.is_finite() || exposure <= 0.0 {
                return Err("Cumulative HDR EXPOSURE overflowed".into());
            }
        }
    }
    if !format_ok {
        return Err("HDR header is missing `FORMAT=32-bit_rle_rgbe`".into());
    }

    let resolution_line = read_line(bytes, &mut cursor)?;
    let (width, height) = parse_resolution_line(resolution_line)?;
    let inv_exposure = 1.0 / exposure;
    if !inv_exposure.is_finite() || inv_exposure <= 0.0 {
        return Err("HDR inverse exposure is not finite".into());
    }

    let w = width as usize;
    let h = height as usize;
    let pixel_count = w
        .checked_mul(h)
        .ok_or_else(|| "HDR pixel count overflow".to_string())?;
    let mut rgb = Vec::with_capacity(pixel_count);
    let mut scanline = vec![[0u8; 4]; w];

    for _ in 0..h {
        if cursor + 4 > bytes.len() {
            return Err("Truncated HDR scanline data".into());
        }
        let b0 = bytes[cursor];
        let b1 = bytes[cursor + 1];
        let b2 = bytes[cursor + 2];
        let b3 = bytes[cursor + 3];
        let is_adaptive_rle = (8..=0x7fff).contains(&w) && b0 == 2 && b1 == 2 && (b2 & 0x80) == 0;
        if is_adaptive_rle {
            let encoded_width = (usize::from(b2) << 8) | usize::from(b3);
            if encoded_width != w {
                return Err(format!(
                    "HDR adaptive RLE scanline width {encoded_width} does not match header width {w}"
                ));
            }
            cursor += 4;
            decode_adaptive_rle_scanline(bytes, &mut cursor, w, &mut scanline)?;
        } else {
            decode_legacy_or_raw_scanline(bytes, &mut cursor, w, &mut scanline)?;
        }
        for &rgbe in &scanline {
            rgb.push(rgbe_to_rgb(rgbe, inv_exposure)?);
        }
    }

    Ok(HdrImage { width, height, rgb })
}

#[inline]
fn rgb_to_rgbe(rgb: [f32; 3], x: usize, width: u32) -> [u8; 4] {
    let r = if rgb[0].is_finite() && rgb[0] > 0.0 {
        rgb[0]
    } else {
        0.0
    };
    let g = if rgb[1].is_finite() && rgb[1] > 0.0 {
        rgb[1]
    } else {
        0.0
    };
    let b = if rgb[2].is_finite() && rgb[2] > 0.0 {
        rgb[2]
    } else {
        0.0
    };
    let max_val = r.max(g).max(b);
    if max_val < 1e-32 {
        return [0, 0, 0, 0];
    }
    let (mantissa, exp) = libm::frexpf(max_val);
    let biased = exp + 128;
    if biased <= 0 {
        return [0, 0, 0, 0];
    }
    let e = biased.min(255) as u8;
    let scale = (mantissa * 256.0) / max_val;
    let mut out = [
        (r * scale).round().clamp(0.0, 255.0) as u8,
        (g * scale).round().clamp(0.0, 255.0) as u8,
        (b * scale).round().clamp(0.0, 255.0) as u8,
        e,
    ];
    // Avoid emitting literal tuples that collide with legacy RLE (`1, 1, 1, count`)
    // or scanline-leading adaptive RLE markers (`2, 2, w_hi, w_lo`).
    if out[0] == 1 && out[1] == 1 && out[2] == 1 {
        out[0] = 2;
    }
    if x == 0 && (8..=0x7fff).contains(&width) && out[0] == 2 && out[1] == 2 && (out[2] & 0x80) == 0
    {
        out[0] = 3;
    }
    out
}

/// Encode an [`HdrImage`] into standard uncompressed Radiance `.hdr` bytes for round-trip tests.
pub fn encode_hdr_uncompressed(image: &HdrImage) -> Vec<u8> {
    let header = format!(
        "#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {} +X {}\n",
        image.height, image.width
    );
    let w = image.width as usize;
    let mut out = Vec::with_capacity(header.len() + image.rgb.len() * 4);
    out.extend_from_slice(header.as_bytes());
    for (index, &rgb) in image.rgb.iter().enumerate() {
        let x = if w > 0 { index % w } else { 0 };
        out.extend_from_slice(&rgb_to_rgbe(rgb, x, image.width));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f16_bits_to_f32(bits: u16) -> f32 {
        let sign = u32::from(bits & 0x8000) << 16;
        let exp = (bits >> 10) & 0x1f;
        let mant = u32::from(bits & 0x03ff);
        if exp == 0 {
            if mant == 0 {
                return f32::from_bits(sign);
            }
            let mut m = mant;
            let mut e = -14i32;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03ff;
            return f32::from_bits(sign | (((e + 127) as u32) << 23) | (m << 13));
        }
        if exp == 31 {
            return f32::from_bits(sign | 0x7f80_0000 | (mant << 13));
        }
        f32::from_bits(sign | ((u32::from(exp) + 112) << 23) | (mant << 13))
    }

    #[test]
    fn roundtrip_uncompressed_hdr_preserves_high_dynamic_range_radiance() {
        let image = HdrImage {
            width: 4,
            height: 2,
            rgb: vec![
                [0.0, 0.0, 0.0],
                [0.25, 0.5, 1.0],
                [12.5, 24.0, 48.0],
                [150.0, 80.0, 20.0],
                [0.005, 0.01, 0.02],
                [1.0, 1.0, 1.0],
                [35.0, 10.0, 5.0],
                [0.125, 2.75, 18.25],
            ],
        };
        let encoded = encode_hdr_uncompressed(&image);
        assert!(is_hdr(&encoded));
        let decoded = decode_hdr(&encoded).expect("uncompressed HDR should decode cleanly");
        assert_eq!(decoded.width, 4);
        assert_eq!(decoded.height, 2);
        assert_eq!(decoded.rgb.len(), 8);
        for (expected, actual) in image.rgb.iter().zip(&decoded.rgb) {
            for c in 0..3 {
                let tol = (expected[c] * 0.02).max(1e-4);
                assert!(
                    (expected[c] - actual[c]).abs() <= tol,
                    "channel {c}: expected {}, got {}",
                    expected[c],
                    actual[c]
                );
            }
        }
    }

    #[test]
    fn decodes_legacy_rle_and_rgbe_magic_with_exposure() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(
            b"#?RGBE\r\n# comment\r\nEXPOSURE=2.0\r\nFORMAT=32-bit_rle_rgbe\r\n\r\n-Y 1 +X 6\r\n",
        );
        // Pixel 0: [128, 64, 32, 134] => scale = 2^(134-136) = 0.25 => RGB before exposure = [32, 16, 8]
        // After EXPOSURE=2.0 division => [16, 8, 4]
        bytes.extend_from_slice(&[128, 64, 32, 134]);
        // Legacy RLE repeat 4 times => fills pixels 1..=4
        bytes.extend_from_slice(&[1, 1, 1, 4]);
        // Pixel 5: zero
        bytes.extend_from_slice(&[0, 0, 0, 0]);

        let decoded = decode_hdr(&bytes).expect("legacy RLE HDR should decode");
        assert_eq!((decoded.width, decoded.height), (6, 1));
        for px in &decoded.rgb[0..5] {
            assert_eq!(*px, [16.0, 8.0, 4.0]);
        }
        assert_eq!(decoded.rgb[5], [0.0, 0.0, 0.0]);
    }

    #[test]
    fn decodes_adaptive_new_style_rle_scanlines() {
        // Width = 10 (>= 8) to activate adaptive RLE framing
        let width = 10u16;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2 +X 10\n");

        // Scanline 0: adaptive RLE with mixed run-length and literal packets
        bytes.extend_from_slice(&[2, 2, (width >> 8) as u8, (width & 0xff) as u8]);
        // R plane: run of 6 x 200, then 4 literals [100, 100, 100, 100]
        bytes.extend_from_slice(&[128 + 6, 200, 4, 100, 100, 100, 100]);
        // G plane: run of 10 x 50
        bytes.extend_from_slice(&[128 + 10, 50]);
        // B plane: run of 10 x 25
        bytes.extend_from_slice(&[128 + 10, 25]);
        // E plane: run of 10 x 136 (scale = 2^0 = 1.0 => exact byte values!)
        bytes.extend_from_slice(&[128 + 10, 136]);

        // Scanline 1: adaptive RLE all constant [16, 32, 64, 132] (scale = 2^-4 = 1/16 => [1, 2, 4])
        bytes.extend_from_slice(&[2, 2, 0, 10]);
        bytes.extend_from_slice(&[128 + 10, 16, 128 + 10, 32, 128 + 10, 64, 128 + 10, 132]);

        let decoded = decode_hdr(&bytes).expect("adaptive RLE HDR should decode");
        assert_eq!((decoded.width, decoded.height), (10, 2));
        for x in 0..6 {
            assert_eq!(decoded.rgb[x], [200.0, 50.0, 25.0]);
        }
        for x in 6..10 {
            assert_eq!(decoded.rgb[x], [100.0, 50.0, 25.0]);
        }
        for x in 10..20 {
            assert_eq!(decoded.rgb[x], [1.0, 2.0, 4.0]);
        }
    }

    #[test]
    fn binary16_conversion_and_rgba16f_bytes_are_deterministic() {
        assert_eq!(f32_to_f16_bits(0.0), 0x0000);
        assert_eq!(f32_to_f16_bits(-0.0), 0x8000);
        assert_eq!(f32_to_f16_bits(1.0), 0x3c00);
        assert_eq!(f32_to_f16_bits(-2.0), 0xc000);
        assert_eq!(f32_to_f16_bits(0.5), 0x3800);
        assert_eq!(f32_to_f16_bits(65504.0), 0x7bff);
        assert_eq!(f32_to_f16_bits(100_000.0), 0x7c00); // +Inf
        assert!((f16_bits_to_f32(f32_to_f16_bits(12.5)) - 12.5).abs() < 1e-3);
        assert!(f16_bits_to_f32(f32_to_f16_bits(f32::NAN)).is_nan());

        let img = HdrImage {
            width: 2,
            height: 1,
            rgb: vec![[12.5, 0.5, 100_000.0], [-1.0, f32::NAN, 0.0]],
        };
        let bytes = img.to_rgba16f_bytes();
        assert_eq!(bytes.len(), 16);
        let u16s: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        // Pixel 0: [12.5, 0.5, clamped 65504.0, 1.0]
        assert_eq!(f16_bits_to_f32(u16s[0]), 12.5);
        assert_eq!(f16_bits_to_f32(u16s[1]), 0.5);
        assert_eq!(u16s[2], 0x7bff);
        assert_eq!(u16s[3], 0x3c00);
        // Pixel 1: negative & NaN sanitized to 0.0, alpha 1.0
        assert_eq!(&u16s[4..8], &[0, 0, 0, 0x3c00]);
    }

    #[test]
    fn rejects_malformed_oversized_and_truncated_hdr_inputs() {
        assert!(decode_hdr(b"").is_err());
        assert!(decode_hdr(b"NOT_HDR\n\n-Y 1 +X 1\n\0\0\0\0").is_err());
        assert!(decode_hdr(b"#?RADIANCE\n\n-Y 1 +X 1\n\0\0\0\0").is_err()); // missing FORMAT
        assert!(decode_hdr(b"#?RADIANCE\nFORMAT=32-bit_rle_xyze\n\n-Y 1 +X 1\n\0\0\0\0").is_err());
        assert!(
            decode_hdr(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\nEXPOSURE=0\n\n-Y 1 +X 1\n\0\0\0\0")
                .is_err()
        );
        assert!(
            decode_hdr(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\nEXPOSURE=-1\n\n-Y 1 +X 1\n\0\0\0\0")
                .is_err()
        );
        // Oversized dimensions
        assert!(
            decode_hdr(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2049 +X 4\n\0\0\0\0").is_err()
        );
        assert!(
            decode_hdr(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 4 +X 4097\n\0\0\0\0").is_err()
        );
        assert!(decode_hdr(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n+Y 2 +X 4\n\0\0\0\0").is_err());
        // Truncated uncompressed scanline
        assert!(
            decode_hdr(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 2\n\x80\x80\x80").is_err()
        );
        // Legacy RLE repeat at x=0
        assert!(
            decode_hdr(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 2\n\x01\x01\x01\x02")
                .is_err()
        );
        // Adaptive RLE width mismatch
        assert!(
            decode_hdr(
                b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 8\n\x02\x02\x00\x09\x88\x00"
            )
            .is_err()
        );
        // Adaptive RLE overrun (run of 10 into width 8)
        assert!(
            decode_hdr(
                b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 8\n\x02\x02\x00\x08\x8a\x00"
            )
            .is_err()
        );
        // Oversized byte length (> 32 MiB)
        let oversized = vec![0u8; MAX_HDR_BYTES + 1];
        assert!(decode_hdr(&oversized).is_err());
    }
}
