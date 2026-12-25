//! Stage 2: Automatic deterministic static GLB mesh LOD tier generation.

use super::{DiscoveredAsset, PlatformBudget, round_2, write_content_addressed_asset};
use crate::{
    CliError,
    project::MAX_ASSET_BYTES,
    store::{digest, read_bounded},
};
use engine_assets::{
    AlphaMode, CharacterAsset,
    simplify::{SimplifyOptions, prepare as simplify_mesh_prepare},
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const SIMPLIFIER_MAX_ELEMENTS: usize = 4_096;
const SIMPLIFIER_GENERATOR_TAG: &str = "engine bounded simplifier v1";

#[derive(Clone, Debug, Serialize)]
pub(crate) struct MeshLodTierReport {
    pub level: usize,
    pub label: String,
    pub ratio: f32,
    pub asset_id: String,
    pub path: String,
    pub target_triangles: usize,
    pub triangles: usize,
    pub vertices: usize,
    pub triangles_saved: usize,
    pub reduction_percent: f64,
    pub bytes: usize,
    pub bytes_saved_vs_lod0: usize,
    pub collapsed_edges: usize,
    pub maximum_displacement: f32,
    pub target_reached: bool,
    pub work_limit_reached: bool,
    pub already_present: bool,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct MeshLodChainReport {
    pub source_asset_id: Option<String>,
    pub source_path: String,
    pub source_triangles: usize,
    pub source_vertices: usize,
    pub source_bytes: usize,
    pub levels: Vec<MeshLodTierReport>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct MeshLodSkippedEntry {
    pub asset_id: Option<String>,
    pub path: String,
    pub triangles: Option<usize>,
    pub reason: String,
    pub detail: String,
}

pub(crate) struct GlbBudgetSummary {
    pub path: String,
    pub triangles: usize,
    pub max_skin_joints: usize,
    pub embedded_images: Vec<(usize, u32, u32, String)>,
    pub embedded_compressed_images: Vec<(usize, u32, u32)>,
}

pub(crate) struct MeshLodStageOutcome {
    pub scanned: usize,
    pub generated: Vec<MeshLodChainReport>,
    pub skipped: Vec<MeshLodSkippedEntry>,
    pub tiers_generated: usize,
    pub total_triangles_before: usize,
    pub total_triangles_saved: usize,
    pub total_lod_bytes_added: u64,
    pub glb_summaries: Vec<GlbBudgetSummary>,
}

pub(crate) fn run_mesh_lod_stage(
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
