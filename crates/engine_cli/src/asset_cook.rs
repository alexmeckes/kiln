//! Unified production asset cooker (`kiln assets cook`).
//!
//! Runs a deterministic, symlink-safe, bounded 3-stage pipeline over a Kiln project:
//! 1. **Rig compression**: converts v1 JSON `.rig` clip banks into compact binary
//!    v2 (`KRIG2`) content-addressed assets and rewrites `clips_asset` references
//!    in project scenes (skipping rigs that are already `KRIG2` and keeping v1 for
//!    rigs too wide-ranging for its 16-bit quantization). A superseded v1 file is
//!    removed only once no project file names it.
//! 2. **Mesh LOD generation**: generates deterministic simplified `LOD1`/`LOD2`...
//!    GLB tiers via `engine_assets::simplify` for static opaque/masked meshes above
//!    the target platform's triangle threshold.
//! 3. **Platform budget validation**: audits total bundle size, texture dimensions
//!    and compression, mesh triangles, rig joints, and audio file sizes against
//!    `web`, `mobile`, or `desktop` defaults (with CLI flag overrides).

use crate::{
    CliError,
    context::{discover_project_scenes, read_manifest_entry_scene},
    project::{MAX_ASSET_BYTES, confined_path, is_asset_id, is_scene_path},
    store::{atomic_write, atomic_write_new, digest, read_bounded},
};
use engine_assets::{
    AlphaMode, CharacterAsset,
    moldpack::KTX2_IDENTIFIER,
    simplify::{SimplifyOptions, prepare as simplify_mesh_prepare},
};
use engine_features::rig::{
    MAX_RIG_CLIPS_ASSET_BYTES, RIG, RIG_CLIPS_BINARY_MAGIC, RigCompressConfig, RigEncodeError,
    encode_rig_clips_v2_with_stats, parse_rig_clips_asset,
};
use engine_model::Scene;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

const MAX_SCENE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ASSET_SCAN_DEPTH: usize = 4;
const MAX_ASSET_SCAN_ENTRIES: usize = 2_048;
const MAX_PREFAB_FILES: usize = 64;
const MAX_PREFAB_SCAN_DEPTH: usize = 4;
const MAX_PREFAB_SCAN_ENTRIES: usize = 512;
const MAX_REFERENCE_SCAN_DEPTH: usize = 32;
const MAX_REFERENCE_SCAN_ENTRIES: usize = 20_000;
const MAX_REFERENCE_SCAN_BYTES: u64 = 256 * MIB;
/// Referencing files or scan problems listed per report entry.
const MAX_REPORTED_REFERENCES: usize = 8;
/// Binary media that never carries an authored rig reference.
const OPAQUE_EXTENSIONS: [&str; 12] = [
    "aac", "flac", "glb", "jpeg", "jpg", "ktx2", "mp3", "ogg", "opus", "png", "rig", "wav",
];
const MAX_LOD_RATIOS: usize = 4;
const SIMPLIFIER_MAX_ELEMENTS: usize = 4_096;
const SIMPLIFIER_GENERATOR_TAG: &str = "engine bounded simplifier v1";
const MIB: u64 = 1024 * 1024;
const WAV_WARN_BYTES: u64 = MIB;
const JOINT_COMPONENT: &str = "engine.joint@1";

