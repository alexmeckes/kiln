//! End-to-End Flagship & Stress GPU Frame-Time and Visual-Parity Benchmark Harness.
//!
//! Renders offscreen on the real GPU across 1080p (1920x1080) and 1440p (2560x1440)
//! (plus optional `--4k` for 3840x2160) over:
//! - 5 real flagship scene JSONs from `examples/{action-game,workshop-game,ember-vault,sky-citadel,tactics-game}/scenes/*.scene.json`
//! - `stress_10k_objects`: 10,000 instanced meshes exercising `RetainedScene` + persistent
//!   `ObjectTable` 4B `object_id` compute culling + 1-MDI
//! - `stress_25d_lights_post`: 64 dynamic lights + Z-prepass + 2.5D Forward+ + 1-pass LDS
//!   compute SSAO/Contact/Blur + Bloom + 3D LUT + FXAA
//!
//! Usage:
//!   cargo run --release -p engine_render --features native --example flagship_gpu_bench -- [OPTIONS]
#![forbid(unsafe_code)]

use engine_core::{EngineBuilder, InputState};
use engine_model::instances::{InstanceRecord, InstanceTable};
use engine_render::SceneRenderer;
use engine_render::gpu_profiler::GpuPassTimings;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

const CUBE_GLB: &[u8] = include_bytes!("../../../test-assets/instances/cube.glb");
const DEFAULT_WARMUP_FRAMES: u32 = 8;
const DEFAULT_MEASURED_FRAMES: u32 = 60;

/// Presentation-relevant `engine.*` components admitted by `engine_core` + `FeaturesPlugin`.
const PRESENTATION_COMPONENTS: &[&str] = &[
    "engine.transform3d@1",
    "engine.shape@1",
    "engine.material@1",
    "engine.mesh@1",
    "engine.mesh_lod@1",
    "engine.light@1",
    "engine.light2d@1",
    "engine.light2d_environment@1",
    "engine.light2d_occluder@1",
    "engine.light2d_receiver@1",
    "engine.presentation@1",
    "engine.render_pipeline@1",
    "engine.follow_camera@1",
    "engine.camera2d@1",
    "engine.camera3d@1",
    "engine.sprite@1",
    "engine.tilemap@1",
    "engine.particle_emitter@1",
    "engine.trail_emitter@1",
    "engine.instance_set@1",
    "engine.instance_burst@1",
    "engine.terrain@1",
    "engine.environment_lighting@1",
    "engine.reflection_probe@1",
    "engine.lightmap@1",
    "engine.decal@1",
    "engine.surface@1",
    "engine.pixel_snap@1",
    "engine.pixel_sprite@1",
];

#[derive(Clone, Copy)]
struct ResolutionSpec {
    label: &'static str,
    size: [u32; 2],
}

const RES_1080P: ResolutionSpec = ResolutionSpec {
    label: "1080p",
    size: [1920, 1080],
};
const RES_1440P: ResolutionSpec = ResolutionSpec {
    label: "1440p",
    size: [2560, 1440],
};
const RES_4K: ResolutionSpec = ResolutionSpec {
    label: "4k",
    size: [3840, 2160],
};

#[derive(Clone, Copy)]
enum SceneSource {
    FlagshipFile {
        scene_rel_path: &'static str,
        assets_rel_dir: &'static str,
    },
    Stress10kObjects,
    Stress25dLightsPost,
}

#[derive(Clone, Copy)]
struct BenchSceneSpec {
    id: &'static str,
    source: SceneSource,
}

const ALL_SCENES: &[BenchSceneSpec] = &[
    BenchSceneSpec {
        id: "action-game",
        source: SceneSource::FlagshipFile {
            scene_rel_path: "examples/action-game/scenes/main.scene.json",
            assets_rel_dir: "examples/action-game/assets",
        },
    },
    BenchSceneSpec {
        id: "workshop-game",
        source: SceneSource::FlagshipFile {
            scene_rel_path: "examples/workshop-game/scenes/main.scene.json",
            assets_rel_dir: "examples/workshop-game/assets",
        },
    },
    BenchSceneSpec {
        id: "ember-vault",
        source: SceneSource::FlagshipFile {
            scene_rel_path: "examples/ember-vault/scenes/main.scene.json",
            assets_rel_dir: "examples/ember-vault/assets",
        },
    },
    BenchSceneSpec {
        id: "sky-citadel",
        source: SceneSource::FlagshipFile {
            scene_rel_path: "examples/sky-citadel/scenes/citadel.scene.json",
            assets_rel_dir: "examples/sky-citadel/assets",
        },
    },
    BenchSceneSpec {
        id: "tactics-game",
        source: SceneSource::FlagshipFile {
            scene_rel_path: "examples/tactics-game/scenes/main.scene.json",
            assets_rel_dir: "examples/tactics-game/assets",
        },
    },
    BenchSceneSpec {
        id: "stress_10k_objects",
        source: SceneSource::Stress10kObjects,
    },
    BenchSceneSpec {
        id: "stress_25d_lights_post",
        source: SceneSource::Stress25dLightsPost,
    },
];

