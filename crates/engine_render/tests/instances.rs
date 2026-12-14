#![cfg(feature = "native")]
//! Actual offscreen GPU checks of static prefix draws and integer-clock bursts.
use engine_core::{EngineBuilder, RenderEntity};
use engine_model::instances::{InstanceBurst, InstanceTable};
use engine_render::SceneRenderer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
const MESH: &[u8] = include_bytes!("../../../test-assets/instances/cube.glb");
const TABLE: &[u8] = include_bytes!("../../../test-assets/instances/pile.instances");
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn entities() -> Vec<RenderEntity> {
    let scene = serde_json::from_str(include_str!(
        "../../../test-assets/instances/instances.scene.json"
    ))
    .unwrap();
    EngineBuilder::new().build(scene, 7).unwrap().presentation()
}
fn renderer() -> SceneRenderer {
    let mut renderer =
        pollster::block_on(SceneRenderer::create_native_offscreen([240, 180])).unwrap();
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_camera(&json!({"projection":"orthographic","target":[0,0,0],"yaw":0.5,"pitch":0.3,"distance":8,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100}).to_string()).unwrap();
    renderer.import_glb(&hash(MESH), MESH).unwrap();
    renderer.import_instance_table(&hash(TABLE), TABLE).unwrap();
    renderer
}
fn caps(renderer: &SceneRenderer) -> Value {
    serde_json::from_str(&renderer.capabilities_json()).unwrap()
}
fn capture(renderer: &SceneRenderer, name: &str) -> String {
    let frame = renderer.capture_rgba().unwrap();
    if let Some(path) = std::env::var_os("ENGINE_INSTANCE_EVIDENCE") {
        let path = std::path::PathBuf::from(path);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join(format!("{name}.png")), frame.png_bytes().unwrap()).unwrap();
        std::fs::write(
            path.join(format!("{name}.json")),
            serde_json::to_vec_pretty(&caps(renderer)).unwrap(),
        )
        .unwrap();
    }
    frame.pixel_sha256()
}

