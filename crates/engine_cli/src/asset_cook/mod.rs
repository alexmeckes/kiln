//! Unified production asset cooker (`kiln assets cook`) and non-destructive
//! export bundle cooking (`kiln export --cook`).
//!
//! Runs a deterministic, symlink-safe, bounded 4-stage pipeline:
//! 1. **Rig compression** ([`rig`]): converts v1 JSON `.rig` clip banks into
//!    compact binary v2 (`KRIG2`) content-addressed assets and rewrites
//!    `clips_asset` references in scenes and prefabs. Rigs too wide-ranging for
//!    its 16-bit quantization keep their v1 asset.
//! 2. **Mesh LOD generation** ([`lod`]): generates deterministic simplified
//!    `LOD1`/`LOD2`... GLB tiers via `engine_assets::simplify` for static
//!    opaque/masked meshes above the target platform's triangle threshold.
//! 3. **Texture compression** ([`texture`]): optionally encodes eligible
//!    PNG/JPEG textures (including alpha-bearing and normal/linear maps) into
//!    full-mip pure-Rust KTX2 (`BC7`, `BC1`, `BC4`, `BC5`, `ETC2`) with optional
//!    block-alignment / `--max-texture-dim` resizing, repacks embedded `.glb`
//!    PNG/JPEG textures into KTX2 via [`glb_textures`], and rewrites references.
//! 4. **Platform budget validation** ([`budget`]): audits total bundle size,
//!    texture dimensions and compression, mesh triangles, rig joints, and audio
//!    sizes against `web`, `mobile`, or `desktop` defaults.
//!
//! Stages 1 and 3 remove a superseded source file only once no project file names
//! it ([`references`]).

mod budget;
pub(crate) mod glb_textures;
mod lod;
mod references;
mod rig;
pub mod texture;

pub use texture::TextureFormatArg;

#[cfg(test)]
mod tests;

use crate::{
    CliError,
    context::{discover_project_scenes, read_manifest_entry_scene},
    project::{MAX_ASSET_BYTES, confined_path, is_asset_id},
    store::{atomic_write_new, digest, read_bounded},
};
use engine_features::rig::RigCompressConfig;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

pub(crate) const MAX_SCENE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ASSET_SCAN_DEPTH: usize = 4;
const MAX_ASSET_SCAN_ENTRIES: usize = 2_048;
const MAX_PREFAB_FILES: usize = 64;
const MAX_PREFAB_SCAN_DEPTH: usize = 4;
const MAX_PREFAB_SCAN_ENTRIES: usize = 512;
const MAX_LOD_RATIOS: usize = 4;
pub(crate) const MIB: u64 = 1024 * 1024;

// Subcommands nested under `kiln assets`.
// Not a doc comment: with `defer`, clap would use it as `kiln assets`'s description.
#[derive(Debug, clap::Subcommand)]
pub enum AssetsAction {
    /// Cook project assets: compress `.rig` clips to `KRIG2`, generate mesh LOD chains, optionally compress textures to KTX2, and validate platform budgets.
    Cook(Box<AssetCookArgs>),
}

/// Target platform profile controlling default LOD thresholds and asset budgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CookProfile {
    Web,
    Mobile,
    Desktop,
}

impl CookProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Mobile => "mobile",
            Self::Desktop => "desktop",
        }
    }
}

