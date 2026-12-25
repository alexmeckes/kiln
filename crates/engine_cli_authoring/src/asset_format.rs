//! Pure asset format detection, MIME lookup, and bounded GLB/asset validation.

use engine_cli_core::CliError;
use serde_json::{Value, json};

pub const MAX_ASSET_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_PROJECT_FILES: usize = 10_000;

pub fn is_asset_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn asset_kind(extension: &str) -> &'static str {
    match extension {
        "glb" => "mesh",
        "png" | "jpg" => "texture",
        "wav" | "flac" | "mp3" | "aac" | "opus" | "audio" => "audio",
        "material" => "material_program",
        "tile" => "tile_chunk",
        "terrain" => "terrain_page",
        "instances" => "instance_table",
        "rig" => "rig_clips",
        _ => "unknown",
    }
}

pub fn asset_mime(extension: &str) -> &'static str {
    match extension {
        "glb" => "model/gltf-binary",
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "mp3" => "audio/mpeg",
        "aac" => "audio/aac",
        "opus" => "audio/ogg",
        "audio" => "application/json",
        "material" | "tile" | "terrain" | "rig" => "application/json",
        _ => "application/octet-stream",
    }
}
pub fn asset_format(bytes: &[u8]) -> Result<(&'static str, &'static str), CliError> {
    if bytes.len() as u64 > MAX_ASSET_BYTES {
        return Err(CliError::new(
            "size_limit",
            "Assets are limited to 32 MiB",
            json!({}),
        ));
    }
    if bytes.starts_with(b"EINS") {
        engine_model::instances::InstanceTable::decode(bytes)
            .map_err(|e| CliError::new("instance_table", e, json!({})))?;
        return Ok(("instances", asset_mime("instances")));
    }
    if bytes.starts_with(engine_features::rig::RIG_CLIPS_BINARY_MAGIC) {
        engine_features::rig::parse_rig_clips_asset(bytes)
            .map_err(|e| CliError::new("rig_clips", e, json!({})))?;
        return Ok(("rig", "application/octet-stream"));
    }
    if bytes
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace())
        == Some(b'{')
    {
        #[derive(serde::Deserialize)]
        struct FormatProbe<'a> {
            #[serde(default, borrow)]
            format: Option<std::borrow::Cow<'a, str>>,
        }
        let format = serde_json::from_slice::<FormatProbe<'_>>(bytes)
            .ok()
            .and_then(|probe| probe.format);
        match format.as_deref() {
            Some("engine-audio-stream") => {
                crate::audio_assets::parse_stream(bytes)?;
                return Ok(("audio", asset_mime("audio")));
            }
            Some("engine-tile-chunk") => {
                crate::tile_assets::parse(bytes)?;
                return Ok(("tile", asset_mime("tile")));
            }
            Some("engine-terrain-page") => {
                engine_features::terrain::stream::parse_terrain_page(bytes)
                    .map_err(|e| CliError::new("terrain_page", e, json!({})))?;
                return Ok(("terrain", asset_mime("terrain")));
            }
            Some("engine-rig-clips") => {
                engine_features::rig::parse_rig_clips_asset(bytes)
                    .map_err(|e| CliError::new("rig_clips", e, json!({})))?;
                return Ok(("rig", asset_mime("rig")));
            }
            _ => {
                crate::material::parse_program(bytes)?;
                return Ok(("material", asset_mime("material")));
            }
        }
    }
    if bytes.starts_with(b"glTF") {
        validate_glb(bytes)?;
        // Successful import promises runtime-decodable content, not merely a
        // well-formed container. Use the same bounded decoder as inspection.
        engine_assets::CharacterAsset::parse(bytes).map_err(|diagnostics| {
            CliError::new(
                "unsupported_glb",
                "GLB cannot be decoded by this engine; inspect diagnostics before re-exporting",
                json!({"diagnostics": diagnostics}),
            )
        })?;
        return Ok(("glb", asset_mime("glb")));
    }
    let dimension = |value: u32| value > 0 && value <= 4096;
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        && bytes.len() >= 33
        && &bytes[12..16] == b"IHDR"
        && dimension(u32::from_be_bytes(bytes[16..20].try_into().unwrap()))
        && dimension(u32::from_be_bytes(bytes[20..24].try_into().unwrap()))
    {
        return Ok(("png", asset_mime("png")));
    }
    if bytes.starts_with(&[0xff, 0xd8]) && bytes.ends_with(&[0xff, 0xd9]) {
        let mut offset = 2;
        while offset + 4 <= bytes.len() {
            if bytes[offset] != 0xff {
                break;
            }
            let marker = bytes[offset + 1];
            offset += 2;
            if marker == 0xff {
                offset -= 1;
                continue;
            }
            let size = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]) as usize;
            if size < 2 || size > bytes.len() - offset {
                break;
            }
            if [0xc0, 0xc1, 0xc2].contains(&marker)
                && size >= 8
                && dimension(u16::from_be_bytes([bytes[offset + 3], bytes[offset + 4]]) as u32)
                && dimension(u16::from_be_bytes([bytes[offset + 5], bytes[offset + 6]]) as u32)
            {
                return Ok(("jpg", asset_mime("jpg")));
            }
            offset += size;
        }
    }
    if bytes.starts_with(b"RIFF")
        || bytes.starts_with(b"fLaC")
        || engine_assets::audio::is_compressed_audio(bytes)
    {
        let metadata =
            engine_assets::audio::inspect_audio(bytes).map_err(crate::audio_assets::error)?;
        let extension = match metadata.codec.as_str() {
            "flac" => "flac",
            "mp3" => "mp3",
            "aac" => "aac",
            "opus" => "opus",
            _ => "wav",
        };
        return Ok((extension, asset_mime(extension)));
    }
    Err(CliError::new(
        "invalid_asset",
        "Supported assets are embedded GLB 2.0, PNG/JPEG up to 4096 pixels per dimension, PCM/float WAV, FLAC, MP3, AAC-LC ADTS, Ogg Opus, and validated engine audio-stream/material-program JSON",
        json!({}),
    ))
}

