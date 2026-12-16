//! Pure-Rust, zero-dependency bounded RFC 2083 PNG + RFC 1950/1951 zlib/DEFLATE codec.
//!
//! Enforces strict size, dimension, pixel-count, CRC-32, Adler-32, and inflated-byte
//! bounds before allocating so malformed or zip-bomb inputs can never OOM the host.

pub const PNG_SIGNATURE: [u8; 8] = *b"\x89PNG\r\n\x1a\n";
pub const MAX_PNG_FILE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_IMAGE_DIMENSION: u32 = 4096;
pub const MAX_IMAGE_PIXELS: u64 = 4_194_304;
pub const MAX_INFLATED_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Decodes a bounded PNG byte slice into canonical 8-bit RGBA pixels.
pub fn decode_png_rgba(bytes: &[u8]) -> Result<RgbaImage, String> {
    if bytes.len() > MAX_PNG_FILE_BYTES {
        return Err(format!(
            "PNG file exceeds {} MiB limit ({} bytes)",
            MAX_PNG_FILE_BYTES / (1024 * 1024),
            bytes.len()
        ));
    }
    if bytes.len() < PNG_SIGNATURE.len() || bytes[..8] != PNG_SIGNATURE {
        return Err("File does not start with a valid PNG signature".into());
    }

    let mut pos = 8usize;
    let mut ihdr: Option<Ihdr> = None;
    let mut palette: Option<Vec<[u8; 3]>> = None;
    let mut trns: Option<Vec<u8>> = None;
    let mut idat = Vec::new();
    let mut saw_iend = false;

    while pos < bytes.len() {
        if bytes.len() - pos < 12 {
            return Err("Truncated PNG chunk header".into());
        }
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let kind: [u8; 4] = [
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ];
        pos += 8;
        if bytes.len() - pos < len + 4 {
            return Err("Truncated PNG chunk payload".into());
        }
        let data = &bytes[pos..pos + len];
        let expected_crc = u32::from_be_bytes([
            bytes[pos + len],
            bytes[pos + len + 1],
            bytes[pos + len + 2],
            bytes[pos + len + 3],
        ]);
        let actual_crc = crc32_chunk(&kind, data);
        if actual_crc != expected_crc {
            return Err(format!(
                "PNG chunk '{}' failed CRC-32 verification",
                String::from_utf8_lossy(&kind)
            ));
        }
        pos += len + 4;

        match &kind {
            b"IHDR" => {
                if ihdr.is_some() {
                    return Err("Duplicate PNG IHDR chunk".into());
                }
                ihdr = Some(parse_ihdr(data)?);
            }
            b"PLTE" => {
                if ihdr.is_none() {
                    return Err("PNG PLTE chunk appeared before IHDR".into());
                }
                if len == 0 || !len.is_multiple_of(3) || len / 3 > 256 {
                    return Err("Invalid PNG PLTE palette length".into());
                }
                let mut entries = Vec::with_capacity(len / 3);
                for &rgb in data.as_chunks::<3>().0 {
                    entries.push(rgb);
                }
                palette = Some(entries);
            }
            b"tRNS" => {
                if ihdr.is_none() {
                    return Err("PNG tRNS chunk appeared before IHDR".into());
                }
                trns = Some(data.to_vec());
            }
            b"IDAT" => {
                if ihdr.is_none() {
                    return Err("PNG IDAT chunk appeared before IHDR".into());
                }
                if idat.len().saturating_add(len) > MAX_PNG_FILE_BYTES {
                    return Err("PNG IDAT stream exceeds maximum file bound".into());
                }
                idat.extend_from_slice(data);
            }
            b"IEND" => {
                if len != 0 {
                    return Err("PNG IEND chunk must be empty".into());
                }
                saw_iend = true;
                break;
            }
            _ => {
                // Unknown ancillary chunks are safely ignored; unknown critical chunks are rejected.
                if (kind[0] & 0x20) == 0 {
                    return Err(format!(
                        "Unsupported critical PNG chunk '{}'",
                        String::from_utf8_lossy(&kind)
                    ));
                }
            }
        }
    }

    let header = ihdr.ok_or_else(|| "PNG is missing required IHDR chunk".to_string())?;
    if !saw_iend {
        return Err("PNG is missing terminal IEND chunk".into());
    }
    if idat.is_empty() {
        return Err("PNG contains no IDAT image data".into());
    }
    if header.color_type == 3 && palette.is_none() {
        return Err("Indexed PNG is missing required PLTE palette chunk".into());
    }

    let expected_raw_len = expected_inflated_len(&header)?;
    if expected_raw_len > MAX_INFLATED_BYTES {
        return Err(format!(
            "PNG decoded scanlines ({expected_raw_len} bytes) exceed safety limit"
        ));
    }
    let inflated = zlib_decompress(&idat, expected_raw_len)?;
    if inflated.len() != expected_raw_len {
        return Err(format!(
            "PNG inflated data length {} does not match expected scanline size {}",
            inflated.len(),
            expected_raw_len
        ));
    }

    let rgba = if header.interlace == 0 {
        decode_non_interlaced(&header, &inflated, palette.as_deref(), trns.as_deref())?
    } else {
        decode_adam7(&header, &inflated, palette.as_deref(), trns.as_deref())?
    };

    Ok(RgbaImage {
        width: header.width,
        height: header.height,
        rgba,
    })
}