/// CLI arguments for `kiln assets cook`.
#[derive(Debug, clap::Args)]
pub struct AssetCookArgs {
    /// Project directory containing `assets/` and `scenes/` (defaults to `.`).
    #[arg(long, default_value = ".")]
    pub project: PathBuf,
    /// Target platform budget profile (`web`, `mobile`, or `desktop`).
    #[arg(long, value_enum, default_value_t = CookProfile::Web)]
    pub profile: CookProfile,
    /// Compute full compression, LOD, texture, and budget report without mutating any files on disk.
    #[arg(long)]
    pub dry_run: bool,
    /// Compress eligible PNG/JPEG textures above `--texture-min-dim` into full-mip pure-Rust KTX2 (BC7/BC1/BC4/BC5/ETC2), and repack embedded `.glb` textures unless `--no-compress-glb-textures` is passed.
    #[arg(long)]
    pub compress_textures: bool,
    /// Texture block-compression format for `--compress-textures` / `--compress-glb-textures` (`auto`, `bc7`, `bc1`, `bc4`, `bc5`, `etc2`; default `auto`).
    #[arg(long, value_enum, default_value_t = TextureFormatArg::Auto)]
    pub texture_format: TextureFormatArg,
    /// Minimum texture max-dimension (strictly greater than this value) eligible for `--compress-textures` (default `512`).
    #[arg(long, default_value_t = 512)]
    pub texture_min_dim: u32,
    /// Optional maximum texture width/height in pixels; textures exceeding this are aspect-ratio downsampled before KTX2 compression.
    #[arg(long)]
    pub max_texture_dim: Option<u32>,
    /// Automatically resize non-multiple-of-4 textures to block-aligned dimensions before compression (enabled by default).
    #[arg(long, conflicts_with = "no_resize_to_block")]
    pub resize_to_block: bool,
    /// Strictly skip non-multiple-of-4 textures with `not_block_aligned` instead of auto-aligning them.
    #[arg(long, conflicts_with = "resize_to_block")]
    pub no_resize_to_block: bool,
    /// Repack embedded PNG/JPEG textures inside `.glb` assets into KTX2 (enabled automatically when `--compress-textures` is passed).
    #[arg(long, conflicts_with = "no_compress_glb_textures")]
    pub compress_glb_textures: bool,
    /// Disable automatic embedded `.glb` texture repacking when `--compress-textures` is passed.
    #[arg(long, conflicts_with = "compress_glb_textures")]
    pub no_compress_glb_textures: bool,
    /// Override the profile's maximum total asset bundle size in MiB.
    #[arg(long)]
    pub max_bundle_mb: Option<f64>,
    /// Maximum allowed Euclidean translation error in rig units for KRIG2 keyframe pruning.
    /// Quantization of retained keys may add up to this or 0.0005, whichever is larger; rigs
    /// that would exceed it stay v1 JSON.
    #[arg(long, default_value_t = 0.0005)]
    pub rig_translation_tol: f32,
    /// Maximum allowed rotation angular error in degrees for KRIG2 keyframe pruning.
    #[arg(long, default_value_t = 0.05)]
    pub rig_rotation_tol_deg: f32,
    /// Comma-separated LOD triangle ratios in `(0.0, 1.0)` ordered finest-to-coarsest (default `0.5,0.25`).
    #[arg(long, value_delimiter = ',')]
    pub lod_ratios: Vec<f32>,
    /// Override the profile's minimum triangle count threshold for generating mesh LOD chains.
    #[arg(long)]
    pub lod_min_tris: Option<usize>,
    /// Maximum vertex displacement error in mesh-local units for mesh simplification.
    #[arg(long, default_value_t = 2.0)]
    pub lod_max_error: f32,
    /// Emit single-line compact JSON output.
    #[arg(long)]
    pub compact: bool,
}

impl AssetCookArgs {
    /// Default options for cooking an exported bundle or project with a chosen profile.
    pub fn for_profile(project: PathBuf, profile: CookProfile, compress_textures: bool) -> Self {
        Self {
            project,
            profile,
            dry_run: false,
            compress_textures,
            texture_format: TextureFormatArg::Auto,
            texture_min_dim: 512,
            max_texture_dim: None,
            resize_to_block: false,
            no_resize_to_block: false,
            compress_glb_textures: false,
            no_compress_glb_textures: false,
            max_bundle_mb: None,
            rig_translation_tol: 0.0005,
            rig_rotation_tol_deg: 0.05,
            lod_ratios: Vec::new(),
            lod_min_tris: None,
            lod_max_error: 2.0,
            compact: false,
        }
    }

    pub fn effective_resize_to_block(&self) -> bool {
        !self.no_resize_to_block
    }

    pub fn effective_compress_glb_textures(&self) -> bool {
        self.compress_glb_textures || (self.compress_textures && !self.no_compress_glb_textures)
    }
}

/// Optional texture compression overrides for `kiln export --cook` and `kiln export --compress-textures`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportTextureCookOptions {
    pub compress_textures: bool,
    pub texture_format: TextureFormatArg,
    pub max_texture_dim: Option<u32>,
    pub texture_min_dim: Option<u32>,
}