struct CliArgs {
    resolutions: Vec<ResolutionSpec>,
    scene_filter: Vec<String>,
    warmup_frames: u32,
    measured_frames: u32,
    json_out: Option<PathBuf>,
    repo_root: Option<PathBuf>,
}

fn print_usage() {
    eprintln!(
        "Usage: flagship_gpu_bench [OPTIONS]\n\n\
         Options:\n\
           --4k                        Include 3840x2160 (4K) in addition to 1080p and 1440p\n\
           --resolutions <list>        Comma-separated subset of 1080p,1440p,4k\n\
           --scenes <list>             Comma-separated subset of scenes to benchmark\n\
           --frames <N>                Measured frames per scene (default: {DEFAULT_MEASURED_FRAMES})\n\
           --warmup <N>                Warmup frames per scene (default: {DEFAULT_WARMUP_FRAMES})\n\
           --json <path>               Write structured JSON report to <path> (default: stdout)\n\
           --repo-root <path>          Repository root containing examples/ (auto-detected)\n\
           -h, --help                  Show this help message"
    );
}

fn parse_args() -> Result<CliArgs, String> {
    let mut args = std::env::args().skip(1);
    let mut resolutions = vec![RES_1080P, RES_1440P];
    let mut explicit_resolutions = false;
    let mut include_4k = false;
    let mut scene_filter = Vec::new();
    let mut warmup_frames = DEFAULT_WARMUP_FRAMES;
    let mut measured_frames = DEFAULT_MEASURED_FRAMES;
    let mut json_out = None;
    let mut repo_root = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                std::process::exit(0);
            }
            "--4k" => {
                include_4k = true;
            }
            "--resolutions" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--resolutions requires a comma-separated list".to_owned())?;
                resolutions.clear();
                explicit_resolutions = true;
                for token in value.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    match token.to_ascii_lowercase().as_str() {
                        "1080p" | "1920x1080" => resolutions.push(RES_1080P),
                        "1440p" | "2560x1440" => resolutions.push(RES_1440P),
                        "4k" | "2160p" | "3840x2160" => resolutions.push(RES_4K),
                        other => return Err(format!("Unsupported resolution: {other}")),
                    }
                }
                if resolutions.is_empty() {
                    return Err("--resolutions must name at least one resolution".into());
                }
            }
            "--scenes" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--scenes requires a comma-separated list".to_owned())?;
                scene_filter = value
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
            "--frames" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--frames requires a positive integer".to_owned())?;
                measured_frames = value
                    .parse::<u32>()
                    .map_err(|_| format!("Invalid --frames value: {value}"))?;
                if measured_frames == 0 {
                    return Err("--frames must be >= 1".into());
                }
            }
            "--warmup" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--warmup requires a non-negative integer".to_owned())?;
                warmup_frames = value
                    .parse::<u32>()
                    .map_err(|_| format!("Invalid --warmup value: {value}"))?;
            }
            "--json" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--json requires an output path or '-'".to_owned())?;
                json_out = Some(PathBuf::from(value));
            }
            "--repo-root" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--repo-root requires a directory path".to_owned())?;
                repo_root = Some(PathBuf::from(value));
            }
            other => return Err(format!("Unknown argument: {other}")),
        }
    }

    if include_4k && (!explicit_resolutions || !resolutions.iter().any(|r| r.label == "4k")) {
        resolutions.push(RES_4K);
    }

    Ok(CliArgs {
        resolutions,
        scene_filter,
        warmup_frames,
        measured_frames,
        json_out,
        repo_root,
    })
}