/// Encodes canonical 8-bit RGBA pixels into a deterministic standard PNG byte stream.
pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0
        || height == 0
        || width > MAX_IMAGE_DIMENSION
        || height > MAX_IMAGE_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return Err(format!(
            "PNG dimensions {}x{} exceed valid bounds (1..={} per axis, <= {} pixels)",
            width, height, MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS
        ));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "PNG RGBA buffer size overflow".to_string())?;
    if rgba.len() != expected {
        return Err(format!(
            "PNG RGBA buffer length {} does not match {}x{}x4 ({})",
            rgba.len(),
            width,
            height,
            expected
        ));
    }

    let row_bytes = width as usize * 4;
    let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
    for row in rgba.chunks_exact(row_bytes) {
        raw.push(0u8); // Filter type 0 (None)
        raw.extend_from_slice(row);
    }

    // Wrap raw scanlines in valid RFC 1950 zlib + RFC 1951 stored DEFLATE blocks.
    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65_535 + 1) * 5 + 6);
    zlib.push(0x78); // CM=8 (DEFLATE), CINFO=7 (32K window)
    zlib.push(0x01); // FCHECK passes (0x7801 % 31 == 0), no dict, fastest level
    let mut offset = 0usize;
    while offset < raw.len() {
        let chunk_len = (raw.len() - offset).min(65_535);
        let is_final = offset + chunk_len == raw.len();
        zlib.push(if is_final { 0x01 } else { 0x00 });
        let len16 = chunk_len as u16;
        zlib.extend_from_slice(&len16.to_le_bytes());
        zlib.extend_from_slice(&(!len16).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + chunk_len]);
        offset += chunk_len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::with_capacity(8 + 25 + 12 + zlib.len() + 12);
    out.extend_from_slice(&PNG_SIGNATURE);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth 8
    ihdr[9] = 6; // color type RGBA
    ihdr[10] = 0; // compression DEFLATE
    ihdr[11] = 0; // adaptive filter
    ihdr[12] = 0; // non-interlaced
    write_chunk(&mut out, b"IHDR", &ihdr);
    write_chunk(&mut out, b"IDAT", &zlib);
    write_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

#[derive(Clone, Copy, Debug)]
struct Ihdr {
    width: u32,
    height: u32,
    bit_depth: u8,
    color_type: u8,
    interlace: u8,
}

impl Ihdr {
    fn channels(&self) -> usize {
        match self.color_type {
            0 | 3 => 1,
            2 => 3,
            4 => 2,
            6 => 4,
            _ => 0,
        }
    }

    fn bits_per_pixel(&self) -> usize {
        self.channels() * usize::from(self.bit_depth)
    }

    fn filter_bpp(&self) -> usize {
        self.bits_per_pixel().div_ceil(8).max(1)
    }

    fn row_bytes(&self, width: u32) -> usize {
        (width as usize * self.bits_per_pixel()).div_ceil(8)
    }
}

