//! Re-export facade over [`engine_cli_inspect::image_diff`] plus `Project`-scoped wrapper.

pub use engine_cli_inspect::image_diff::*;

use crate::{CliError, project::Project};
use serde_json::Value;

/// MCP entrypoint: confines `from`, `to`, and optional `heatmap` strictly inside `project.root()`.
pub fn diff_project_images(
    project: &Project,
    from: &str,
    to: &str,
    channel_tolerance: u8,
    max_diff_percent: Option<f64>,
    heatmap: Option<&str>,
) -> Result<Value, CliError> {
    diff_project_images_at_root(
        project.root(),
        from,
        to,
        channel_tolerance,
        max_diff_percent,
        heatmap,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command};
    use clap::Parser;
    use std::fs;

    fn solid_png(width: u32, height: u32, pixel: [u8; 4]) -> Vec<u8> {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            rgba.extend_from_slice(&pixel);
        }
        encode_png_rgba(width, height, &rgba).expect("encode solid png")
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
        assert!(matches!(cli.command, Command::ImageDiff(_)));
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