/// Resolved platform budget limits and LOD thresholds for a cook run.
#[derive(Clone, Debug, Serialize)]
pub struct PlatformBudget {
    pub max_bundle_bytes: u64,
    pub max_texture_dim: u32,
    pub warn_uncompressed_texture_dim: Option<u32>,
    pub max_mesh_tris: usize,
    pub max_rig_joints: usize,
    pub max_audio_bytes: u64,
    pub lod_min_tris: usize,
}

impl PlatformBudget {
    pub fn for_profile(profile: CookProfile) -> Self {
        match profile {
            CookProfile::Web => Self {
                max_bundle_bytes: 25 * MIB,
                max_texture_dim: 2048,
                warn_uncompressed_texture_dim: Some(512),
                max_mesh_tris: 50_000,
                max_rig_joints: 128,
                max_audio_bytes: 4 * MIB,
                lod_min_tris: 2_000,
            },
            CookProfile::Mobile => Self {
                max_bundle_bytes: 50 * MIB,
                max_texture_dim: 2048,
                warn_uncompressed_texture_dim: Some(512),
                max_mesh_tris: 30_000,
                max_rig_joints: 64,
                max_audio_bytes: 4 * MIB,
                lod_min_tris: 1_000,
            },
            CookProfile::Desktop => Self {
                max_bundle_bytes: 250 * MIB,
                max_texture_dim: 4096,
                warn_uncompressed_texture_dim: None,
                max_mesh_tris: 200_000,
                max_rig_joints: 256,
                max_audio_bytes: 16 * MIB,
                lod_min_tris: 5_000,
            },
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct DiscoveredAsset {
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub asset_id: Option<String>,
    pub extension: String,
    pub bytes: u64,
}

/// Summary of content-ID remaps and scenes mutated while cooking an export bundle.
pub(crate) struct BundleCookOutput {
    pub report: Value,
    pub id_remaps: BTreeMap<String, String>,
    pub scenes_updated: BTreeSet<String>,
}

/// Run the unified 4-stage asset cooker on a project directory.
pub fn cook_project(args: &AssetCookArgs) -> Result<Value, CliError> {
    let out = cook_directory(args, false)?;
    Ok(out.report)
}

/// Cook an already-staged export bundle directory (`scene.json`, optional `world.json`,
/// and `assets/` containing paired `<id>.<ext>` + extensionless `<id>` files) with
/// explicit texture compression options.
pub(crate) fn cook_export_directory_with_options(
    bundle_dir: &Path,
    profile: CookProfile,
    tex_opts: ExportTextureCookOptions,
) -> Result<BundleCookOutput, CliError> {
    let mut args = AssetCookArgs::for_profile(
        bundle_dir.to_path_buf(),
        profile,
        tex_opts.compress_textures,
    );
    args.texture_format = tex_opts.texture_format;
    args.max_texture_dim = tex_opts.max_texture_dim;
    if let Some(min_dim) = tex_opts.texture_min_dim {
        args.texture_min_dim = min_dim;
    }
    cook_directory(&args, true)
}

/// Compress standalone PNG/JPEG and embedded `.glb` textures inside a staged export bundle
/// directory without running rig/LOD/budget stages and without mutating source project files.
pub(crate) fn cook_export_textures_only(
    bundle_dir: &Path,
    tex_opts: ExportTextureCookOptions,
) -> Result<BundleCookOutput, CliError> {
    if let Some(max_dim) = tex_opts.max_texture_dim
        && (max_dim == 0 || max_dim > engine_assets::moldpack::MAX_KTX2_DIMENSION)
    {
        return Err(CliError::new(
            "invalid_cook_options",
            format!(
                "--max-texture-dim must be in 1..={} (got {max_dim})",
                engine_assets::moldpack::MAX_KTX2_DIMENSION
            ),
            json!({ "max_texture_dim": max_dim }),
        ));
    }

    let root = fs::canonicalize(bundle_dir).map_err(|err| CliError::io(bundle_dir, err))?;
    let (assets, _) = discover_project_assets(&root, true);
    let mut scenes = Vec::new();
    if root.join("scene.json").is_file() {
        scenes.push("scene.json".to_owned());
    }
    if root.join("world.json").is_file() {
        scenes.push("world.json".to_owned());
    }
    let documents = references::ReferenceDocuments {
        root: &root,
        scenes: &scenes,
        prefabs: &[],
        project: None,
    };
    let config = texture::TextureCompressionConfig {
        enabled: true,
        compress_glb_textures: true,
        format: tex_opts.texture_format.to_encode_format(),
        min_dim_threshold: tex_opts.texture_min_dim.unwrap_or(0),
        max_texture_dim: tex_opts.max_texture_dim,
        resize_to_block: true,
    };

    let texture_stage =
        texture::run_texture_compression_stage(&root, &assets, &documents, config, false)?;
    let glb_texture_stage =
        texture::run_glb_texture_compression_stage(&root, &assets, &documents, config, false)?;

    let vram_bytes_saved = texture_stage
        .raw_rgba_bytes_total
        .saturating_sub(texture_stage.gpu_bytes_total);

    let report = json!({
        "texture_compression": {
            "enabled": texture_stage.enabled,
            "format": tex_opts.texture_format.as_str(),
            "max_texture_dim": tex_opts.max_texture_dim,
            "scanned": texture_stage.scanned,
            "compressed_count": texture_stage.compressed.len(),
            "skipped_count": texture_stage.skipped.len(),
            "retained_count": texture_stage.retained.len(),
            "scenes_updated": texture_stage.scenes_updated,
            "raw_file_bytes_total": texture_stage.raw_file_bytes_total,
            "raw_rgba_bytes_total": texture_stage.raw_rgba_bytes_total,
            "cooked_bytes_total": texture_stage.cooked_bytes_total,
            "gpu_bytes_total": texture_stage.gpu_bytes_total,
            "vram_bytes_saved": vram_bytes_saved,
            "compressed": texture_stage.compressed,
            "skipped": texture_stage.skipped,
            "retained": texture_stage.retained,
        },
        "glb_texture_compression": {
            "enabled": glb_texture_stage.enabled,
            "glbs_scanned": glb_texture_stage.glbs_scanned,
            "glbs_repacked_count": glb_texture_stage.glbs_repacked.len(),
            "glbs_skipped_count": glb_texture_stage.glbs_skipped.len(),
            "retained_count": glb_texture_stage.retained.len(),
            "scenes_updated": glb_texture_stage.scenes_updated,
            "images_scanned_total": glb_texture_stage.images_scanned_total,
            "images_compressed_total": glb_texture_stage.images_compressed_total,
            "images_skipped_total": glb_texture_stage.images_skipped_total,
            "original_glb_bytes_total": glb_texture_stage.original_glb_bytes_total,
            "repacked_glb_bytes_total": glb_texture_stage.repacked_glb_bytes_total,
            "bytes_saved_total": glb_texture_stage.bytes_saved_total,
            "gpu_bytes_total": glb_texture_stage.gpu_bytes_total,
            "repacked": glb_texture_stage.glbs_repacked,
            "skipped": glb_texture_stage.glbs_skipped,
            "retained": glb_texture_stage.retained,
        }
    });

    let mut id_remaps = texture_stage.id_remaps;
    id_remaps.extend(glb_texture_stage.id_remaps);
    let mut scenes_updated: BTreeSet<String> = texture_stage.scenes_updated.into_iter().collect();
    scenes_updated.extend(glb_texture_stage.scenes_updated);

    Ok(BundleCookOutput {
        report,
        id_remaps,
        scenes_updated,
    })
}

fn cook_directory(args: &AssetCookArgs, export_bundle: bool) -> Result<BundleCookOutput, CliError> {
    let root = fs::canonicalize(&args.project).map_err(|err| CliError::io(&args.project, err))?;
    if !root.is_dir() {
        return Err(CliError::new(
            "invalid_project_root",
            format!(
                "Project root is not a directory: {}",
                args.project.display()
            ),
            json!({ "project": args.project }),
        ));
    }

    let (budget, lod_ratios, rig_config) = resolve_cook_config(args)?;

    let (assets, assets_truncated) = discover_project_assets(&root, export_bundle);
    let total_bytes_before: u64 = assets.iter().map(|a| a.bytes).sum();
    let existing_paths: BTreeSet<String> = assets.iter().map(|a| a.rel_path.clone()).collect();

    let (discovered_scenes, scenes_truncated) = if export_bundle {
        let mut scenes = Vec::new();
        if root.join("scene.json").is_file() {
            scenes.push("scene.json".to_owned());
        }
        if root.join("world.json").is_file() {
            scenes.push("world.json".to_owned());
        }
        (scenes, false)
    } else {
        let entry_scene = read_manifest_entry_scene(&root);
        discover_project_scenes(&root, entry_scene.as_deref())
    };
    let prefab_files = if export_bundle {
        Vec::new()
    } else {
        discover_prefab_files(&root)
    };

    let project_files = (!export_bundle).then(|| references::ProjectFiles::list(&root));
    let documents = references::ReferenceDocuments {
        root: &root,
        scenes: &discovered_scenes,
        prefabs: &prefab_files,
        project: project_files.as_ref(),
    };

    // Stage 1: Automatic `.rig` -> `KRIG2` binary v2 compression & scene reference rewrites.
    let rig_stage =
        rig::run_rig_compression_stage(&root, &assets, &documents, rig_config, args.dry_run)?;

    // Stage 2: Automatic static GLB Mesh LOD chain generation.
    let mesh_stage = lod::run_mesh_lod_stage(
        &root,
        &assets,
        &existing_paths,
        &budget,
        &lod_ratios,
        args.lod_max_error,
        args.dry_run,
    )?;

    // Stage 3a & 3b: Optional pure-Rust KTX2 texture compression & embedded `.glb` repacking.
    let tex_config = texture::TextureCompressionConfig {
        enabled: args.compress_textures,
        compress_glb_textures: args.effective_compress_glb_textures(),
        format: args.texture_format.to_encode_format(),
        min_dim_threshold: args.texture_min_dim,
        max_texture_dim: args.max_texture_dim,
        resize_to_block: args.effective_resize_to_block(),
    };
    let texture_stage = texture::run_texture_compression_stage(
        &root,
        &assets,
        &documents,
        tex_config,
        args.dry_run,
    )?;
    let glb_texture_stage = texture::run_glb_texture_compression_stage(
        &root,
        &assets,
        &documents,
        tex_config,
        args.dry_run,
    )?;

    // Stage 4: Target platform budget validation (`web`, `mobile`, `desktop`).
    let total_bytes_after = references::asset_bytes_after(
        &assets,
        rig_stage
            .cooked_files()
            .chain(texture_stage.cooked_files())
            .chain(glb_texture_stage.cooked_files()),
        &[
            &rig_stage.retained,
            &texture_stage.retained,
            &glb_texture_stage.retained,
        ],
    )
    .saturating_add(mesh_stage.total_lod_bytes_added);
    let bytes_saved = total_bytes_before.saturating_sub(total_bytes_after);
    let net_bytes_delta = total_bytes_after as i64 - total_bytes_before as i64;

    let (violations, warnings, mut remediation_tips) =
        budget::run_budget_audit_stage(budget::BudgetAuditInput {
            root: &root,
            profile: args.profile,
            budget: &budget,
            assets: &assets,
            scenes: &discovered_scenes,
            rig_stage: &rig_stage,
            mesh_stage: &mesh_stage,
            texture_stage: &texture_stage,
            glb_texture_stage: &glb_texture_stage,
            total_bytes_after,
        });

    if args.dry_run && rig_stage.bytes_saved > 0 {
        let tip = format!(
            "Run `kiln assets cook --project {} --profile {}` without --dry-run to apply KRIG2 rig compression and save {} bytes",
            args.project.display(),
            args.profile.as_str(),
            rig_stage.bytes_saved
        );
        if !remediation_tips.contains(&tip) {
            remediation_tips.push(tip);
        }
    }

    let budget_passed = violations.is_empty();
    let vram_bytes_saved = texture_stage
        .raw_rgba_bytes_total
        .saturating_sub(texture_stage.gpu_bytes_total);

    let report = json!({
        "ok": budget_passed,
        "passed": budget_passed,
        "profile": args.profile.as_str(),
        "dry_run": args.dry_run,
        "project": root.display().to_string(),
        "assets_truncated": assets_truncated,
        "scenes_truncated": scenes_truncated,
        "config": {
            "max_bundle_bytes": budget.max_bundle_bytes,
            "max_texture_dim": budget.max_texture_dim,
            "warn_uncompressed_texture_dim": budget.warn_uncompressed_texture_dim,
            "max_mesh_tris": budget.max_mesh_tris,
            "max_rig_joints": budget.max_rig_joints,
            "max_audio_bytes": budget.max_audio_bytes,
            "lod_min_tris": budget.lod_min_tris,
            "lod_ratios": lod_ratios,
            "lod_max_error": args.lod_max_error,
            "rig_translation_tol": args.rig_translation_tol,
            "rig_rotation_tol_deg": args.rig_rotation_tol_deg,
            "compress_textures": args.compress_textures,
            "compress_glb_textures": args.effective_compress_glb_textures(),
            "texture_format": args.texture_format.as_str(),
            "texture_min_dim": args.texture_min_dim,
            "max_texture_dim": args.max_texture_dim,
            "resize_to_block": args.effective_resize_to_block(),
        },
        "rig_compression": {
            "scanned": rig_stage.scanned,
            "compressed_count": rig_stage.compressed.len(),
            "skipped_already_v2_count": rig_stage.skipped_count(rig::RIG_SKIP_ALREADY_KRIG2),
            "kept_v1_count": rig_stage.skipped_count(rig::RIG_SKIP_QUANTIZATION_TOLERANCE),
            "error_count": rig_stage.errors.len(),
            "retained_count": rig_stage.retained.len(),
            "scenes_updated": rig_stage.scenes_updated,
            "raw_bytes_total": rig_stage.raw_bytes_total,
            "cooked_bytes_total": rig_stage.cooked_bytes_total,
            "bytes_saved": rig_stage.bytes_saved,
            "compressed": rig_stage.compressed,
            "skipped": rig_stage.skipped,
            "errors": rig_stage.errors,
            "retained": rig_stage.retained,
        },
        "mesh_lods": {
            "scanned": mesh_stage.scanned,
            "generated_count": mesh_stage.generated.len(),
            "tiers_generated": mesh_stage.tiers_generated,
            "skipped_count": mesh_stage.skipped.len(),
            "total_triangles_before": mesh_stage.total_triangles_before,
            "total_triangles_saved": mesh_stage.total_triangles_saved,
            "total_lod_bytes_added": mesh_stage.total_lod_bytes_added,
            "generated": mesh_stage.generated,
            "skipped": mesh_stage.skipped,
        },
        "texture_compression": {
            "enabled": texture_stage.enabled,
            "scanned": texture_stage.scanned,
            "compressed_count": texture_stage.compressed.len(),
            "skipped_count": texture_stage.skipped.len(),
            "retained_count": texture_stage.retained.len(),
            "scenes_updated": texture_stage.scenes_updated,
            "raw_file_bytes_total": texture_stage.raw_file_bytes_total,
            "raw_rgba_bytes_total": texture_stage.raw_rgba_bytes_total,
            "cooked_bytes_total": texture_stage.cooked_bytes_total,
            "gpu_bytes_total": texture_stage.gpu_bytes_total,
            "vram_bytes_saved": vram_bytes_saved,
            "compressed": texture_stage.compressed,
            "skipped": texture_stage.skipped,
            "retained": texture_stage.retained,
        },
        "glb_texture_compression": {
            "enabled": glb_texture_stage.enabled,
            "glbs_scanned": glb_texture_stage.glbs_scanned,
            "glbs_repacked_count": glb_texture_stage.glbs_repacked.len(),
            "glbs_skipped_count": glb_texture_stage.glbs_skipped.len(),
            "retained_count": glb_texture_stage.retained.len(),
            "scenes_updated": glb_texture_stage.scenes_updated,
            "images_scanned_total": glb_texture_stage.images_scanned_total,
            "images_compressed_total": glb_texture_stage.images_compressed_total,
            "images_skipped_total": glb_texture_stage.images_skipped_total,
            "original_glb_bytes_total": glb_texture_stage.original_glb_bytes_total,
            "repacked_glb_bytes_total": glb_texture_stage.repacked_glb_bytes_total,
            "bytes_saved_total": glb_texture_stage.bytes_saved_total,
            "gpu_bytes_total": glb_texture_stage.gpu_bytes_total,
            "repacked": glb_texture_stage.glbs_repacked,
            "skipped": glb_texture_stage.glbs_skipped,
            "retained": glb_texture_stage.retained,
        },
        "budget_audit": {
            "passed": budget_passed,
            "profile": args.profile.as_str(),
            "total_bytes_before": total_bytes_before,
            "total_bytes_after": total_bytes_after,
            "bytes_saved": bytes_saved,
            "net_bytes_delta": net_bytes_delta,
            "assets_audited": assets.len(),
            "violations_count": violations.len(),
            "warnings_count": warnings.len(),
            "violations": violations,
            "warnings": warnings,
            "remediation_tips": remediation_tips,
        }
    });

    let mut id_remaps = rig_stage.id_remaps;
    id_remaps.extend(texture_stage.id_remaps);
    id_remaps.extend(glb_texture_stage.id_remaps);
    let mut scenes_updated: BTreeSet<String> = rig_stage.scenes_updated.into_iter().collect();
    scenes_updated.extend(texture_stage.scenes_updated);
    scenes_updated.extend(glb_texture_stage.scenes_updated);

    Ok(BundleCookOutput {
        report,
        id_remaps,
        scenes_updated,
    })
}

fn resolve_cook_config(
    args: &AssetCookArgs,
) -> Result<(PlatformBudget, Vec<f32>, RigCompressConfig), CliError> {
    let mut budget = PlatformBudget::for_profile(args.profile);

    if let Some(max_mb) = args.max_bundle_mb {
        if !max_mb.is_finite() || max_mb <= 0.0 || max_mb > 10_240.0 {
            return Err(CliError::new(
                "invalid_cook_options",
                format!("--max-bundle-mb must be finite in (0, 10240] (got {max_mb})"),
                json!({ "max_bundle_mb": max_mb }),
            ));
        }
        budget.max_bundle_bytes = (max_mb * (MIB as f64)).round().max(1.0) as u64;
    }

    if let Some(min_tris) = args.lod_min_tris {
        if min_tris == 0 {
            return Err(CliError::new(
                "invalid_cook_options",
                "--lod-min-tris must be at least 1",
                json!({ "lod_min_tris": min_tris }),
            ));
        }
        budget.lod_min_tris = min_tris;
    }

    if let Some(max_dim) = args.max_texture_dim
        && (max_dim == 0 || max_dim > engine_assets::moldpack::MAX_KTX2_DIMENSION)
    {
        return Err(CliError::new(
            "invalid_cook_options",
            format!(
                "--max-texture-dim must be in 1..={} (got {max_dim})",
                engine_assets::moldpack::MAX_KTX2_DIMENSION
            ),
            json!({ "max_texture_dim": max_dim }),
        ));
    }

    if !args.rig_translation_tol.is_finite() || args.rig_translation_tol < 0.0 {
        return Err(CliError::new(
            "invalid_cook_options",
            "--rig-translation-tol must be finite and non-negative",
            json!({ "rig_translation_tol": args.rig_translation_tol }),
        ));
    }
    if !args.rig_rotation_tol_deg.is_finite() || args.rig_rotation_tol_deg < 0.0 {
        return Err(CliError::new(
            "invalid_cook_options",
            "--rig-rotation-tol-deg must be finite and non-negative",
            json!({ "rig_rotation_tol_deg": args.rig_rotation_tol_deg }),
        ));
    }
    if !args.lod_max_error.is_finite() || !(0.0..=1000.0).contains(&args.lod_max_error) {
        return Err(CliError::new(
            "invalid_cook_options",
            "--lod-max-error must be finite in 0.0..=1000.0",
            json!({ "lod_max_error": args.lod_max_error }),
        ));
    }

    let lod_ratios = if args.lod_ratios.is_empty() {
        vec![0.5, 0.25]
    } else {
        if args.lod_ratios.len() > MAX_LOD_RATIOS {
            return Err(CliError::new(
                "invalid_cook_options",
                format!("--lod-ratios accepts at most {MAX_LOD_RATIOS} tiers"),
                json!({ "lod_ratios": args.lod_ratios }),
            ));
        }
        for &ratio in &args.lod_ratios {
            if !ratio.is_finite() || ratio <= 0.0 || ratio >= 1.0 {
                return Err(CliError::new(
                    "invalid_cook_options",
                    format!(
                        "Every --lod-ratios entry must be strictly in (0.0, 1.0) (got {ratio})"
                    ),
                    json!({ "lod_ratios": args.lod_ratios }),
                ));
            }
        }
        for pair in args.lod_ratios.windows(2) {
            if pair[0] <= pair[1] {
                return Err(CliError::new(
                    "invalid_cook_options",
                    "--lod-ratios must be strictly decreasing (finest to coarsest, e.g. 0.5,0.25)",
                    json!({ "lod_ratios": args.lod_ratios }),
                ));
            }
        }
        args.lod_ratios.clone()
    };

    let rig_config = RigCompressConfig {
        translation_tolerance: args.rig_translation_tol,
        rotation_tolerance_rad: args.rig_rotation_tol_deg.to_radians(),
        scale_tolerance: RigCompressConfig::default().scale_tolerance,
    };

    Ok((budget, lod_ratios, rig_config))
}

pub(crate) fn write_content_addressed_asset(
    root: &Path,
    relative: &str,
    expected_id: &str,
    bytes: &[u8],
) -> Result<(), CliError> {
    let path = confined_path(root, relative, true)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| CliError::io(parent, err))?;
    }
    match atomic_write_new(&path, bytes) {
        Ok(()) => Ok(()),
        Err(error) if error.code == "output_exists" => {
            let existing = read_bounded(&confined_path(root, relative, false)?, MAX_ASSET_BYTES)?;
            if digest(&existing) != expected_id {
                return Err(CliError::new(
                    "asset_corrupt",
                    "Existing content-addressed asset bytes do not match their SHA-256 ID",
                    json!({ "asset_id": expected_id, "path": relative }),
                ));
            }
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn discover_project_assets(
    root: &Path,
    skip_extensionless_aliases: bool,
) -> (Vec<DiscoveredAsset>, bool) {
    let assets_dir = root.join("assets");
    let Ok(meta) = fs::symlink_metadata(&assets_dir) else {
        return (Vec::new(), false);
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return (Vec::new(), false);
    }
    let mut assets = Vec::new();
    let mut scanned = 0usize;
    let mut truncated = false;
    scan_assets_dir(
        root,
        &assets_dir,
        0,
        skip_extensionless_aliases,
        &mut scanned,
        &mut truncated,
        &mut assets,
    );
    assets.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    (assets, truncated)
}

fn scan_assets_dir(
    root: &Path,
    dir: &Path,
    depth: usize,
    skip_extensionless_aliases: bool,
    scanned: &mut usize,
    truncated: &mut bool,
    assets: &mut Vec<DiscoveredAsset>,
) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if *scanned >= MAX_ASSET_SCAN_ENTRIES {
            *truncated = true;
            return;
        }
        *scanned += 1;
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if depth < MAX_ASSET_SCAN_DEPTH {
                scan_assets_dir(
                    root,
                    &path,
                    depth + 1,
                    skip_extensionless_aliases,
                    scanned,
                    truncated,
                    assets,
                );
            }
            continue;
        }
        if meta.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            let ext_opt = path
                .extension()
                .and_then(|e| e.to_str())
                .filter(|e| !e.is_empty())
                .map(str::to_ascii_lowercase);
            if skip_extensionless_aliases && ext_opt.is_none() {
                // Export bundles store both `assets/<sha>.<ext>` and content-URL alias `assets/<sha>`.
                continue;
            }
            let asset_id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|stem| is_asset_id(stem))
                .map(ToOwned::to_owned);
            let extension = ext_opt.unwrap_or_else(|| "(none)".to_owned());
            assets.push(DiscoveredAsset {
                rel_path: normalize_rel_path(rel),
                abs_path: path,
                asset_id,
                extension,
                bytes: meta.len(),
            });
        }
    }
}

