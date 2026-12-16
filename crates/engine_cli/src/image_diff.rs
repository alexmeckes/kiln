//! Deterministic PNG visual regression diff and heatmap generator for AI agents and CI.
//!
//! Zero external crates: uses the bounded pure-Rust RFC 2083 PNG codec in `png_codec`.
//! Reports exact changed pixel counts, percentages, max channel delta, MAE, PSNR (dB),
//! a tight `changed_bounds` rectangle, and optional magenta/red diff heatmap PNG output.

mod png_codec;

use crate::{CliError, project::Project, store::read_bounded};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub use png_codec::{
    MAX_IMAGE_DIMENSION, MAX_IMAGE_PIXELS, MAX_PNG_FILE_BYTES, RgbaImage, decode_png_rgba,
    encode_png_rgba,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImageDiffOptions {
    /// Per-channel absolute difference (`0..=255`) tolerated before counting a pixel as changed.
    pub channel_tolerance: u8,
    /// Optional percentage threshold (`0.0..=100.0`) of changed pixels still treated as `matched`.
    pub max_diff_percent: Option<f64>,
    /// Optional output path to write an RGBA diff heatmap PNG when dimensions match.
    pub heatmap: Option<PathBuf>,
}

impl ImageDiffOptions {
    pub fn validate(&self) -> Result<(), CliError> {
        if let Some(limit) = self.max_diff_percent
            && (!limit.is_finite() || !(0.0..=100.0).contains(&limit))
        {
            return Err(CliError::new(
                "invalid_image_diff_options",
                "max_diff_percent must be a finite percentage within 0.0..=100.0",
                json!({
                    "max_diff_percent": limit,
                    "minimum": 0.0,
                    "maximum": 100.0,
                }),
            ));
        }
        Ok(())
    }
}

/// Tight axis-aligned pixel bounding box enclosing every differing pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ChangedBounds {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ImageDiffReport {
    pub matched: bool,
    pub dimensions_match: bool,
    pub from_dimensions: [u32; 2],
    pub to_dimensions: [u32; 2],
    pub total_pixels: u64,
    pub changed_pixels: u64,
    pub changed_percent: f64,
    pub max_channel_delta: u8,
    pub mean_abs_error: f64,
    pub psnr_db: Option<f64>,
    pub channel_tolerance: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_diff_percent: Option<f64>,
    pub changed_bounds: Option<ChangedBounds>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heatmap_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_path: Option<String>,
}