fn detect_repo_root(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(root) = explicit {
        if root.join("examples").is_dir() {
            return Ok(root.to_path_buf());
        }
        return Err(format!(
            "--repo-root {} does not contain examples/",
            root.display()
        ));
    }
    if let Ok(cwd) = std::env::current_dir()
        && cwd.join("examples").is_dir()
    {
        return Ok(cwd);
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Some(root) = manifest.parent().and_then(Path::parent)
        && root.join("examples").is_dir()
    {
        return Ok(root.to_path_buf());
    }
    Err("Unable to locate repository root containing examples/; pass --repo-root <path>".into())
}

fn id(index: usize) -> String {
    format!("b1000000-0000-4000-8000-{index:012}")
}

fn load_flagship_scene(path: &Path) -> Result<engine_model::Scene, String> {
    let raw =
        fs::read_to_string(path).map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
    let mut doc: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Failed parsing {} as JSON: {e}", path.display()))?;
    let allowed: BTreeSet<&str> = PRESENTATION_COMPONENTS.iter().copied().collect();
    if let Some(entities) = doc.get_mut("entities").and_then(Value::as_object_mut) {
        for entity in entities.values_mut() {
            if let Some(comps) = entity.get_mut("components").and_then(Value::as_object_mut) {
                comps.retain(|key, _| allowed.contains(key.as_str()));
                // Pure-render benchmark runs without `engine_physics` or game input
                // action bindings, so clear optional obstruction and orbit/pitch action
                // references while preserving exact camera framing.
                if let Some(cam) = comps
                    .get_mut("engine.follow_camera@1")
                    .and_then(Value::as_object_mut)
                {
                    cam.remove("obstruction");
                    cam.remove("yaw_action");
                    cam.remove("pitch_action");
                    cam.remove("zoom_action");
                }
            }
        }
    }
    serde_json::from_value(doc).map_err(|e| {
        format!(
            "Failed deserializing filtered scene {}: {e}",
            path.display()
        )
    })
}

fn build_stress_10k_table() -> Vec<u8> {
    const COUNT: usize = 10_000;
    let mut records = Vec::with_capacity(COUNT);
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for i in 0..COUNT {
        let gx = i % 100;
        let gz = i / 100;
        let x = (gx as f32 - 49.5) * 2.6;
        let z = (gz as f32 - 49.5) * 2.6;
        let y = ((gx.wrapping_mul(7) + gz.wrapping_mul(11)) % 9) as f32 * 0.35;
        let pos = [x, y, z];
        for axis in 0..3 {
            min[axis] = min[axis].min(pos[axis]);
            max[axis] = max[axis].max(pos[axis]);
        }
        records.push(InstanceRecord {
            position: pos,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: 0.85,
            palette_row: 0,
            reveal_key: 0,
        });
    }
    InstanceTable { min, max, records }.encode().unwrap()
}

fn build_stress_10k_scene(mesh_hash: &str, table_hash: &str) -> engine_model::Scene {
    let mut entities = BTreeMap::new();
    entities.insert(
        id(1),
        json!({
            "label": "InstancedField10k",
            "parent": null,
            "components": {
                "engine.transform3d@1": {
                    "translation": [0.0, 0.0, 0.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                    "scale": [1.0, 1.0, 1.0]
                },
                "engine.presentation@1": { "role": "decoration", "active": true },
                "engine.material@1": {
                    "color": [0.30, 0.60, 0.85],
                    "roughness": 0.50,
                    "metallic": 0.15
                },
                "engine.instance_set@1": {
                    "table": table_hash,
                    "mesh": mesh_hash,
                    "mesh_node": 0,
                    "visible": [0, 10000],
                    "shadows": "none"
                },
                "engine.render_pipeline@1": {
                    "hdr": "auto",
                    "environment": {
                        "light_direction": [0.5, 0.82, 0.28],
                        "light_color": [3.2, 3.1, 2.9],
                        "ambient": [0.18, 0.22, 0.28],
                        "fog_density": 0.002,
                        "shadows": true,
                        "shadow": {
                            "bounds": { "center": [0.0, 1.0, 0.0], "radius": 45.0 },
                            "map_size": 1024,
                            "snap": true,
                            "cascades": 2,
                            "cascade_split": 0.3,
                            "cascade_blend": 0.1
                        }
                    },
                    "post": {
                        "tone_mapping": "aces",
                        "fxaa": true
                    },
                    "views": []
                }
            }
        }),
    );
    // Ground plane + 64 retained landmark meshes exercising mixed RetainedScene + 1-MDI.
    entities.insert(
        id(2),
        json!({
            "label": "Ground10k",
            "parent": null,
            "components": {
                "engine.transform3d@1": {
                    "translation": [0.0, -0.75, 0.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                    "scale": [300.0, 0.5, 300.0]
                },
                "engine.presentation@1": { "role": "decoration", "active": true },
                "engine.shape@1": { "kind": "box", "color": [0.22, 0.25, 0.30] },
                "engine.material@1": {
                    "color": [0.22, 0.25, 0.30],
                    "roughness": 0.85,
                    "metallic": 0.05
                }
            }
        }),
    );
    for i in 0..64usize {
        let gx = i % 8;
        let gz = i / 8;
        let x = (gx as f32 - 3.5) * 9.0;
        let z = (gz as f32 - 3.5) * 9.0;
        let color = [0.75 - gx as f32 * 0.06, 0.32 + gz as f32 * 0.07, 0.38];
        entities.insert(
            id(i + 3),
            json!({
                "label": format!("RetainedLandmark {i}"),
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [x, 2.0, z],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.4, 4.0, 1.4]
                    },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": color },
                    "engine.material@1": {
                        "color": color,
                        "roughness": 0.45,
                        "metallic": 0.2
                    }
                }
            }),
        );
    }
    serde_json::from_value(json!({
        "schema_version": 1,
        "id": id(0),
        "label": "Stress 10k Instanced Objects",
        "entities": entities
    }))
    .unwrap()
}