/// Subcommands nested under `kiln assets`.
#[derive(Debug, clap::Subcommand)]
pub enum AssetsAction {
    /// Cook project assets: compress `.rig` clips to `KRIG2`, generate mesh LOD chains, and validate platform budgets.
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
    /// Compute full compression, LOD, and budget report without mutating any files on disk.
    #[arg(long)]
    pub dry_run: bool,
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
struct DiscoveredAsset {
    rel_path: String,
    abs_path: PathBuf,
    asset_id: Option<String>,
    extension: String,
    bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
struct RigCookedEntry {
    old_id: String,
    new_id: String,
    old_path: String,
    new_path: String,
    raw_bytes: usize,
    cooked_bytes: usize,
    compression_ratio: f64,
    keys_before: usize,
    keys_after: usize,
    constant_tracks_collapsed: usize,
}

const RIG_SKIP_ALREADY_KRIG2: &str = "already_krig2";
const RIG_SKIP_QUANTIZATION_TOLERANCE: &str = "quantization_tolerance_exceeded";

#[derive(Clone, Debug, Serialize)]
struct RigSkippedEntry {
    asset_id: Option<String>,
    path: String,
    bytes: u64,
    reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

/// A superseded v1 `.rig` left on disk because removing it could dangle a reference.
#[derive(Clone, Debug, Serialize)]
struct RigRetainedEntry {
    old_id: String,
    path: String,
    bytes: u64,
    reason: String,
    /// Files still naming the asset, or the paths that prevented a complete scan.
    details: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
struct RigErrorEntry {
    path: String,
    message: String,
}

#[derive(Clone, Debug, Serialize)]
struct MeshLodTierReport {
    level: usize,
    label: String,
    ratio: f32,
    asset_id: String,
    path: String,
    target_triangles: usize,
    triangles: usize,
    vertices: usize,
    triangles_saved: usize,
    reduction_percent: f64,
    bytes: usize,
    bytes_saved_vs_lod0: usize,
    collapsed_edges: usize,
    maximum_displacement: f32,
    target_reached: bool,
    work_limit_reached: bool,
    already_present: bool,
}

#[derive(Clone, Debug, Serialize)]
struct MeshLodChainReport {
    source_asset_id: Option<String>,
    source_path: String,
    source_triangles: usize,
    source_vertices: usize,
    source_bytes: usize,
    levels: Vec<MeshLodTierReport>,
}

#[derive(Clone, Debug, Serialize)]
struct MeshLodSkippedEntry {
    asset_id: Option<String>,
    path: String,
    triangles: Option<usize>,
    reason: String,
    detail: String,
}

#[derive(Clone, Debug, Serialize)]
struct BudgetIssue {
    code: String,
    category: String,
    asset: Option<String>,
    actual: u64,
    limit: u64,
    message: String,
    remediation: String,
}

struct GlbBudgetSummary {
    path: String,
    triangles: usize,
    max_skin_joints: usize,
    embedded_images: Vec<(usize, u32, u32, String)>,
    embedded_compressed_images: Vec<(usize, u32, u32)>,
}

struct RigStageOutcome {
    scanned: usize,
    compressed: Vec<RigCookedEntry>,
    skipped: Vec<RigSkippedEntry>,
    errors: Vec<RigErrorEntry>,
    retained: Vec<RigRetainedEntry>,
    scenes_updated: Vec<String>,
    raw_bytes_total: u64,
    cooked_bytes_total: u64,
    /// Asset bytes before minus after this stage, counting each file on disk once.
    bytes_saved: u64,
    /// Total asset bytes once compressed rigs are written and superseded ones removed.
    asset_bytes_after: u64,
    rig_joint_counts: Vec<(String, usize)>,
}

impl RigStageOutcome {
    fn skipped_count(&self, reason: &str) -> usize {
        self.skipped.iter().filter(|s| s.reason == reason).count()
    }
}

struct MeshLodStageOutcome {
    scanned: usize,
    generated: Vec<MeshLodChainReport>,
    skipped: Vec<MeshLodSkippedEntry>,
    tiers_generated: usize,
    total_triangles_before: usize,
    total_triangles_saved: usize,
    total_lod_bytes_added: u64,
    glb_summaries: Vec<GlbBudgetSummary>,
}

/// Run the unified 3-stage asset cooker on a project directory.
pub fn cook_project(args: &AssetCookArgs) -> Result<Value, CliError> {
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

    let (assets, assets_truncated) = discover_project_assets(&root);
    let total_bytes_before: u64 = assets.iter().map(|a| a.bytes).sum();
    let existing_paths: BTreeSet<String> = assets.iter().map(|a| a.rel_path.clone()).collect();

    let entry_scene = read_manifest_entry_scene(&root);
    let (discovered_scenes, scenes_truncated) =
        discover_project_scenes(&root, entry_scene.as_deref());
    let prefab_files = discover_prefab_files(&root);

    // Stage 1: Automatic `.rig` -> `KRIG2` binary v2 compression & scene reference rewrites.
    let rig_stage = run_rig_compression_stage(
        &root,
        &assets,
        &discovered_scenes,
        &prefab_files,
        rig_config,
        args.dry_run,
    )?;

    // Stage 2: Automatic static GLB Mesh LOD chain generation.
    let mesh_stage = run_mesh_lod_stage(
        &root,
        &assets,
        &existing_paths,
        &budget,
        &lod_ratios,
        args.lod_max_error,
        args.dry_run,
    )?;

    // Stage 3: Target platform budget validation (`web`, `mobile`, `desktop`).
    let total_bytes_after = rig_stage
        .asset_bytes_after
        .saturating_add(mesh_stage.total_lod_bytes_added);
    let bytes_saved = total_bytes_before.saturating_sub(total_bytes_after);
    let net_bytes_delta = total_bytes_after as i64 - total_bytes_before as i64;

    let (violations, warnings, mut remediation_tips) = run_budget_audit_stage(BudgetAuditInput {
        root: &root,
        profile: args.profile,
        budget: &budget,
        assets: &assets,
        scenes: &discovered_scenes,
        rig_stage: &rig_stage,
        mesh_stage: &mesh_stage,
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

    Ok(json!({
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
        },
        "rig_compression": {
            "scanned": rig_stage.scanned,
            "compressed_count": rig_stage.compressed.len(),
            "skipped_already_v2_count": rig_stage.skipped_count(RIG_SKIP_ALREADY_KRIG2),
            "kept_v1_count": rig_stage.skipped_count(RIG_SKIP_QUANTIZATION_TOLERANCE),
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
    }))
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

fn run_rig_compression_stage(
    root: &Path,
    assets: &[DiscoveredAsset],
    scenes: &[String],
    prefabs: &[String],
    rig_config: RigCompressConfig,
    dry_run: bool,
) -> Result<RigStageOutcome, CliError> {
    let mut scanned = 0usize;
    let mut compressed = Vec::new();
    let mut skipped = Vec::new();
    let mut errors = Vec::new();
    let mut raw_bytes_total = 0u64;
    let mut cooked_bytes_total = 0u64;
    let mut rig_id_map: BTreeMap<String, String> = BTreeMap::new();
    let mut superseded: Vec<(String, &DiscoveredAsset)> = Vec::new();
    let mut rig_joint_counts: Vec<(String, usize)> = Vec::new();

    for asset in assets.iter().filter(|a| a.extension == "rig") {
        scanned += 1;
        let bytes = match read_bounded(&asset.abs_path, MAX_RIG_CLIPS_ASSET_BYTES as u64) {
            Ok(bytes) => bytes,
            Err(err) => {
                errors.push(RigErrorEntry {
                    path: asset.rel_path.clone(),
                    message: err.message,
                });
                continue;
            }
        };

        if bytes.starts_with(RIG_CLIPS_BINARY_MAGIC) {
            match parse_rig_clips_asset(&bytes) {
                Ok(parsed) => {
                    rig_joint_counts
                        .push((asset.rel_path.clone(), count_unique_rig_joints(&parsed)));
                }
                Err(err) => {
                    errors.push(RigErrorEntry {
                        path: asset.rel_path.clone(),
                        message: format!("Invalid KRIG2 rig asset: {err}"),
                    });
                }
            }
            skipped.push(RigSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                bytes: asset.bytes,
                reason: RIG_SKIP_ALREADY_KRIG2.to_owned(),
                detail: None,
            });
            continue;
        }

        let parsed = match parse_rig_clips_asset(&bytes) {
            Ok(parsed) => parsed,
            Err(err) => {
                errors.push(RigErrorEntry {
                    path: asset.rel_path.clone(),
                    message: format!("Failed to parse v1 JSON rig asset: {err}"),
                });
                continue;
            }
        };

        let (v2_bytes, stats) = match encode_rig_clips_v2_with_stats(&parsed, rig_config) {
            Ok(encoded) => encoded,
            // Valid motion that KRIG2 cannot represent accurately: keep the v1 asset.
            Err(err @ RigEncodeError::QuantizationTolerance { .. }) => {
                rig_joint_counts.push((asset.rel_path.clone(), count_unique_rig_joints(&parsed)));
                skipped.push(RigSkippedEntry {
                    asset_id: asset.asset_id.clone(),
                    path: asset.rel_path.clone(),
                    bytes: asset.bytes,
                    reason: RIG_SKIP_QUANTIZATION_TOLERANCE.to_owned(),
                    detail: Some(err.to_string()),
                });
                continue;
            }
            Err(err) => {
                errors.push(RigErrorEntry {
                    path: asset.rel_path.clone(),
                    message: format!("Failed to encode KRIG2 rig asset: {err}"),
                });
                continue;
            }
        };

        let old_id = asset.asset_id.clone().unwrap_or_else(|| digest(&bytes));
        let new_id = digest(&v2_bytes);
        let new_rel_path = format!("assets/{new_id}.rig");

        rig_joint_counts.push((new_rel_path.clone(), count_unique_rig_joints(&parsed)));

        let raw_bytes = bytes.len();
        let cooked_bytes = v2_bytes.len();
        let compression_ratio = if cooked_bytes == 0 {
            0.0
        } else {
            (raw_bytes as f64) / (cooked_bytes as f64)
        };

        if !dry_run {
            write_content_addressed_asset(root, &new_rel_path, &new_id, &v2_bytes)?;
        }
        if asset.rel_path != new_rel_path {
            superseded.push((old_id.clone(), asset));
        }

        raw_bytes_total = raw_bytes_total.saturating_add(raw_bytes as u64);
        cooked_bytes_total = cooked_bytes_total.saturating_add(cooked_bytes as u64);
        rig_id_map.insert(old_id.clone(), new_id.clone());

        compressed.push(RigCookedEntry {
            old_id,
            new_id,
            old_path: asset.rel_path.clone(),
            new_path: new_rel_path,
            raw_bytes,
            cooked_bytes,
            compression_ratio: round_2(compression_ratio),
            keys_before: stats.keys_before,
            keys_after: stats.keys_after,
            constant_tracks_collapsed: stats.constant_tracks_collapsed,
        });
    }

    // Rewrite `clips_asset` references across project scenes and prefabs, then remove
    // only those superseded v1 `.rig` files that nothing in the project still names.
    let mut scenes_updated = Vec::new();
    let mut retained = Vec::new();
    if !rig_id_map.is_empty() {
        let mut scan = RigReferenceScan::new(&superseded);
        let mut visited = BTreeSet::new();
        for scene_rel in scenes {
            let (changed, bytes) =
                rewrite_rig_references_in_scene(root, scene_rel, &rig_id_map, dry_run)?;
            if changed {
                scenes_updated.push(scene_rel.clone());
            }
            scan.search(scene_rel, &bytes);
            visited.insert(scene_rel.clone());
        }
        for prefab_rel in prefabs {
            let (changed, bytes) =
                rewrite_rig_references_in_json_doc(root, prefab_rel, &rig_id_map, dry_run)?;
            if changed {
                scenes_updated.push(prefab_rel.clone());
            }
            scan.search(prefab_rel, &bytes);
            visited.insert(prefab_rel.clone());
        }
        scan.search_project(
            root,
            &rig_id_map,
            &visited,
            &mut scenes_updated,
            dry_run,
            MAX_REFERENCE_SCAN_BYTES,
        );

        for (old_id, asset) in superseded {
            let blocker = scan.blocker(&old_id, asset).or_else(|| {
                if dry_run {
                    return None;
                }
                let error = fs::remove_file(&asset.abs_path).err()?;
                Some(("remove_failed", vec![error.to_string()]))
            });
            if let Some((reason, details)) = blocker {
                retained.push(RigRetainedEntry {
                    old_id,
                    path: asset.rel_path.clone(),
                    bytes: asset.bytes,
                    reason: reason.to_owned(),
                    details,
                });
            }
        }
    }

    // Rigs can share one KRIG2 output, and it may already exist, so sum unique files.
    let mut files: BTreeMap<&str, u64> = assets
        .iter()
        .map(|asset| (asset.rel_path.as_str(), asset.bytes))
        .collect();
    let bytes_before: u64 = files.values().sum();
    for entry in &compressed {
        if !retained.iter().any(|kept| kept.path == entry.old_path) {
            files.remove(entry.old_path.as_str());
        }
    }
    for entry in &compressed {
        files.insert(&entry.new_path, entry.cooked_bytes as u64);
    }
    let asset_bytes_after = files.values().sum();
    let bytes_saved = bytes_before.saturating_sub(asset_bytes_after);

    Ok(RigStageOutcome {
        scanned,
        compressed,
        skipped,
        errors,
        retained,
        scenes_updated,
        raw_bytes_total,
        cooked_bytes_total,
        bytes_saved,
        asset_bytes_after,
        rig_joint_counts,
    })
}

fn count_unique_rig_joints(asset: &engine_features::rig::RigClipsAsset) -> usize {
    let mut joints = BTreeSet::new();
    for clip in asset.clips.values() {
        for track in &clip.tracks {
            joints.insert(track.joint.as_str());
        }
    }
    joints.len()
}

/// Fail-safe search for names of superseded rigs in the project's raw file contents.
/// Anything that cannot be searched marks the scan incomplete, which retains every
/// superseded rig.
struct RigReferenceScan {
    ids: BTreeSet<String>,
    /// File names of superseded rigs that are not named by content ID.
    names: BTreeSet<String>,
    found: BTreeMap<String, BTreeSet<String>>,
    incomplete: Vec<String>,
    entries: usize,
}

impl RigReferenceScan {
    fn new(superseded: &[(String, &DiscoveredAsset)]) -> Self {
        Self {
            ids: superseded.iter().map(|(id, _)| id.clone()).collect(),
            names: superseded
                .iter()
                .filter(|(_, asset)| asset.asset_id.is_none())
                .map(|(_, asset)| file_name(&asset.rel_path).to_owned())
                .collect(),
            found: BTreeMap::new(),
            incomplete: Vec::new(),
            entries: 0,
        }
    }

    fn blocker(
        &self,
        old_id: &str,
        asset: &DiscoveredAsset,
    ) -> Option<(&'static str, Vec<String>)> {
        if let Some(files) = self
            .found
            .get(old_id)
            .or_else(|| self.found.get(file_name(&asset.rel_path)))
        {
            return Some(("still_referenced", files.iter().cloned().collect()));
        }
        (!self.incomplete.is_empty())
            .then(|| ("reference_scan_incomplete", self.incomplete.clone()))
    }

    fn mark_incomplete(&mut self, path: &str, problem: &str) {
        if self.incomplete.len() < MAX_REPORTED_REFERENCES {
            self.incomplete.push(format!("{path}: {problem}"));
        }
    }

    fn record(&mut self, needle: &str, path: &str) {
        let files = self.found.entry(needle.to_owned()).or_default();
        if files.len() < MAX_REPORTED_REFERENCES {
            files.insert(path.to_owned());
        }
    }

    fn search(&mut self, path: &str, bytes: &[u8]) {
        let mut hits = BTreeSet::new();
        for run in bytes.split(|byte| !byte.is_ascii_hexdigit()) {
            for window in run.windows(64) {
                if let Ok(id) = std::str::from_utf8(window)
                    && self.ids.contains(id)
                {
                    hits.insert(id.to_owned());
                }
            }
        }
        if !self.names.is_empty() {
            let text = String::from_utf8_lossy(bytes);
            hits.extend(
                self.names
                    .iter()
                    .filter(|name| text.contains(name.as_str()))
                    .cloned(),
            );
        }
        for needle in hits {
            self.record(&needle, path);
        }
    }

    /// Search every remaining project file, rewriting scenes that bounded discovery missed.
    /// Prefabs outside discovery are only searched: rewriting one changes its pinned revision.
    fn search_project(
        &mut self,
        root: &Path,
        rig_id_map: &BTreeMap<String, String>,
        visited: &BTreeSet<String>,
        scenes_updated: &mut Vec<String>,
        dry_run: bool,
        maximum_bytes: u64,
    ) {
        let mut files = Vec::new();
        self.collect(root, root, 0, &mut files);
        // Scenes pin archived prefab revisions, so these are live although hidden.
        let archives = root.join(".engine/prefabs");
        match fs::symlink_metadata(&archives) {
            Ok(meta) if meta.is_dir() => self.collect(root, &archives, 0, &mut files),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => self.mark_incomplete(".engine/prefabs", "not a real directory"),
            Err(err) => self.mark_incomplete(".engine/prefabs", &err.to_string()),
        }

        let mut total_bytes = 0u64;
        for path in files {
            let rel = normalize_rel_path(path.strip_prefix(root).unwrap_or(&path));
            if visited.contains(&rel) {
                continue;
            }
            let searched = if is_scene_path(&path) {
                rewrite_rig_references_in_scene(root, &rel, rig_id_map, dry_run)
            } else {
                read_bounded(&path, MAX_SCENE_BYTES).map(|bytes| (false, bytes))
            };
            match searched {
                Ok((changed, bytes)) => {
                    if changed {
                        scenes_updated.push(rel.clone());
                    }
                    self.search(&rel, &bytes);
                    total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                }
                Err(err) => self.mark_incomplete(&rel, &err.message),
            }
            if total_bytes > maximum_bytes {
                self.mark_incomplete(&rel, "reference scan byte limit reached");
                return;
            }
        }
    }

    fn collect(&mut self, root: &Path, dir: &Path, depth: usize, files: &mut Vec<PathBuf>) {
        let dir_rel = normalize_rel_path(dir.strip_prefix(root).unwrap_or(dir));
        if depth > MAX_REFERENCE_SCAN_DEPTH {
            self.mark_incomplete(&dir_rel, "directory depth limit reached");
            return;
        }
        // Discovery treats every directory below these as authored content.
        let authored = matches!(
            dir_rel.split('/').next(),
            Some("scenes" | "prefabs" | ".engine")
        );
        let mut entries = match fs::read_dir(dir).and_then(Iterator::collect::<Result<Vec<_>, _>>) {
            Ok(entries) => entries,
            Err(err) => {
                self.mark_incomplete(&dir_rel, &err.to_string());
                return;
            }
        };
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            // The output names are only conventional at the root; deeper, they may be authored.
            let generated = matches!(name.as_ref(), "target" | "node_modules")
                || (depth == 0 && matches!(name.as_ref(), "dist" | "exports" | "test-results"));
            if name.starts_with('.') || (generated && !authored) {
                continue;
            }
            let path = entry.path();
            let rel = normalize_rel_path(path.strip_prefix(root).unwrap_or(&path));
            self.entries += 1;
            if self.entries > MAX_REFERENCE_SCAN_ENTRIES {
                self.mark_incomplete(&rel, "directory entry limit reached");
                return;
            }
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => {
                    // Exported packages carry their own copies of scenes and assets.
                    if authored || !path.join("export-manifest.json").is_file() {
                        self.collect(root, &path, depth + 1, files);
                    }
                }
                Ok(kind) if kind.is_file() => {
                    let opaque = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                        OPAQUE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str())
                    });
                    if !opaque {
                        files.push(path);
                    }
                }
                Ok(_) => self.mark_incomplete(&rel, "symlink or special file is not followed"),
                Err(err) => self.mark_incomplete(&rel, &err.to_string()),
            }
        }
    }
}

fn file_name(rel_path: &str) -> &str {
    rel_path.rsplit('/').next().unwrap_or(rel_path)
}

/// A directory below the root with its own `engine.toml` is a separate project that
/// resolves IDs from its own `assets/`, where this cook writes nothing.
fn in_nested_project(root: &Path, rel_path: &str) -> bool {
    Path::new(rel_path)
        .ancestors()
        .skip(1)
        .filter(|dir| !dir.as_os_str().is_empty())
        .any(|dir| fs::symlink_metadata(root.join(dir).join("engine.toml")).is_ok())
}

/// Returns whether the scene changed, plus its bytes after the (possibly dry-run) rewrite.
/// Documents of a nested project are returned unchanged.
fn rewrite_rig_references_in_scene(
    root: &Path,
    scene_rel: &str,
    rig_id_map: &BTreeMap<String, String>,
    dry_run: bool,
) -> Result<(bool, Vec<u8>), CliError> {
    let path = confined_path(root, scene_rel, false)?;
    let bytes = read_bounded(&path, MAX_SCENE_BYTES)?;
    if in_nested_project(root, scene_rel) {
        return Ok((false, bytes));
    }
    let text = std::str::from_utf8(&bytes).map_err(|err| {
        CliError::new(
            "invalid_scene_utf8",
            format!("Scene {scene_rel} is not valid UTF-8: {err}"),
            json!({ "scene": scene_rel }),
        )
    })?;

    if let Ok(mut scene) = serde_json::from_str::<Scene>(text) {
        let mut changed = false;
        for entity in scene.entities.values_mut() {
            if let Some(rig_obj) = entity
                .components
                .get_mut(RIG)
                .and_then(Value::as_object_mut)
                && let Some(old_ref) = rig_obj.get("clips_asset").and_then(Value::as_str)
                && let Some(new_ref) = rig_id_map.get(old_ref)
                && new_ref != old_ref
            {
                rig_obj.insert("clips_asset".to_owned(), Value::String(new_ref.clone()));
                changed = true;
            }
        }
        if !changed {
            return Ok((false, bytes));
        }
        let formatted = scene.to_pretty_json().map_err(crate::serialization_error)?;
        if !dry_run {
            atomic_write(&path, formatted.as_bytes())?;
        }
        return Ok((true, formatted.into_bytes()));
    }

    rewrite_rig_references_in_json_doc(root, scene_rel, rig_id_map, dry_run)
}

fn rewrite_rig_references_in_json_doc(
    root: &Path,
    doc_rel: &str,
    rig_id_map: &BTreeMap<String, String>,
    dry_run: bool,
) -> Result<(bool, Vec<u8>), CliError> {
    let path = confined_path(root, doc_rel, false)?;
    let bytes = read_bounded(&path, MAX_SCENE_BYTES)?;
    if in_nested_project(root, doc_rel) {
        return Ok((false, bytes));
    }
    let Ok(mut doc) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok((false, bytes));
    };
    let mut changed = false;
    rewrite_clips_asset_recursive(&mut doc, rig_id_map, 0, &mut changed);
    if !changed {
        return Ok((false, bytes));
    }
    let mut out = serde_json::to_string_pretty(&doc).map_err(crate::serialization_error)?;
    out.push('\n');
    if !dry_run {
        atomic_write(&path, out.as_bytes())?;
    }
    Ok((true, out.into_bytes()))
}

