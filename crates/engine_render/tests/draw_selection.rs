//! View-local borrowing preserves source order without retaining scene references.
#[path = "../examples/support/thread_allocations.rs"]
mod allocations;
#[path = "../src/renderer_selection.rs"]
mod selection;
#[global_allocator]
static ALLOCATOR: allocations::Allocator = allocations::Allocator;

#[test]
fn unchanged_sources_borrow_with_zero_allocation() {
    let source: Vec<_> = (0..1024).map(|i| format!("entity-{i}")).collect();
    let (_, calls, bytes) = allocations::measure(|| {
        for selected in [
            selection::Selection::new(&source, |_| None),
            selection::Selection::borrowed(&source),
        ] {
            let mut count = 0;
            for (index, (entity, fade)) in selected.iter().enumerate() {
                assert!(std::ptr::eq(entity, &source[index]));
                assert_eq!(fade.to_bits(), 0f32.to_bits());
                count += 1;
            }
            assert_eq!(count, source.len());
        }
    });
    assert_eq!((calls, bytes), (0, 0));
}

#[test]
fn replacements_keep_source_order_fades_and_survive_until_the_view_ends() {
    let source = vec!["first".to_owned(), "lod".into(), "last".into()];
    let selected = selection::Selection::new(&source, |item| {
        (item == "lod").then(|| vec![("near".into(), 0.25), ("far".into(), -0.25)])
    });
    let actual: Vec<_> = selected
        .iter()
        .map(|(e, fade)| (e.as_str(), fade.to_bits()))
        .collect();
    assert_eq!(
        actual,
        vec![
            ("first", 0f32.to_bits()),
            ("near", 0.25f32.to_bits()),
            ("far", (-0.25f32).to_bits()),
            ("last", 0f32.to_bits())
        ]
    );
    assert_eq!(selected.iter().count(), 4);
    drop(selected);
    // A subsequent empty or changed view cannot reuse stale membership.
    let empty: [String; 0] = [];
    assert_eq!(
        selection::Selection::new(&empty, |_| None).iter().count(),
        0
    );
    let next = selection::Selection::new(&source, |_| None);
    assert_eq!(
        next.iter().map(|(e, _)| e.as_str()).collect::<Vec<_>>(),
        ["first", "lod", "last"]
    );
}

#[cfg(feature = "native")]
#[test]
fn mixed_lod_fallback_and_two_level_fades_preserve_pixels_and_state() {
    use engine_core::EngineBuilder;
    use engine_render::SceneRenderer;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    let bytes = include_bytes!("../../../test-assets/instances/cube.glb");
    let asset = format!("{:x}", Sha256::digest(bytes));
    let id = "e7950000-0000-4000-8000-000000000001";
    let scene = json!({"schema_version":1,"id":"e7950000-0000-4000-8000-000000000000","label":"Mixed selection","entities":{
        id:{"label":"LOD","parent":null,"components":{
            "engine.transform3d@1":{"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]},
            "engine.mesh@1":{"asset":asset,"node_index":0},
            "engine.mesh_lod@1":{"levels":[{"asset":"e".repeat(64),"node_index":0,"min_distance":0},{"asset":asset,"node_index":0,"min_distance":10}],"transition":0.5}
        }},
        "e7950000-0000-4000-8000-000000000002":{"label":"Ordinary","parent":null,"components":{
            "engine.transform3d@1":{"translation":[1.5,0,0],"rotation":[0,0,0,1],"scale":[0.3,0.3,0.3]},
            "engine.shape@1":{"kind":"box","color":[0.2,0.7,0.4]}
        }}
    }});
    let engine = EngineBuilder::new()
        .build(serde_json::from_value(scene).unwrap(), 7)
        .unwrap();
    let checkpoint = engine.checkpoint().unwrap();
    let mut entities = engine.presentation();
    let mut renderer =
        pollster::block_on(SceneRenderer::create_native_offscreen([96, 96])).unwrap();
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_camera(&json!({"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100}).to_string()).unwrap();
    renderer.import_glb(&asset, bytes).unwrap();
    renderer.draw_entities(&entities, &[]).unwrap();
    let fallback = renderer.capture_rgba().unwrap().pixel_sha256();
    let caps: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["mesh_lod"]["draws"].as_array().unwrap().len(), 1);
    let lod = entities
        .iter_mut()
        .find(|e| e.id == id)
        .unwrap()
        .mesh_lod
        .as_mut()
        .unwrap();
    lod.levels[0].asset = asset.clone();
    renderer.draw_entities(&entities, &[]).unwrap();
    let caps: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    let draws = caps["mesh_lod"]["draws"].as_array().unwrap();
    assert_eq!(draws.len(), 2);
    assert!(draws[0]["fade"].as_f64().unwrap() > 0.5);
    assert_eq!(
        draws[0]["fade"].as_f64().unwrap(),
        -draws[1]["fade"].as_f64().unwrap()
    );
    assert_eq!(fallback, renderer.capture_rgba().unwrap().pixel_sha256());
    // Returning to an ordinary view discards all replacement membership.
    entities.iter_mut().find(|e| e.id == id).unwrap().mesh_lod = None;
    renderer.draw_entities(&entities, &[]).unwrap();
    let caps: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(caps["mesh_lod"]["draws"], json!([]));
    assert_eq!(fallback, renderer.capture_rgba().unwrap().pixel_sha256());
    assert_eq!(checkpoint, engine.checkpoint().unwrap());
}