fn build_stress_25d_lights_post_scene() -> engine_model::Scene {
    let mut entities = BTreeMap::new();
    // Arena floor with full HDR + 2-cascade shadow + 1-pass LDS compute SSAO/Contact + Bloom + 3D LUT + FXAA.
    entities.insert(
        id(1),
        json!({
            "label": "Stress25dFloor",
            "parent": null,
            "components": {
                "engine.transform3d@1": {
                    "translation": [0.0, -0.5, 0.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                    "scale": [96.0, 1.0, 96.0]
                },
                "engine.presentation@1": { "role": "decoration", "active": true },
                "engine.shape@1": { "kind": "box", "color": [0.28, 0.30, 0.34] },
                "engine.material@1": {
                    "color": [0.28, 0.30, 0.34],
                    "roughness": 0.55,
                    "metallic": 0.25
                },
                "engine.render_pipeline@1": {
                    "hdr": "auto",
                    "environment": {
                        "light_direction": [0.45, 0.82, 0.35],
                        "light_color": [2.8, 2.6, 2.4],
                        "ambient": [0.10, 0.12, 0.16],
                        "fog_density": 0.006,
                        "shadows": true,
                        "shadow": {
                            "bounds": { "center": [0.0, 2.0, 0.0], "radius": 38.0 },
                            "map_size": 1024,
                            "snap": true,
                            "cascades": 2,
                            "cascade_split": 0.3,
                            "cascade_blend": 0.1
                        }
                    },
                    "post": {
                        "tone_mapping": "aces",
                        "exposure": 1.1,
                        "bloom": {
                            "enabled": true,
                            "strength": 0.35,
                            "threshold": 0.85,
                            "knee": 0.4,
                            "radius": 2.0
                        },
                        "ssao": {
                            "enabled": true,
                            "radius": 0.85,
                            "bias": 0.025,
                            "intensity": 1.1
                        },
                        "contact_shadows": {
                            "enabled": true,
                            "length": 0.8,
                            "thickness": 0.08,
                            "intensity": 0.75
                        },
                        "lut_preset": "cinematic_warm",
                        "fxaa": true
                    },
                    "views": []
                }
            }
        }),
    );
    // 192 multi-depth architectural pillars/blocks creating foreground/midground/background depth discontinuities
    // so Z-prepass + 2.5D depth-bounded Forward+ tiles actively prune empty depth-gap lights.
    let shapes = ["box", "cylinder", "sphere", "capsule"];
    for i in 0..192usize {
        let gx = i % 16;
        let gz = i / 16;
        let x = (gx as f32 - 7.5) * 3.6;
        let z = (gz as f32 - 5.5) * 4.2;
        let h = 1.6 + ((gx * 3 + gz * 5) % 5) as f32 * 0.9;
        let shape = shapes[i % shapes.len()];
        let color = [
            0.25 + (gx % 4) as f32 * 0.18,
            0.30 + (gz % 4) as f32 * 0.15,
            0.72 - (gx / 4) as f32 * 0.14,
        ];
        let emissive = if i % 11 == 0 {
            [color[0] * 2.2, color[1] * 1.8, color[2] * 2.6]
        } else {
            [0.0, 0.0, 0.0]
        };
        entities.insert(
            id(i + 2),
            json!({
                "label": format!("DepthPillar {i}"),
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [x, h * 0.5, z],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.1, h, 1.1]
                    },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": shape, "color": color },
                    "engine.material@1": {
                        "color": color,
                        "roughness": 0.35 + (i % 4) as f32 * 0.15,
                        "metallic": if i % 3 == 0 { 0.7 } else { 0.15 },
                        "emissive": emissive
                    }
                }
            }),
        );
    }
    serde_json::from_value(json!({
        "schema_version": 1,
        "id": id(0),
        "label": "Stress 64 Dynamic Lights + 2.5D Forward+ + Full Compute Post",
        "entities": entities
    }))
    .unwrap()
}

