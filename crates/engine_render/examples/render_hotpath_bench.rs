//! Paired rendering benchmark: work counts are gates, timings are load-sensitive.
#[path = "support/thread_allocations.rs"]
mod allocations;
#[global_allocator]
static ALLOCATOR: allocations::Allocator = allocations::Allocator;
use engine_assets::moldpack::{PackAsset, PackBone, PackMaterial, PackMesh, PackSkin, PackSubMesh};
use engine_core::{EngineBuilder, InputState, RenderSkin};
use engine_model::instances::{InstanceRecord, InstanceTable};
use engine_render::SceneRenderer;
use glam::{Mat4, Vec3};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::PathBuf, time::Instant};

const CUBE_GLB: &[u8] = include_bytes!("../../../test-assets/instances/cube.glb");

fn id(index: usize) -> String {
    format!("e6100000-0000-4000-8000-{index:012}")
}
fn scene(program: &str, owners: usize, views: usize) -> engine_model::Scene {
    let mut entities = BTreeMap::new();
    for i in 0..if owners == 0 { 512 } else { owners } {
        let x = if owners == 0 {
            if i < 16 {
                (i % 4) as f32 * 0.3 - 0.45
            } else {
                100. + i as f32
            }
        } else {
            (i % 8) as f32 * 0.22 - 0.8
        };
        let mut components = json!({"engine.transform3d@1":{"translation":[x,(i/8%4) as f32*0.22-0.3,0],"rotation":[0,0,0,1],"scale":[1,1,1]},"engine.presentation@1":{"role":"decoration","active":true}});
        if owners == 0 {
            components["engine.shape@1"] = json!({"kind":"box","color":[0.2,0.5,0.8]});
        } else {
            components["engine.surface@1"] =
                json!({"program":program,"parameters":{"amount":i as f32/100.}});
            components["engine.particle_emitter@1"] = json!({"autoplay":true,"capacity":32,"burst":32,"lifetime_ticks":[120,120],"size":[{"time":0,"value":0.08},{"time":1,"value":0.08}],"velocity_min":[0,0,0],"velocity_max":[0,0,0],"position_min":[-0.05,-0.05,0],"position_max":[0.05,0.05,0]});
        }
        if i == 0 {
            components["engine.render_pipeline@1"] = json!({"hdr":"off","environment":{"shadows":false},"views":(0..views).map(|v|json!({"id":format!("v{v}"),"size":[64,64],"camera":{"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,"distance":4,"ortho_height":3,"fov_y":0.8,"near":0.05,"far":100},"rect":[v as f32*0.25,0,0.25,0.25]})).collect::<Vec<_>>()});
        }
        entities.insert(
            id(i + 1),
            json!({"label":format!("Owner {i}"),"parent":null,"components":components}),
        );
    }
    serde_json::from_value(
        json!({"schema_version":1,"id":id(0),"label":"Render work fixture","entities":entities}),
    )
    .unwrap()
}
fn large_world_scene() -> engine_model::Scene {
    let mut entities = BTreeMap::new();
    let shapes = ["box", "sphere", "capsule", "cylinder", "ring"];
    for i in 0..2046usize {
        let gx = i % 32;
        let gz = i / 32;
        let x = (gx as f32 - 15.5) * 4.0;
        let z = (gz as f32 - 31.5) * 4.0;
        let y = ((gx + gz) % 3) as f32 * 0.4;
        let district = (gx / 8) + (gz / 16) * 4; // 16 spatial districts (4x4)
        let shape = shapes[i % shapes.len()];
        let mut components = json!({
            "engine.transform3d@1": {
                "translation": [x, y, z],
                "rotation": [0, 0, 0, 1],
                "scale": [0.9, 0.9, 0.9]
            },
            "engine.presentation@1": { "role": "decoration", "active": true }
        });
        // Every 8th entity (256 total) shares one world-spanning opaque box batch to exercise
        // per-batch instance BVH culling; the rest form 80 spatially clustered opaque batches
        // across 16 districts x 5 shapes, plus 32 near-origin transparent meshes to exercise
        // transparent batch coalescing.
        if i % 8 == 0 {
            components["engine.shape@1"] = json!({
                "kind": "box",
                "color": [0.35, 0.55, 0.75]
            });
        } else if (14..18).contains(&gx) && (28..36).contains(&gz) {
            components["engine.shape@1"] = json!({
                "kind": if i % 2 == 0 { "box" } else { "sphere" },
                "color": [0.25, 0.75, 0.85]
            });
            components["engine.material@1"] = json!({
                "color": [0.25, 0.75, 0.85],
                "roughness": 0.4,
                "metallic": 0.0,
                "alpha_mode": "blend",
                "opacity": 0.65
            });
        } else {
            let color = [
                0.2 + (district % 4) as f32 * 0.18,
                0.35 + (i % 5) as f32 * 0.1,
                0.7 - (district / 4) as f32 * 0.12,
            ];
            components["engine.shape@1"] = json!({
                "kind": shape,
                "color": color
            });
            components["engine.material@1"] = json!({
                "color": color,
                "roughness": 0.65,
                "metallic": 0.1,
                "emissive": [district as f32 * 0.015, 0.0, 0.0]
            });
        }
        if i == 0 {
            components["engine.render_pipeline@1"] = json!({
                "hdr": "off",
                "environment": {
                    "light_direction": [0.55, 0.8, 0.25],
                    "light_color": [3.5, 3.4, 3.2],
                    "ambient": [0.18, 0.2, 0.24],
                    "fog_density": 0.0,
                    "shadows": true,
                    "shadow": {
                        "bounds": { "center": [0.0, 0.0, 0.0], "radius": 40.0 },
                        "map_size": 512,
                        "snap": true,
                        "cascades": 2,
                        "cascade_split": 0.25,
                        "cascade_blend": 0.1
                    }
                },
                "views": [
                    {
                        "id": "v0",
                        "size": [64, 64],
                        "camera": {
                            "projection": "perspective",
                            "target": [0.0, 0.0, 0.0],
                            "yaw": -0.6,
                            "pitch": 0.5,
                            "distance": 18.0,
                            "ortho_height": 12.0,
                            "fov_y": 0.8,
                            "near": 0.1,
                            "far": 120.0
                        },
                        "rect": [0.0, 0.0, 0.25, 0.25]
                    },
                    {
                        "id": "v1",
                        "size": [64, 64],
                        "camera": {
                            "projection": "perspective",
                            "target": [20.0, 0.0, -20.0],
                            "yaw": 0.7,
                            "pitch": 0.45,
                            "distance": 20.0,
                            "ortho_height": 12.0,
                            "fov_y": 0.8,
                            "near": 0.1,
                            "far": 120.0
                        },
                        "rect": [0.25, 0.0, 0.25, 0.25]
                    }
                ]
            });
        }
        entities.insert(
            id(i + 1),
            json!({"label": format!("World {i}"), "parent": null, "components": components}),
        );
    }
    // 6-face point light + 1-face spot light (7 local shadow faces) -> 2,048 entities total.
    entities.insert(
        id(2047),
        json!({
            "label": "PointLight",
            "parent": null,
            "components": {
                "engine.transform3d@1": { "translation": [0.0, 4.0, 0.0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1] },
                "engine.presentation@1": { "role": "object", "active": true },
                "engine.light@1": {
                    "kind": "point",
                    "color": [1.0, 0.95, 0.88],
                    "intensity": 80.0,
                    "range": 22.0,
                    "cast_shadows": true
                }
            }
        }),
    );
    entities.insert(
        id(2048),
        json!({
            "label": "SpotLight",
            "parent": null,
            "components": {
                "engine.transform3d@1": {
                    "translation": [4.0, 7.0, 4.0],
                    "rotation": [-std::f32::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f32::consts::FRAC_1_SQRT_2],
                    "scale": [1, 1, 1]
                },
                "engine.presentation@1": { "role": "object", "active": true },
                "engine.light@1": {
                    "kind": "spot",
                    "color": [0.9, 0.95, 1.0],
                    "intensity": 110.0,
                    "range": 26.0,
                    "inner_cone": 0.35,
                    "outer_cone": 0.75,
                    "cast_shadows": true
                }
            }
        }),
    );
    serde_json::from_value(json!({
        "schema_version": 1,
        "id": id(0),
        "label": "Large world 2048 fixture",
        "entities": entities
    }))
    .unwrap()
}

fn large_instanced_8192_table() -> Vec<u8> {
    let mut records = Vec::with_capacity(8_192);
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for i in 0..8_192usize {
        let gx = i % 64;
        let gz = i / 64;
        let x = (gx as f32 - 31.5) * 3.0;
        let z = (gz as f32 - 63.5) * 3.0;
        let y = ((gx.wrapping_mul(3) + gz.wrapping_mul(5)) % 7) as f32 * 0.25;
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

fn large_instanced_8192_scene(mesh_hash: &str, table_hash: &str) -> engine_model::Scene {
    let mut entities = BTreeMap::new();
    entities.insert(
        id(1),
        json!({
            "label": "InstancedField8192",
            "parent": null,
            "components": {
                "engine.transform3d@1": {
                    "translation": [0.0, 0.0, 0.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                    "scale": [1.0, 1.0, 1.0]
                },
                "engine.presentation@1": { "role": "decoration", "active": true },
                "engine.material@1": {
                    "color": [0.32, 0.62, 0.84],
                    "roughness": 0.55,
                    "metallic": 0.1
                },
                "engine.instance_set@1": {
                    "table": table_hash,
                    "mesh": mesh_hash,
                    "mesh_node": 0,
                    "visible": [0, 8192],
                    "shadows": "none"
                },
                "engine.render_pipeline@1": {
                    "hdr": "off",
                    "environment": {
                        "light_direction": [0.55, 0.8, 0.25],
                        "light_color": [3.5, 3.4, 3.2],
                        "ambient": [0.22, 0.25, 0.3],
                        "fog_density": 0.0,
                        "shadows": false
                    },
                    "views": []
                }
            }
        }),
    );
    // Add 32 static landmark boxes across 8 materials to exercise mixed direct + indirect
    // RenderBundle caching alongside the 8,192-instance GPU-culled set.
    for i in 0..32usize {
        let gx = i % 8;
        let gz = i / 8;
        let x = (gx as f32 - 3.5) * 4.5;
        let z = (gz as f32 - 1.5) * 4.5;
        let color = [0.75 - gx as f32 * 0.06, 0.35 + gz as f32 * 0.12, 0.4];
        entities.insert(
            id(i + 2),
            json!({
                "label": format!("Landmark {i}"),
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [x, 1.5, z],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.1, 1.6, 1.1]
                    },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": color },
                    "engine.material@1": {
                        "color": color,
                        "roughness": 0.6,
                        "metallic": 0.05
                    }
                }
            }),
        );
    }
    serde_json::from_value(json!({
        "schema_version": 1,
        "id": id(0),
        "label": "Large instanced 8192 fixture",
        "entities": entities
    }))
    .unwrap()
}

fn shadowed_instanced_8192_scene(mesh_hash: &str, table_hash: &str) -> engine_model::Scene {
    let mut entities = BTreeMap::new();
    entities.insert(
        id(1),
        json!({
            "label": "ShadowedInstancedField8192",
            "parent": null,
            "components": {
                "engine.transform3d@1": {
                    "translation": [0.0, 0.0, 0.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                    "scale": [1.0, 1.0, 1.0]
                },
                "engine.presentation@1": { "role": "decoration", "active": true },
                "engine.material@1": {
                    "color": [0.32, 0.62, 0.84],
                    "roughness": 0.55,
                    "metallic": 0.1
                },
                "engine.instance_set@1": {
                    "table": table_hash,
                    "mesh": mesh_hash,
                    "mesh_node": 0,
                    "visible": [0, 8192],
                    "shadows": "cast"
                },
                "engine.render_pipeline@1": {
                    "hdr": "off",
                    "environment": {
                        "light_direction": [0.55, 0.8, 0.25],
                        "light_color": [3.5, 3.4, 3.2],
                        "ambient": [0.18, 0.2, 0.24],
                        "fog_density": 0.0,
                        "shadows": true,
                        "shadow": {
                            "bounds": { "center": [0.0, 0.0, 0.0], "radius": 40.0 },
                            "map_size": 512,
                            "snap": true,
                            "cascades": 2,
                            "cascade_split": 0.25,
                            "cascade_blend": 0.1
                        }
                    },
                    "views": []
                }
            }
        }),
    );
    // Ground plane receiving directional cascade + local point/spot shadows.
    entities.insert(
        id(2),
        json!({
            "label": "ShadowGround",
            "parent": null,
            "components": {
                "engine.transform3d@1": {
                    "translation": [0.0, -0.75, 0.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                    "scale": [80.0, 0.5, 80.0]
                },
                "engine.presentation@1": { "role": "decoration", "active": true },
                "engine.shape@1": { "kind": "box", "color": [0.52, 0.54, 0.58] },
                "engine.material@1": {
                    "color": [0.52, 0.54, 0.58],
                    "roughness": 0.85,
                    "metallic": 0.0
                }
            }
        }),
    );
    // 32 static landmark casters across 8 materials alongside the 8,192-instance shadow set.
    for i in 0..32usize {
        let gx = i % 8;
        let gz = i / 8;
        let x = (gx as f32 - 3.5) * 4.5;
        let z = (gz as f32 - 1.5) * 4.5;
        let color = [0.75 - gx as f32 * 0.06, 0.35 + gz as f32 * 0.12, 0.4];
        entities.insert(
            id(i + 3),
            json!({
                "label": format!("ShadowLandmark {i}"),
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": [x, 1.5, z],
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.1, 1.6, 1.1]
                    },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.shape@1": { "kind": "box", "color": color },
                    "engine.material@1": {
                        "color": color,
                        "roughness": 0.6,
                        "metallic": 0.05
                    }
                }
            }),
        );
    }
    // 6-face point light + 1-face spot light (7 local shadow faces + 2 directional cascades = 9 shadow frustums).
    entities.insert(
        id(35),
        json!({
            "label": "ShadowPointLight",
            "parent": null,
            "components": {
                "engine.transform3d@1": { "translation": [0.0, 5.0, 0.0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1] },
                "engine.presentation@1": { "role": "object", "active": true },
                "engine.light@1": {
                    "kind": "point",
                    "color": [1.0, 0.94, 0.86],
                    "intensity": 110.0,
                    "range": 24.0,
                    "cast_shadows": true
                }
            }
        }),
    );
    entities.insert(
        id(36),
        json!({
            "label": "ShadowSpotLight",
            "parent": null,
            "components": {
                "engine.transform3d@1": {
                    "translation": [6.0, 8.0, 6.0],
                    "rotation": [-std::f32::consts::FRAC_1_SQRT_2, 0.0, 0.0, std::f32::consts::FRAC_1_SQRT_2],
                    "scale": [1, 1, 1]
                },
                "engine.presentation@1": { "role": "object", "active": true },
                "engine.light@1": {
                    "kind": "spot",
                    "color": [0.9, 0.96, 1.0],
                    "intensity": 140.0,
                    "range": 28.0,
                    "inner_cone": 0.35,
                    "outer_cone": 0.78,
                    "cast_shadows": true
                }
            }
        }),
    );
    serde_json::from_value(json!({
        "schema_version": 1,
        "id": id(0),
        "label": "Shadowed instanced 8192 fixture",
        "entities": entities
    }))
    .unwrap()
}

fn make_lod_pack_asset(name: &str, half_w: f32, height: f32, pyramid: bool) -> PackAsset {
    let (positions, normals, indices, bounds) = if pyramid {
        (
            vec![
                [-half_w, 0.0, -half_w],
                [half_w, 0.0, -half_w],
                [half_w, 0.0, half_w],
                [-half_w, 0.0, half_w],
                [0.0, height, 0.0],
            ],
            vec![
                [0.0, -1.0, 0.0],
                [0.0, -1.0, 0.0],
                [0.0, -1.0, 0.0],
                [0.0, -1.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            vec![0, 1, 4, 1, 2, 4, 2, 3, 4, 3, 0, 4, 0, 2, 1, 0, 3, 2],
            ([-half_w, 0.0, -half_w], [half_w, height, half_w]),
        )
    } else {
        (
            vec![
                [-half_w, 0.0, -half_w],
                [half_w, 0.0, -half_w],
                [half_w, height, -half_w],
                [-half_w, height, -half_w],
                [-half_w, 0.0, half_w],
                [half_w, 0.0, half_w],
                [half_w, height, half_w],
                [-half_w, height, half_w],
            ],
            vec![[0.0, 1.0, 0.0]; 8],
            vec![
                0, 1, 2, 0, 2, 3, 4, 6, 5, 4, 7, 6, 0, 4, 5, 0, 5, 1, 2, 6, 7, 2, 7, 3, 0, 3, 7, 0,
                7, 4, 1, 5, 6, 1, 6, 2,
            ],
            ([-half_w, 0.0, -half_w], [half_w, height, half_w]),
        )
    };
    let vcount = positions.len();
    let icount = indices.len() as u32;
    PackAsset {
        name: name.into(),
        materials: vec![PackMaterial {
            name: Some("bench_lod_mat".into()),
            base_color: [0.34, 0.66, 0.48, 1.0],
            metallic: 0.08,
            roughness: 0.58,
            ..PackMaterial::default()
        }],
        textures: Vec::new(),
        lods: vec![PackMesh {
            name: format!("{name}_mesh"),
            lod_level: 0,
            positions,
            normals,
            uvs: vec![[0.0, 0.0]; vcount],
            tangents: vec![[1.0, 0.0, 0.0, 1.0]; vcount],
            colors: Vec::new(),
            indices,
            submeshes: vec![PackSubMesh {
                material_index: 0,
                material_slot: 0,
                index_offset: 0,
                index_count: icount,
            }],
            bounds,
            max_distance_error: 0.0,
            max_normal_error_deg: 0.0,
        }],
        colliders: Vec::new(),
        skin: None,
    }
}

fn multi_batch_lod_8192_tables() -> Vec<(String, Vec<u8>)> {
    // 8 spatial chunks x 1,024 instances = 8,192 instances across [-96, +96] x [-96, +96].
    let mut out = Vec::with_capacity(8);
    for chunk in 0..8usize {
        let cx = (chunk % 4) as f32 * 48.0 - 72.0;
        let cz = (chunk / 4) as f32 * 96.0 - 48.0;
        let mut records = Vec::with_capacity(1_024);
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for i in 0..1_024usize {
            let gx = i % 32;
            let gz = i / 32;
            let pos = [
                cx + (gx as f32 - 15.5) * 1.45,
                ((gx.wrapping_mul(3) + gz.wrapping_mul(7)) % 5) as f32 * 0.15,
                cz + (gz as f32 - 15.5) * 2.9,
            ];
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
        let bytes = InstanceTable { min, max, records }.encode().unwrap();
        let hash = format!("{:x}", Sha256::digest(&bytes));
        out.push((hash, bytes));
    }
    out
}

fn multi_batch_lod_8192_scene(
    lod_hashes: &[String; 3],
    chunk_table_hashes: &[String],
) -> engine_model::Scene {
    let mut entities = BTreeMap::new();
    for (chunk, table_hash) in chunk_table_hashes.iter().enumerate() {
        let mut components = json!({
            "engine.transform3d@1": {
                "translation": [0.0, 0.0, 0.0],
                "rotation": [0.0, 0.0, 0.0, 1.0],
                "scale": [1.0, 1.0, 1.0]
            },
            "engine.presentation@1": { "role": "decoration", "active": true },
            "engine.material@1": {
                "color": [0.34, 0.66, 0.48],
                "roughness": 0.58,
                "metallic": 0.08
            },
            "engine.mesh@1": { "asset": lod_hashes[2], "node_index": 0 },
            "engine.mesh_lod@1": {
                "levels": [
                    { "asset": lod_hashes[0], "node_index": 0, "min_distance": 0.0 },
                    { "asset": lod_hashes[1], "node_index": 0, "min_distance": 28.0 },
                    { "asset": lod_hashes[2], "node_index": 0, "min_distance": 62.0 }
                ],
                "transition": 0.0
            },
            "engine.instance_set@1": {
                "table": table_hash,
                "mesh": lod_hashes[0],
                "mesh_node": 0,
                "visible": [0, 1024],
                "shadows": "none"
            }
        });
        if chunk == 0 {
            components["engine.render_pipeline@1"] = json!({
                "hdr": "off",
                "environment": {
                    "light_direction": [0.55, 0.8, 0.25],
                    "light_color": [3.5, 3.4, 3.2],
                    "ambient": [0.22, 0.25, 0.3],
                    "fog_density": 0.0,
                    "shadows": false
                },
                "views": []
            });
        }
        entities.insert(
            id(chunk + 1),
            json!({
                "label": format!("MultiBatchLodChunk {chunk}"),
                "parent": null,
                "components": components
            }),
        );
    }
    serde_json::from_value(json!({
        "schema_version": 1,
        "id": id(0),
        "label": "Multi-batch MDI + GPU LOD 8192 fixture",
        "entities": entities
    }))
    .unwrap()
}

fn make_skinned_character_pack_asset(name: &str, joint_count: usize) -> PackAsset {
    let rings = joint_count;
    let segments = 8usize;
    let height = 2.0f32;
    let radius = 0.28f32;
    let mut positions = Vec::with_capacity(rings * segments);
    let mut normals = Vec::with_capacity(rings * segments);
    let mut uvs = Vec::with_capacity(rings * segments);
    let mut tangents = Vec::with_capacity(rings * segments);
    let mut joints = Vec::with_capacity(rings * segments);
    let mut weights = Vec::with_capacity(rings * segments);
    for r in 0..rings {
        let t = r as f32 / (rings.saturating_sub(1).max(1)) as f32;
        let y = t * height;
        let j0 = r.min(joint_count - 1) as u16;
        let j1 = (r + 1).min(joint_count - 1) as u16;
        let j2 = r.saturating_sub(1) as u16;
        let j3 = (r + 2).min(joint_count - 1) as u16;
        let (w0, w1, w2, w3) = if r == 0 || r + 1 == rings {
            (1.0, 0.0, 0.0, 0.0)
        } else {
            (0.55, 0.25, 0.15, 0.05)
        };
        for s in 0..segments {
            let angle = s as f32 * (std::f32::consts::TAU / segments as f32);
            let (sin_a, cos_a) = (angle.sin(), angle.cos());
            positions.push([cos_a * radius, y, sin_a * radius]);
            normals.push([cos_a, 0.0, sin_a]);
            uvs.push([s as f32 / segments as f32, t]);
            tangents.push([-sin_a, 0.0, cos_a, 1.0]);
            joints.push([j0, j1, j2, j3]);
            weights.push([w0, w1, w2, w3]);
        }
    }
    let mut indices = Vec::with_capacity((rings - 1) * segments * 6);
    for r in 0..(rings - 1) {
        let row0 = (r * segments) as u32;
        let row1 = ((r + 1) * segments) as u32;
        for s in 0..segments {
            let next = ((s + 1) % segments) as u32;
            let s = s as u32;
            indices.extend_from_slice(&[
                row0 + s,
                row1 + s,
                row1 + next,
                row0 + s,
                row1 + next,
                row0 + next,
            ]);
        }
    }
    let mut bones = Vec::with_capacity(joint_count);
    for i in 0..joint_count {
        let step_y = height / (joint_count.saturating_sub(1).max(1)) as f32;
        let rest_y = if i == 0 { 0.0 } else { step_y };
        let world_y = i as f32 * step_y;
        bones.push(PackBone {
            index: i as u32,
            name: format!("bone_{i}"),
            parent: if i == 0 { None } else { Some((i - 1) as u32) },
            rest_translation: [0.0, rest_y, 0.0],
            rest_rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            inverse_bind_matrix: Mat4::from_translation(Vec3::new(0.0, -world_y, 0.0))
                .to_cols_array(),
        });
    }
    let icount = indices.len() as u32;
    PackAsset {
        name: name.into(),
        materials: vec![PackMaterial {
            name: Some("bench_skinned_mat".into()),
            base_color: [0.72, 0.48, 0.34, 1.0],
            metallic: 0.08,
            roughness: 0.55,
            ..PackMaterial::default()
        }],
        textures: Vec::new(),
        lods: vec![PackMesh {
            name: format!("{name}_mesh"),
            lod_level: 0,
            positions,
            normals,
            uvs,
            tangents,
            colors: Vec::new(),
            indices,
            submeshes: vec![PackSubMesh {
                material_index: 0,
                material_slot: 0,
                index_offset: 0,
                index_count: icount,
            }],
            bounds: ([-radius, 0.0, -radius], [radius, height, radius]),
            max_distance_error: 0.0,
            max_normal_error_deg: 0.0,
        }],
        colliders: Vec::new(),
        skin: Some(PackSkin {
            bones,
            joints,
            weights,
            morph_targets: Vec::new(),
            clips: Vec::new(),
            ragdoll_capsules: Vec::new(),
            sockets: Vec::new(),
        }),
    }
}

fn skinned_crowd_pose(
    entity_pos: [f32; 3],
    joint_count: usize,
    phase: f32,
    out: &mut Vec<[[f32; 4]; 4]>,
) {
    out.clear();
    let step_y = 2.0f32 / (joint_count.saturating_sub(1).max(1)) as f32;
    let mut cur = Mat4::from_translation(Vec3::from_array(entity_pos));
    for j in 0..joint_count {
        let local_y = if j == 0 { 0.0 } else { step_y };
        let sway = (phase + j as f32 * 0.14).sin() * 0.045;
        let twist = (phase * 0.7 + j as f32 * 0.1).cos() * 0.03;
        cur *= Mat4::from_translation(Vec3::new(0.0, local_y, 0.0))
            * Mat4::from_rotation_z(sway)
            * Mat4::from_rotation_y(twist);
        out.push(cur.to_cols_array_2d());
    }
}

fn skinned_crowd_64_scene(mesh_hash: &str) -> engine_model::Scene {
    let mut entities = BTreeMap::new();
    // Ground plane receiving directional shadows from visible skinned characters.
    entities.insert(
        id(1),
        json!({
            "label": "CrowdGround",
            "parent": null,
            "components": {
                "engine.transform3d@1": {
                    "translation": [0.0, -0.25, 0.0],
                    "rotation": [0.0, 0.0, 0.0, 1.0],
                    "scale": [36.0, 0.5, 36.0]
                },
                "engine.presentation@1": { "role": "decoration", "active": true },
                "engine.shape@1": { "kind": "box", "color": [0.46, 0.49, 0.54] },
                "engine.material@1": {
                    "color": [0.46, 0.49, 0.54],
                    "roughness": 0.85,
                    "metallic": 0.0
                },
                "engine.render_pipeline@1": {
                    "hdr": "off",
                    "environment": {
                        "light_direction": [0.55, 0.8, 0.25],
                        "light_color": [3.5, 3.4, 3.2],
                        "ambient": [0.22, 0.25, 0.3],
                        "fog_density": 0.0,
                        "shadows": true,
                        "shadow": {
                            "bounds": { "center": [0.0, 1.0, 0.0], "radius": 18.0 },
                            "map_size": 512,
                            "snap": true,
                            "cascades": 1
                        }
                    },
                    "views": []
                }
            }
        }),
    );
    // 64 skinned characters:
    // - 0..24:  visible + animated (in main camera & shadow frustum)
    // - 24..40: visible + idle (pose-unchanged across frames)
    // - 40..52: off-screen + animated (outside camera & shadow frustums)
    // - 52..64: off-screen + idle (outside camera & shadow frustums)
    for i in 0..64usize {
        let pos = if i < 24 {
            let gx = i % 6;
            let gz = i / 6;
            [(gx as f32 - 2.5) * 1.9, 0.0, (gz as f32 - 2.5) * 1.9]
        } else if i < 40 {
            let k = i - 24;
            let gx = k % 4;
            let gz = k / 4;
            [(gx as f32 - 1.5) * 2.1, 0.0, 3.5 + gz as f32 * 1.8]
        } else {
            let k = i - 40;
            [
                120.0 + (k % 6) as f32 * 3.0,
                0.0,
                120.0 + (k / 6) as f32 * 3.0,
            ]
        };
        entities.insert(
            id(i + 2),
            json!({
                "label": format!("SkinnedActor {i}"),
                "parent": null,
                "components": {
                    "engine.transform3d@1": {
                        "translation": pos,
                        "rotation": [0.0, 0.0, 0.0, 1.0],
                        "scale": [1.0, 1.0, 1.0]
                    },
                    "engine.presentation@1": { "role": "decoration", "active": true },
                    "engine.mesh@1": { "asset": mesh_hash, "node_index": 0 }
                }
            }),
        );
    }
    serde_json::from_value(json!({
        "schema_version": 1,
        "id": id(0),
        "label": "Skinned crowd 64 fixture",
        "entities": entities
    }))
    .unwrap()
}

fn main() -> Result<(), String> {
    let output = PathBuf::from(std::env::args().nth(1).ok_or("Pass a fresh report path")?);
    if output.exists() {
        return Err("Report exists".into());
    }
    let disable_gpu_opt = std::env::var("KILN_BENCH_DISABLE_GPU_OPT")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let disable_shadow_cache = std::env::var("KILN_BENCH_DISABLE_SHADOW_CACHE")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let source=json!({"format":"engine-material-program","version":1,"parameters":{"amount":{"type":"float","default":0}},"source":"fn material_effect(input: MaterialInput) -> MaterialOutput { var output=material_default(input); output.base_color=vec4<f32>(param_amount(),0.2,1.-param_amount(),0.8); return output; }"}).to_string();
    let program = format!("{:x}", Sha256::digest(source.as_bytes()));
    let cube_hash = format!("{:x}", Sha256::digest(CUBE_GLB));
    let table_bytes = large_instanced_8192_table();
    let table_hash = format!("{:x}", Sha256::digest(&table_bytes));
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([96, 96]))?;
    if disable_gpu_opt {
        renderer.set_render_bundles_enabled(false);
        renderer.set_gpu_culling_enabled(false);
        renderer.set_multi_draw_indirect_enabled(false);
    }
    if disable_shadow_cache {
        renderer.set_shadow_cache_enabled(false);
    }
    pollster::block_on(renderer.import_material_program(&program, source.as_bytes())?)?;
    renderer.import_glb(&cube_hash, CUBE_GLB)?;
    renderer.import_instance_table(&table_hash, &table_bytes)?;
    let lod_hashes = [
        format!("{:064x}", 0xD100_u64),
        format!("{:064x}", 0xD101_u64),
        format!("{:064x}", 0xD102_u64),
    ];
    renderer.import_moldpack_asset(
        &lod_hashes[0],
        &make_lod_pack_asset("bench_lod0", 0.45, 2.0, false),
        0,
        &[],
    )?;
    renderer.import_moldpack_asset(
        &lod_hashes[1],
        &make_lod_pack_asset("bench_lod1", 0.62, 1.1, false),
        0,
        &[],
    )?;
    renderer.import_moldpack_asset(
        &lod_hashes[2],
        &make_lod_pack_asset("bench_lod2", 0.80, 0.75, true),
        0,
        &[],
    )?;
    let lod_chunk_tables = multi_batch_lod_8192_tables();
    let lod_chunk_hashes: Vec<String> = lod_chunk_tables.iter().map(|(h, _)| h.clone()).collect();
    for (hash, bytes) in &lod_chunk_tables {
        renderer.import_instance_table(hash, bytes)?;
    }
    let skinned_hash = format!("{:064x}", 0x5C1D_0024_u64);
    const SKINNED_CROWD_JOINTS: usize = 24;
    renderer.import_moldpack_asset(
        &skinned_hash,
        &make_skinned_character_pack_asset("bench_skinned_24", SKINNED_CROWD_JOINTS),
        0,
        &[],
    )?;
    let ortho_camera = json!({"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,"distance":4,"ortho_height":3,"fov_y":0.8,"near":0.05,"far":100}).to_string();
    let large_camera = json!({"projection":"perspective","target":[0,0,0],"yaw":0.5,"pitch":0.45,"distance":18,"ortho_height":12,"fov_y":0.8,"near":0.1,"far":120}).to_string();
    let skinned_camera = json!({"projection":"perspective","target":[0,1,1],"yaw":0.25,"pitch":0.38,"distance":18,"ortho_height":12,"fov_y":0.8,"near":0.1,"far":60}).to_string();
    let instanced_camera = |yaw: f32| {
        json!({"projection":"perspective","target":[0,0,0],"yaw":yaw,"pitch":0.42,"distance":26,"ortho_height":12,"fov_y":0.8,"near":0.1,"far":90}).to_string()
    };
    let mut cases = Vec::new();
    #[derive(Clone, Copy)]
    enum FixtureKind {
        Standard { owners: usize },
        LargeWorld2048,
        LargeInstanced8192,
        ShadowedInstanced8192,
        MultiBatchLod8192,
        SkinnedCrowd64,
    }
    for (name, kind, views, animated) in [
        (
            "culled_scene",
            FixtureKind::Standard { owners: 0 },
            0,
            false,
        ),
        (
            "static_effects",
            FixtureKind::Standard { owners: 32 },
            0,
            false,
        ),
        (
            "animated_effects",
            FixtureKind::Standard { owners: 32 },
            0,
            true,
        ),
        (
            "animated_multiview",
            FixtureKind::Standard { owners: 32 },
            2,
            true,
        ),
        ("large_world_2048", FixtureKind::LargeWorld2048, 2, false),
        (
            "large_instanced_8192",
            FixtureKind::LargeInstanced8192,
            0,
            false,
        ),
        (
            "shadowed_instanced_8192",
            FixtureKind::ShadowedInstanced8192,
            0,
            false,
        ),
        (
            "multi_batch_lod_8192",
            FixtureKind::MultiBatchLod8192,
            0,
            false,
        ),
        ("skinned_crowd_64", FixtureKind::SkinnedCrowd64, 0, true),
    ] {
        match kind {
            FixtureKind::Standard { .. } => renderer.set_camera(&ortho_camera)?,
            FixtureKind::LargeWorld2048 => renderer.set_camera(&large_camera)?,
            FixtureKind::SkinnedCrowd64 => renderer.set_camera(&skinned_camera)?,
            FixtureKind::LargeInstanced8192
            | FixtureKind::ShadowedInstanced8192
            | FixtureKind::MultiBatchLod8192 => {
                renderer.set_camera(&instanced_camera(0.4))?;
            }
        }
        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        let built_scene = match kind {
            FixtureKind::Standard { owners } => scene(&program, owners, views),
            FixtureKind::LargeWorld2048 => large_world_scene(),
            FixtureKind::LargeInstanced8192 => large_instanced_8192_scene(&cube_hash, &table_hash),
            FixtureKind::ShadowedInstanced8192 => {
                shadowed_instanced_8192_scene(&cube_hash, &table_hash)
            }
            FixtureKind::MultiBatchLod8192 => {
                multi_batch_lod_8192_scene(&lod_hashes, &lod_chunk_hashes)
            }
            FixtureKind::SkinnedCrowd64 => skinned_crowd_64_scene(&skinned_hash),
        };
        let mut engine = builder.build(built_scene, 17)?;
        engine.advance(1, InputState::default())?;
        let checkpoint = serde_json::to_vec(&engine.checkpoint()?).unwrap();
        // Borrow `engine.presentation_ref()` directly with zero copying on non-mutating fixtures;
        // clone only for synthetic per-frame mutation cases (animated surface params / moving sun).
        let needs_entity_mutation = animated || matches!(kind, FixtureKind::ShadowedInstanced8192);
        let mut owned_entities = needs_entity_mutation.then(|| engine.presentation_ref().to_vec());
        if matches!(kind, FixtureKind::SkinnedCrowd64)
            && let Some(entities) = owned_entities.as_mut()
        {
            let mut actor_idx = 0usize;
            for entity in entities.iter_mut() {
                if entity.mesh_id.as_deref() == Some(skinned_hash.as_str()) {
                    let mut mats = Vec::with_capacity(SKINNED_CROWD_JOINTS);
                    skinned_crowd_pose(
                        entity.translation,
                        SKINNED_CROWD_JOINTS,
                        actor_idx as f32 * 0.27,
                        &mut mats,
                    );
                    entity.skin = Some(Box::new(RenderSkin {
                        skin_index: 0,
                        joint_world_matrices: mats,
                    }));
                    actor_idx += 1;
                }
            }
        }
        let particles = engine_features::extract_particles(engine.world())?;
        {
            let slice = owned_entities
                .as_deref()
                .unwrap_or_else(|| engine.presentation_ref());
            pollster::block_on(renderer.prepare_scene_render_pipeline(slice)?)?;
            for _ in 0..3 {
                renderer.draw_entities(slice, &particles)?;
                renderer.capture_rgba()?;
            }
        }
        let before: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        let mut samples = Vec::new();
        let mut pixels = Vec::new();
        for frame in 0..24 {
            if matches!(kind, FixtureKind::SkinnedCrowd64)
                && let Some(entities) = owned_entities.as_mut()
            {
                let mut actor_idx = 0usize;
                for entity in entities.iter_mut() {
                    if entity.mesh_id.as_deref() == Some(skinned_hash.as_str()) {
                        // Animate visible actors 0..24 and off-screen actors 40..52 every frame;
                        // hold visible actors 24..40 and off-screen actors 52..64 idle.
                        let is_animated = actor_idx < 24 || (40..52).contains(&actor_idx);
                        if is_animated && let Some(skin) = entity.skin.as_deref_mut() {
                            skinned_crowd_pose(
                                entity.translation,
                                SKINNED_CROWD_JOINTS,
                                actor_idx as f32 * 0.27 + (frame + 1) as f32 * 0.19,
                                &mut skin.joint_world_matrices,
                            );
                        }
                        actor_idx += 1;
                    }
                }
            } else if animated && let Some(entities) = owned_entities.as_mut() {
                for (index, entity) in entities.iter_mut().enumerate() {
                    if let Some(surface) = entity.surface.as_mut() {
                        surface.parameters.insert(
                            "amount".into(),
                            json!(0.02 + index as f32 * 0.007 + frame as f32 * 0.013),
                        );
                    }
                }
            }
            if matches!(
                kind,
                FixtureKind::LargeInstanced8192 | FixtureKind::MultiBatchLod8192
            ) {
                // First 12 frames sweep camera across the 8,192-instance field; last 12 hold static.
                let yaw = if frame < 12 {
                    0.4 + frame as f32 * 0.09
                } else {
                    0.4 + 11.0 * 0.09
                };
                renderer.set_camera(&instanced_camera(yaw))?;
            } else if matches!(kind, FixtureKind::ShadowedInstanced8192) {
                // Frames 0..8: sweep camera with static lights (shadow bundles hit + shadow cull skipped).
                // Frames 8..16: rotate directional sun with static camera (live shadow GPU cull + cascade rebuild).
                // Frames 16..24: static camera + static lights (100% camera & shadow bundle hits).
                if frame < 8 {
                    let yaw = 0.4 + frame as f32 * 0.11;
                    renderer.set_camera(&instanced_camera(yaw))?;
                } else if frame < 16 {
                    let angle = (frame - 8) as f64 * 0.12;
                    if let Some(entities) = owned_entities.as_mut()
                        && let Some(env) = entities
                            .iter_mut()
                            .find_map(|e| e.render_pipeline.as_deref_mut())
                            .and_then(|p| p.environment.as_mut())
                    {
                        env.light_direction = [
                            0.55 * angle.cos() - 0.25 * angle.sin(),
                            0.8,
                            0.55 * angle.sin() + 0.25 * angle.cos(),
                        ];
                    }
                }
            }
            let entities = owned_entities
                .as_deref()
                .unwrap_or_else(|| engine.presentation_ref());
            #[cfg(feature = "allocation-tracing")]
            engine_render::allocation_probe::reset();
            let start = Instant::now();
            let (result, calls, bytes) =
                allocations::measure(|| renderer.draw_entities(entities, &particles));
            let ms = start.elapsed().as_secs_f64() * 1000.;
            result?;
            #[cfg(feature = "allocation-tracing")]
            let sample = json!({
                "submit_ms": ms,
                "rust_allocation_calls": calls,
                "rust_requested_bytes": bytes,
                "stages": engine_render::allocation_probe::counts(),
                "preparation": engine_render::allocation_probe::preparation_counts(),
                "sorting": engine_render::allocation_probe::sorting_counts(),
            });
            #[cfg(not(feature = "allocation-tracing"))]
            let sample = json!({
                "submit_ms": ms,
                "rust_allocation_calls": calls,
                "rust_requested_bytes": bytes,
            });
            samples.push(sample);
            // Synchronize outside the timed region, both to bound queued GPU work
            // and to check every measured frame against the other executable.
            pixels.push(renderer.capture_rgba()?.pixel_sha256());
        }
        assert_eq!(
            checkpoint,
            serde_json::to_vec(&engine.checkpoint()?).unwrap()
        );
        let after: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        let work: BTreeMap<_, _> = after["render_work"]
            .as_object()
            .unwrap()
            .iter()
            .filter_map(|(key, value)| {
                value
                    .as_u64()
                    .map(|n| (key, n - before["render_work"][key].as_u64().unwrap()))
            })
            .collect();
        let bundle_delta = json!({
            "enabled": after["render_bundles"]["enabled"],
            "hits": after["render_bundles"]["hits"].as_u64().unwrap_or(0)
                - before["render_bundles"]["hits"].as_u64().unwrap_or(0),
            "misses": after["render_bundles"]["misses"].as_u64().unwrap_or(0)
                - before["render_bundles"]["misses"].as_u64().unwrap_or(0),
            "invalidations": after["render_bundles"]["invalidations"].as_u64().unwrap_or(0)
                - before["render_bundles"]["invalidations"].as_u64().unwrap_or(0),
            "shadow_hits": after["render_bundles"]["shadow_hits"].as_u64().unwrap_or(0)
                - before["render_bundles"]["shadow_hits"].as_u64().unwrap_or(0),
            "shadow_misses": after["render_bundles"]["shadow_misses"].as_u64().unwrap_or(0)
                - before["render_bundles"]["shadow_misses"].as_u64().unwrap_or(0),
            "shadow_invalidations": after["render_bundles"]["shadow_invalidations"].as_u64().unwrap_or(0)
                - before["render_bundles"]["shadow_invalidations"].as_u64().unwrap_or(0),
        });
        let gpu_cull_delta = json!({
            "supported": after["culling"]["gpu_culling_supported"],
            "active": after["culling"]["gpu_culling_active"],
            "multi_draw_indirect": after["culling"]["multi_draw_indirect"],
            "multi_draw_indirect_active": after["culling"]["multi_draw_indirect_active"],
            "mdi_draw_calls": after["culling"]["mdi_draw_calls"].as_u64().unwrap_or(0)
                - before["culling"]["mdi_draw_calls"].as_u64().unwrap_or(0),
            "mdi_coalesced_draws": after["culling"]["mdi_coalesced_draws"].as_u64().unwrap_or(0)
                - before["culling"]["mdi_coalesced_draws"].as_u64().unwrap_or(0),
            "shadow_mdi_draw_calls": after["culling"]["shadow_mdi_draw_calls"].as_u64().unwrap_or(0)
                - before["culling"]["shadow_mdi_draw_calls"].as_u64().unwrap_or(0),
            "shadow_mdi_coalesced_draws": after["culling"]["shadow_mdi_coalesced_draws"].as_u64().unwrap_or(0)
                - before["culling"]["shadow_mdi_coalesced_draws"].as_u64().unwrap_or(0),
            "gpu_lod_batches": after["culling"]["gpu_lod_batches"],
            "gpu_lod_instances": after["culling"]["gpu_lod_instances"],
            "dispatches": after["culling"]["gpu_cull_dispatches"].as_u64().unwrap_or(0)
                - before["culling"]["gpu_cull_dispatches"].as_u64().unwrap_or(0),
            "skipped_dispatches": after["culling"]["gpu_cull_skipped_dispatches"].as_u64().unwrap_or(0)
                - before["culling"]["gpu_cull_skipped_dispatches"].as_u64().unwrap_or(0),
            "indirect_draws": after["culling"]["gpu_indirect_draws"].as_u64().unwrap_or(0)
                - before["culling"]["gpu_indirect_draws"].as_u64().unwrap_or(0),
            "culled_input_instances": after["culling"]["gpu_culled_input_instances"],
            "shadow_dispatches": after["culling"]["shadow_gpu_cull_dispatches"].as_u64().unwrap_or(0)
                - before["culling"]["shadow_gpu_cull_dispatches"].as_u64().unwrap_or(0),
            "shadow_skipped_dispatches": after["culling"]["shadow_gpu_cull_skipped_dispatches"].as_u64().unwrap_or(0)
                - before["culling"]["shadow_gpu_cull_skipped_dispatches"].as_u64().unwrap_or(0),
            "shadow_indirect_draws": after["culling"]["shadow_gpu_indirect_draws"].as_u64().unwrap_or(0)
                - before["culling"]["shadow_gpu_indirect_draws"].as_u64().unwrap_or(0),
            "shadow_culled_input_instances": after["culling"]["shadow_gpu_culled_input_instances"],
        });
        let entity_count = owned_entities
            .as_deref()
            .unwrap_or_else(|| engine.presentation_ref())
            .len();
        let skinning_delta = json!({
            "last_draws": after["skinning"]["last_draws"],
            "last_vertices": after["skinning"]["last_vertices"],
            "last_palettes_uploaded": after["skinning"].get("skin_palettes_uploaded").cloned().unwrap_or(json!(0)),
            "last_palettes_skipped_unchanged": after["skinning"].get("skin_palettes_skipped_unchanged").cloned().unwrap_or(json!(0)),
            "last_palettes_skipped_culled": after["skinning"].get("skin_palettes_skipped_culled").cloned().unwrap_or(json!(0)),
            "last_bytes_uploaded": after["skinning"].get("skin_bytes_uploaded").cloned().unwrap_or(json!(0)),
            "palettes_uploaded": after["render_work"].get("skin_palettes_uploaded").and_then(Value::as_u64).unwrap_or(0)
                - before["render_work"].get("skin_palettes_uploaded").and_then(Value::as_u64).unwrap_or(0),
            "palettes_skipped_unchanged": after["render_work"].get("skin_palettes_skipped_unchanged").and_then(Value::as_u64).unwrap_or(0)
                - before["render_work"].get("skin_palettes_skipped_unchanged").and_then(Value::as_u64).unwrap_or(0),
            "palettes_skipped_culled": after["render_work"].get("skin_palettes_skipped_culled").and_then(Value::as_u64).unwrap_or(0)
                - before["render_work"].get("skin_palettes_skipped_culled").and_then(Value::as_u64).unwrap_or(0),
            "bytes_uploaded": after["render_work"].get("skin_bytes_uploaded").and_then(Value::as_u64).unwrap_or(0)
                - before["render_work"].get("skin_bytes_uploaded").and_then(Value::as_u64).unwrap_or(0),
        });
        let shadow_cache_delta = json!({
            "enabled": after["shadows"]["shadow_cache_enabled"],
            "shadow_passes_rendered": after["shadows"]["shadow_passes_rendered"].as_u64().unwrap_or(0)
                - before["shadows"]["shadow_passes_rendered"].as_u64().unwrap_or(0),
            "shadow_passes_skipped_cached": after["shadows"]["shadow_passes_skipped_cached"].as_u64().unwrap_or(0)
                - before["shadows"]["shadow_passes_skipped_cached"].as_u64().unwrap_or(0),
            "directional_cascades_rendered": after["shadows"]["directional_cascades_rendered"].as_u64().unwrap_or(0)
                - before["shadows"]["directional_cascades_rendered"].as_u64().unwrap_or(0),
            "directional_cascades_skipped_cached": after["shadows"]["directional_cascades_skipped_cached"].as_u64().unwrap_or(0)
                - before["shadows"]["directional_cascades_skipped_cached"].as_u64().unwrap_or(0),
            "local_shadow_faces_rendered": after["shadows"]["local_shadow_faces_rendered"].as_u64().unwrap_or(0)
                - before["shadows"]["local_shadow_faces_rendered"].as_u64().unwrap_or(0),
            "local_shadow_faces_skipped_cached": after["shadows"]["local_shadow_faces_skipped_cached"].as_u64().unwrap_or(0)
                - before["shadows"]["local_shadow_faces_skipped_cached"].as_u64().unwrap_or(0),
            "shadow_uniform_uploads": after["shadows"]["shadow_uniform_uploads"].as_u64().unwrap_or(0)
                - before["shadows"]["shadow_uniform_uploads"].as_u64().unwrap_or(0),
            "shadow_uniform_uploads_skipped": after["shadows"]["shadow_uniform_uploads_skipped"].as_u64().unwrap_or(0)
                - before["shadows"]["shadow_uniform_uploads_skipped"].as_u64().unwrap_or(0),
        });
        cases.push(json!({"name":name,"entities":entity_count,"particles":particles.len(),"views":views+1,"animated":animated,"samples":samples,"pixels":pixels,"checkpoint_sha256":format!("{:x}",Sha256::digest(&checkpoint)),"work":work,"culling":after["culling"],"render_bundles":bundle_delta,"gpu_cull":gpu_cull_delta,"shadow_cache":shadow_cache_delta,"skinning":skinning_delta,"render_targets_unchanged":before["render_targets"]==after["render_targets"]}));
    }
    let report = json!({"format":"engine.render-hotpaths@1","profile":if cfg!(debug_assertions){"debug"}else{"release"},"method":"96x96 warmed Metal draw CPU submission; blocking readback outside timing. Rust allocation traffic is benchmark-thread-only, not RSS or driver memory. External load is uncontrolled; compare alternating executable runs and deterministic work counts, not FPS.","cases":cases});
    std::fs::write(output, serde_json::to_vec_pretty(&report).unwrap())
        .map_err(|e| e.to_string())?;
    Ok(())
}
