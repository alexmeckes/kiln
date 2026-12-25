use super::*;
use crate::image_diff::encode_png_rgba;
use engine_assets::{
    CharacterAsset,
    moldpack::{CompressedTextureFormat, KTX2_IDENTIFIER, decode_bc1_to_rgba8, parse_ktx2},
};
use engine_features::{
    AnimationProperty, Keyframe,
    rig::{
        JointTrack, RIG, RIG_CLIPS_BINARY_MAGIC, RIG_CLIPS_FORMAT, RIG_CLIPS_VERSION, RigClip,
        RigClipsAsset, hydrate_scene_rig_clips,
    },
};
use engine_model::Scene;
use std::collections::BTreeMap;

fn make_default_args(project: &Path, profile: CookProfile, dry_run: bool) -> AssetCookArgs {
    AssetCookArgs {
        project: project.to_path_buf(),
        profile,
        dry_run,
        compress_textures: false,
        texture_min_dim: 512,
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
            indices.extend_from_slice(&[i, i + stride, i + 1, i + 1, i + stride, i + stride + 1]);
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

/// Build a smooth deterministic RGB gradient RGBA buffer (opaque or with alpha).
fn build_gradient_rgba(width: u32, height: u32, alpha: u8) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let r = ((x * 255) / width.max(1)) as u8;
            let g = ((y * 255) / height.max(1)) as u8;
            let b = (((x + y) * 127) / (width + height).max(1)) as u8;
            rgba.extend_from_slice(&[r, g, b, alpha]);
        }
    }
    rgba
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

    let new_rig_path = root.join(format!("assets/{new_id}.rig"));
    assert!(new_rig_path.is_file());
    assert!(!root.join(format!("assets/{old_id}.rig")).exists());
    let cooked_bytes = fs::read(&new_rig_path).unwrap();
    assert!(cooked_bytes.starts_with(RIG_CLIPS_BINARY_MAGIC));
    assert_eq!(digest(&cooked_bytes), new_id);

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
    assert!(lod2["triangles_saved"].as_u64().unwrap() > lod1["triangles_saved"].as_u64().unwrap());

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

    let huge_png = build_png_header(4096, 4096);
    let huge_png_id = digest(&huge_png);
    fs::write(root.join(format!("assets/{huge_png_id}.png")), &huge_png).unwrap();

    let med_png = build_png_header(1024, 1024);
    let med_png_id = digest(&med_png);
    fs::write(root.join(format!("assets/{med_png_id}.png")), &med_png).unwrap();

    let mut args = make_default_args(root, CookProfile::Web, true);
    args.max_bundle_mb = Some(0.00001);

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