fn rewrite_clips_asset_recursive(
    value: &mut Value,
    rig_id_map: &BTreeMap<String, String>,
    depth: usize,
    changed: &mut bool,
) {
    if depth > 32 {
        return;
    }
    match value {
        Value::Object(map) => {
            if let Some(Value::String(old_id)) = map.get("clips_asset")
                && let Some(new_id) = rig_id_map.get(old_id)
                && new_id != old_id
            {
                map.insert("clips_asset".to_owned(), Value::String(new_id.clone()));
                *changed = true;
            }
            for child in map.values_mut() {
                rewrite_clips_asset_recursive(child, rig_id_map, depth + 1, changed);
            }
        }
        Value::Array(items) => {
            for item in items {
                rewrite_clips_asset_recursive(item, rig_id_map, depth + 1, changed);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn run_mesh_lod_stage(
    root: &Path,
    assets: &[DiscoveredAsset],
    existing_paths: &BTreeSet<String>,
    budget: &PlatformBudget,
    lod_ratios: &[f32],
    lod_max_error: f32,
    dry_run: bool,
) -> Result<MeshLodStageOutcome, CliError> {
    let mut scanned = 0usize;
    let mut generated = Vec::new();
    let mut skipped = Vec::new();
    let mut tiers_generated = 0usize;
    let mut total_triangles_before = 0usize;
    let mut total_triangles_saved = 0usize;
    let mut new_lod_bytes: BTreeMap<String, u64> = BTreeMap::new();
    let mut glb_summaries = Vec::new();

    for asset in assets.iter().filter(|a| a.extension == "glb") {
        scanned += 1;
        let bytes = match read_bounded(&asset.abs_path, MAX_ASSET_BYTES) {
            Ok(bytes) => bytes,
            Err(err) => {
                skipped.push(MeshLodSkippedEntry {
                    asset_id: asset.asset_id.clone(),
                    path: asset.rel_path.clone(),
                    triangles: None,
                    reason: "read_error".to_owned(),
                    detail: err.message,
                });
                continue;
            }
        };

        let parsed = match CharacterAsset::parse(&bytes) {
            Ok(parsed) => parsed,
            Err(diagnostics) => {
                let detail = diagnostics
                    .first()
                    .map(|d| d.message.clone())
                    .unwrap_or_else(|| "GLB failed parser validation".to_owned());
                skipped.push(MeshLodSkippedEntry {
                    asset_id: asset.asset_id.clone(),
                    path: asset.rel_path.clone(),
                    triangles: None,
                    reason: "invalid_glb".to_owned(),
                    detail,
                });
                continue;
            }
        };

        let inspection = parsed.inspect();
        glb_summaries.push(GlbBudgetSummary {
            path: asset.rel_path.clone(),
            triangles: inspection.triangles,
            max_skin_joints: parsed
                .skins
                .iter()
                .map(|skin| skin.joints.len())
                .max()
                .unwrap_or(0),
            embedded_images: parsed
                .images
                .iter()
                .map(|(&idx, img)| (idx, img.width, img.height, img.mime_type.clone()))
                .collect(),
            embedded_compressed_images: parsed
                .compressed_images
                .iter()
                .map(|(&idx, img)| (idx, img.width, img.height))
                .collect(),
        });

        if is_generated_lod_glb(&bytes) {
            skipped.push(MeshLodSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                triangles: Some(inspection.triangles),
                reason: "already_generated_lod".to_owned(),
                detail: "GLB was already generated by Kiln's bounded mesh simplifier".to_owned(),
            });
            continue;
        }

        if !parsed.skins.is_empty() {
            skipped.push(MeshLodSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                triangles: Some(inspection.triangles),
                reason: "skinned_mesh".to_owned(),
                detail: "Automatic LOD simplification supports static unskinned meshes only"
                    .to_owned(),
            });
            continue;
        }

        if !parsed.clips.is_empty() {
            skipped.push(MeshLodSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                triangles: Some(inspection.triangles),
                reason: "animated_mesh".to_owned(),
                detail: "Automatic LOD simplification supports static unanimated meshes only"
                    .to_owned(),
            });
            continue;
        }

        if parsed.primitives.is_empty() {
            skipped.push(MeshLodSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                triangles: Some(0),
                reason: "empty_mesh".to_owned(),
                detail: "GLB contains no triangle primitives".to_owned(),
            });
            continue;
        }

        if parsed.primitives.len() > 1 {
            skipped.push(MeshLodSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                triangles: Some(inspection.triangles),
                reason: "multi_primitive_mesh".to_owned(),
                detail: format!(
                    "GLB has {} primitives; bounded simplifier targets single-primitive static meshes",
                    parsed.primitives.len()
                ),
            });
            continue;
        }

        let prim = &parsed.primitives[0];
        if !prim.morph_targets.is_empty() {
            skipped.push(MeshLodSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                triangles: Some(inspection.triangles),
                reason: "morph_targets_unsupported".to_owned(),
                detail: "Automatic LOD simplification requires meshes without morph targets"
                    .to_owned(),
            });
            continue;
        }

        if prim.material.alpha_mode == AlphaMode::Blend {
            skipped.push(MeshLodSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                triangles: Some(inspection.triangles),
                reason: "blend_material_unsupported".to_owned(),
                detail: "Mesh LOD dithering transitions require opaque or masked materials"
                    .to_owned(),
            });
            continue;
        }

        let source_tris = prim.indices.len() / 3;
        let source_verts = prim.vertices.len();
        if source_tris < budget.lod_min_tris {
            skipped.push(MeshLodSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                triangles: Some(source_tris),
                reason: "below_lod_threshold".to_owned(),
                detail: format!(
                    "Mesh has {source_tris} triangles, below profile threshold of {} triangles",
                    budget.lod_min_tris
                ),
            });
            continue;
        }

        if source_tris > SIMPLIFIER_MAX_ELEMENTS || source_verts > SIMPLIFIER_MAX_ELEMENTS {
            skipped.push(MeshLodSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                triangles: Some(source_tris),
                reason: "exceeds_simplifier_limit".to_owned(),
                detail: format!(
                    "Mesh ({source_verts} verts, {source_tris} tris) exceeds bounded simplifier cap of {SIMPLIFIER_MAX_ELEMENTS} vertices/triangles"
                ),
            });
            continue;
        }

        let mut levels = Vec::new();
        let mut last_error: Option<String> = None;

        for (tier_idx, &ratio) in lod_ratios.iter().enumerate() {
            let target_triangles = ((source_tris as f32) * ratio).round().max(1.0) as usize;
            if target_triangles >= source_tris {
                continue;
            }
            let options = SimplifyOptions {
                target_triangles,
                max_error: lod_max_error,
            };
            match simplify_mesh_prepare(&bytes, prim.node, prim.primitive, &options) {
                Ok(simplified) => {
                    if simplified.report.triangles >= source_tris {
                        continue;
                    }
                    let lod_id = digest(&simplified.glb);
                    let lod_rel_path = format!("assets/{lod_id}.glb");
                    let already_present = existing_paths.contains(&lod_rel_path);
                    if !dry_run {
                        write_content_addressed_asset(
                            root,
                            &lod_rel_path,
                            &lod_id,
                            &simplified.glb,
                        )?;
                    }
                    if !already_present {
                        new_lod_bytes.insert(lod_rel_path.clone(), simplified.glb.len() as u64);
                    }
                    let tris_saved = source_tris.saturating_sub(simplified.report.triangles);
                    let reduction_percent = if source_tris == 0 {
                        0.0
                    } else {
                        (tris_saved as f64 / source_tris as f64) * 100.0
                    };
                    total_triangles_saved = total_triangles_saved.saturating_add(tris_saved);
                    tiers_generated += 1;
                    levels.push(MeshLodTierReport {
                        level: tier_idx + 1,
                        label: format!("LOD{}", tier_idx + 1),
                        ratio,
                        asset_id: lod_id,
                        path: lod_rel_path,
                        target_triangles,
                        triangles: simplified.report.triangles,
                        vertices: simplified.report.vertices,
                        triangles_saved: tris_saved,
                        reduction_percent: round_2(reduction_percent),
                        bytes: simplified.glb.len(),
                        bytes_saved_vs_lod0: bytes.len().saturating_sub(simplified.glb.len()),
                        collapsed_edges: simplified.report.collapsed_edges,
                        maximum_displacement: simplified.report.maximum_displacement,
                        target_reached: simplified.report.target_reached,
                        work_limit_reached: simplified.report.work_limit_reached,
                        already_present,
                    });
                }
                Err(err) => {
                    last_error = Some(err);
                }
            }
        }

        if levels.is_empty() {
            skipped.push(MeshLodSkippedEntry {
                asset_id: asset.asset_id.clone(),
                path: asset.rel_path.clone(),
                triangles: Some(source_tris),
                reason: "not_simplifiable".to_owned(),
                detail: last_error.unwrap_or_else(|| {
                    "Mesh topology could not be reduced within max_error".into()
                }),
            });
        } else {
            total_triangles_before = total_triangles_before.saturating_add(source_tris);
            generated.push(MeshLodChainReport {
                source_asset_id: asset.asset_id.clone(),
                source_path: asset.rel_path.clone(),
                source_triangles: source_tris,
                source_vertices: source_verts,
                source_bytes: bytes.len(),
                levels,
            });
        }
    }

    let total_lod_bytes_added = new_lod_bytes.values().copied().sum();

    Ok(MeshLodStageOutcome {
        scanned,
        generated,
        skipped,
        tiers_generated,
        total_triangles_before,
        total_triangles_saved,
        total_lod_bytes_added,
        glb_summaries,
    })
}