fn parse_ihdr(data: &[u8]) -> Result<Ihdr, String> {
    if data.len() != 13 {
        return Err(format!("Invalid PNG IHDR length {}", data.len()));
    }
    let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    let bit_depth = data[8];
    let color_type = data[9];
    let compression = data[10];
    let filter = data[11];
    let interlace = data[12];
    if width == 0
        || height == 0
        || width > MAX_IMAGE_DIMENSION
        || height > MAX_IMAGE_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return Err(format!(
            "PNG dimensions {}x{} exceed bounds (1..={} per axis, <= {} pixels)",
            width, height, MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS
        ));
    }
    if compression != 0 || filter != 0 || interlace > 1 {
        return Err("Unsupported PNG compression, filter, or interlace method".into());
    }
    let valid_depth = match color_type {
        0 => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
        2 | 4 | 6 => matches!(bit_depth, 8 | 16),
        3 => matches!(bit_depth, 1 | 2 | 4 | 8),
        _ => false,
    };
    if !valid_depth {
        return Err(format!(
            "Unsupported PNG color_type={color_type} bit_depth={bit_depth}"
        ));
    }
    Ok(Ihdr {
        width,
        height,
        bit_depth,
        color_type,
        interlace,
    })
}

const ADAM7_PASSES: [(u32, u32, u32, u32); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

fn pass_dimensions(width: u32, height: u32, (x0, y0, dx, dy): (u32, u32, u32, u32)) -> (u32, u32) {
    let pw = if width > x0 {
        (width - x0 - 1) / dx + 1
    } else {
        0
    };
    let ph = if height > y0 {
        (height - y0 - 1) / dy + 1
    } else {
        0
    };
    (pw, ph)
}

fn expected_inflated_len(header: &Ihdr) -> Result<usize, String> {
    if header.interlace == 0 {
        let row = header.row_bytes(header.width);
        (row + 1)
            .checked_mul(header.height as usize)
            .ok_or_else(|| "PNG scanline buffer overflow".to_string())
    } else {
        let mut total = 0usize;
        for pass in ADAM7_PASSES {
            let (pw, ph) = pass_dimensions(header.width, header.height, pass);
            if pw == 0 || ph == 0 {
                continue;
            }
            let pass_bytes = (header.row_bytes(pw) + 1)
                .checked_mul(ph as usize)
                .ok_or_else(|| "PNG Adam7 buffer overflow".to_string())?;
            total = total
                .checked_add(pass_bytes)
                .ok_or_else(|| "PNG Adam7 total overflow".to_string())?;
        }
        Ok(total)
    }
}

fn decode_non_interlaced(
    header: &Ihdr,
    raw: &[u8],
    palette: Option<&[[u8; 3]]>,
    trns: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let row_bytes = header.row_bytes(header.width);
    let bpp = header.filter_bpp();
    let mut prev = vec![0u8; row_bytes];
    let mut curr = vec![0u8; row_bytes];
    let mut rgba = vec![0u8; header.width as usize * header.height as usize * 4];
    for y in 0..header.height as usize {
        let start = y * (row_bytes + 1);
        let filter = raw[start];
        unfilter_row(
            filter,
            &raw[start + 1..start + 1 + row_bytes],
            &prev,
            &mut curr,
            bpp,
        )?;
        let out_row = &mut rgba[y * header.width as usize * 4..(y + 1) * header.width as usize * 4];
        expand_row_to_rgba(header, header.width, &curr, palette, trns, out_row)?;
        std::mem::swap(&mut prev, &mut curr);
    }
    Ok(rgba)
}

fn decode_adam7(
    header: &Ihdr,
    raw: &[u8],
    palette: Option<&[[u8; 3]]>,
    trns: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let bpp = header.filter_bpp();
    let mut rgba = vec![0u8; header.width as usize * header.height as usize * 4];
    let mut offset = 0usize;
    for pass in ADAM7_PASSES {
        let (x0, y0, dx, dy) = pass;
        let (pw, ph) = pass_dimensions(header.width, header.height, pass);
        if pw == 0 || ph == 0 {
            continue;
        }
        let row_bytes = header.row_bytes(pw);
        let mut prev = vec![0u8; row_bytes];
        let mut curr = vec![0u8; row_bytes];
        let mut pass_row_rgba = vec![0u8; pw as usize * 4];
        for py in 0..ph {
            let filter = raw[offset];
            offset += 1;
            unfilter_row(
                filter,
                &raw[offset..offset + row_bytes],
                &prev,
                &mut curr,
                bpp,
            )?;
            offset += row_bytes;
            expand_row_to_rgba(header, pw, &curr, palette, trns, &mut pass_row_rgba)?;
            let dst_y = (y0 + py * dy) as usize;
            for px in 0..pw {
                let dst_x = (x0 + px * dx) as usize;
                let dst_idx = (dst_y * header.width as usize + dst_x) * 4;
                let src_idx = px as usize * 4;
                rgba[dst_idx..dst_idx + 4].copy_from_slice(&pass_row_rgba[src_idx..src_idx + 4]);
            }
            std::mem::swap(&mut prev, &mut curr);
        }
    }
    Ok(rgba)
}

fn unfilter_row(
    filter: u8,
    src: &[u8],
    prev: &[u8],
    dst: &mut [u8],
    bpp: usize,
) -> Result<(), String> {
    match filter {
        0 => dst.copy_from_slice(src),
        1 => {
            for i in 0..src.len() {
                let a = if i >= bpp { dst[i - bpp] } else { 0 };
                dst[i] = src[i].wrapping_add(a);
            }
        }
        2 => {
            for i in 0..src.len() {
                dst[i] = src[i].wrapping_add(prev[i]);
            }
        }
        3 => {
            for i in 0..src.len() {
                let a = if i >= bpp { u16::from(dst[i - bpp]) } else { 0 };
                let b = u16::from(prev[i]);
                dst[i] = src[i].wrapping_add(((a + b) / 2) as u8);
            }
        }
        4 => {
            for i in 0..src.len() {
                let a = if i >= bpp { dst[i - bpp] } else { 0 };
                let b = prev[i];
                let c = if i >= bpp { prev[i - bpp] } else { 0 };
                dst[i] = src[i].wrapping_add(paeth_predictor(a, b, c));
            }
        }
        other => return Err(format!("Unknown PNG scanline filter type {other}")),
    }
    Ok(())
}

fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let a_i = i32::from(a);
    let b_i = i32::from(b);
    let c_i = i32::from(c);
    let p = a_i + b_i - c_i;
    let pa = (p - a_i).abs();
    let pb = (p - b_i).abs();
    let pc = (p - c_i).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn expand_row_to_rgba(
    header: &Ihdr,
    width: u32,
    row: &[u8],
    palette: Option<&[[u8; 3]]>,
    trns: Option<&[u8]>,
    out: &mut [u8],
) -> Result<(), String> {
    let w = width as usize;
    match (header.color_type, header.bit_depth) {
        (6, 8) => out.copy_from_slice(&row[..w * 4]),
        (6, 16) => {
            for i in 0..w {
                out[i * 4] = row[i * 8];
                out[i * 4 + 1] = row[i * 8 + 2];
                out[i * 4 + 2] = row[i * 8 + 4];
                out[i * 4 + 3] = row[i * 8 + 6];
            }
        }
        (2, 8) => {
            let trns_rgb = trns.filter(|t| t.len() >= 6).map(|t| [t[1], t[3], t[5]]);
            for i in 0..w {
                let r = row[i * 3];
                let g = row[i * 3 + 1];
                let b = row[i * 3 + 2];
                let a = if trns_rgb == Some([r, g, b]) { 0 } else { 255 };
                out[i * 4..i * 4 + 4].copy_from_slice(&[r, g, b, a]);
            }
        }
        (2, 16) => {
            let trns_rgb = trns.filter(|t| t.len() >= 6).map(|t| {
                [
                    u16::from_be_bytes([t[0], t[1]]),
                    u16::from_be_bytes([t[2], t[3]]),
                    u16::from_be_bytes([t[4], t[5]]),
                ]
            });
            for i in 0..w {
                let r16 = u16::from_be_bytes([row[i * 6], row[i * 6 + 1]]);
                let g16 = u16::from_be_bytes([row[i * 6 + 2], row[i * 6 + 3]]);
                let b16 = u16::from_be_bytes([row[i * 6 + 4], row[i * 6 + 5]]);
                let a = if trns_rgb == Some([r16, g16, b16]) {
                    0
                } else {
                    255
                };
                out[i * 4..i * 4 + 4].copy_from_slice(&[
                    row[i * 6],
                    row[i * 6 + 2],
                    row[i * 6 + 4],
                    a,
                ]);
            }
        }
        (4, 8) => {
            for i in 0..w {
                let g = row[i * 2];
                let a = row[i * 2 + 1];
                out[i * 4..i * 4 + 4].copy_from_slice(&[g, g, g, a]);
            }
        }
        (4, 16) => {
            for i in 0..w {
                let g = row[i * 4];
                let a = row[i * 4 + 2];
                out[i * 4..i * 4 + 4].copy_from_slice(&[g, g, g, a]);
            }
        }
        (0, 8) => {
            let trns_gray = trns.filter(|t| t.len() >= 2).map(|t| t[1]);
            for i in 0..w {
                let g = row[i];
                let a = if trns_gray == Some(g) { 0 } else { 255 };
                out[i * 4..i * 4 + 4].copy_from_slice(&[g, g, g, a]);
            }
        }
        (0, 16) => {
            let trns_gray = trns
                .filter(|t| t.len() >= 2)
                .map(|t| u16::from_be_bytes([t[0], t[1]]));
            for i in 0..w {
                let g16 = u16::from_be_bytes([row[i * 2], row[i * 2 + 1]]);
                let g = row[i * 2];
                let a = if trns_gray == Some(g16) { 0 } else { 255 };
                out[i * 4..i * 4 + 4].copy_from_slice(&[g, g, g, a]);
            }
        }
        (0, depth @ (1 | 2 | 4)) => {
            let max_val = ((1u16 << depth) - 1) as u8;
            let trns_gray = trns.filter(|t| t.len() >= 2).map(|t| t[1]);
            for i in 0..w {
                let sample = read_sub_byte(row, i, depth);
                let g = ((u16::from(sample) * 255) / u16::from(max_val)) as u8;
                let a = if trns_gray == Some(sample) { 0 } else { 255 };
                out[i * 4..i * 4 + 4].copy_from_slice(&[g, g, g, a]);
            }
        }
        (3, depth @ (1 | 2 | 4 | 8)) => {
            let pal = palette.ok_or_else(|| "Missing PLTE palette".to_string())?;
            for i in 0..w {
                let idx = if depth == 8 {
                    usize::from(row[i])
                } else {
                    usize::from(read_sub_byte(row, i, depth))
                };
                let [r, g, b] = *pal
                    .get(idx)
                    .ok_or_else(|| format!("PNG palette index {idx} out of range"))?;
                let a = trns.and_then(|t| t.get(idx).copied()).unwrap_or(255);
                out[i * 4..i * 4 + 4].copy_from_slice(&[r, g, b, a]);
            }
        }
        _ => return Err("Unsupported PNG pixel format".into()),
    }
    Ok(())
}

fn read_sub_byte(row: &[u8], index: usize, depth: u8) -> u8 {
    let per_byte = usize::from(8 / depth);
    let byte = row[index / per_byte];
    let shift = 8 - depth * ((index % per_byte) as u8 + 1);
    let mask = (1u8 << depth) - 1;
    (byte >> shift) & mask
}

// --- RFC 1950 zlib + RFC 1951 DEFLATE inflate ---

fn zlib_decompress(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    if data.len() < 6 {
        return Err("Truncated zlib stream inside PNG IDAT".into());
    }
    let cmf = data[0];
    let flg = data[1];
    if (cmf & 0x0F) != 8 || (cmf >> 4) > 7 {
        return Err("Unsupported zlib compression method or window size".into());
    }
    if !(u16::from(cmf) * 256 + u16::from(flg)).is_multiple_of(31) {
        return Err("Invalid zlib header checksum".into());
    }
    if (flg & 0x20) != 0 {
        return Err("PNG zlib preset dictionaries are not supported".into());
    }

    let mut reader = BitReader::new(&data[2..data.len() - 4]);
    let mut out = Vec::with_capacity(max_out.min(1024 * 1024));
    let fixed_lit = HuffmanTable::fixed_lit_len();
    let fixed_dist = HuffmanTable::fixed_dist();

    loop {
        let bfinal = reader.read_bits(1)?;
        let btype = reader.read_bits(2)?;
        match btype {
            0 => {
                reader.align_byte();
                let len = reader.read_u16_le()? as usize;
                let nlen = reader.read_u16_le()?;
                if (len as u16) != !nlen {
                    return Err("Corrupt stored DEFLATE block length complement".into());
                }
                if out.len().saturating_add(len) > max_out {
                    return Err("Inflated PNG data exceeds expected bound".into());
                }
                let slice = reader.read_bytes(len)?;
                out.extend_from_slice(slice);
            }
            1 => {
                inflate_huffman(&mut reader, &fixed_lit, &fixed_dist, &mut out, max_out)?;
            }
            2 => {
                let (lit_table, dist_table) = read_dynamic_tables(&mut reader)?;
                inflate_huffman(&mut reader, &lit_table, &dist_table, &mut out, max_out)?;
            }
            _ => return Err("Invalid DEFLATE block type 3".into()),
        }
        if bfinal != 0 {
            break;
        }
    }

    let expected_adler = u32::from_be_bytes([
        data[data.len() - 4],
        data[data.len() - 3],
        data[data.len() - 2],
        data[data.len() - 1],
    ]);
    let actual_adler = adler32(&out);
    if actual_adler != expected_adler {
        return Err("PNG zlib Adler-32 checksum mismatch".into());
    }
    Ok(out)
}

struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_buf: u64,
    bit_count: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte_pos: 0,
            bit_buf: 0,
            bit_count: 0,
        }
    }

    fn ensure_bits(&mut self, n: u32) -> Result<(), String> {
        while self.bit_count < n {
            if self.byte_pos >= self.data.len() {
                return Err("Unexpected end of DEFLATE bitstream".into());
            }
            self.bit_buf |= u64::from(self.data[self.byte_pos]) << self.bit_count;
            self.byte_pos += 1;
            self.bit_count += 8;
        }
        Ok(())
    }

    fn read_bits(&mut self, n: u32) -> Result<u32, String> {
        if n == 0 {
            return Ok(0);
        }
        self.ensure_bits(n)?;
        let val = (self.bit_buf & ((1u64 << n) - 1)) as u32;
        self.bit_buf >>= n;
        self.bit_count -= n;
        Ok(val)
    }

    fn align_byte(&mut self) {
        let discard = self.bit_count % 8;
        self.bit_buf >>= discard;
        self.bit_count -= discard;
    }

    fn read_u16_le(&mut self) -> Result<u16, String> {
        let lo = self.read_bits(8)? as u16;
        let hi = self.read_bits(8)? as u16;
        Ok(lo | (hi << 8))
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], String> {
        // Rewind any buffered whole bytes back to byte_pos.
        let buffered_bytes = (self.bit_count / 8) as usize;
        self.byte_pos -= buffered_bytes;
        self.bit_buf = 0;
        self.bit_count = 0;
        if self.data.len() - self.byte_pos < len {
            return Err("Truncated stored DEFLATE block".into());
        }
        let slice = &self.data[self.byte_pos..self.byte_pos + len];
        self.byte_pos += len;
        Ok(slice)
    }
}

