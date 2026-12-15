//! One CRC-checked Ogg Opus logical stream, mapping family0, mono/stereo.
//! Packet/page/sample caps are checked before decoder construction or output growth.
use super::*;
use std::borrow::Cow;

const OGG_CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut r = (i as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            r = (r << 1) ^ if r & 0x8000_0000 != 0 { 0x04c1_1db7 } else { 0 };
            bit += 1;
        }
        table[i] = r;
        i += 1;
    }
    table
};

fn crc(bytes: &[u8]) -> u32 {
    let mut crc = 0u32;
    let first = bytes.len().min(22);
    for &b in &bytes[..first] {
        crc = (crc << 8) ^ OGG_CRC_TABLE[((crc >> 24) as u8 ^ b) as usize];
    }
    if bytes.len() > 22 {
        let zero_end = bytes.len().min(26);
        for _ in 22..zero_end {
            crc = (crc << 8) ^ OGG_CRC_TABLE[(crc >> 24) as usize];
        }
        for &b in &bytes[zero_end..] {
            crc = (crc << 8) ^ OGG_CRC_TABLE[((crc >> 24) as u8 ^ b) as usize];
        }
    }
    crc
}
fn validate_tags(tags: &[u8]) -> Result<(), Diagnostic> {
    if !tags.starts_with(b"OpusTags") {
        return Err(invalid("Missing OpusTags"));
    }
    let mut cursor = 8usize;
    fn length(bytes: &[u8], cursor: &mut usize) -> Result<usize, Diagnostic> {
        let value = bytes
            .get(*cursor..*cursor + 4)
            .ok_or_else(|| invalid("Truncated OpusTags length"))?;
        *cursor += 4;
        Ok(u32::from_le_bytes(value.try_into().unwrap()) as usize)
    }
    let vendor = length(tags, &mut cursor)?;
    cursor = cursor
        .checked_add(vendor)
        .filter(|n| *n <= tags.len())
        .ok_or_else(|| invalid("Truncated Opus vendor"))?;
    let count = length(tags, &mut cursor)?;
    if count > 1024 {
        return Err(invalid("OpusTags exceeds1024 comments"));
    }
    for _ in 0..count {
        let size = length(tags, &mut cursor)?;
        cursor = cursor
            .checked_add(size)
            .filter(|n| *n <= tags.len())
            .ok_or_else(|| invalid("Truncated Opus comment"))?;
    }
    // RFC7845 allows padding/binary suffix after complete length-delimited comments.
    Ok(())
}
pub(super) fn visit(bytes: &[u8], mut out: Option<&mut Vec<f32>>) -> Result<AudioInfo, Diagnostic> {
    let mut offset = 0;
    let mut serial = None;
    let mut sequence = 0;
    let mut pending = Vec::new();
    let mut packets: Vec<Cow<'_, [u8]>> = Vec::new();
    let mut eos = false;
    let mut final_granule = 0;
    let mut last_granule = 0;
    while offset < bytes.len() {
        let rest = &bytes[offset..];
        if eos
            || rest.len() < 27
            || &rest[..4] != b"OggS"
            || rest[4] != 0
            || rest[5] & !7 != 0
            || sequence >= 4096
        {
            return Err(invalid("Invalid/chained or oversized Ogg page stream"));
        }
        let flags = rest[5];
        let granule = u64::from_le_bytes(rest[6..14].try_into().unwrap());
        let id = u32::from_le_bytes(rest[14..18].try_into().unwrap());
        let seq = u32::from_le_bytes(rest[18..22].try_into().unwrap());
        if seq != sequence
            || serial.is_some_and(|s| s != id)
            || (sequence == 0) != (flags & 2 != 0)
            || (flags & 1 != 0) != (!pending.is_empty())
        {
            return Err(invalid("Ogg sequence/serial/continuation mismatch"));
        }
        serial = Some(id);
        sequence += 1;
        let count = rest[26] as usize;
        if rest.len() < 27 + count {
            return Err(invalid("Truncated Ogg lacing"));
        }
        let lengths = &rest[27..27 + count];
        let total: usize = lengths.iter().map(|v| *v as usize).sum();
        let size = 27 + count + total;
        if size > rest.len()
            || crc(&rest[..size]) != u32::from_le_bytes(rest[22..26].try_into().unwrap())
        {
            return Err(invalid("Ogg CRC mismatch or truncated page"));
        }
        let mut cursor = 27 + count;
        for &length in lengths {
            let seg_len = length as usize;
            let seg = &rest[cursor..cursor + seg_len];
            cursor += seg_len;
            if pending.is_empty() && length < 255 {
                if packets.len() >= 20000 {
                    return Err(invalid("Too many Opus packets"));
                }
                packets.push(Cow::Borrowed(seg));
                continue;
            }
            if pending.len() + seg_len > 65536 {
                return Err(invalid("Opus packet exceeds64KiB"));
            }
            pending.extend_from_slice(seg);
            if length < 255 {
                if packets.len() >= 20000 {
                    return Err(invalid("Too many Opus packets"));
                }
                packets.push(Cow::Owned(std::mem::take(&mut pending)));
            }
        }
        if granule != u64::MAX {
            if granule < last_granule {
                return Err(invalid("Ogg granules move backward"));
            }
            last_granule = granule;
        }
        eos = flags & 4 != 0;
        if eos {
            final_granule = granule;
        }
        offset += size;
    }
    if !eos || !pending.is_empty() || packets.len() < 3 || final_granule == u64::MAX {
        return Err(invalid(
            "Ogg Opus requires complete headers, packets and EOS",
        ));
    }
    let head = &packets[0];
    if head.len() != 19
        || &head[..8] != b"OpusHead"
        || head[8] != 1
        || !(1..=2).contains(&head[9])
        || head[18] != 0
        || !packets[1].starts_with(b"OpusTags")
    {
        return Err(invalid(
            "Opus requires version1 mapping-family0 mono/stereo headers",
        ));
    }
    validate_tags(&packets[1])?;
    let channels = u32::from(head[9]);
    let skip = u64::from(u16::from_le_bytes(head[10..12].try_into().unwrap()));
    let gain = i16::from_le_bytes(head[16..18].try_into().unwrap());
    if i32::from(gain).abs() > 24 * 256 || skip > 5760 {
        return Err(invalid("Opus preskip/gain exceeds120ms/24dB bounds"));
    }
    let frames = final_granule
        .checked_sub(skip)
        .ok_or_else(|| invalid("Opus granule precedes preskip"))?;
    let metadata = info("opus", 48000, channels, frames)?;
    if let Some(dst) = out.as_deref_mut() {
        dst.reserve((frames * u64::from(channels)) as usize);
    }
    let multiplier = libm::powf(10., f32::from(gain) / (20. * 256.));
    let mut decoder = opus_rs::OpusDecoder::new(48000, channels as usize).map_err(invalid)?;
    let mut buffer = vec![0.; 5760 * channels as usize];
    let mut decoded_frames = 0u64;
    let audio = &packets[2..];
    for (index, packet) in audio.iter().enumerate() {
        if packet.is_empty() {
            return Err(invalid(
                "Empty Opus file packet is not packet-loss concealment",
            ));
        }
        let count = decoder.decode(packet, 5760, &mut buffer).map_err(invalid)?;
        if count == 0 || count > 5760 {
            return Err(invalid("Opus decoded invalid frame count"));
        }
        let end = decoded_frames + count as u64;
        if end > final_granule && index + 1 != audio.len() {
            return Err(invalid("Opus trim may only affect final packet"));
        }
        if decoded_frames >= final_granule {
            return Err(invalid("Opus has extra packets after final granule"));
        }
        let start_frame = decoded_frames.max(skip);
        let end_frame = end.min(final_granule);
        if start_frame < end_frame {
            let ch = channels as usize;
            let sample_start = (start_frame - decoded_frames) as usize * ch;
            let sample_end = (end_frame - decoded_frames) as usize * ch;
            let slice = &buffer[sample_start..sample_end];
            if let Some(dst) = out.as_deref_mut() {
                for &v in slice {
                    let v = v * multiplier;
                    if !v.is_finite() {
                        return Err(invalid("Nonfinite Opus PCM"));
                    }
                    dst.push(v);
                }
            } else {
                for &v in slice {
                    let v = v * multiplier;
                    if !v.is_finite() {
                        return Err(invalid("Nonfinite Opus PCM"));
                    }
                }
            }
        }
        decoded_frames = end;
    }
    if decoded_frames < final_granule {
        return Err(invalid("Opus final granule exceeds decoded samples"));
    }
    Ok(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tags_validate_complete_lengths_before_decoder_admission() {
        assert!(validate_tags(b"OpusTags").is_err());
        let mut tags = b"OpusTags".to_vec();
        tags.extend(0u32.to_le_bytes());
        tags.extend(0u32.to_le_bytes());
        validate_tags(&tags).unwrap();
        tags[12..16].copy_from_slice(&1025u32.to_le_bytes());
        assert!(validate_tags(&tags).is_err());
        tags[12..16].copy_from_slice(&1u32.to_le_bytes());
        tags.extend(100u32.to_le_bytes());
        assert!(validate_tags(&tags).is_err());
    }

    #[test]
    fn crc_table_matches_bitwise_reference() {
        fn bitwise_crc(page: &[u8]) -> u32 {
            let mut r = 0u32;
            for (index, &byte) in page.iter().enumerate() {
                let value = if (22..26).contains(&index) { 0 } else { byte };
                r ^= u32::from(value) << 24;
                for _ in 0..8 {
                    r = if r & 0x8000_0000 != 0 {
                        (r << 1) ^ 0x04c1_1db7
                    } else {
                        r << 1
                    };
                }
            }
            r
        }
        for len in [0usize, 1, 22, 26, 27, 64, 255] {
            let page: Vec<u8> = (0..len).map(|i| ((i * 73 + 19) & 0xff) as u8).collect();
            assert_eq!(crc(&page), bitwise_crc(&page), "len={len}");
        }
    }
}