fn is_generated_lod_glb(bytes: &[u8]) -> bool {
    if bytes.len() < 20 || &bytes[..4] != b"glTF" {
        return false;
    }
    let json_len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
    let chunk_type = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    if chunk_type != 0x4e4f534a || 20usize.saturating_add(json_len) > bytes.len() {
        return false;
    }
    let Ok(doc) = serde_json::from_slice::<Value>(&bytes[20..20 + json_len]) else {
        return false;
    };
    doc.pointer("/asset/generator").and_then(Value::as_str) == Some(SIMPLIFIER_GENERATOR_TAG)
}

struct BudgetAuditInput<'a> {
    root: &'a Path,
    profile: CookProfile,
    budget: &'a PlatformBudget,
    assets: &'a [DiscoveredAsset],
    scenes: &'a [String],
    rig_stage: &'a RigStageOutcome,
    mesh_stage: &'a MeshLodStageOutcome,
    total_bytes_after: u64,
}

fn run_budget_audit_stage(
    input: BudgetAuditInput<'_>,
) -> (Vec<BudgetIssue>, Vec<BudgetIssue>, Vec<String>) {
    let BudgetAuditInput {
        root,
        profile,
        budget,
        assets,
        scenes,
        rig_stage,
        mesh_stage,
        total_bytes_after,
    } = input;
    let mut ctx = BudgetAuditCollector {
        profile,
        budget,
        violations: Vec::new(),
        warnings: Vec::new(),
        tips: BTreeSet::new(),
    };

    // 1. Total bundle size budget.
    if total_bytes_after > budget.max_bundle_bytes {
        let actual_mb = total_bytes_after as f64 / (MIB as f64);
        let limit_mb = budget.max_bundle_bytes as f64 / (MIB as f64);
        let remediation = format!(
            "Reduce total asset size ({actual_mb:.2} MiB) below {limit_mb:.2} MiB for {}: compress .rig files to KRIG2, convert large PNG/JPEG textures to KTX2, decimate high-poly GLBs, or transcode WAV audio to Opus",
            profile.as_str()
        );
        ctx.push_violation(BudgetIssue {
            code: "bundle_size_exceeded".to_owned(),
            category: "bundle".to_owned(),
            asset: None,
            actual: total_bytes_after,
            limit: budget.max_bundle_bytes,
            message: format!(
                "Total cooked asset bundle ({actual_mb:.2} MiB) exceeds {} budget ({limit_mb:.2} MiB)",
                profile.as_str()
            ),
            remediation,
        });
    }

    // 2. Standalone texture and audio budgets.
    for asset in assets {
        match asset.extension.as_str() {
            "png" | "jpg" | "jpeg" => {
                if let Ok(bytes) = read_bounded(&asset.abs_path, MAX_ASSET_BYTES)
                    && let Some((w, h, fmt)) = inspect_image_header_dimensions(&bytes)
                {
                    ctx.check_texture(&asset.rel_path, w, h, fmt, false);
                }
            }
            "ktx2" => {
                if let Ok(bytes) = read_bounded(&asset.abs_path, MAX_ASSET_BYTES)
                    && let Some((w, h)) = inspect_ktx2_dimensions(&bytes)
                {
                    ctx.check_texture(&asset.rel_path, w, h, "ktx2", true);
                }
            }
            "wav" | "flac" | "mp3" | "aac" | "opus" => {
                if asset.bytes > budget.max_audio_bytes {
                    let actual_mb = asset.bytes as f64 / (MIB as f64);
                    let limit_mb = budget.max_audio_bytes as f64 / (MIB as f64);
                    let remediation = format!(
                        "Transcode {} ({actual_mb:.2} MiB) to Ogg Opus or lower bitrate to fit within the {limit_mb:.2} MiB {} audio limit",
                        asset.rel_path,
                        profile.as_str()
                    );
                    ctx.push_violation(BudgetIssue {
                        code: "audio_size_exceeded".to_owned(),
                        category: "audio".to_owned(),
                        asset: Some(asset.rel_path.clone()),
                        actual: asset.bytes,
                        limit: budget.max_audio_bytes,
                        message: format!(
                            "Audio asset {} ({actual_mb:.2} MiB) exceeds {} single-file limit ({limit_mb:.2} MiB)",
                            asset.rel_path,
                            profile.as_str()
                        ),
                        remediation,
                    });
                } else if asset.extension == "wav"
                    && asset.bytes > WAV_WARN_BYTES
                    && matches!(profile, CookProfile::Web | CookProfile::Mobile)
                {
                    let actual_mb = asset.bytes as f64 / (MIB as f64);
                    let remediation = format!(
                        "Encode uncompressed WAV {} ({actual_mb:.2} MiB) to Ogg Opus or FLAC for faster {} downloads",
                        asset.rel_path,
                        profile.as_str()
                    );
                    ctx.push_warning(BudgetIssue {
                        code: "uncompressed_wav_audio".to_owned(),
                        category: "audio".to_owned(),
                        asset: Some(asset.rel_path.clone()),
                        actual: asset.bytes,
                        limit: WAV_WARN_BYTES,
                        message: format!(
                            "Uncompressed WAV {} ({actual_mb:.2} MiB) should be compressed for {}",
                            asset.rel_path,
                            profile.as_str()
                        ),
                        remediation,
                    });
                }
            }
            _ => {}
        }
    }

    // 3. GLB mesh triangle, skin joint, and embedded texture budgets.
    for glb in &mesh_stage.glb_summaries {
        if glb.triangles > budget.max_mesh_tris {
            let remediation = format!(
                "Reduce mesh {} ({} triangles) below {} triangles for {} or add LOD levels via engine.mesh_lod@1",
                glb.path,
                glb.triangles,
                budget.max_mesh_tris,
                profile.as_str()
            );
            ctx.push_violation(BudgetIssue {
                code: "mesh_triangle_budget_exceeded".to_owned(),
                category: "mesh".to_owned(),
                asset: Some(glb.path.clone()),
                actual: glb.triangles as u64,
                limit: budget.max_mesh_tris as u64,
                message: format!(
                    "Mesh {} has {} triangles, exceeding {} budget ({} tris)",
                    glb.path,
                    glb.triangles,
                    profile.as_str(),
                    budget.max_mesh_tris
                ),
                remediation,
            });
        }
        if glb.max_skin_joints > budget.max_rig_joints {
            let remediation = format!(
                "Reduce skeleton joint count in {} ({} joints) to <= {} joints for {}",
                glb.path,
                glb.max_skin_joints,
                budget.max_rig_joints,
                profile.as_str()
            );
            ctx.push_violation(BudgetIssue {
                code: "rig_joint_budget_exceeded".to_owned(),
                category: "rig".to_owned(),
                asset: Some(glb.path.clone()),
                actual: glb.max_skin_joints as u64,
                limit: budget.max_rig_joints as u64,
                message: format!(
                    "Skinned mesh {} uses {} joints, exceeding {} limit ({} joints)",
                    glb.path,
                    glb.max_skin_joints,
                    profile.as_str(),
                    budget.max_rig_joints
                ),
                remediation,
            });
        }
        for (idx, w, h, mime) in &glb.embedded_images {
            let label = format!("{}#image[{idx}]", glb.path);
            let fmt = if mime.contains("jpeg") { "jpeg" } else { "png" };
            ctx.check_texture(&label, *w, *h, fmt, false);
        }
        for (idx, w, h) in &glb.embedded_compressed_images {
            let label = format!("{}#ktx2[{idx}]", glb.path);
            ctx.check_texture(&label, *w, *h, "ktx2", true);
        }
    }

    // 4. Rig joint budgets from `.rig` clip banks and scene `engine.joint@1` hierarchies.
    for (rig_path, joint_count) in &rig_stage.rig_joint_counts {
        if *joint_count > budget.max_rig_joints {
            let remediation = format!(
                "Prune animated joints in {} ({} joints) to <= {} for {}",
                rig_path,
                joint_count,
                budget.max_rig_joints,
                profile.as_str()
            );
            ctx.push_violation(BudgetIssue {
                code: "rig_joint_budget_exceeded".to_owned(),
                category: "rig".to_owned(),
                asset: Some(rig_path.clone()),
                actual: *joint_count as u64,
                limit: budget.max_rig_joints as u64,
                message: format!(
                    "Rig clip bank {} animates {} joints, exceeding {} limit ({} joints)",
                    rig_path,
                    joint_count,
                    profile.as_str(),
                    budget.max_rig_joints
                ),
                remediation,
            });
        }
    }
    check_scene_rig_joint_budgets(root, scenes, &mut ctx);

    (ctx.violations, ctx.warnings, ctx.tips.into_iter().collect())
}