#[test]
fn static_prefix_reuses_gpu_buffer_and_matches_ordinary_meshes() {
    let mut renderer = renderer();
    let mut entities = entities();
    entities[0].instance_set.as_mut().unwrap().shadows =
        engine_model::instances::InstanceShadows::Cast;
    let unprepared_bounds: Value = serde_json::from_str(
        &renderer
            .entity_bounds_json(&entities, &entities[0].id)
            .unwrap(),
    )
    .unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let cached_bounds: Value = serde_json::from_str(
        &renderer
            .entity_bounds_json(&entities, &entities[0].id)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        unprepared_bounds, cached_bounds,
        "Bounds must not change at first GPU admission"
    );
    let mut moved = entities.clone();
    moved[0].world_matrix =
        Some(glam::Mat4::from_translation(glam::Vec3::new(20., 3., -5.)).to_cols_array_2d());
    let moved_bounds: Value =
        serde_json::from_str(&renderer.entity_bounds_json(&moved, &moved[0].id).unwrap()).unwrap();
    for (axis, delta) in [20., 3., -5.].into_iter().enumerate() {
        for edge in ["min", "max"] {
            assert!(
                (moved_bounds[edge][axis].as_f64().unwrap()
                    - cached_bounds[edge][axis].as_f64().unwrap()
                    - delta)
                    .abs()
                    < 1e-4
            );
        }
    }
    let previous_camera = renderer.camera_json();
    renderer.frame_scene(&moved, None);
    let framed: Value = serde_json::from_str(&renderer.camera_json()).unwrap();
    assert!(framed["target"][0].as_f64().unwrap() > 19.);
    renderer.set_camera(&previous_camera).unwrap();
    let full = capture(&renderer, "full");
    assert_eq!(caps(&renderer)["mesh_batches"]["instances"], 1300);
    assert_eq!(caps(&renderer)["mesh_batches"]["draw_batches"], 1);
    assert_eq!(caps(&renderer)["instance_set_uploads"], 1);
    renderer.import_instance_table(&hash(TABLE), TABLE).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    assert_eq!(caps(&renderer)["instance_set_uploads"], 1);
    entities[0].instance_set.as_mut().unwrap().visible = [0, 13];
    renderer.draw_entities(&entities, &[]).unwrap();
    let prefix = capture(&renderer, "prefix");
    assert_ne!(prefix, full);
    assert_eq!(caps(&renderer)["instance_set_uploads"], 1);
    let table = InstanceTable::decode(TABLE).unwrap();
    let reference: Vec<_> = table
        .records
        .iter()
        .take(13)
        .enumerate()
        .map(|(i, r)| {
            let mut entity = entities[0].clone();
            entity.instance_set = None;
            entity.id = format!("ordinary-{i}");
            entity.mesh_id = Some(hash(MESH));
            entity.mesh_node = Some(0);
            entity.world_matrix = Some(
                glam::Mat4::from_scale_rotation_translation(
                    glam::Vec3::splat(r.scale),
                    glam::Quat::from_array(r.rotation),
                    glam::Vec3::from_array(r.position),
                )
                .to_cols_array_2d(),
            );
            entity
        })
        .collect();
    renderer.draw_entities(&reference, &[]).unwrap();
    // Both paths select the same primitive, material, world transforms and cast policy.
    assert_eq!(capture(&renderer, "ordinary"), prefix);
    entities[0].instance_set.as_mut().unwrap().visible = [1299, 2];
    assert!(renderer.draw_entities(&entities, &[]).is_err());
}
#[test]
fn burst_capture_is_restorable_at_tick_one_hundred_million() {
    let mut renderer = renderer();
    let mut entities = entities();
    entities[0].instance_set = None;
    renderer.set_camera(&json!({"projection":"orthographic","target":[0,2,0],"yaw":0.5,"pitch":0.3,"distance":8,"ortho_height":8,"fov_y":0.8,"near":0.05,"far":100}).to_string()).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let empty = renderer.capture_rgba().unwrap().pixel_sha256();
    let source: InstanceBurst =
        serde_json::from_str(include_str!("../../../test-assets/instances/burst.json")).unwrap();
    entities[0].instance_burst = Some(Box::new(source.clone()));
    let envelope: Value = serde_json::from_str(
        &renderer
            .entity_bounds_json(&entities, &entities[0].id)
            .unwrap(),
    )
    .unwrap();
    assert!(
        envelope["max"][1].as_f64().unwrap() > 5.,
        "Shadow refit must enclose the entire flight"
    );
    for age in 0..=80 {
        for i in 0..source.bursts[0].count {
            let t = engine_model::instances::burst_transform(
                &source.bursts[0],
                &source.surface,
                i,
                age,
                0.25,
            )
            .unwrap();
            let model = glam::Mat4::from_scale_rotation_translation(
                glam::Vec3::splat(t.scale),
                glam::Quat::from_array(t.rotation),
                glam::Vec3::from_array(t.position),
            );
            for x in [-0.5, 0.5] {
                for y in [-0.5, 0.5] {
                    for z in [-0.5, 0.5] {
                        let point = model.transform_point3(glam::Vec3::new(x, y, z)).to_array();
                        for (axis, value) in point.into_iter().enumerate() {
                            assert!(
                                f64::from(value) >= envelope["min"][axis].as_f64().unwrap() - 1e-5
                                    && f64::from(value)
                                        <= envelope["max"][axis].as_f64().unwrap() + 1e-5
                            );
                        }
                    }
                }
            }
        }
    }
    renderer.set_presentation_tick(100_000_020, 0.25).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let first = capture(&renderer, "burst");
    assert_ne!(first, empty, "Burst capture must contain visible geometry");
    entities[0].instance_burst =
        Some(serde_json::from_slice(&serde_json::to_vec(&source).unwrap()).unwrap());
    renderer.draw_entities(&entities, &[]).unwrap();
    assert_eq!(first, renderer.capture_rgba().unwrap().pixel_sha256());
    let mut rebased = source;
    rebased.bursts[0].start_tick = 0;
    entities[0].instance_burst = Some(Box::new(rebased));
    renderer.set_presentation_tick(20, 0.25).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    assert_eq!(first, renderer.capture_rgba().unwrap().pixel_sha256());
    renderer.set_burst_scale(0.5).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    assert_eq!(caps(&renderer)["instance_bursts"][0]["live"], 12);
}