pub fn validate_glb(bytes: &[u8]) -> Result<(), CliError> {
    let invalid = || {
        CliError::new(
            "invalid_glb",
            "Expected a bounded GLB 2.0 file with a valid JSON first chunk and exact declared length",
            json!({"bytes":bytes.len()}),
        )
    };
    if bytes.len() as u64 > MAX_ASSET_BYTES {
        return Err(CliError::new(
            "size_limit",
            "GLB files are limited to 32 MiB",
            json!({"maximum":MAX_ASSET_BYTES}),
        ));
    }
    if bytes.len() < 20
        || &bytes[..4] != b"glTF"
        || u32::from_le_bytes(bytes[4..8].try_into().unwrap()) != 2
        || u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize != bytes.len()
    {
        return Err(invalid());
    }
    let mut offset = 12;
    let mut first = true;
    while offset < bytes.len() {
        if offset + 8 > bytes.len() {
            return Err(invalid());
        }
        let length = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        let kind = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap());
        offset += 8;
        if !length.is_multiple_of(4) || length > bytes.len() - offset {
            return Err(invalid());
        }
        if first {
            if kind != 0x4e4f534a {
                return Err(invalid());
            }
            let value: Value =
                serde_json::from_slice(&bytes[offset..offset + length]).map_err(|_| invalid())?;
            if value.pointer("/asset/version").and_then(Value::as_str) != Some("2.0") {
                return Err(invalid());
            }
            for key in ["buffers", "images"] {
                if value
                    .get(key)
                    .and_then(Value::as_array)
                    .is_some_and(|items| items.iter().any(|item| item.get("uri").is_some()))
                {
                    return Err(CliError::new(
                        "external_asset_uri",
                        "GLB imports must embed buffers and images; external and data URI resources are unsupported",
                        json!({"field":key}),
                    ));
                }
            }
            first = false;
        }
        offset += length;
    }
    if first {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_features::{
        AnimationProperty, JointTrack, Keyframe, RigClip,
        rig::{
            RIG_CLIPS_FORMAT, RIG_CLIPS_VERSION, RigClipsAsset, RigCompressConfig,
            encode_rig_clips_v2,
        },
    };
    use std::collections::BTreeMap;

    #[test]
    fn asset_format_detects_v1_json_and_v2_krig2_rig_clips() {
        let asset = RigClipsAsset {
            format: RIG_CLIPS_FORMAT.into(),
            version: RIG_CLIPS_VERSION,
            clips: BTreeMap::from([(
                "idle".into(),
                RigClip {
                    duration_ticks: 30,
                    looped: true,
                    markers: vec![],
                    tracks: vec![JointTrack {
                        joint: "root".into(),
                        property: AnimationProperty::Translation,
                        keys: vec![Keyframe {
                            tick: 0,
                            value: vec![0.0, 0.0, 0.0],
                        }],
                    }],
                },
            )]),
        };
        let v1 = serde_json::to_vec(&asset).unwrap();
        assert_eq!(asset_format(&v1).unwrap(), ("rig", "application/json"));

        let v2 = encode_rig_clips_v2(&asset, RigCompressConfig::default()).unwrap();
        assert_eq!(
            asset_format(&v2).unwrap(),
            ("rig", "application/octet-stream")
        );

        let err = asset_format(b"KRIG2\x02\x00\x00").unwrap_err();
        assert_eq!(err.code, "rig_clips");
    }
}