struct BudgetAuditCollector<'a> {
    profile: CookProfile,
    budget: &'a PlatformBudget,
    violations: Vec<BudgetIssue>,
    warnings: Vec<BudgetIssue>,
    tips: BTreeSet<String>,
}

impl BudgetAuditCollector<'_> {
    fn push_violation(&mut self, issue: BudgetIssue) {
        self.tips.insert(issue.remediation.clone());
        self.violations.push(issue);
    }

    fn push_warning(&mut self, issue: BudgetIssue) {
        self.tips.insert(issue.remediation.clone());
        self.warnings.push(issue);
    }

    fn check_texture(&mut self, label: &str, width: u32, height: u32, fmt: &str, compressed: bool) {
        let max_dim = width.max(height);
        if max_dim > self.budget.max_texture_dim {
            let remediation = format!(
                "Resize texture {label} ({width}x{height}) to at most {}px per axis for {}",
                self.budget.max_texture_dim,
                self.profile.as_str()
            );
            self.push_violation(BudgetIssue {
                code: "texture_dimension_exceeded".to_owned(),
                category: "texture".to_owned(),
                asset: Some(label.to_owned()),
                actual: u64::from(max_dim),
                limit: u64::from(self.budget.max_texture_dim),
                message: format!(
                    "Texture {label} ({width}x{height} {fmt}) exceeds {} max texture dimension ({}px)",
                    self.profile.as_str(),
                    self.budget.max_texture_dim
                ),
                remediation,
            });
        }
        if !compressed
            && let Some(warn_dim) = self.budget.warn_uncompressed_texture_dim
            && max_dim > warn_dim
        {
            let remediation = format!(
                "Convert uncompressed texture {label} ({width}x{height} {fmt}) to GPU block-compressed KTX2 (BC7/ETC2) for {}",
                self.profile.as_str()
            );
            self.push_warning(BudgetIssue {
                code: "uncompressed_texture_recommend_ktx2".to_owned(),
                category: "texture".to_owned(),
                asset: Some(label.to_owned()),
                actual: u64::from(max_dim),
                limit: u64::from(warn_dim),
                message: format!(
                    "Uncompressed {fmt} texture {label} ({width}x{height}) exceeds {warn_dim}px; recommend KTX2 block compression for {}",
                    self.profile.as_str()
                ),
                remediation,
            });
        }
    }
}

fn check_scene_rig_joint_budgets(
    root: &Path,
    scenes: &[String],
    ctx: &mut BudgetAuditCollector<'_>,
) {
    for scene_rel in scenes {
        let Ok(path) = confined_path(root, scene_rel, false) else {
            continue;
        };
        let Ok(bytes) = read_bounded(&path, MAX_SCENE_BYTES) else {
            continue;
        };
        let Ok(doc) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let Some(entities) = doc.get("entities").and_then(Value::as_object) else {
            continue;
        };
        let mut joints_per_rig: BTreeMap<String, usize> = BTreeMap::new();
        for entity in entities.values() {
            if let Some(rig_id) = entity
                .pointer(&format!("/components/{JOINT_COMPONENT}/rig"))
                .and_then(Value::as_str)
            {
                *joints_per_rig.entry(rig_id.to_owned()).or_default() += 1;
            }
        }
        for (rig_id, count) in joints_per_rig {
            if count > ctx.budget.max_rig_joints {
                let target = format!("{scene_rel}#rig:{rig_id}");
                let remediation = format!(
                    "Reduce joint entities for rig {rig_id} in {scene_rel} ({count} joints) to <= {} for {}",
                    ctx.budget.max_rig_joints,
                    ctx.profile.as_str()
                );
                ctx.push_violation(BudgetIssue {
                    code: "rig_joint_budget_exceeded".to_owned(),
                    category: "rig".to_owned(),
                    asset: Some(target),
                    actual: count as u64,
                    limit: ctx.budget.max_rig_joints as u64,
                    message: format!(
                        "Scene {scene_rel} rig {rig_id} has {count} joints, exceeding {} limit ({} joints)",
                        ctx.profile.as_str(),
                        ctx.budget.max_rig_joints
                    ),
                    remediation,
                });
            }
        }
    }
}

fn inspect_image_header_dimensions(bytes: &[u8]) -> Option<(u32, u32, &'static str)> {
    // PNG: 8-byte signature + 4-byte length + "IHDR" + 4-byte BE width + 4-byte BE height.
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() >= 24 && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if w > 0 && h > 0 {
            return Some((w, h, "png"));
        }
    }
    // JPEG: SOI (0xFFD8) followed by marker segments until SOF0/SOF1/SOF2.
    if bytes.starts_with(&[0xff, 0xd8]) {
        let mut offset = 2usize;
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
            if marker == 0xd9 || marker == 0xda {
                break;
            }
            let size = u16::from_be_bytes([bytes[offset], bytes[offset + 1]]) as usize;
            if size < 2 || size > bytes.len() - offset {
                break;
            }
            if matches!(marker, 0xc0..=0xc2) && size >= 7 {
                let h = u32::from(u16::from_be_bytes([bytes[offset + 3], bytes[offset + 4]]));
                let w = u32::from(u16::from_be_bytes([bytes[offset + 5], bytes[offset + 6]]));
                if w > 0 && h > 0 {
                    return Some((w, h, "jpeg"));
                }
            }
            offset += size;
        }
    }
    None
}

fn inspect_ktx2_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 28 || !bytes.starts_with(&KTX2_IDENTIFIER) {
        return None;
    }
    let w = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    let h = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
    (w > 0 && h > 0).then_some((w, h))
}

fn write_content_addressed_asset(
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

fn discover_project_assets(root: &Path) -> (Vec<DiscoveredAsset>, bool) {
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
                scan_assets_dir(root, &path, depth + 1, scanned, truncated, assets);
            }
            continue;
        }
        if meta.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            let asset_id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|stem| is_asset_id(stem))
                .map(ToOwned::to_owned);
            let extension = path
                .extension()
                .and_then(|e| e.to_str())
                .filter(|e| !e.is_empty())
                .map(str::to_ascii_lowercase)
                .unwrap_or_else(|| "(none)".to_owned());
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