struct HuffmanTable {
    max_bits: u32,
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl HuffmanTable {
    fn from_lengths(lengths: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        let mut max_bits = 0u32;
        for &len in lengths {
            if len > 15 {
                return Err("DEFLATE Huffman code length exceeds 15".into());
            }
            if len > 0 {
                counts[usize::from(len)] += 1;
                max_bits = max_bits.max(u32::from(len));
            }
        }
        let mut offsets = [0u16; 16];
        let mut total = 0u16;
        for bits in 1..=15 {
            offsets[bits] = total;
            total = total
                .checked_add(counts[bits])
                .ok_or_else(|| "DEFLATE Huffman symbol count overflow".to_string())?;
        }
        let mut symbols = vec![0u16; usize::from(total)];
        for (sym, &len) in lengths.iter().enumerate() {
            if len > 0 {
                let slot = usize::from(offsets[usize::from(len)]);
                offsets[usize::from(len)] += 1;
                symbols[slot] = sym as u16;
            }
        }
        Ok(Self {
            max_bits,
            counts,
            symbols,
        })
    }

    fn fixed_lit_len() -> Self {
        let mut lengths = [0u8; 288];
        lengths[..144].fill(8);
        lengths[144..256].fill(9);
        lengths[256..280].fill(7);
        lengths[280..288].fill(8);
        Self::from_lengths(&lengths).expect("valid fixed literal/length table")
    }

    fn fixed_dist() -> Self {
        Self::from_lengths(&[5u8; 32]).expect("valid fixed distance table")
    }

    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, String> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for len in 1..=self.max_bits as usize {
            code |= reader.read_bits(1)? as i32;
            let count = i32::from(self.counts[len]);
            if code - count < first {
                let slot = (index + (code - first)) as usize;
                return self
                    .symbols
                    .get(slot)
                    .copied()
                    .ok_or_else(|| "Invalid DEFLATE Huffman symbol index".to_string());
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("Invalid DEFLATE Huffman code".into())
    }
}

fn read_dynamic_tables(reader: &mut BitReader<'_>) -> Result<(HuffmanTable, HuffmanTable), String> {
    const CODE_LEN_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let hlit = reader.read_bits(5)? as usize + 257;
    let hdist = reader.read_bits(5)? as usize + 1;
    let hclen = reader.read_bits(4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return Err("Invalid dynamic DEFLATE Huffman header counts".into());
    }
    let mut cl_lengths = [0u8; 19];
    for &idx in CODE_LEN_ORDER.iter().take(hclen) {
        cl_lengths[idx] = reader.read_bits(3)? as u8;
    }
    let cl_table = HuffmanTable::from_lengths(&cl_lengths)?;

    let total = hlit + hdist;
    let mut lengths = Vec::with_capacity(total);
    while lengths.len() < total {
        let sym = cl_table.decode(reader)?;
        match sym {
            0..=15 => lengths.push(sym as u8),
            16 => {
                let prev = *lengths
                    .last()
                    .ok_or_else(|| "DEFLATE repeat-previous with empty history".to_string())?;
                let repeat = reader.read_bits(2)? as usize + 3;
                if lengths.len() + repeat > total {
                    return Err("DEFLATE code length repeat overflow".into());
                }
                lengths.resize(lengths.len() + repeat, prev);
            }
            17 => {
                let repeat = reader.read_bits(3)? as usize + 3;
                if lengths.len() + repeat > total {
                    return Err("DEFLATE zero-length repeat overflow".into());
                }
                lengths.resize(lengths.len() + repeat, 0);
            }
            18 => {
                let repeat = reader.read_bits(7)? as usize + 11;
                if lengths.len() + repeat > total {
                    return Err("DEFLATE long zero-length repeat overflow".into());
                }
                lengths.resize(lengths.len() + repeat, 0);
            }
            _ => return Err("Invalid DEFLATE code-length symbol".into()),
        }
    }
    let lit = HuffmanTable::from_lengths(&lengths[..hlit])?;
    let dist = HuffmanTable::from_lengths(&lengths[hlit..])?;
    Ok((lit, dist))
}

fn inflate_huffman(
    reader: &mut BitReader<'_>,
    lit_table: &HuffmanTable,
    dist_table: &HuffmanTable,
    out: &mut Vec<u8>,
    max_out: usize,
) -> Result<(), String> {
    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u32; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u32; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];

    loop {
        let sym = lit_table.decode(reader)?;
        match sym {
            0..=255 => {
                if out.len() >= max_out {
                    return Err("Inflated PNG data exceeds expected bound".into());
                }
                out.push(sym as u8);
            }
            256 => break,
            257..=285 => {
                let len_idx = usize::from(sym - 257);
                let length =
                    usize::from(LEN_BASE[len_idx]) + reader.read_bits(LEN_EXTRA[len_idx])? as usize;
                let dist_sym = dist_table.decode(reader)? as usize;
                if dist_sym >= DIST_BASE.len() {
                    return Err("Invalid DEFLATE distance symbol".into());
                }
                let dist = usize::from(DIST_BASE[dist_sym])
                    + reader.read_bits(DIST_EXTRA[dist_sym])? as usize;
                if dist == 0 || dist > out.len() {
                    return Err("Invalid DEFLATE back-reference distance".into());
                }
                if out.len().saturating_add(length) > max_out {
                    return Err("Inflated PNG data exceeds expected bound".into());
                }
                for _ in 0..length {
                    let b = out[out.len() - dist];
                    out.push(b);
                }
            }
            _ => return Err("Invalid DEFLATE literal/length symbol".into()),
        }
    }
    Ok(())
}

fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32_chunk(kind, data).to_be_bytes());
}

fn crc32_chunk(kind: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in kind.iter().chain(data.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &byte in data {
        s1 = (s1 + u32::from(byte)) % MOD_ADLER;
        s2 = (s2 + s1) % MOD_ADLER;
    }
    (s2 << 16) | s1
}
