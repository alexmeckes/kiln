//! Stage 4: Target platform budget validation (`web`, `mobile`, `desktop`)
//! with actionable violations, warnings, and remediation tips.

use super::{
    CookProfile, DiscoveredAsset, MAX_SCENE_BYTES, MIB, PlatformBudget,
    lod::MeshLodStageOutcome,
    rig::RigStageOutcome,
    texture::{GlbTextureStageOutcome, TextureStageOutcome},
};
use crate::{
    project::{MAX_ASSET_BYTES, confined_path},
    store::read_bounded,
};
use engine_assets::moldpack::KTX2_IDENTIFIER;
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const WAV_WARN_BYTES: u64 = MIB;
const JOINT_COMPONENT: &str = "engine.joint@1";

#[derive(Clone, Debug, Serialize)]
pub(crate) struct BudgetIssue {
    pub code: String,
    pub category: String,
    pub asset: Option<String>,
    pub actual: u64,
    pub limit: u64,
    pub message: String,
    pub remediation: String,
}

pub(crate) struct BudgetAuditInput<'a> {
    pub root: &'a Path,
    pub profile: CookProfile,
    pub budget: &'a PlatformBudget,
    pub assets: &'a [DiscoveredAsset],
    pub scenes: &'a [String],
    pub rig_stage: &'a RigStageOutcome,
    pub mesh_stage: &'a MeshLodStageOutcome,
    pub texture_stage: &'a TextureStageOutcome,
    pub glb_texture_stage: &'a GlbTextureStageOutcome,
    pub total_bytes_after: u64,
}

pub(crate) fn run_budget_audit_stage(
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
        texture_stage,
        glb_texture_stage,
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
        if texture_stage.replaced_paths.contains(&asset.rel_path) {
            continue;
        }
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

    for (ktx_path, w, h) in &texture_stage.cooked_ktx2_dims {
        ctx.check_texture(ktx_path, *w, *h, "ktx2", true);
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
        if !glb_texture_stage.replaced_paths.contains(&glb.path) {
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
    }

    for (glb_path, idx, w, h) in &glb_texture_stage.repacked_ktx2_dims {
        let label = format!("{glb_path}#ktx2[{idx}]");
        ctx.check_texture(&label, *w, *h, "ktx2", true);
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
                "Convert uncompressed texture {label} ({width}x{height} {fmt}) to GPU block-compressed KTX2 (BC7/BC1/BC4/BC5/ETC2) via `kiln assets cook --compress-textures` for {}",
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

pub(crate) fn inspect_image_header_dimensions(bytes: &[u8]) -> Option<(u32, u32, &'static str)> {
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

pub(crate) fn inspect_ktx2_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 28 || !bytes.starts_with(&KTX2_IDENTIFIER) {
        return None;
    }
    let w = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    let h = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
    (w > 0 && h > 0).then_some((w, h))
}