#[test]
fn pure_rust_bc1_ktx2_encoder_produces_valid_full_mip_ktx2_with_high_psnr_and_ratio() {
    let (width, height) = (128u32, 64u32);
    let rgba = build_gradient_rgba(width, height, 255);

    // 1. sRGB BC1 KTX2 encoding.
    let ktx2_srgb = texture::encode_bc1_ktx2(width, height, &rgba, true).unwrap();
    assert!(ktx2_srgb.starts_with(&KTX2_IDENTIFIER));

    // Deterministic output across repeated invocations.
    let ktx2_again = texture::encode_bc1_ktx2(width, height, &rgba, true).unwrap();
    assert_eq!(ktx2_srgb, ktx2_again);

    let parsed = parse_ktx2(&ktx2_srgb).expect("parse_ktx2 must admit encoded sRGB BC1 KTX2");
    assert_eq!(parsed.format, CompressedTextureFormat::Bc1RgbaUnormSrgb);
    assert_eq!((parsed.width, parsed.height), (width, height));
    assert!(parsed.is_block_aligned());
    assert_eq!(parsed.levels.len(), texture::full_mip_count(width, height));
    assert_eq!(parsed.levels.len(), 8); // 128 -> 64 -> 32 -> 16 -> 8 -> 4 -> 2 -> 1
    let last_mip = parsed.levels.last().unwrap();
    assert_eq!((last_mip.width, last_mip.height), (1, 1));
    assert_eq!(last_mip.data.len(), 8);

    // Compression ratio vs raw RGBA base image (~6x including full mip pyramid, 8x on mip 0).
    let mip0_ratio = (rgba.len() as f64) / (parsed.levels[0].data.len() as f64);
    assert!(
        (mip0_ratio - 8.0).abs() < 0.01,
        "expected 8x mip0 ratio, got {mip0_ratio}"
    );
    let total_ratio = (rgba.len() as f64) / (parsed.gpu_bytes() as f64);
    assert!(
        total_ratio > 5.5,
        "expected ~6x total VRAM ratio vs raw RGBA, got {total_ratio:.2}x"
    );

    // Decode mip 0 via Kiln's CPU fallback decoder and check image fidelity (PSNR & RMS).
    let decoded = decode_bc1_to_rgba8(width, height, &parsed.levels[0].data).unwrap();
    let (psnr, rms) = texture::compute_rgb_psnr_and_rms(&rgba, &decoded);
    assert!(
        psnr > 35.0 && rms < 4.5,
        "expected high BC1 PSNR (>35 dB) and low RMS (<4.5), got PSNR={psnr:.2} dB, RMS={rms:.2}"
    );
    assert!(
        decoded.as_chunks::<4>().0.iter().all(|px| px[3] == 255),
        "decoded BC1 opaque pixels must preserve alpha=255"
    );

    // 2. Linear UNORM BC1 KTX2 encoding.
    let ktx2_linear =
        texture::encode_bc1_ktx2(64, 64, &build_gradient_rgba(64, 64, 255), false).unwrap();
    let parsed_linear =
        parse_ktx2(&ktx2_linear).expect("parse_ktx2 must admit encoded linear BC1 KTX2");
    assert_eq!(parsed_linear.format, CompressedTextureFormat::Bc1RgbaUnorm);
    assert!(!parsed_linear.format.is_srgb());
    assert_eq!(parsed_linear.levels.len(), 7);

    // 3. Reject non-block-aligned dimensions cleanly.
    let bad = texture::encode_bc1_ktx2(62, 64, &vec![255u8; 62 * 64 * 4], true);
    assert!(bad.is_err());
}