fn normalize_rel_path(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn round_2(val: f64) -> f64 {
    (val * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_features::{
        AnimationProperty, Keyframe,
        rig::{
            JointTrack, RIG_CLIPS_FORMAT, RIG_CLIPS_VERSION, RigClip, RigClipsAsset,
            hydrate_scene_rig_clips,
        },
    };
    use std::collections::BTreeMap;

    fn make_default_args(project: &Path, profile: CookProfile, dry_run: bool) -> AssetCookArgs {
        AssetCookArgs {
            project: project.to_path_buf(),
            profile,
            dry_run,
            max_bundle_mb: None,
            rig_translation_tol: 0.0005,
            rig_rotation_tol_deg: 0.05,
            lod_ratios: Vec::new(),
            lod_min_tris: None,
            lod_max_error: 2.0,
            compact: false,
        }
    }

    /// Build a realistic multi-joint v1 JSON rig clip bank with linear/constant tracks
    /// so KRIG2 compression achieves well over 10x byte reduction.
    fn build_large_v1_rig_json(joint_count: usize, ticks: u32) -> Vec<u8> {
        let mut tracks = Vec::new();
        for j in 0..joint_count {
            let joint = format!("joint_{j:03}");
            // Constant translation track across all ticks -> collapses to 1 keyframe!
            let t_keys: Vec<Keyframe> = (0..=ticks)
                .map(|tick| Keyframe {
                    tick,
                    value: vec![j as f32 * 0.1, 1.0, 0.0],
                })
                .collect();
            tracks.push(JointTrack {
                joint: joint.clone(),
                property: AnimationProperty::Translation,
                keys: t_keys,
            });
            // Smoothly varying rotation track across all ticks -> pruned + 48-bit packed!
            let r_keys: Vec<Keyframe> = (0..=ticks)
                .map(|tick| {
                    let frac = tick as f32 / (ticks as f32);
                    let angle = (j as f32 * 0.05) + frac * 0.4;
                    let half = angle * 0.5;
                    Keyframe {
                        tick,
                        value: vec![0.0, half.sin(), 0.0, half.cos()],
                    }
                })
                .collect();
            tracks.push(JointTrack {
                joint,
                property: AnimationProperty::Rotation,
                keys: r_keys,
            });
        }
        let mut clips = BTreeMap::new();
        clips.insert(
            "run".to_owned(),
            RigClip {
                duration_ticks: ticks,
                looped: true,
                markers: Vec::new(),
                tracks,
            },
        );
        let asset = RigClipsAsset {
            format: RIG_CLIPS_FORMAT.to_owned(),
            version: RIG_CLIPS_VERSION,
            clips,
        };
        serde_json::to_vec_pretty(&asset).unwrap()
    }

    /// Build a deterministic static single-primitive GLB grid of `cells x cells` quads
    /// (`2 * cells * cells` triangles, `(cells + 1)^2` vertices).
    fn build_static_grid_glb(cells: u32) -> Vec<u8> {
        let stride = cells + 1;
        let vert_count = (stride * stride) as usize;
        let mut positions = Vec::with_capacity(vert_count * 3);
        let mut normals = Vec::with_capacity(vert_count * 3);
        for z in 0..stride {
            for x in 0..stride {
                positions.extend_from_slice(&[x as f32, 0.0, z as f32]);
                normals.extend_from_slice(&[0.0, 1.0, 0.0]);
            }
        }
        let mut indices = Vec::with_capacity((cells * cells * 6) as usize);
        for z in 0..cells {
            for x in 0..cells {
                let i = z * stride + x;
                indices.extend_from_slice(&[
                    i,
                    i + stride,
                    i + 1,
                    i + 1,
                    i + stride,
                    i + stride + 1,
                ]);
            }
        }

        let mut bin = Vec::new();
        let pos_bytes: Vec<u8> = positions.into_iter().flat_map(f32::to_le_bytes).collect();
        let pos_offset = bin.len();
        bin.extend_from_slice(&pos_bytes);
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let norm_bytes: Vec<u8> = normals.into_iter().flat_map(f32::to_le_bytes).collect();
        let norm_offset = bin.len();
        bin.extend_from_slice(&norm_bytes);
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let idx_bytes: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
        let idx_offset = bin.len();
        bin.extend_from_slice(&idx_bytes);
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }

        let doc = json!({
            "asset": { "version": "2.0" },
            "scene": 0,
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{
                "primitives": [{
                    "attributes": { "POSITION": 0, "NORMAL": 1 },
                    "indices": 2,
                    "mode": 4
                }]
            }],
            "buffers": [{ "byteLength": bin.len() }],
            "bufferViews": [
                { "buffer": 0, "byteOffset": pos_offset, "byteLength": pos_bytes.len() },
                { "buffer": 0, "byteOffset": norm_offset, "byteLength": norm_bytes.len() },
                { "buffer": 0, "byteOffset": idx_offset, "byteLength": idx_bytes.len() }
            ],
            "accessors": [
                {
                    "bufferView": 0,
                    "componentType": 5126,
                    "count": vert_count,
                    "type": "VEC3",
                    "min": [0.0, 0.0, 0.0],
                    "max": [cells as f32, 0.0, cells as f32]
                },
                {
                    "bufferView": 1,
                    "componentType": 5126,
                    "count": vert_count,
                    "type": "VEC3"
                },
                {
                    "bufferView": 2,
                    "componentType": 5125,
                    "count": indices.len(),
                    "type": "SCALAR"
                }
            ]
        });

        let mut json_bytes = serde_json::to_vec(&doc).unwrap();
        while !json_bytes.len().is_multiple_of(4) {
            json_bytes.push(b' ');
        }
        let total_len = (12 + 8 + json_bytes.len() + 8 + bin.len()) as u32;
        let mut glb = Vec::with_capacity(total_len as usize);
        glb.extend_from_slice(&0x46546c67u32.to_le_bytes());
        glb.extend_from_slice(&2u32.to_le_bytes());
        glb.extend_from_slice(&total_len.to_le_bytes());
        glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x4e4f534au32.to_le_bytes());
        glb.extend_from_slice(&json_bytes);
        glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        glb.extend_from_slice(&0x004e4942u32.to_le_bytes());
        glb.extend_from_slice(&bin);
        glb
    }

    /// Build a minimal valid PNG header with arbitrary width/height for dimension auditing.
    fn build_png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(33);
        bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        bytes.extend_from_slice(&[0u8; 4]); // CRC placeholder
        bytes
    }

    fn snapshot_tree(root: &Path) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    let rel = normalize_rel_path(path.strip_prefix(root).unwrap());
                    let data = fs::read(&path).unwrap();
                    out.insert(rel, digest(&data));
                }
            }
        }
        walk(root, root, &mut out);
        out
    }

    fn write_scene_with_rig(root: &Path, rig_asset_id: &str, joint_count: usize) {
        fs::create_dir_all(root.join("scenes")).unwrap();
        let rig_uuid = "22222222-2222-4222-8222-222222222222";
        let mut entities = serde_json::Map::new();
        entities.insert(
            rig_uuid.to_owned(),
            json!({
                "label": "Hero Rig",
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [0.0, 0.0, 0.0],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    "engine.rig@1": {
                        "autoplay": "run",
                        "clips_asset": rig_asset_id
                    }
                }
            }),
        );
        for j in 0..joint_count {
            let joint_uuid = format!("33333333-3333-4333-8333-{j:012}");
            let rest = json!({
                "translation": [j as f32 * 0.1, 1.0, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0]
            });
            entities.insert(
                joint_uuid,
                json!({
                    "label": format!("joint_{j:03}"),
                    "parent": rig_uuid,
                    "components": {
                        "engine.transform3d@1": rest,
                        "engine.joint@1": {
                            "rig": rig_uuid,
                            "name": format!("joint_{j:03}"),
                            "rest": rest
                        }
                    }
                }),
            );
        }
        let scene = json!({
            "schema_version": 1,
            "id": "11111111-1111-4111-8111-111111111111",
            "label": "Rig Cook Test Scene",
            "entities": Value::Object(entities)
        });
        fs::write(
            root.join("scenes/main.scene.json"),
            serde_json::to_string_pretty(&scene).unwrap() + "\n",
        )
        .unwrap();
    }

    #[test]
    fn dry_run_computes_full_report_with_zero_filesystem_mutations() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("assets")).unwrap();

        let rig_bytes = build_large_v1_rig_json(16, 60);
        let rig_id = digest(&rig_bytes);
        fs::write(root.join(format!("assets/{rig_id}.rig")), &rig_bytes).unwrap();
        write_scene_with_rig(root, &rig_id, 16);

        // 24x24 cells = 1152 tris (above mobile threshold of 1000).
        let glb_bytes = build_static_grid_glb(24);
        let glb_id = digest(&glb_bytes);
        fs::write(root.join(format!("assets/{glb_id}.glb")), &glb_bytes).unwrap();

        let before = snapshot_tree(root);
        let args = make_default_args(root, CookProfile::Mobile, true);
        let report = cook_project(&args).unwrap();
        let after = snapshot_tree(root);

        assert_eq!(
            before, after,
            "dry-run must perform zero filesystem mutations"
        );
        assert_eq!(report["dry_run"], true);
        assert_eq!(report["profile"], "mobile");
        assert_eq!(report["ok"], true);
        assert_eq!(report["rig_compression"]["compressed_count"], 1);
        assert!(report["rig_compression"]["bytes_saved"].as_u64().unwrap() > 0);
        assert_eq!(report["mesh_lods"]["generated_count"], 1);
        assert_eq!(report["mesh_lods"]["tiers_generated"], 2);
        assert_eq!(report["budget_audit"]["passed"], true);
    }

    #[test]
    fn live_cook_compresses_rig_to_krig2_rewrites_scene_and_rehydrates_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("assets")).unwrap();

        let rig_bytes = build_large_v1_rig_json(24, 90);
        let old_id = digest(&rig_bytes);
        fs::write(root.join(format!("assets/{old_id}.rig")), &rig_bytes).unwrap();
        write_scene_with_rig(root, &old_id, 24);

        let args = make_default_args(root, CookProfile::Web, false);
        let report = cook_project(&args).unwrap();

        assert_eq!(report["ok"], true);
        assert_eq!(report["dry_run"], false);
        assert_eq!(report["rig_compression"]["compressed_count"], 1);

        let entry = &report["rig_compression"]["compressed"][0];
        let new_id = entry["new_id"].as_str().unwrap();
        let ratio = entry["compression_ratio"].as_f64().unwrap();
        assert_ne!(old_id, new_id);
        assert!(
            ratio > 10.0,
            "expected >10x KRIG2 compression ratio, got {ratio:.2}x (raw={}, cooked={})",
            entry["raw_bytes"],
            entry["cooked_bytes"]
        );
        assert!(entry["keys_after"].as_u64().unwrap() < entry["keys_before"].as_u64().unwrap());
        assert_eq!(entry["constant_tracks_collapsed"].as_u64().unwrap(), 24);
        assert_eq!(
            report["rig_compression"]["scenes_updated"],
            json!(["scenes/main.scene.json"])
        );

        // New KRIG2 asset exists and starts with b"KRIG2"; old v1 file was cleaned up.
        let new_rig_path = root.join(format!("assets/{new_id}.rig"));
        assert!(new_rig_path.is_file());
        assert!(!root.join(format!("assets/{old_id}.rig")).exists());
        let cooked_bytes = fs::read(&new_rig_path).unwrap();
        assert!(cooked_bytes.starts_with(RIG_CLIPS_BINARY_MAGIC));
        assert_eq!(digest(&cooked_bytes), new_id);

        // Scene JSON was rewritten to point to `new_id` and re-hydrates cleanly.
        let registry = engine_runtime::application_registry().unwrap();
        let scene_text = fs::read_to_string(root.join("scenes/main.scene.json")).unwrap();
        let mut scene = Scene::from_json_with_registry(&scene_text, &registry)
            .expect("rewritten scene must parse and validate cleanly");
        let entity = scene
            .entities
            .get("22222222-2222-4222-8222-222222222222")
            .unwrap();
        assert_eq!(entity.components[RIG]["clips_asset"].as_str(), Some(new_id));
        let hydrated = hydrate_scene_rig_clips(&mut scene, |id| {
            fs::read(root.join(format!("assets/{id}.rig"))).map_err(|e| e.to_string())
        })
        .expect("re-hydrating scene with KRIG2 rig asset must succeed");
        assert!(hydrated);
        let diagnostics = scene.validate_with_registry(&registry);
        assert!(
            diagnostics.is_empty(),
            "hydrated scene with KRIG2 rig clips must pass full registry validation: {diagnostics:?}"
        );
        assert!(
            scene.entities["22222222-2222-4222-8222-222222222222"].components[RIG]["clips"]["run"]
                .is_object()
        );

        // Idempotent re-run skips the already-KRIG2 rig with zero mutations.
        let before_rerun = snapshot_tree(root);
        let rerun = cook_project(&args).unwrap();
        let after_rerun = snapshot_tree(root);
        assert_eq!(before_rerun, after_rerun);
        assert_eq!(rerun["rig_compression"]["compressed_count"], 0);
        assert_eq!(rerun["rig_compression"]["skipped_already_v2_count"], 1);
        assert_eq!(
            rerun["rig_compression"]["skipped"][0]["reason"],
            "already_krig2"
        );
    }

    /// Cook twice (dry-run, then live) and require the dry-run to be read-only and to
    /// predict the live rig report.
    fn cook_checking_dry_run(root: &Path) -> Value {
        let before = snapshot_tree(root);
        let dry = cook_project(&make_default_args(root, CookProfile::Web, true)).unwrap();
        assert_eq!(before, snapshot_tree(root), "dry-run must not write");
        let live = cook_project(&make_default_args(root, CookProfile::Web, false)).unwrap();
        assert_eq!(dry["rig_compression"], live["rig_compression"]);
        live
    }

    fn write_v1_rig(root: &Path) -> String {
        fs::create_dir_all(root.join("assets")).unwrap();
        let bytes = build_large_v1_rig_json(4, 30);
        let id = digest(&bytes);
        fs::write(root.join(format!("assets/{id}.rig")), &bytes).unwrap();
        id
    }

    #[test]
    fn scenes_beyond_discovery_caps_never_keep_a_deleted_rig_reference() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let old_id = write_v1_rig(root);
        write_scene_with_rig(root, &old_id, 4);
        let scene = fs::read(root.join("scenes/main.scene.json")).unwrap();
        let mut paths: Vec<String> = (0..40)
            .map(|n| format!("scenes/s{n:02}.scene.json"))
            .collect();
        paths.push("scenes/a/b/c/d/e/f/deep.scene.json".into());
        paths.push("scenes/dist/level.scene.json".into());
        paths.push("content/world/level.scene.json".into());
        paths.push("content/dist/level.scene.json".into());
        for path in &paths {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, &scene).unwrap();
        }

        let report = cook_checking_dry_run(root);
        let new_id = report["rig_compression"]["compressed"][0]["new_id"]
            .as_str()
            .unwrap();
        for path in &paths {
            let text = fs::read_to_string(root.join(path)).unwrap();
            assert!(!text.contains(&old_id), "{path} still names the old rig");
            assert!(text.contains(new_id), "{path} was not rewritten");
        }
        assert_eq!(report["rig_compression"]["retained"], json!([]));
        assert!(!root.join(format!("assets/{old_id}.rig")).exists());
    }

    #[test]
    fn superseded_rig_is_retained_while_any_file_still_names_it() {
        for path in [
            "prefabs/broken.prefab.json",
            "content/hero.prefab.json",
            "asset-sources/hero.asset.json",
            ".engine/prefabs/sources/pinned.json",
            "game/src/lib.rs",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let old_id = write_v1_rig(root);
            write_scene_with_rig(root, &old_id, 4);
            let full = root.join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            let content = format!("{{\"clips_asset\": \"{old_id}\", // not JSON");
            fs::write(&full, &content).unwrap();

            let report = cook_checking_dry_run(root);
            let old_path = format!("assets/{old_id}.rig");
            assert!(root.join(&old_path).is_file(), "{path}");
            assert_eq!(fs::read_to_string(&full).unwrap(), content);
            let retained = &report["rig_compression"]["retained"];
            assert_eq!(report["rig_compression"]["retained_count"], 1);
            assert_eq!(retained[0]["path"], old_path);
            assert_eq!(retained[0]["reason"], "still_referenced");
            assert_eq!(retained[0]["details"], json!([path]));

            // Once the last reference is gone, the next cook removes the file.
            fs::remove_file(&full).unwrap();
            let report = cook_checking_dry_run(root);
            assert_eq!(report["rig_compression"]["retained_count"], 0);
            assert!(!root.join(&old_path).exists(), "{path}");
        }
    }

    #[test]
    fn nested_project_documents_are_never_rewritten() {
        for nested in ["backup", "demos/arena", "scenes/demo", "prefabs/demo"] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let nested_root = root.join(nested);
            let old_id = write_v1_rig(root);
            write_scene_with_rig(root, &old_id, 4);
            fs::write(root.join("engine.toml"), "").unwrap();
            write_v1_rig(&nested_root);
            write_scene_with_rig(&nested_root, &old_id, 4);
            fs::write(nested_root.join("engine.toml"), "").unwrap();
            fs::write(
                nested_root.join("hero.prefab.json"),
                format!("{{\"clips_asset\":\"{old_id}\"}}"),
            )
            .unwrap();
            let before = snapshot_tree(&nested_root);

            let report = cook_checking_dry_run(root);
            assert_eq!(before, snapshot_tree(&nested_root), "{nested}");
            assert_eq!(
                report["rig_compression"]["scenes_updated"],
                json!(["scenes/main.scene.json"])
            );
            let retained = &report["rig_compression"]["retained"][0];
            assert_eq!(retained["reason"], "still_referenced");
            assert_eq!(
                retained["details"],
                json!([
                    format!("{nested}/hero.prefab.json"),
                    format!("{nested}/scenes/main.scene.json")
                ])
            );

            // Cooking the nested project releases its scene; its loose prefab still pins the rig.
            cook_checking_dry_run(&nested_root);
            fs::remove_file(nested_root.join("hero.prefab.json")).unwrap();
            let report = cook_checking_dry_run(root);
            assert_eq!(report["rig_compression"]["retained_count"], 0, "{nested}");
        }
    }

    #[test]
    fn superseded_rig_is_retained_when_references_cannot_be_fully_scanned() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let old_id = write_v1_rig(root);
        write_scene_with_rig(root, &old_id, 4);
        fs::File::create(root.join("huge.json"))
            .unwrap()
            .set_len(MAX_SCENE_BYTES + 1)
            .unwrap();

        let report = cook_checking_dry_run(root);
        let retained = &report["rig_compression"]["retained"][0];
        assert_eq!(retained["reason"], "reference_scan_incomplete");
        assert!(
            retained["details"][0]
                .as_str()
                .unwrap()
                .starts_with("huge.json: ")
        );
        assert!(root.join(format!("assets/{old_id}.rig")).is_file());

        fs::remove_file(root.join("huge.json")).unwrap();
        let mut scan = RigReferenceScan::new(&[]);
        scan.search_project(
            root,
            &BTreeMap::new(),
            &BTreeSet::new(),
            &mut Vec::new(),
            true,
            1,
        );
        assert_eq!(scan.incomplete.len(), 1, "byte limit must fail safe");
    }

    #[cfg(unix)]
    #[test]
    fn superseded_rig_is_retained_when_a_symlink_hides_content() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let old_id = write_v1_rig(root);
        write_scene_with_rig(root, &old_id, 4);
        std::os::unix::fs::symlink(outside.path(), root.join("content")).unwrap();

        let report = cook_checking_dry_run(root);
        assert_eq!(
            report["rig_compression"]["retained"][0]["reason"],
            "reference_scan_incomplete"
        );
        assert!(root.join(format!("assets/{old_id}.rig")).is_file());
    }

    #[test]
    fn total_bytes_after_counts_each_remaining_file_once() {
        let assets_on_disk = |root: &Path| -> u64 {
            fs::read_dir(root.join("assets"))
                .unwrap()
                .map(|entry| entry.unwrap().metadata().unwrap().len())
                .sum()
        };
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let old_id = write_v1_rig(root);
        let old_path = root.join(format!("assets/{old_id}.rig"));
        let v1 = fs::read(&old_path).unwrap();
        // Same clips with different whitespace: a second source for one KRIG2 output.
        let mut twin = v1.clone();
        twin.push(b'\n');
        let twin_path = root.join(format!("assets/{}.rig", digest(&twin)));
        fs::write(&twin_path, &twin).unwrap();
        write_scene_with_rig(root, &old_id, 4);

        // Two sources share one output.
        let dry = cook_project(&make_default_args(root, CookProfile::Web, true)).unwrap();
        let live = cook_project(&make_default_args(root, CookProfile::Web, false)).unwrap();
        assert_eq!(live["rig_compression"]["compressed_count"], 2);
        let cooked = assets_on_disk(root);
        assert_eq!(live["budget_audit"]["total_bytes_after"], cooked);
        assert_eq!(
            dry["budget_audit"]["total_bytes_after"],
            live["budget_audit"]["total_bytes_after"]
        );

        // The output already exists, and one superseded source is retained.
        fs::write(&old_path, &v1).unwrap();
        fs::write(&twin_path, &twin).unwrap();
        fs::write(root.join("notes.txt"), &old_id).unwrap();
        let expected = cooked + v1.len() as u64;
        let mut args = make_default_args(root, CookProfile::Web, true);
        args.max_bundle_mb = Some(expected as f64 / MIB as f64);
        let dry = cook_project(&args).unwrap();
        args.dry_run = false;
        let live = cook_project(&args).unwrap();
        assert_eq!(assets_on_disk(root), expected);
        assert_eq!(live["budget_audit"]["total_bytes_after"], expected);
        assert_eq!(live["budget_audit"]["passed"], true);
        assert_eq!(live["rig_compression"]["bytes_saved"], twin.len());
        assert_eq!(
            dry["budget_audit"]["total_bytes_after"],
            live["budget_audit"]["total_bytes_after"]
        );
    }

    #[test]
    fn live_cook_keeps_v1_rig_when_quantization_would_exceed_tolerance() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("assets")).unwrap();

        // A 1000-unit travel quantizes in ~0.015-unit steps.
        let mut bank: RigClipsAsset =
            serde_json::from_slice(&build_large_v1_rig_json(4, 60)).unwrap();
        bank.clips.get_mut("run").unwrap().tracks[0].keys = [0.0, 333.337, 1000.0]
            .into_iter()
            .zip([0, 30, 60])
            .map(|(x, tick)| Keyframe {
                tick,
                value: vec![x, 0.0, 0.0],
            })
            .collect();
        let rig_bytes = serde_json::to_vec(&bank).unwrap();
        let rig_id = digest(&rig_bytes);
        fs::write(root.join(format!("assets/{rig_id}.rig")), &rig_bytes).unwrap();
        write_scene_with_rig(root, &rig_id, 4);

        let before = snapshot_tree(root);
        let report = cook_project(&make_default_args(root, CookProfile::Web, false)).unwrap();
        assert_eq!(before, snapshot_tree(root), "kept rig must not be touched");

        let rigs = &report["rig_compression"];
        assert_eq!(report["ok"], true);
        assert_eq!(rigs["compressed_count"], 0);
        assert_eq!(rigs["error_count"], 0);
        assert_eq!(rigs["skipped_already_v2_count"], 0);
        assert_eq!(rigs["kept_v1_count"], 1);
        assert_eq!(rigs["scenes_updated"], json!([]));
        assert_eq!(
            rigs["skipped"][0]["reason"],
            "quantization_tolerance_exceeded"
        );
        let detail = rigs["skipped"][0]["detail"].as_str().unwrap();
        assert!(
            detail.contains("'run'") && detail.contains("joint_000"),
            "{detail}"
        );

        // Explicitly accepting a looser translation error compresses the same bank.
        let mut loose = make_default_args(root, CookProfile::Web, true);
        loose.rig_translation_tol = 0.05;
        let report = cook_project(&loose).unwrap();
        assert_eq!(report["rig_compression"]["compressed_count"], 1);
        assert_eq!(report["rig_compression"]["kept_v1_count"], 0);
    }

    #[test]
    fn mesh_lod_generation_simplifies_high_tri_glb_into_deterministic_lod1_and_lod2() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("assets")).unwrap();

        // 24x24 cells = 1152 tris (above mobile 1000-tri threshold, fast in debug builds).
        let glb_bytes = build_static_grid_glb(24);
        let glb_id = digest(&glb_bytes);
        fs::write(root.join(format!("assets/{glb_id}.glb")), &glb_bytes).unwrap();

        let args = make_default_args(root, CookProfile::Mobile, false);
        let report = cook_project(&args).unwrap();

        assert_eq!(report["ok"], true);
        assert_eq!(report["mesh_lods"]["scanned"], 1);
        assert_eq!(report["mesh_lods"]["generated_count"], 1);
        assert_eq!(report["mesh_lods"]["tiers_generated"], 2);

        let chain = &report["mesh_lods"]["generated"][0];
        assert_eq!(chain["source_triangles"], 1152);
        let levels = chain["levels"].as_array().unwrap();
        assert_eq!(levels.len(), 2);

        let lod1 = &levels[0];
        let lod2 = &levels[1];
        assert_eq!(lod1["label"], "LOD1");
        assert_eq!(lod2["label"], "LOD2");
        let lod1_tris = lod1["triangles"].as_u64().unwrap();
        let lod2_tris = lod2["triangles"].as_u64().unwrap();
        assert!(lod1_tris < 1152, "LOD1 must reduce triangles: {lod1_tris}");
        assert!(
            lod2_tris < lod1_tris,
            "LOD2 ({lod2_tris}) must have fewer triangles than LOD1 ({lod1_tris})"
        );
        assert!(lod1["triangles_saved"].as_u64().unwrap() > 0);
        assert!(
            lod2["triangles_saved"].as_u64().unwrap() > lod1["triangles_saved"].as_u64().unwrap()
        );

        // Both generated LOD GLBs exist on disk, match their SHA-256 IDs, and parse cleanly.
        for tier in [lod1, lod2] {
            let id = tier["asset_id"].as_str().unwrap();
            let path = root.join(format!("assets/{id}.glb"));
            assert!(path.is_file());
            let disk_bytes = fs::read(&path).unwrap();
            assert_eq!(digest(&disk_bytes), id);
            let parsed = CharacterAsset::parse(&disk_bytes).unwrap();
            assert_eq!(
                parsed.inspect().triangles as u64,
                tier["triangles"].as_u64().unwrap()
            );
        }

        // Re-running is idempotent: generated LOD GLBs are skipped as `already_generated_lod`
        // and no extra files are created.
        let before_rerun = snapshot_tree(root);
        let rerun = cook_project(&args).unwrap();
        let after_rerun = snapshot_tree(root);
        assert_eq!(before_rerun, after_rerun);
        assert_eq!(rerun["mesh_lods"]["total_lod_bytes_added"], 0);
        assert!(
            rerun["mesh_lods"]["skipped"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["reason"] == "already_generated_lod")
        );
    }

    #[test]
    fn budget_violations_and_warnings_report_actionable_remediation_tips() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("assets")).unwrap();

        // 1. Oversized 4096x4096 PNG (exceeds web 2048px limit AND triggers uncompressed >512px warning).
        let huge_png = build_png_header(4096, 4096);
        let huge_png_id = digest(&huge_png);
        fs::write(root.join(format!("assets/{huge_png_id}.png")), &huge_png).unwrap();

        // 2. Medium 1024x1024 PNG (within 2048px limit, triggers KTX2 warning on web).
        let med_png = build_png_header(1024, 1024);
        let med_png_id = digest(&med_png);
        fs::write(root.join(format!("assets/{med_png_id}.png")), &med_png).unwrap();

        // 3. Large payload exceeding a strict `--max-bundle-mb 0.001` override.
        let mut args = make_default_args(root, CookProfile::Web, true);
        args.max_bundle_mb = Some(0.00001); // ~10 bytes -> guaranteed bundle violation

        let report = cook_project(&args).unwrap();
        assert_eq!(report["ok"], false);
        assert_eq!(report["budget_audit"]["passed"], false);

        let violations = report["budget_audit"]["violations"].as_array().unwrap();
        let warnings = report["budget_audit"]["warnings"].as_array().unwrap();
        let tips = report["budget_audit"]["remediation_tips"]
            .as_array()
            .unwrap();

        assert!(
            violations
                .iter()
                .any(|v| v["code"] == "bundle_size_exceeded"),
            "expected bundle_size_exceeded violation: {violations:?}"
        );
        assert!(
            violations
                .iter()
                .any(|v| v["code"] == "texture_dimension_exceeded"),
            "expected texture_dimension_exceeded violation: {violations:?}"
        );
        assert!(
            warnings
                .iter()
                .any(|w| w["code"] == "uncompressed_texture_recommend_ktx2"),
            "expected uncompressed_texture_recommend_ktx2 warning: {warnings:?}"
        );
        assert!(
            tips.iter()
                .any(|t| t.as_str().unwrap_or("").contains("KTX2")),
            "expected KTX2 remediation tip: {tips:?}"
        );
        assert!(
            tips.iter()
                .any(|t| t.as_str().unwrap_or("").contains("2048px")),
            "expected 2048px resize remediation tip: {tips:?}"
        );

        // On desktop profile (4096px max, no >512px KTX2 warning, 250 MiB bundle), the same assets pass!
        let desktop_args = make_default_args(root, CookProfile::Desktop, true);
        let desktop_report = cook_project(&desktop_args).unwrap();
        assert_eq!(desktop_report["ok"], true);
        assert_eq!(desktop_report["budget_audit"]["violations_count"], 0);
        assert_eq!(desktop_report["budget_audit"]["warnings_count"], 0);
    }

    #[test]
    fn invalid_cook_options_are_rejected_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let mut bad_ratios = make_default_args(tmp.path(), CookProfile::Web, true);
        bad_ratios.lod_ratios = vec![0.25, 0.5];
        let err = cook_project(&bad_ratios).unwrap_err();
        assert_eq!(err.code, "invalid_cook_options");

        let mut bad_mb = make_default_args(tmp.path(), CookProfile::Web, true);
        bad_mb.max_bundle_mb = Some(-5.0);
        let err = cook_project(&bad_mb).unwrap_err();
        assert_eq!(err.code, "invalid_cook_options");
    }
}
