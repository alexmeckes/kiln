//! Reusable visibility stress scenes and synchronized draw/readback measurement.
use engine_core::EngineBuilder;
use engine_render::SceneRenderer;
use serde_json::{Value, json};

pub fn stress_scene(visible: usize) -> Value {
    let mut scene = super::gpu_scene(30);
    let template = scene["entities"]["e5000000-0000-4000-8000-000000000001"].clone();
    let entities = scene["entities"].as_object_mut().unwrap();
    entities.clear();
    for i in 0..8 {
        let mut entity = template.clone();
        let c = entity["components"].as_object_mut().unwrap();
        c.remove("engine.gpu_particle_state@1");
        c["engine.transform3d@1"]["translation"] =
            json!([if i < visible { 0. } else { 1000. }, 0, 0]);
        let source = &mut c["engine.gpu_particle_emitter@1"];
        source["count"] = json!(4096);
        source["position_extent"] = json!([1, 1, 0]);
        source["velocity_min"] = json!([0, 0, 0]);
        source["velocity_max"] = json!([0, 0, 0]);
        source["acceleration"] = json!([0, 0, 0]);
        source["size"] = json!(0.02);
        if i != 0 {
            c.remove("engine.render_pipeline@1");
        }
        entities.insert(format!("f9100000-0000-4000-8000-{:012}", i + 1), entity);
    }
    scene
}

pub fn benchmark(renderer: &mut SceneRenderer) -> Result<Value, String> {
    let mut cases = Vec::new();
    for visible in [8, 1, 0] {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        let engine = builder.build(serde_json::from_value(stress_scene(visible)).unwrap(), 17)?;
        let entities = engine.presentation_ref();
        pollster::block_on(renderer.prepare_scene_render_pipeline(entities)?)?;
        for _ in 0..5 {
            renderer.draw_entities(entities, &[])?;
            renderer.capture_rgba()?;
        }
        let mut times = Vec::new();
        for _ in 0..21 {
            let start = std::time::Instant::now();
            renderer.draw_entities(entities, &[])?;
            renderer.capture_rgba()?;
            times.push(start.elapsed().as_secs_f64() * 1000.);
        }
        times.sort_by(f64::total_cmp);
        let caps: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        let workgroups: u64 = caps["gpu_particles"]["draws"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["workgroups"].as_u64().unwrap())
            .sum();
        if workgroups != visible as u64 * 64 {
            return Err(format!(
                "Visibility stress dispatched {workgroups} workgroups for {visible} visible owners"
            ));
        }
        cases.push(json!({"visible_owners":visible,"owners":8,"particles":32768,"workgroups":workgroups,"median_ms":times[10],"p95_ms":times[19],"samples_ms":times,"pixel_sha256":renderer.capture_rgba()?.pixel_sha256()}));
    }
    Ok(
        json!({"method":"Warm 320x240 native draw plus blocking RGBA readback; 5 warmups and 21 samples per case. Includes submission, completion and readback; diagnostic timing, not isolated GPU time or an FPS guarantee.","cases":cases}),
    )
}

pub fn cases(existing: &[Value], camera: &Value) -> Result<Vec<Value>, String> {
    let mut cases = Vec::new();
    for (name, visible, workgroups) in [("visibility_one", 1, 64), ("visibility_none", 0, 0)] {
        cases.push(json!({"name":name,"scene":stress_scene(visible),"time":0,"requires_compute":true,"expected_workgroups":workgroups,"visibility_probe":true}));
    }
    for (space, workgroups) in [("world", 1), ("local", 0)] {
        let mut scene = existing
            .iter()
            .find(|v| v["name"] == format!("finite_{space}_before"))
            .unwrap()["scene"]
            .clone();
        scene["entities"]["e5000000-0000-4000-8000-000000000001"]["components"]["engine.transform3d@1"]
            ["translation"] = json!([1000, 0, 0]);
        cases.push(json!({"name":format!("visibility_{space}_detached"),"scene":scene,"time":0,"requires_compute":true,"expected_workgroups":workgroups,"visibility_probe":true}));
    }
    let mut secondary = stress_scene(0);
    for entity in secondary["entities"].as_object_mut().unwrap().values_mut() {
        entity["components"]["engine.gpu_particle_emitter@1"]["count"] = json!(64);
    }
    let mut far_camera = camera.clone();
    far_camera["target"] = json!([1000, 0, 0]);
    secondary["entities"]["f9100000-0000-4000-8000-000000000001"]["components"]["engine.render_pipeline@1"]
        ["views"] = json!([{"id":"far_effects","size":[128,128],"camera":far_camera,"rect":[0,0,1,1],"opacity":1}]);
    cases.push(json!({"name":"visibility_secondary","scene":secondary,"time":0,"requires_compute":true,"expected_workgroups":0,"expected_secondary_workgroups":8}));
    let mut weighted = stress_scene(0);
    weighted["entities"]["f9100000-0000-4000-8000-000000000001"]["components"]["engine.render_pipeline@1"]
        ["transparency"] = json!("weighted");
    cases.push(json!({"name":"visibility_weighted_offscreen","scene":weighted,"time":0,"requires_compute":true,"expected_workgroups":0}));
    let mut edge = stress_scene(1);
    edge["entities"]
        .as_object_mut()
        .unwrap()
        .retain(|key, _| key.ends_with("000001"));
    let c = &mut edge["entities"]["f9100000-0000-4000-8000-000000000001"]["components"];
    c["engine.transform3d@1"]["translation"] = json!([3, 0, 0]);
    let source = &mut c["engine.gpu_particle_emitter@1"];
    source["count"] = json!(1);
    source["size"] = json!(0.01);
    source["position_extent"] = json!([0, 0, 0]);
    source["size_curve"] =
        json!([{"time":0,"value":0.01},{"time":0.5,"value":2},{"time":1,"value":0.01}]);
    source["rotation_curve"] = json!([{"time":0,"value":0.7},{"time":1,"value":0.7}]);
    source["emission"] = json!({"space":"world","burst":1});
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    let mut run = builder.build(serde_json::from_value(edge).unwrap(), 17)?;
    run.advance(61, engine_core::InputState::default())?;
    cases.push(json!({"name":"visibility_curve_edge","scene":run.checkpoint()?.scene,"time":0,"requires_compute":true,"expected_workgroups":1}));
    // The bundled live host classifies otherwise implicit presentation roles.
    // Author them explicitly so both application compositions admit identical data.
    for case in &mut cases {
        for entity in case["scene"]["entities"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            entity["components"]
                .as_object_mut()
                .unwrap()
                .entry("engine.presentation@1")
                .or_insert_with(|| json!({"role":"decoration","active":true}));
        }
    }
    Ok(cases)
}

pub fn workgroups(caps: &Value) -> u64 {
    caps["gpu_particles"]["draws"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["workgroups"].as_u64().unwrap())
        .sum()
}