fn discover_prefab_files(root: &Path) -> Vec<String> {
    let prefabs_dir = root.join("prefabs");
    let Ok(meta) = fs::symlink_metadata(&prefabs_dir) else {
        return Vec::new();
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Vec::new();
    }
    let mut found = BTreeSet::new();
    let mut scanned = 0usize;
    scan_prefabs_dir(root, &prefabs_dir, 0, &mut scanned, &mut found);
    found.into_iter().take(MAX_PREFAB_FILES).collect()
}

fn scan_prefabs_dir(
    root: &Path,
    dir: &Path,
    depth: usize,
    scanned: &mut usize,
    found: &mut BTreeSet<String>,
) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if *scanned >= MAX_PREFAB_SCAN_ENTRIES {
            return;
        }
        *scanned += 1;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if depth < MAX_PREFAB_SCAN_DEPTH {
                scan_prefabs_dir(root, &path, depth + 1, scanned, found);
            }
            continue;
        }
        if meta.is_file()
            && name_str.ends_with(".json")
            && let Ok(rel) = path.strip_prefix(root)
        {
            found.insert(normalize_rel_path(rel));
        }
    }
}

pub(crate) fn normalize_rel_path(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

pub(crate) fn round_2(val: f64) -> f64 {
    (val * 100.0).round() / 100.0
}
