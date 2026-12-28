//! Standalone deterministic texture compression (`kiln texture compress`) and
//! inspection (`kiln texture inspect`) CLI subcommands & MCP helpers.

use crate::{
    CliError,
    asset_cook::{
        TextureFormatArg, round_2,
        texture::{encoder_label, format_label, path_looks_linear, path_looks_normal},
    },
    project::MAX_ASSET_BYTES,
    store::{atomic_write, digest, read_bounded},
};
use engine_assets::{
    decode_texture_rgba,
    moldpack::{CompressedTextureFormat, KTX2_IDENTIFIER, MAX_KTX2_DIMENSION, parse_ktx2},
    texture_encode::{TextureEncodeOptions, encode_rgba_to_ktx2},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

// Subcommands nested under `kiln texture`.
// Not a doc comment: with `defer`, clap would use it as `kiln texture`'s description.
#[derive(Debug, clap::Subcommand)]
pub enum TextureAction {
    /// Compress a PNG/JPEG texture into a deterministic full-mip KTX2 file using Kiln's pure-Rust encoders (BC7/BC1/BC4/BC5/ETC2).
    Compress(Box<TextureCompressArgs>),
    /// Inspect a PNG, JPEG, or KTX2 texture's dimensions, format, color space, mips, alpha, GPU VRAM footprint, and recommended compression format.
    Inspect(TextureInspectArgs),
}

/// Color-space override for `kiln texture compress`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, clap::ValueEnum, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TextureColorSpaceArg {
    /// Infer from `--normal-map` and filename hints (`normal`, `roughness`, `metallic`, `occlusion`, `_orm`, `height` -> linear; otherwise sRGB).
    #[default]
    Auto,
    /// Force sRGB color space (albedo, diffuse, UI, emissive).
    Srgb,
    /// Force linear UNORM color space (normal maps, ORM, masks, heightmaps).
    Linear,
}

impl TextureColorSpaceArg {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Srgb => "srgb",
            Self::Linear => "linear",
        }
    }
}

/// CLI arguments for `kiln texture compress`.
#[derive(Debug, clap::Args)]
pub struct TextureCompressArgs {
    /// Input texture file path (`.png`, `.jpg`, `.jpeg`).
    pub input: PathBuf,
    /// Output `.ktx2` file path (defaults to `<input_stem>.ktx2` next to the input file).
    #[arg(long, short)]
    pub output: Option<PathBuf>,
    /// Block-compression format (`auto`, `bc7`, `bc1`, `bc4`, `bc5`, `etc2`; default `auto`).
    #[arg(long, value_enum, default_value_t = TextureFormatArg::Auto)]
    pub format: TextureFormatArg,
    /// Color space (`auto`, `srgb`, `linear`; default `auto`).
    #[arg(long, value_enum, default_value_t = TextureColorSpaceArg::Auto)]
    pub color_space: TextureColorSpaceArg,
    /// Treat input as a tangent-space normal map (forces linear UNORM and unit-normal mip renormalization).
    #[arg(long)]
    pub normal_map: bool,
    /// Optional maximum width/height in pixels (aspect-ratio downsampled before compression).
    #[arg(long)]
    pub max_dim: Option<u32>,
    /// Automatically resize non-multiple-of-4 textures to block-aligned dimensions (enabled by default).
    #[arg(long, conflicts_with = "no_resize_to_block")]
    pub resize_to_block: bool,
    /// Reject non-multiple-of-4 textures instead of auto-aligning them.
    #[arg(long, conflicts_with = "resize_to_block")]
    pub no_resize_to_block: bool,
    /// Resize dimensions to the nearest power of two (`>= 4`) before compression.
    #[arg(long)]
    pub power_of_two: bool,
    /// Encode and validate in memory without writing the output `.ktx2` file to disk.
    #[arg(long)]
    pub dry_run: bool,
    /// Emit single-line compact JSON output.
    #[arg(long)]
    pub compact: bool,
}

/// CLI arguments for `kiln texture inspect`.
#[derive(Debug, clap::Args)]
pub struct TextureInspectArgs {
    /// Path to a `.png`, `.jpg`, `.jpeg`, or `.ktx2` texture file.
    pub file: PathBuf,
    /// Emit single-line compact JSON output.
    #[arg(long)]
    pub compact: bool,
}