/// Build 64 dynamic punctual light `RenderEntity`s directly for `SceneRenderer`'s
/// 2.5D Forward+ tiled light culler (which supports up to `MAX_TILED_LIGHTS = 256`,
/// beyond the portable 16-light WebGL2 scene schema cap).
fn build_stress_25d_dynamic_lights() -> Vec<engine_core::RenderEntity> {
    let mut lights = Vec::with_capacity(64);
    for l in 0..64usize {
        let lx = ((l % 8) as f32 - 3.5) * 6.5;
        let lz = ((l / 8) as f32 - 3.5) * 6.0;
        let ly = 1.5 + (l % 4) as f32 * 1.4;
        let hue = (l as f32 / 64.0) * std::f32::consts::TAU;
        let color = [
            0.55 + 0.45 * hue.cos(),
            0.55 + 0.45 * (hue + 2.094).cos(),
            0.55 + 0.45 * (hue + 4.188).cos(),
        ];
        let ent: engine_core::RenderEntity = serde_json::from_value(json!({
            "id": id(300 + l),
            "label": format!("DynamicLight {l}"),
            "kind": "none",
            "translation": [lx, ly, lz],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "light",
            "active": true,
            "light": {
                "kind": "point",
                "color": color,
                "intensity": 28.0 + (l % 5) as f32 * 6.0,
                "range": 11.5,
                "cast_shadows": false
            }
        }))
        .expect("valid dynamic light RenderEntity");
        lights.push(ent);
    }
    lights
}

fn import_scene_assets(
    renderer: &mut SceneRenderer,
    entities: &[engine_core::RenderEntity],
    assets_dir: &Path,
) -> Result<(), String> {
    let missing_meshes: Vec<String> = serde_json::from_str(&renderer.missing_assets(entities))
        .map_err(|e| format!("Failed parsing missing_assets: {e}"))?;
    for hash in missing_meshes {
        let glb_path = assets_dir.join(format!("{hash}.glb"));
        if glb_path.is_file() {
            let bytes = fs::read(&glb_path)
                .map_err(|e| format!("Failed reading {}: {e}", glb_path.display()))?;
            renderer
                .import_glb(&hash, &bytes)
                .map_err(|e| format!("Failed importing GLB {}: {e}", glb_path.display()))?;
        } else {
            renderer
                .import_glb(&hash, CUBE_GLB)
                .map_err(|e| format!("Failed importing fallback cube for {hash}: {e}"))?;
        }
    }
    let missing_textures: Vec<String> =
        serde_json::from_str(&renderer.missing_textures(entities, Vec::new()))
            .map_err(|e| format!("Failed parsing missing_textures: {e}"))?;
    for hash in missing_textures {
        let png_path = assets_dir.join(format!("{hash}.png"));
        let jpg_path = assets_dir.join(format!("{hash}.jpg"));
        let path = if png_path.is_file() {
            Some(png_path)
        } else if jpg_path.is_file() {
            Some(jpg_path)
        } else {
            None
        };
        if let Some(tex_path) = path {
            let bytes = fs::read(&tex_path)
                .map_err(|e| format!("Failed reading {}: {e}", tex_path.display()))?;
            renderer
                .import_texture(&hash, &bytes)
                .map_err(|e| format!("Failed importing texture {}: {e}", tex_path.display()))?;
        } else {
            // Minimal deterministic 2x2 PNG fallback if a scene references a generated texture.
            let img = image::RgbaImage::from_fn(2, 2, |x, y| {
                if (x + y) % 2 == 0 {
                    image::Rgba([220, 220, 230, 255])
                } else {
                    image::Rgba([140, 160, 200, 255])
                }
            });
            let mut png_bytes = Vec::new();
            image::DynamicImage::ImageRgba8(img)
                .write_to(
                    &mut std::io::Cursor::new(&mut png_bytes),
                    image::ImageFormat::Png,
                )
                .map_err(|e| format!("Failed encoding fallback PNG: {e}"))?;
            renderer
                .import_texture(&hash, &png_bytes)
                .map_err(|e| format!("Failed importing fallback texture {hash}: {e}"))?;
        }
    }
    Ok(())
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil().max(1.0) as usize;
    sorted[(rank - 1).min(sorted.len() - 1)]
}

#[derive(Debug, Serialize)]
struct PassTimingsReport {
    supported: bool,
    samples: u64,
    cull: f64,
    z_prepass: f64,
    lighting_25d: f64,
    shadows: f64,
    opaque: f64,
    sky: f64,
    transparent: f64,
    post: f64,
}

#[derive(Debug, Serialize)]
struct SceneBenchResult {
    scene: String,
    resolution: String,
    width: u32,
    height: u32,
    entities: usize,
    warmup_frames: u32,
    measured_frames: u32,
    cpu_submit_p50_ms: f64,
    cpu_submit_p95_ms: f64,
    gpu_total_ms: f64,
    gpu_pass_timings: PassTimingsReport,
    draw_calls: u32,
    indirect_draws: u32,
    culled_instances: u32,
    meshlets_drawn: u32,
    pixel_checksum: String,
    non_blank: bool,
}