#[test]
fn compress_textures_stage_encodes_opaque_pngs_skips_alpha_and_respects_dry_run() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir_all(root.join("assets")).unwrap();
    fs::create_dir_all(root.join("scenes")).unwrap();

    // 1. Eligible opaque 520x520 PNG (> 512px, multiple of 4).
    let opaque_png = encode_png_rgba(520, 520, &build_gradient_rgba(520, 520, 255)).unwrap();
    let opaque_id = digest(&opaque_png);
    fs::write(root.join(format!("assets/{opaque_id}.png")), &opaque_png).unwrap();

    // 2. Alpha-bearing 520x520 PNG (must be skipped cleanly).
    let alpha_png = encode_png_rgba(520, 520, &build_gradient_rgba(520, 520, 128)).unwrap();
    let alpha_id = digest(&alpha_png);
    fs::write(root.join(format!("assets/{alpha_id}.png")), &alpha_png).unwrap();

    // 3. Non-multiple-of-4 514x514 opaque PNG (must be skipped cleanly).
    let odd_png = encode_png_rgba(514, 514, &build_gradient_rgba(514, 514, 255)).unwrap();
    let odd_id = digest(&odd_png);
    fs::write(root.join(format!("assets/{odd_id}.png")), &odd_png).unwrap();

    // 4. Small 64x64 opaque PNG (<= 512px threshold, must be skipped cleanly).
    let small_png = encode_png_rgba(64, 64, &build_gradient_rgba(64, 64, 255)).unwrap();
    let small_id = digest(&small_png);
    fs::write(root.join(format!("assets/{small_id}.png")), &small_png).unwrap();

    // Scene referencing the opaque texture ID.
    let scene = json!({
        "schema_version": 1,
        "id": "44444444-4444-4444-8444-444444444444",
        "label": "Texture Cook Scene",
        "entities": {
            "55555555-5555-4555-8555-555555555555": {
                "label": "Banner",
                "parent": null,
                "components": {
                    "engine.transform3d@1": { "translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 1.0], "scale": [1.0, 1.0, 1.0] },
                    "engine.sprite@1": {
                        "texture": opaque_id,
                        "size": [1.0, 1.0]
                    }
                }
            }
        }
    });
    fs::write(
        root.join("scenes/main.scene.json"),
        serde_json::to_string_pretty(&scene).unwrap() + "\n",
    )
    .unwrap();

    // First: dry-run performs zero disk writes while reporting exact compression stats.
    let before = snapshot_tree(root);
    let mut dry_args = make_default_args(root, CookProfile::Web, true);
    dry_args.compress_textures = true;
    let dry_report = cook_project(&dry_args).unwrap();
    assert_eq!(
        before,
        snapshot_tree(root),
        "dry-run --compress-textures must perform zero disk writes"
    );
    assert_eq!(dry_report["texture_compression"]["enabled"], true);
    assert_eq!(dry_report["texture_compression"]["scanned"], 4);
    assert_eq!(dry_report["texture_compression"]["compressed_count"], 1);
    assert_eq!(dry_report["texture_compression"]["skipped_count"], 3);

    // Live run compresses eligible opaque PNG -> `.ktx2`, rewrites scene ref, removes old PNG.
    let mut live_args = make_default_args(root, CookProfile::Web, false);
    live_args.compress_textures = true;
    let live_report = cook_project(&live_args).unwrap();
    assert_eq!(live_report["texture_compression"]["compressed_count"], 1);
    assert_eq!(
        live_report["texture_compression"]["scenes_updated"],
        json!(["scenes/main.scene.json"])
    );

    let entry = &live_report["texture_compression"]["compressed"][0];
    let new_id = entry["new_id"].as_str().unwrap();
    assert_ne!(new_id, opaque_id);
    assert_eq!(entry["width"], 520);
    assert_eq!(entry["height"], 520);
    assert_eq!(entry["mip_levels"], 10);

    let ktx2_path = root.join(format!("assets/{new_id}.ktx2"));
    assert!(ktx2_path.is_file());
    assert!(!root.join(format!("assets/{opaque_id}.png")).exists());
    let ktx2_bytes = fs::read(&ktx2_path).unwrap();
    assert_eq!(digest(&ktx2_bytes), new_id);
    let parsed = parse_ktx2(&ktx2_bytes).expect("cooked .ktx2 on disk must pass parse_ktx2");
    assert_eq!((parsed.width, parsed.height), (520, 520));
    assert_eq!(parsed.levels.len(), 10);

    // Scene JSON now references the new `.ktx2` content ID.
    let rewritten_scene: Value =
        serde_json::from_str(&fs::read_to_string(root.join("scenes/main.scene.json")).unwrap())
            .unwrap();
    assert_eq!(
        rewritten_scene["entities"]["55555555-5555-4555-8555-555555555555"]["components"]["engine.sprite@1"]
            ["texture"],
        new_id
    );

    // Skipped textures were left untouched on disk with clear diagnostic reasons.
    let skipped = live_report["texture_compression"]["skipped"]
        .as_array()
        .unwrap();
    assert!(skipped.iter().any(|s| s["reason"] == "has_alpha_channel"));
    assert!(skipped.iter().any(|s| s["reason"] == "not_block_aligned"));
    assert!(
        skipped
            .iter()
            .any(|s| s["reason"] == "below_size_threshold")
    );
    assert!(root.join(format!("assets/{alpha_id}.png")).is_file());
    assert!(root.join(format!("assets/{odd_id}.png")).is_file());
    assert!(root.join(format!("assets/{small_id}.png")).is_file());
}