/// Execute a `kiln texture <compress|inspect>` subcommand.
pub fn run(action: TextureAction) -> Result<Value, CliError> {
    match action {
        TextureAction::Compress(args) => compress_texture_file(&args),
        TextureAction::Inspect(args) => inspect_texture_file(&args.file),
    }
}

/// Decode, optionally resize, encode, verify, and (unless `dry_run`) write a deterministic KTX2 texture.
pub fn compress_texture_file(args: &TextureCompressArgs) -> Result<Value, CliError> {
    if let Some(max_dim) = args.max_dim
        && (max_dim == 0 || max_dim > MAX_KTX2_DIMENSION)
    {
        return Err(CliError::new(
            "invalid_texture_options",
            format!("--max-dim must be in 1..={MAX_KTX2_DIMENSION} (got {max_dim})"),
            json!({ "max_dim": max_dim }),
        ));
    }

    let input_bytes = read_bounded(&args.input, MAX_ASSET_BYTES)?;
    let decoded = decode_texture_rgba(&input_bytes).map_err(|diagnostics| {
        let message = diagnostics
            .first()
            .map(|d| d.message.clone())
            .unwrap_or_else(|| "Failed to decode input texture".to_owned());
        CliError::new(
            "texture_decode_failed",
            message,
            json!({ "input": args.input }),
        )
    })?;

    let input_label = args.input.to_string_lossy();
    let is_normal_map = args.normal_map
        || (args.color_space == TextureColorSpaceArg::Auto && path_looks_normal(&input_label));
    let srgb = match args.color_space {
        TextureColorSpaceArg::Srgb => !args.normal_map,
        TextureColorSpaceArg::Linear => false,
        TextureColorSpaceArg::Auto => !is_normal_map && !path_looks_linear(&input_label),
    };
    let resize_to_block = !args.no_resize_to_block;

    if !resize_to_block
        && !args.power_of_two
        && (!decoded.width.is_multiple_of(4) || !decoded.height.is_multiple_of(4))
    {
        return Err(CliError::new(
            "not_block_aligned",
            format!(
                "Texture {}x{} is not a multiple of 4 (omit --no-resize-to-block or pass --resize-to-block to auto-align)",
                decoded.width, decoded.height
            ),
            json!({ "width": decoded.width, "height": decoded.height }),
        ));
    }

    let encoded = encode_rgba_to_ktx2(
        decoded.width,
        decoded.height,
        &decoded.rgba,
        TextureEncodeOptions {
            format: args.format.to_encode_format(),
            srgb,
            is_normal_map,
            max_dim: args.max_dim,
            resize_to_block,
            power_of_two: args.power_of_two,
        },
    )
    .map_err(|msg| CliError::new("texture_encode_failed", msg, json!({ "input": args.input })))?;

    let parsed = parse_ktx2(&encoded.ktx2).map_err(|msg| {
        CliError::new(
            "ktx2_verify_failed",
            format!("Encoded KTX2 failed parse_ktx2 validation: {msg}"),
            json!({ "input": args.input }),
        )
    })?;

    let output_path = args
        .output
        .clone()
        .unwrap_or_else(|| args.input.with_extension("ktx2"));

    if !args.dry_run {
        if let Some(parent) = output_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|err| CliError::io(parent, err))?;
        }
        atomic_write(&output_path, &encoded.ktx2)?;
    }

    let raw_rgba_bytes = decoded.rgba.len();
    let input_file_bytes = input_bytes.len();
    let output_ktx2_bytes = encoded.ktx2.len();
    let gpu_bytes = parsed.gpu_bytes();
    let vram_compression_ratio = if gpu_bytes == 0 {
        0.0
    } else {
        round_2((raw_rgba_bytes as f64) / (gpu_bytes as f64))
    };
    let sha256 = digest(&encoded.ktx2);

    Ok(json!({
        "input": args.input.display().to_string(),
        "output": output_path.display().to_string(),
        "dry_run": args.dry_run,
        "written": !args.dry_run,
        "format": format_label(parsed.format),
        "encoder": encoder_label(parsed.format),
        "color_space": if parsed.format.is_srgb() { "srgb" } else { "linear" },
        "is_normal_map": is_normal_map,
        "width": encoded.width,
        "height": encoded.height,
        "resized_from": encoded.resized_from.map(|(w, h)| [w, h]),
        "mip_levels": encoded.mip_levels,
        "raw_rgba_bytes": raw_rgba_bytes,
        "input_file_bytes": input_file_bytes,
        "output_ktx2_bytes": output_ktx2_bytes,
        "gpu_bytes": gpu_bytes,
        "vram_compression_ratio": vram_compression_ratio,
        "has_alpha": encoded.has_alpha,
        "sha256": sha256,
    }))
}