/// Compares two decoded RGBA images and optionally returns an RGBA diff heatmap image.
pub fn diff_rgba_images(
    from: &RgbaImage,
    to: &RgbaImage,
    options: &ImageDiffOptions,
    render_heatmap: bool,
) -> Result<(ImageDiffReport, Option<RgbaImage>), CliError> {
    options.validate()?;
    let from_dims = [from.width, from.height];
    let to_dims = [to.width, to.height];
    if from_dims != to_dims {
        let total_pixels = (u64::from(from.width) * u64::from(from.height))
            .max(u64::from(to.width) * u64::from(to.height));
        let report = ImageDiffReport {
            matched: false,
            dimensions_match: false,
            from_dimensions: from_dims,
            to_dimensions: to_dims,
            total_pixels,
            changed_pixels: total_pixels,
            changed_percent: 100.0,
            max_channel_delta: 255,
            mean_abs_error: 255.0,
            psnr_db: None,
            channel_tolerance: options.channel_tolerance,
            max_diff_percent: options.max_diff_percent,
            changed_bounds: None,
            heatmap_path: None,
            from_path: None,
            to_path: None,
        };
        return Ok((report, None));
    }

    let width = from.width;
    let height = from.height;
    let total_pixels = u64::from(width) * u64::from(height);
    let mut changed_pixels = 0u64;
    let mut max_channel_delta = 0u8;
    let mut sum_abs_err = 0u64;
    let mut sum_sq_err = 0u64;
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut heatmap_rgba = if render_heatmap {
        vec![0u8; from.rgba.len()]
    } else {
        Vec::new()
    };

    let tol = options.channel_tolerance;
    for y in 0..height {
        let row_offset = (y as usize) * (width as usize) * 4;
        for x in 0..width {
            let idx = row_offset + (x as usize) * 4;
            let a = &from.rgba[idx..idx + 4];
            let b = &to.rgba[idx..idx + 4];
            let dr = a[0].abs_diff(b[0]);
            let dg = a[1].abs_diff(b[1]);
            let db = a[2].abs_diff(b[2]);
            let da = a[3].abs_diff(b[3]);
            let pixel_max = dr.max(dg).max(db).max(da);
            if pixel_max > max_channel_delta {
                max_channel_delta = pixel_max;
            }
            sum_abs_err += u64::from(dr) + u64::from(dg) + u64::from(db) + u64::from(da);
            sum_sq_err += u64::from(dr) * u64::from(dr)
                + u64::from(dg) * u64::from(dg)
                + u64::from(db) * u64::from(db)
                + u64::from(da) * u64::from(da);

            let is_changed = pixel_max > tol;
            if is_changed {
                changed_pixels += 1;
                if x < min_x {
                    min_x = x;
                }
                if y < min_y {
                    min_y = y;
                }
                if x > max_x {
                    max_x = x;
                }
                if y > max_y {
                    max_y = y;
                }
            }

            if render_heatmap {
                if is_changed {
                    // Vivid magenta (subtle change) -> bright red (large delta)
                    let t = f32::from(pixel_max) / 255.0;
                    let g = (48.0 * (1.0 - t)).round() as u8;
                    let b_ch = (220.0 * (1.0 - t) + 24.0 * t).round() as u8;
                    heatmap_rgba[idx..idx + 4].copy_from_slice(&[255, g, b_ch, 255]);
                } else {
                    // Dimmed grayscale baseline context
                    let luma = (0.299 * f32::from(a[0])
                        + 0.587 * f32::from(a[1])
                        + 0.114 * f32::from(a[2]))
                        * 0.35;
                    let gray = luma.round().clamp(0.0, 255.0) as u8;
                    heatmap_rgba[idx..idx + 4].copy_from_slice(&[gray, gray, gray, 255]);
                }
            }
        }
    }

    let total_channels = (total_pixels * 4) as f64;
    let mean_abs_error = sum_abs_err as f64 / total_channels;
    let psnr_db = if sum_sq_err == 0 {
        None
    } else {
        let mse = sum_sq_err as f64 / total_channels;
        Some(10.0 * ((255.0 * 255.0) / mse).log10())
    };
    let changed_percent = (changed_pixels as f64 * 100.0) / total_pixels as f64;
    let matched = match options.max_diff_percent {
        Some(limit) => changed_percent <= limit,
        None => changed_pixels == 0,
    };
    let changed_bounds = if changed_pixels > 0 {
        Some(ChangedBounds {
            x: min_x,
            y: min_y,
            width: max_x - min_x + 1,
            height: max_y - min_y + 1,
        })
    } else {
        None
    };

    let report = ImageDiffReport {
        matched,
        dimensions_match: true,
        from_dimensions: from_dims,
        to_dimensions: to_dims,
        total_pixels,
        changed_pixels,
        changed_percent,
        max_channel_delta,
        mean_abs_error,
        psnr_db,
        channel_tolerance: options.channel_tolerance,
        max_diff_percent: options.max_diff_percent,
        changed_bounds,
        heatmap_path: None,
        from_path: None,
        to_path: None,
    };
    let heatmap = render_heatmap.then_some(RgbaImage {
        width,
        height,
        rgba: heatmap_rgba,
    });
    Ok((report, heatmap))
}

/// Compares two PNG byte buffers directly in memory.
pub fn diff_png_bytes(
    from_bytes: &[u8],
    to_bytes: &[u8],
    options: &ImageDiffOptions,
    render_heatmap: bool,
) -> Result<(ImageDiffReport, Option<Vec<u8>>), CliError> {
    options.validate()?;
    let from = decode_png_rgba(from_bytes).map_err(|reason| invalid_png_error("<from>", reason))?;
    let to = decode_png_rgba(to_bytes).map_err(|reason| invalid_png_error("<to>", reason))?;
    let (report, heatmap) = diff_rgba_images(&from, &to, options, render_heatmap)?;
    let heatmap_png = match heatmap {
        Some(img) => Some(
            encode_png_rgba(img.width, img.height, &img.rgba).map_err(|reason| {
                CliError::new(
                    "image_diff_encode_failed",
                    format!("Failed to encode diff heatmap PNG: {reason}"),
                    json!({}),
                )
            })?,
        ),
        None => None,
    };
    Ok((report, heatmap_png))
}