#[test]
fn immutable_table_reimport_is_idempotent_near_cache_budget() {
    let mut renderer = renderer();
    let record = InstanceTable::decode(TABLE).unwrap().records[0].clone();
    let mut table = InstanceTable {
        min: [-10.; 3],
        max: [10.; 3],
        records: vec![record; 65_536],
    };
    let mut last = Vec::new();
    for key in 0..12 {
        table.records[0].reveal_key = key;
        let bytes = table.encode().unwrap();
        renderer
            .import_instance_table(&hash(&bytes), &bytes)
            .unwrap();
        last = bytes;
    }
    table.records.truncate(1);
    // Active and candidate scenes may retain more than 32 distinct tables together.
    for key in 100..133 {
        table.records[0].reveal_key = key;
        let bytes = table.encode().unwrap();
        renderer
            .import_instance_table(&hash(&bytes), &bytes)
            .unwrap();
    }
    // A second reservation would exceed 32 MiB, but the same immutable ID needs none.
    renderer.import_instance_table(&hash(&last), &last).unwrap();
    assert!(
        renderer
            .has_render_asset("instance_table", &hash(&last))
            .unwrap()
    );
}

#[test]
fn instance_cache_revalidates_displacement_materials_and_mesh_lifetimes() {
    let mut renderer = renderer();
    let mut entities = entities();
    renderer.draw_entities(&entities, &[]).unwrap();
    for radius in [0.25, 1.] {
        let bytes=serde_json::to_vec(&json!({"format":"engine-material-program","version":1,"vertex":{"max_displacement":radius},"parameters":{},"source":"fn vertex_effect(input: VertexInput) -> VertexOutput { return vertex_default(input); } fn material_effect(input: MaterialInput) -> MaterialOutput { return material_default(input); }"})).unwrap();
        let id = hash(&bytes);
        pollster::block_on(renderer.import_material_program(&id, &bytes).unwrap()).unwrap();
        entities[0].surface = Some(Box::new(engine_model::SurfaceDefinition {
            program: id,
            parameters: Default::default(),
        }));
        let cached: Value = serde_json::from_str(
            &renderer
                .entity_bounds_json(&entities, &entities[0].id)
                .unwrap(),
        )
        .unwrap();
        let mut fresh = entities.clone();
        fresh[0].id = "fresh-bounds-owner".into();
        let uncached: Value =
            serde_json::from_str(&renderer.entity_bounds_json(&fresh, &fresh[0].id).unwrap())
                .unwrap();
        assert_eq!(
            cached, uncached,
            "A new surface displacement must affect bounds before redraw"
        );
        renderer.draw_entities(&entities, &[]).unwrap();
    }
    renderer.retain_render_assets(&json!({"meshes":[hash(MESH)],"textures":[],"programs":[],"instance_tables":[hash(TABLE)]}).to_string()).unwrap();
    assert!(
        renderer.draw_entities(&entities, &[]).is_err(),
        "A cache hit must report an evicted material program instead of indexing stale device state"
    );
    entities[0].surface = None;
    entities[0].material_override = true;
    entities[0].color_texture = Some("f".repeat(64));
    assert!(
        renderer.draw_entities(&entities, &[]).is_err(),
        "A cached transform buffer must not hide a missing material texture"
    );
    renderer.remove_mesh(&hash(MESH));
    assert_eq!(
        renderer.resource_bytes("instance_table", &hash(TABLE)),
        TABLE.len(),
        "Mesh eviction must release its derived static buffers"
    );
    renderer.import_glb(&hash(MESH), MESH).unwrap();
    entities[0].surface = None;
    entities[0].color_texture = None;
    entities[0].material_override = false;
    renderer.draw_entities(&entities, &[]).unwrap();
}