/// Inspect a PNG, JPEG, or KTX2 texture's dimensions, format, color space, mips, alpha,
/// GPU VRAM footprint, and recommended Kiln compression format.
pub fn inspect_texture_file(path: &Path) -> Result<Value, CliError> {
    let bytes = read_bounded(path, MAX_ASSET_BYTES)?;
    let file_bytes = bytes.len();
    let sha256 = digest(&bytes);

    if bytes.starts_with(&KTX2_IDENTIFIER) {
        let parsed = parse_ktx2(&bytes).map_err(|msg| {
            CliError::new(
                "invalid_ktx2",
                format!("Failed to parse KTX2 texture: {msg}"),
                json!({ "path": path }),
            )
        })?;
        let gpu_vram_bytes = parsed.gpu_bytes();
        let uncompressed_rgba_bytes = (parsed.width as usize)
            .saturating_mul(parsed.height as usize)
            .saturating_mul(4);
        let vram_compression_ratio = if gpu_vram_bytes == 0 {
            0.0
        } else {
            round_2((uncompressed_rgba_bytes as f64) / (gpu_vram_bytes as f64))
        };
        let supports_alpha = matches!(
            parsed.format,
            CompressedTextureFormat::Bc7RgbaUnormSrgb | CompressedTextureFormat::Bc7RgbaUnorm
        );
        return Ok(json!({
            "path": path.display().to_string(),
            "container": "ktx2",
            "compressed": true,
            "format": format_label(parsed.format),
            "color_space": if parsed.format.is_srgb() { "srgb" } else { "linear" },
            "width": parsed.width,
            "height": parsed.height,
            "block_aligned": parsed.is_block_aligned(),
            "mip_levels": parsed.levels.len(),
            "has_alpha": supports_alpha,
            "file_bytes": file_bytes,
            "gpu_vram_bytes": gpu_vram_bytes,
            "uncompressed_rgba_bytes": uncompressed_rgba_bytes,
            "vram_compression_ratio": vram_compression_ratio,
            "recommended_format": format_label(parsed.format),
            "already_compressed": true,
            "sha256": sha256,
        }));
    }

    let decoded = decode_texture_rgba(&bytes).map_err(|diagnostics| {
        let message = diagnostics
            .first()
            .map(|d| d.message.clone())
            .unwrap_or_else(|| "Unsupported or corrupt texture file".to_owned());
        CliError::new("texture_inspect_failed", message, json!({ "path": path }))
    })?;

    let path_str = path.to_string_lossy();
    let has_alpha = decoded.rgba.as_chunks::<4>().0.iter().any(|px| px[3] < 255);
    let is_grayscale = decoded
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .all(|px| px[1] == px[0] && px[2] == px[0]);
    let is_normal_map = path_looks_normal(&path_str);
    let is_linear = is_normal_map || path_looks_linear(&path_str);
    let color_space = if is_linear { "linear" } else { "srgb" };
    let block_aligned = decoded.width.is_multiple_of(4) && decoded.height.is_multiple_of(4);
    let gpu_vram_bytes = decoded.rgba.len();

    let (recommended_format, recommended_cli_format) = if is_normal_map {
        ("bc7_rgba_unorm", "auto")
    } else if is_linear && !has_alpha && is_grayscale {
        ("bc4_r_unorm", "bc4")
    } else if is_linear {
        ("bc7_rgba_unorm", "bc7")
    } else {
        ("bc7_rgba_srgb", "auto")
    };

    let mut recommended_command = format!(
        "kiln texture compress {} --format {}",
        path.display(),
        recommended_cli_format
    );
    if is_normal_map {
        recommended_command.push_str(" --normal-map");
    } else if is_linear {
        recommended_command.push_str(" --color-space linear");
    }

    Ok(json!({
        "path": path.display().to_string(),
        "container": decoded.format,
        "compressed": false,
        "format": "rgba8",
        "color_space": color_space,
        "width": decoded.width,
        "height": decoded.height,
        "block_aligned": block_aligned,
        "mip_levels": 1,
        "has_alpha": has_alpha,
        "is_grayscale": is_grayscale,
        "is_normal_map": is_normal_map,
        "file_bytes": file_bytes,
        "gpu_vram_bytes": gpu_vram_bytes,
        "uncompressed_rgba_bytes": gpu_vram_bytes,
        "vram_compression_ratio": 1.0,
        "recommended_format": recommended_format,
        "recommended_command": recommended_command,
        "already_compressed": false,
        "sha256": sha256,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_diff::encode_png_rgba;

    fn make_rgba(w: u32, h: u32, alpha: u8) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let r = ((x * 255) / w.max(1)) as u8;
                let g = ((y * 255) / h.max(1)) as u8;
                let b = (((x + y) * 127) / (w + h).max(1)) as u8;
                rgba.extend_from_slice(&[r, g, b, alpha]);
            }
        }
        rgba
    }

    fn default_compress_args(input: PathBuf) -> TextureCompressArgs {
        TextureCompressArgs {
            input,
            output: None,
            format: TextureFormatArg::Auto,
            color_space: TextureColorSpaceArg::Auto,
            normal_map: false,
            max_dim: None,
            resize_to_block: false,
            no_resize_to_block: false,
            power_of_two: false,
            dry_run: false,
            compact: false,
        }
    }

    #[test]
    fn texture_compress_and_inspect_roundtrip_all_formats_and_options() {
        let tmp = tempfile::tempdir().unwrap();

        // 1. Alpha PNG with odd non-multiple-of-4 dims (67x53) -> auto BC7 + block alignment.
        let alpha_path = tmp.path().join("foliage.png");
        fs::write(
            &alpha_path,
            encode_png_rgba(67, 53, &make_rgba(67, 53, 160)).unwrap(),
        )
        .unwrap();

        let inspected_png = inspect_texture_file(&alpha_path).unwrap();
        assert_eq!(inspected_png["container"], "png");
        assert_eq!(inspected_png["compressed"], false);
        assert_eq!(inspected_png["width"], 67);
        assert_eq!(inspected_png["height"], 53);
        assert_eq!(inspected_png["block_aligned"], false);
        assert_eq!(inspected_png["has_alpha"], true);
        assert_eq!(inspected_png["recommended_format"], "bc7_rgba_srgb");

        // Dry-run does not write to disk.
        let mut dry = default_compress_args(alpha_path.clone());
        dry.dry_run = true;
        let dry_res = compress_texture_file(&dry).unwrap();
        assert_eq!(dry_res["dry_run"], true);
        assert_eq!(dry_res["written"], false);
        assert_eq!(dry_res["format"], "bc7_rgba_srgb");
        assert_eq!(dry_res["resized_from"], json!([67, 53]));
        assert_eq!(dry_res["width"], 68);
        assert_eq!(dry_res["height"], 52);
        assert!(!tmp.path().join("foliage.ktx2").exists());

        // Live write produces valid KTX2 that inspect_texture_file parses cleanly.
        let live_res = compress_texture_file(&default_compress_args(alpha_path.clone())).unwrap();
        assert_eq!(live_res["written"], true);
        let ktx_path = tmp.path().join("foliage.ktx2");
        assert!(ktx_path.is_file());
        let inspected_ktx = inspect_texture_file(&ktx_path).unwrap();
        assert_eq!(inspected_ktx["container"], "ktx2");
        assert_eq!(inspected_ktx["compressed"], true);
        assert_eq!(inspected_ktx["format"], "bc7_rgba_srgb");
        assert_eq!(inspected_ktx["width"], 68);
        assert_eq!(inspected_ktx["height"], 52);
        assert_eq!(inspected_ktx["block_aligned"], true);
        assert!(inspected_ktx["vram_compression_ratio"].as_f64().unwrap() > 2.5);

        // 2. Explicit formats: bc7, bc1, bc4, bc5, etc2 + --max-dim + --normal-map.
        let opaque_path = tmp.path().join("albedo.png");
        fs::write(
            &opaque_path,
            encode_png_rgba(128, 64, &make_rgba(128, 64, 255)).unwrap(),
        )
        .unwrap();
        for (fmt, expected_label) in [
            (TextureFormatArg::Bc7, "bc7_rgba_srgb"),
            (TextureFormatArg::Bc1, "bc1_rgb_srgb"),
            (TextureFormatArg::Bc4, "bc4_r_unorm"),
            (TextureFormatArg::Bc5, "bc5_rg_unorm"),
            (TextureFormatArg::Etc2, "etc2_rgb8_srgb"),
        ] {
            let out = tmp.path().join(format!("out_{}.ktx2", fmt.as_str()));
            let mut args = default_compress_args(opaque_path.clone());
            args.output = Some(out.clone());
            args.format = fmt;
            args.max_dim = Some(64);
            let res = compress_texture_file(&args).unwrap();
            assert_eq!(res["format"], expected_label);
            assert_eq!(res["width"], 64);
            assert_eq!(res["height"], 32);
            assert_eq!(res["resized_from"], json!([128, 64]));
            let bytes = fs::read(&out).unwrap();
            assert_eq!(digest(&bytes), res["sha256"].as_str().unwrap());
            let parsed = parse_ktx2(&bytes).unwrap();
            assert_eq!((parsed.width, parsed.height), (64, 32));
        }

        // 3. Normal map with --normal-map forces linear UNORM.
        let norm_path = tmp.path().join("brick_normal.png");
        fs::write(
            &norm_path,
            encode_png_rgba(32, 32, &make_rgba(32, 32, 255)).unwrap(),
        )
        .unwrap();
        let mut norm_args = default_compress_args(norm_path);
        norm_args.normal_map = true;
        let norm_res = compress_texture_file(&norm_args).unwrap();
        assert_eq!(norm_res["color_space"], "linear");
        assert_eq!(norm_res["format"], "bc7_rgba_unorm");
        assert_eq!(norm_res["is_normal_map"], true);

        // 4. --no-resize-to-block rejects odd dimensions cleanly.
        let mut strict = default_compress_args(alpha_path);
        strict.no_resize_to_block = true;
        let err = compress_texture_file(&strict).unwrap_err();
        assert_eq!(err.code, "not_block_aligned");
    }

    #[test]
    fn texture_cli_subcommands_execute_end_to_end_via_clap_dispatch() {
        use clap::Parser;

        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("hero.png");
        let dst = tmp.path().join("hero_out.ktx2");
        fs::write(
            &src,
            encode_png_rgba(40, 24, &make_rgba(40, 24, 255)).unwrap(),
        )
        .unwrap();

        let compress_cli = crate::Cli::try_parse_from([
            "kiln",
            "texture",
            "compress",
            src.to_str().unwrap(),
            "--output",
            dst.to_str().unwrap(),
            "--format",
            "etc2",
            "--max-dim",
            "32",
            "--compact",
        ])
        .unwrap();
        let comp = crate::execute(compress_cli).unwrap();
        assert_eq!(comp["format"], "etc2_rgb8_srgb");
        assert_eq!(comp["width"], 32);
        assert_eq!(comp["height"], 20);
        assert!(dst.is_file());

        let inspect_cli = crate::Cli::try_parse_from([
            "kiln",
            "texture",
            "inspect",
            dst.to_str().unwrap(),
            "--compact",
        ])
        .unwrap();
        let insp = crate::execute(inspect_cli).unwrap();
        assert_eq!(insp["container"], "ktx2");
        assert_eq!(insp["format"], "etc2_rgb8_srgb");
        assert_eq!(insp["width"], 32);
        assert_eq!(insp["height"], 20);
    }
}