/// CLI entrypoint: compares two PNG files on disk and optionally writes a diff heatmap PNG.
pub fn diff_files(from: &Path, to: &Path, options: ImageDiffOptions) -> Result<Value, CliError> {
    options.validate()?;
    let from_bytes = read_png_file(from, "from")?;
    let to_bytes = read_png_file(to, "to")?;
    let from_img = decode_png_rgba(&from_bytes)
        .map_err(|reason| invalid_png_error(&from.display().to_string(), reason))?;
    let to_img = decode_png_rgba(&to_bytes)
        .map_err(|reason| invalid_png_error(&to.display().to_string(), reason))?;

    let want_heatmap = options.heatmap.is_some();
    let (mut report, heatmap_img) = diff_rgba_images(&from_img, &to_img, &options, want_heatmap)?;
    report.from_path = Some(from.display().to_string());
    report.to_path = Some(to.display().to_string());

    if let (Some(heatmap_path), Some(img)) = (&options.heatmap, heatmap_img) {
        let png_bytes = encode_png_rgba(img.width, img.height, &img.rgba).map_err(|reason| {
            CliError::new(
                "image_diff_encode_failed",
                format!("Failed to encode diff heatmap PNG: {reason}"),
                json!({ "heatmap": heatmap_path }),
            )
        })?;
        write_heatmap_file(heatmap_path, &png_bytes)?;
        report.heatmap_path = Some(heatmap_path.display().to_string());
    }

    serde_json::to_value(report).map_err(crate::serialization_error)
}

/// MCP entrypoint: confines `from`, `to`, and optional `heatmap` strictly inside `project.root()`.
pub fn diff_project_images(
    project: &Project,
    from: &str,
    to: &str,
    channel_tolerance: u8,
    max_diff_percent: Option<f64>,
    heatmap: Option<&str>,
) -> Result<Value, CliError> {
    let from_abs = crate::project::confined_path(project.root(), from, false)?;
    let to_abs = crate::project::confined_path(project.root(), to, false)?;
    let heatmap_abs = heatmap
        .map(|rel| crate::project::confined_path(project.root(), rel, true))
        .transpose()?;
    let options = ImageDiffOptions {
        channel_tolerance,
        max_diff_percent,
        heatmap: heatmap_abs.clone(),
    };
    options.validate()?;

    let from_bytes = read_png_file(&from_abs, "from")?;
    let to_bytes = read_png_file(&to_abs, "to")?;
    let from_img =
        decode_png_rgba(&from_bytes).map_err(|reason| invalid_png_error(from, reason))?;
    let to_img = decode_png_rgba(&to_bytes).map_err(|reason| invalid_png_error(to, reason))?;

    let (mut report, heatmap_img) =
        diff_rgba_images(&from_img, &to_img, &options, heatmap_abs.is_some())?;
    report.from_path = Some(from.to_owned());
    report.to_path = Some(to.to_owned());

    if let (Some(abs_out), Some(rel_out), Some(img)) = (heatmap_abs, heatmap, heatmap_img) {
        let png_bytes = encode_png_rgba(img.width, img.height, &img.rgba).map_err(|reason| {
            CliError::new(
                "image_diff_encode_failed",
                format!("Failed to encode diff heatmap PNG: {reason}"),
                json!({ "heatmap": rel_out }),
            )
        })?;
        write_heatmap_file(&abs_out, &png_bytes)?;
        report.heatmap_path = Some(rel_out.to_owned());
    }

    serde_json::to_value(report).map_err(crate::serialization_error)
}

fn read_png_file(path: &Path, role: &str) -> Result<Vec<u8>, CliError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {}
        Ok(_) => {
            return Err(CliError::new(
                "invalid_png_image",
                format!("Image diff '{role}' path must be an ordinary regular PNG file"),
                json!({
                    "role": role,
                    "path": path,
                    "hint": "Provide a regular PNG file path (not a directory or symlink)."
                }),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(CliError::new(
                "image_diff_missing_file",
                format!("Image diff '{role}' file not found: {}", path.display()),
                json!({
                    "role": role,
                    "path": path,
                    "hint": "Check that the PNG capture exists before calling image-diff."
                }),
            ));
        }
        Err(error) => return Err(CliError::io(path, error)),
    }
    read_bounded(path, MAX_PNG_FILE_BYTES as u64)
}

fn write_heatmap_file(path: &Path, png_bytes: &[u8]) -> Result<(), CliError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|error| CliError::io(parent, error))?;
    }
    fs::write(path, png_bytes).map_err(|error| CliError::io(path, error))
}