#[derive(Debug, Serialize)]
struct BenchReport {
    format: &'static str,
    profile: &'static str,
    adapter_name: String,
    adapter_backend: String,
    adapter_kind: &'static str,
    timestamp_query_supported: bool,
    results: Vec<SceneBenchResult>,
}

fn main() -> Result<(), String> {
    let cli = parse_args()?;
    let repo_root = detect_repo_root(cli.repo_root.as_deref())?;

    let selected_scenes: Vec<BenchSceneSpec> = if cli.scene_filter.is_empty() {
        ALL_SCENES.to_vec()
    } else {
        let mut chosen = Vec::new();
        for name in &cli.scene_filter {
            let spec = ALL_SCENES
                .iter()
                .find(|s| s.id == name)
                .copied()
                .ok_or_else(|| format!("Unknown scene '{name}'"))?;
            chosen.push(spec);
        }
        chosen
    };

    let first_res = cli.resolutions[0];
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen_unbounded(
        first_res.size,
    ))
    .map_err(|e| format!("Failed creating offscreen GPU renderer: {e}"))?;
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_retained_scene_enabled(true);
    renderer.set_gpu_culling_enabled(true);
    renderer.set_multi_draw_indirect_enabled(true);
    renderer.set_depth_prepass_enabled(true);
    renderer.set_hi_z_occlusion_enabled(renderer.gpu_culling_supported());
    renderer.set_tiled_lighting_enabled(renderer.tiled_lighting_stats().supported);

    let cube_hash = format!("{:x}", Sha256::digest(CUBE_GLB));
    let table_10k_bytes = build_stress_10k_table();
    let table_10k_hash = format!("{:x}", Sha256::digest(&table_10k_bytes));
    renderer
        .import_glb(&cube_hash, CUBE_GLB)
        .map_err(|e| format!("Failed importing stress cube GLB: {e}"))?;
    renderer
        .import_instance_table(&table_10k_hash, &table_10k_bytes)
        .map_err(|e| format!("Failed importing 10k instance table: {e}"))?;

    let adapter_info = renderer.adapter_info().clone();
    let adapter_kind = renderer.adapter_kind();
    let timestamp_query_supported = renderer.gpu_pass_timings().supported;

    let mut results = Vec::new();

    for res in &cli.resolutions {
        renderer
            .resize_offscreen_unbounded(res.size[0], res.size[1])
            .map_err(|e| format!("Failed resizing offscreen target to {}: {e}", res.label))?;

        for (scene_idx, spec) in selected_scenes.iter().enumerate() {
            let mut builder = EngineBuilder::new();
            builder
                .add_plugin(engine_features::FeaturesPlugin)
                .map_err(|e| format!("FeaturesPlugin failed: {e}"))?;

            let (built_scene, assets_dir_opt) = match spec.source {
                SceneSource::FlagshipFile {
                    scene_rel_path,
                    assets_rel_dir,
                } => {
                    let scene = load_flagship_scene(&repo_root.join(scene_rel_path))?;
                    (scene, Some(repo_root.join(assets_rel_dir)))
                }
                SceneSource::Stress10kObjects => {
                    (build_stress_10k_scene(&cube_hash, &table_10k_hash), None)
                }
                SceneSource::Stress25dLightsPost => (build_stress_25d_lights_post_scene(), None),
            };

            let mut engine = builder
                .build(built_scene, 17)
                .map_err(|e| format!("Engine build failed for {}: {e}", spec.id))?;
            engine
                .advance(1, InputState::default())
                .map_err(|e| format!("Engine advance failed for {}: {e}", spec.id))?;

            let mut owned_entities = engine.presentation_ref().to_vec();
            if matches!(spec.source, SceneSource::Stress25dLightsPost) {
                owned_entities.extend(build_stress_25d_dynamic_lights());
            }
            if let Some(assets_dir) = &assets_dir_opt {
                import_scene_assets(&mut renderer, &owned_entities, assets_dir)?;
            }
            let particles = engine_features::extract_particles(engine.world())
                .map_err(|e| format!("Particle extraction failed for {}: {e}", spec.id))?;
            let trails = engine_features::extract_trails(engine.world())
                .map_err(|e| format!("Trail extraction failed for {}: {e}", spec.id))?;

            // Set an informative camera for each scene.
            match spec.source {
                SceneSource::Stress10kObjects => {
                    let cam = json!({
                        "projection": "perspective",
                        "target": [0.0, 1.0, 0.0],
                        "yaw": 0.45,
                        "pitch": 0.36,
                        "distance": 42.0,
                        "ortho_height": 20.0,
                        "fov_y": 0.8,
                        "near": 0.2,
                        "far": 260.0
                    })
                    .to_string();
                    renderer
                        .set_camera(&cam)
                        .map_err(|e| format!("set_camera failed: {e}"))?;
                }
                SceneSource::Stress25dLightsPost => {
                    let cam = json!({
                        "projection": "perspective",
                        "target": [0.0, 1.8, 0.0],
                        "yaw": 0.35,
                        "pitch": 0.32,
                        "distance": 30.0,
                        "ortho_height": 18.0,
                        "fov_y": 0.8,
                        "near": 0.2,
                        "far": 180.0
                    })
                    .to_string();
                    renderer
                        .set_camera(&cam)
                        .map_err(|e| format!("set_camera failed: {e}"))?;
                }
                SceneSource::FlagshipFile { .. } => {
                    let follow = engine_features::follow_camera_view(engine.world())
                        .map_err(|e| format!("follow_camera_view failed for {}: {e}", spec.id))?;
                    renderer.frame_scene(&owned_entities, follow);
                }
            }

            // 4K (3840x2160) HDR targets exceed the portable 256 MiB single-view target budget;
            // automatically switch `hdr` to `Off` at 4K so all scenes benchmark natively at 3840x2160.
            if u64::from(res.size[0]) * u64::from(res.size[1]) > 4_194_304 {
                let mut found_pipeline = false;
                for ent in &mut owned_entities {
                    if let Some(pipe) = ent.render_pipeline.as_deref_mut() {
                        pipe.hdr = engine_model::HdrMode::Off;
                        pipe.msaa = 1;
                        pipe.post.bloom.enabled = false;
                        found_pipeline = true;
                    }
                }
                if !found_pipeline && let Some(first) = owned_entities.first_mut() {
                    let pipe = engine_model::RenderPipeline {
                        hdr: engine_model::HdrMode::Off,
                        msaa: 1,
                        ..Default::default()
                    };
                    first.render_pipeline = Some(Box::new(pipe));
                }
            }

            pollster::block_on(
                renderer
                    .prepare_scene_render_pipeline(&owned_entities)
                    .map_err(|e| {
                        format!("prepare_scene_render_pipeline failed for {}: {e}", spec.id)
                    })?,
            )
            .map_err(|e| {
                format!(
                    "prepare_scene_render_pipeline await failed for {}: {e}",
                    spec.id
                )
            })?;

            let use_retained_draw = matches!(spec.source, SceneSource::Stress10kObjects);
            let world_epoch = 1000u64 + scene_idx as u64;
            if use_retained_draw {
                renderer.clear_retained_scene();
                renderer
                    .sync_retained_scene(world_epoch, &owned_entities, None)
                    .map_err(|e| format!("sync_retained_scene failed: {e}"))?;
            }

            // Warmup frames to populate pipeline caches, render bundles, Hi-Z, and double-buffered profiler.
            for _ in 0..cli.warmup_frames {
                if use_retained_draw {
                    renderer
                        .draw_retained_scene(&particles, &trails)
                        .map_err(|e| format!("warmup draw_retained_scene failed: {e}"))?;
                } else {
                    renderer
                        .draw_entities_with_trails(&owned_entities, &particles, &trails)
                        .map_err(|e| format!("warmup draw failed for {}: {e}", spec.id))?;
                }
            }
            renderer.flush_gpu_profiler_blocking();

            // Capture deterministic visual-parity checksum on the warmed canonical pose before
            // animated stress sweeps begin.
            let (pixel_checksum, non_blank) = renderer
                .capture_offscreen_checksum_unbounded()
                .map_err(|e| format!("checksum capture failed for {}: {e}", spec.id))?;

            let mut cpu_submit_samples = Vec::with_capacity(cli.measured_frames as usize);
            let mut gpu_totals = Vec::new();
            let mut gpu_cull = Vec::new();
            let mut gpu_z_prepass = Vec::new();
            let mut gpu_lighting_25d = Vec::new();
            let mut gpu_shadows = Vec::new();
            let mut gpu_opaque = Vec::new();
            let mut gpu_sky = Vec::new();
            let mut gpu_transparent = Vec::new();
            let mut gpu_post = Vec::new();
            let mut last_gpu_samples = renderer.gpu_pass_timings().samples;
            let mut latest_timings = GpuPassTimings::default();

            for frame in 0..cli.measured_frames {
                match spec.source {
                    SceneSource::Stress10kObjects => {
                        let yaw = 0.45 + (frame as f32 * 0.04).sin() * 0.25;
                        let cam = json!({
                            "projection": "perspective",
                            "target": [0.0, 1.0, 0.0],
                            "yaw": yaw,
                            "pitch": 0.36,
                            "distance": 42.0,
                            "ortho_height": 20.0,
                            "fov_y": 0.8,
                            "near": 0.2,
                            "far": 260.0
                        })
                        .to_string();
                        renderer
                            .set_camera(&cam)
                            .map_err(|e| format!("set_camera failed: {e}"))?;
                    }
                    SceneSource::Stress25dLightsPost => {
                        let phase = frame as f32 * 0.08;
                        for (idx, ent) in owned_entities.iter_mut().enumerate() {
                            if ent.light.is_some() {
                                let orbit = phase + idx as f32 * 0.21;
                                ent.translation[1] = 1.6 + (orbit.sin() * 0.75).abs();
                            }
                        }
                        let yaw = 0.35 + (phase * 0.5).sin() * 0.18;
                        let cam = json!({
                            "projection": "perspective",
                            "target": [0.0, 1.8, 0.0],
                            "yaw": yaw,
                            "pitch": 0.32,
                            "distance": 30.0,
                            "ortho_height": 18.0,
                            "fov_y": 0.8,
                            "near": 0.2,
                            "far": 180.0
                        })
                        .to_string();
                        renderer
                            .set_camera(&cam)
                            .map_err(|e| format!("set_camera failed: {e}"))?;
                    }
                    SceneSource::FlagshipFile { .. } => {}
                }

                let t0 = Instant::now();
                if use_retained_draw {
                    renderer
                        .draw_retained_scene(&particles, &trails)
                        .map_err(|e| format!("draw_retained_scene failed: {e}"))?;
                } else {
                    renderer
                        .draw_entities_with_trails(&owned_entities, &particles, &trails)
                        .map_err(|e| format!("draw failed for {}: {e}", spec.id))?;
                }
                cpu_submit_samples.push(t0.elapsed().as_secs_f64() * 1000.0);

                // Harvest newly resolved GPU timestamp samples without stalling submission timing.
                renderer.flush_gpu_profiler_blocking();
                let t = renderer.gpu_pass_timings();
                latest_timings = t;
                if t.supported && t.samples > last_gpu_samples {
                    last_gpu_samples = t.samples;
                    gpu_totals.push(f64::from(t.total_ms));
                    gpu_cull.push(f64::from(t.cull_ms));
                    gpu_z_prepass.push(f64::from(t.z_prepass_ms));
                    gpu_lighting_25d.push(f64::from(t.lighting_25d_ms));
                    gpu_shadows.push(f64::from(t.shadows_ms));
                    gpu_opaque.push(f64::from(t.opaque_ms));
                    gpu_sky.push(f64::from(t.sky_ms));
                    gpu_transparent.push(f64::from(t.transparent_ms));
                    gpu_post.push(f64::from(t.post_ms));
                }
            }

            cpu_submit_samples.sort_unstable_by(f64::total_cmp);
            let mean = |vals: &[f64]| -> f64 {
                if vals.is_empty() {
                    0.0
                } else {
                    vals.iter().sum::<f64>() / vals.len() as f64
                }
            };
            let frame_stats = renderer.gpu_frame_stats();

            results.push(SceneBenchResult {
                scene: spec.id.to_owned(),
                resolution: res.label.to_owned(),
                width: res.size[0],
                height: res.size[1],
                entities: owned_entities.len(),
                warmup_frames: cli.warmup_frames,
                measured_frames: cli.measured_frames,
                cpu_submit_p50_ms: percentile(&cpu_submit_samples, 50.0),
                cpu_submit_p95_ms: percentile(&cpu_submit_samples, 95.0),
                gpu_total_ms: mean(&gpu_totals),
                gpu_pass_timings: PassTimingsReport {
                    supported: latest_timings.supported,
                    samples: gpu_totals.len() as u64,
                    cull: mean(&gpu_cull),
                    z_prepass: mean(&gpu_z_prepass),
                    lighting_25d: mean(&gpu_lighting_25d),
                    shadows: mean(&gpu_shadows),
                    opaque: mean(&gpu_opaque),
                    sky: mean(&gpu_sky),
                    transparent: mean(&gpu_transparent),
                    post: mean(&gpu_post),
                },
                draw_calls: frame_stats.draw_calls,
                indirect_draws: frame_stats.indirect_draws,
                culled_instances: frame_stats.culled_instances,
                meshlets_drawn: frame_stats.meshlets_drawn,
                pixel_checksum,
                non_blank,
            });
        }
    }

    let report = BenchReport {
        format: "kiln.flagship_gpu_bench@1",
        profile: if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        adapter_name: adapter_info.name,
        adapter_backend: format!("{:?}", adapter_info.backend),
        adapter_kind,
        timestamp_query_supported,
        results,
    };

    let json_text =
        serde_json::to_string_pretty(&report).map_err(|e| format!("JSON serialize failed: {e}"))?;
    match &cli.json_out {
        Some(path) if path.as_os_str() != "-" => {
            fs::write(path, &json_text)
                .map_err(|e| format!("Failed writing {}: {e}", path.display()))?;
        }
        _ => {
            println!("{json_text}");
        }
    }
    Ok(())
}