fn invalid_png_error(path: &str, reason: String) -> CliError {
    CliError::new(
        "invalid_png_image",
        format!("Invalid PNG image '{path}': {reason}"),
        json!({
            "path": path,
            "reason": reason,
            "hint": "Provide valid 8-bit or 16-bit PNG files (<= 16 MiB, <= 4096x4096, <= 4194304 pixels)."
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command};
    use clap::Parser;

    fn solid_png(width: u32, height: u32, pixel: [u8; 4]) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            rgba.extend_from_slice(&pixel);
        }
        encode_png_rgba(width, height, &rgba).unwrap()
    }

    #[test]
    fn identical_images_report_zero_diff_null_psnr_and_no_bounds() {
        let a = solid_png(16, 12, [40, 120, 200, 255]);
        let (report, heatmap) =
            diff_png_bytes(&a, &a, &ImageDiffOptions::default(), false).unwrap();
        assert!(report.matched);
        assert!(report.dimensions_match);
        assert_eq!(report.from_dimensions, [16, 12]);
        assert_eq!(report.to_dimensions, [16, 12]);
        assert_eq!(report.total_pixels, 192);
        assert_eq!(report.changed_pixels, 0);
        assert_eq!(report.changed_percent, 0.0);
        assert_eq!(report.max_channel_delta, 0);
        assert_eq!(report.mean_abs_error, 0.0);
        assert!(report.psnr_db.is_none());
        assert!(report.changed_bounds.is_none());
        assert!(heatmap.is_none());
    }

    #[test]
    fn single_pixel_delta_tolerance_bounds_and_heatmap_roundtrip_work() {
        let width = 8u32;
        let height = 6u32;
        let mut a_rgba = vec![0u8; (width * height * 4) as usize];
        for px in a_rgba.as_chunks_mut::<4>().0 {
            *px = [100, 100, 100, 255];
        }
        let mut b_rgba = a_rgba.clone();
        // Change pixel (2, 1) by +5 in R, and pixel (5, 4) by +20 in G.
        let p1 = ((width + 2) * 4) as usize;
        b_rgba[p1] = 105;
        let p2 = ((4 * width + 5) * 4) as usize;
        b_rgba[p2 + 1] = 120;

        let a_png = encode_png_rgba(width, height, &a_rgba).unwrap();
        let b_png = encode_png_rgba(width, height, &b_rgba).unwrap();

        // Zero tolerance: both pixels count, bounding box spans (2,1)..=(5,4) -> 4x4.
        let (report, heatmap_png) =
            diff_png_bytes(&a_png, &b_png, &ImageDiffOptions::default(), true).unwrap();
        assert!(!report.matched);
        assert!(report.dimensions_match);
        assert_eq!(report.changed_pixels, 2);
        assert_eq!(report.max_channel_delta, 20);
        assert!(report.mean_abs_error > 0.0);
        assert!(report.psnr_db.is_some());
        assert_eq!(
            report.changed_bounds,
            Some(ChangedBounds {
                x: 2,
                y: 1,
                width: 4,
                height: 4,
            })
        );

        // Verify heatmap PNG is valid both under our decoder AND engine_assets's `image` decoder!
        let hm_bytes = heatmap_png.expect("heatmap rendered");
        let info = engine_assets::inspect_texture(&hm_bytes).unwrap();
        assert_eq!(
            (info.width, info.height, info.format.as_str()),
            (8, 6, "png")
        );
        let decoded_hm = decode_png_rgba(&hm_bytes).unwrap();
        // Changed pixel (5, 4) should be highlighted red/magenta (R=255), unchanged (0, 0) dimmed gray.
        assert_eq!(decoded_hm.rgba[p2], 255);
        assert_eq!(decoded_hm.rgba[0], decoded_hm.rgba[1]);
        assert_eq!(decoded_hm.rgba[1], decoded_hm.rgba[2]);
        assert!(decoded_hm.rgba[0] < 50);

        // Channel tolerance 5 excludes pixel (2,1), leaving only (5,4) -> 1x1 bounds.
        let (tol5, _) = diff_png_bytes(
            &a_png,
            &b_png,
            &ImageDiffOptions {
                channel_tolerance: 5,
                max_diff_percent: None,
                heatmap: None,
            },
            false,
        )
        .unwrap();
        assert!(!tol5.matched);
        assert_eq!(tol5.changed_pixels, 1);
        assert_eq!(
            tol5.changed_bounds,
            Some(ChangedBounds {
                x: 5,
                y: 4,
                width: 1,
                height: 1,
            })
        );

        // Tolerance 20 -> 0 changed pixels -> matched!
        let (tol20, _) = diff_png_bytes(
            &a_png,
            &b_png,
            &ImageDiffOptions {
                channel_tolerance: 20,
                max_diff_percent: None,
                heatmap: None,
            },
            false,
        )
        .unwrap();
        assert!(tol20.matched);
        assert_eq!(tol20.changed_pixels, 0);

        // max_diff_percent: 2/48 = 4.1667% -> passes 5.0%, fails 4.0%.
        let (pct_pass, _) = diff_png_bytes(
            &a_png,
            &b_png,
            &ImageDiffOptions {
                channel_tolerance: 0,
                max_diff_percent: Some(5.0),
                heatmap: None,
            },
            false,
        )
        .unwrap();
        assert!(pct_pass.matched);
        let (pct_fail, _) = diff_png_bytes(
            &a_png,
            &b_png,
            &ImageDiffOptions {
                channel_tolerance: 0,
                max_diff_percent: Some(4.0),
                heatmap: None,
            },
            false,
        )
        .unwrap();
        assert!(!pct_fail.matched);
    }

    #[test]
    fn dimension_mismatch_and_compressed_image_crate_png_interoperate_cleanly() {
        let a = solid_png(8, 8, [10, 20, 30, 255]);
        let b = solid_png(10, 8, [10, 20, 30, 255]);
        let (report, _) = diff_png_bytes(&a, &b, &ImageDiffOptions::default(), false).unwrap();
        assert!(!report.matched);
        assert!(!report.dimensions_match);
        assert_eq!(report.from_dimensions, [8, 8]);
        assert_eq!(report.to_dimensions, [10, 8]);
        assert!(report.changed_bounds.is_none());

        // Real compressed DEFLATE PNG produced by `engine_assets::atlas::pack` (`image` crate)!
        let mut inputs = std::collections::BTreeMap::new();
        inputs.insert(
            "frame_a".into(),
            engine_assets::atlas::AtlasInput {
                bytes: solid_png(16, 16, [255, 64, 128, 255]),
                pivot: [0.5, 0.5],
            },
        );
        let packed = engine_assets::atlas::pack(inputs, &Default::default()).unwrap();
        let decoded = decode_png_rgba(&packed.png).unwrap();
        assert_eq!(
            (decoded.width, decoded.height),
            (packed.width, packed.height)
        );
        let (self_diff, _) = diff_png_bytes(
            &packed.png,
            &packed.png,
            &ImageDiffOptions::default(),
            false,
        )
        .unwrap();
        assert!(self_diff.matched);
        assert_eq!(self_diff.changed_pixels, 0);
    }

    #[test]
    fn cli_image_diff_writes_heatmap_and_reports_actionable_errors() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("from.png");
        let to = dir.path().join("to.png");
        let heatmap = dir.path().join("out/diff.png");
        fs::write(&from, solid_png(4, 4, [0, 0, 0, 255])).unwrap();
        fs::write(&to, solid_png(4, 4, [255, 0, 0, 255])).unwrap();

        let cli = Cli::try_parse_from([
            "engine",
            "image-diff",
            "--from",
            from.to_str().unwrap(),
            "--to",
            to.to_str().unwrap(),
            "--heatmap",
            heatmap.to_str().unwrap(),
            "--compact",
        ])
        .unwrap();
        assert!(matches!(cli.command, Command::ImageDiff { .. }));
        let result = crate::execute(cli).unwrap();
        assert_eq!(result["matched"], false);
        assert_eq!(result["changed_pixels"], 16);
        assert_eq!(result["max_channel_delta"], 255);
        assert!(heatmap.is_file());
        let hm_info = engine_assets::inspect_texture(&fs::read(&heatmap).unwrap()).unwrap();
        assert_eq!((hm_info.width, hm_info.height), (4, 4));

        // Missing file -> actionable error code + hint.
        let missing = dir.path().join("missing.png");
        let err = diff_files(&missing, &to, ImageDiffOptions::default()).unwrap_err();
        assert_eq!(err.code, "image_diff_missing_file");
        assert!(err.details["hint"].is_string());

        // Non-PNG bytes -> invalid_png_image + hint.
        let bad = dir.path().join("not_a_png.png");
        fs::write(&bad, b"hello world not a png").unwrap();
        let err = diff_files(&bad, &to, ImageDiffOptions::default()).unwrap_err();
        assert_eq!(err.code, "invalid_png_image");
        assert!(err.details["hint"].is_string());
    }
}
