//! Small GPU contract fixture, no window or game. Writes shared browser inputs.
use engine_core::EngineBuilder;
use engine_model::Scene;
use engine_render::SceneRenderer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

fn scene(color: [f32; 3], mesh: bool, view: bool, program: Option<&str>) -> Value {
    let shape = if mesh {
        json!({"engine.procedural_mesh@1": {"vertices":[
            {"position":[-1,-1,0],"normal":[0,0,1],"uv":[0,1]},
            {"position":[1,-1,0],"normal":[0,0,1],"uv":[1,1]},
            {"position":[0,1,0],"normal":[0,0,1],"uv":[0.5,0]}
        ],"indices":[0,1,2]}})
    } else {
        json!({"engine.shape@1":{"kind":"box","color":[1,1,1]}})
    };
    let mut components = shape.as_object().unwrap().clone();
    components.insert(
        "engine.transform3d@1".into(),
        json!({"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1]}),
    );
    components.insert(
        "engine.material@1".into(),
        json!({"color": if view {[1.,1.,1.]} else {color},"roughness":0.8,"metallic":0}),
    );
    let mut pipeline = json!({"environment":{"light_direction":[0,0,1],"light_color":[0.8,0.8,0.8],"ambient":[0.4,0.4,0.4],"fog_density":0,"shadows":true,"clear_color":[0.02,0.02,0.02]}});
    if view {
        components.insert("engine.view_texture@1".into(), json!({"view":"screen"}));
        pipeline["views"] = json!([{"id":"screen","size":[128,128],"camera":{"projection":"orthographic","target":[10,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":2},"rect":[0,0,1,1],"opacity":0}]);
    }
    components.insert("engine.render_pipeline@1".into(), pipeline);
    if let Some(program) = program {
        components.insert("engine.surface@1".into(), json!({"program":program}));
    }
    json!({"schema_version":1,"id":"e5000000-0000-4000-8000-000000000000","label":"Runtime rendering primitives","entities":{
        "e5000000-0000-4000-8000-000000000001":{"label":"Subject","parent":null,"components":components},
        "e5000000-0000-4000-8000-000000000002":{"label":"Secondary source","parent":null,"components":{
            "engine.transform3d@1":{"translation":[10,0,0],"rotation":[0,0,0,1],"scale":[2,2,1]},
            "engine.shape@1":{"kind":"box","color":color}
        }}
    }})
}
fn gpu_scene(phase: u32) -> Value {
    let mut value = scene([1., 1., 1.], false, false, None);
    let components = value["entities"]["e5000000-0000-4000-8000-000000000001"]["components"]
        .as_object_mut()
        .unwrap();
    components.remove("engine.shape@1");
    let source = engine_model::gpu_particles::GpuParticleEmitter {
        count: 2048,
        lifetime_ticks: 120,
        seed: 73,
        position_extent: [0.05; 3],
        velocity_min: [-0.4, 0.2, 0.],
        velocity_max: [0.4, 1., 0.],
        acceleration: [0., -0.4, 0.],
        size: 0.035,
        color: [1., 0.5, 0.1, 0.7],
        additive: true,
        playing: true,
        mode: engine_model::gpu_particles::GpuParticleMode::Loop,
    };
    let hash = engine_features::gpu_particles::gpu_particle_source_hash(&source).unwrap();
    components.insert(
        "engine.gpu_particle_emitter@1".into(),
        serde_json::to_value(source).unwrap(),
    );
    components.insert(
        "engine.gpu_particle_state@1".into(),
        json!({"source_hash":hash,"phase_tick":phase}),
    );
    value
}
/// A mid-burst save: two 256-particle bursts emitted 20 ticks apart (ages 25 and
/// 5) at different origins in a 512-capacity burst emitter.
fn gpu_burst_scene() -> Value {
    let mut value = gpu_scene(0);
    let components = value["entities"]["e5000000-0000-4000-8000-000000000001"]["components"]
        .as_object_mut()
        .unwrap();
    let mut source: engine_model::gpu_particles::GpuParticleEmitter =
        serde_json::from_value(components["engine.gpu_particle_emitter@1"].clone()).unwrap();
    source.count = 512;
    source.size = 0.08;
    source.mode = engine_model::gpu_particles::GpuParticleMode::Burst;
    let hash = engine_features::gpu_particles::gpu_particle_source_hash(&source).unwrap();
    components.insert(
        "engine.gpu_particle_emitter@1".into(),
        serde_json::to_value(source).unwrap(),
    );
    components.insert(
        "engine.gpu_particle_state@1".into(),
        json!({"source_hash":hash,"phase_tick":0,"next_serial":2,"bursts":[
            {"age":25,"count":256,"serial":0,"origin":[-1,0,0]},
            {"age":5,"count":256,"serial":1,"origin":[1,0,0]}
        ]}),
    );
    value
}
fn main() -> Result<(), String> {
    let output = PathBuf::from(
        std::env::args()
            .nth(1)
            .ok_or("Pass a fresh output directory")?,
    );
    if output.exists() {
        return Err("Output already exists".into());
    }
    std::fs::create_dir_all(&output).map_err(|e| e.to_string())?;
    let program = json!({"format":"engine-material-program","version":1,"vertex":{"max_displacement":1.0},"parameters":{},"source":
        "fn vertex_effect(input: VertexInput) -> VertexOutput { var result = vertex_default(input); result.position.x += sin(input.time_seconds) * 0.8; return result; } fn material_effect(input: MaterialInput) -> MaterialOutput { return material_default(input); }"});
    let bytes = serde_json::to_vec(&program).unwrap();
    std::fs::write(output.join("program.json"), &bytes).map_err(|e| e.to_string())?;
    let id = format!("{:x}", Sha256::digest(&bytes));
    let camera = json!({"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100});
    let mut edited_mesh = scene([1., 0., 0.], true, false, None);
    edited_mesh["entities"]["e5000000-0000-4000-8000-000000000001"]["components"]["engine.procedural_mesh@1"]
        ["vertices"][2]["position"] = json!([0., 0.2, 0.]);
    let cases = vec![
        json!({"name":"mesh_red","scene":scene([1.,0.,0.],true,false,None),"time":0}),
        json!({"name":"mesh_blue","scene":scene([0.,0.,1.],true,false,None),"time":0}),
        json!({"name":"vertex_start","scene":scene([1.,0.5,0.],true,false,Some(&id)),"time":0}),
        json!({"name":"vertex_shift","scene":scene([1.,0.5,0.],true,false,Some(&id)),"time":1.57}),
        json!({"name":"view_red","scene":scene([1.,0.,0.],false,true,None),"time":0}),
        json!({"name":"view_blue","scene":scene([0.,0.,1.],false,true,None),"time":0}),
        json!({"name":"gpu_start","scene":gpu_scene(0),"time":0,"requires_compute":true}),
        json!({"name":"gpu_shift","scene":gpu_scene(30),"time":0,"requires_compute":true}),
        json!({"name":"mesh_edited","scene":edited_mesh,"time":0}),
        json!({"name":"gpu_burst","scene":gpu_burst_scene(),"time":0,"requires_compute":true}),
    ];
    let fixture = json!({"program":program,"program_id":id,"camera":camera,"cases":cases});
    std::fs::write(
        output.join("fixture.json"),
        serde_json::to_vec_pretty(&fixture).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([320, 240]))?;
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    renderer.set_camera(&camera.to_string())?;
    pollster::block_on(renderer.import_material_program(&id, &bytes)?)?;
    let mut observations = Vec::new();
    for case in &cases {
        let source: Scene =
            serde_json::from_value(case["scene"].clone()).map_err(|e| e.to_string())?;
        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        let engine = builder.build(source, 17)?;
        let checkpoint = engine.checkpoint()?;
        let entities = engine.presentation();
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities)?)?;
        renderer.set_presentation_time(case["time"].as_f64().unwrap() as f32)?;
        renderer.draw_entities(&entities, &[])?;
        let capture = renderer.capture_rgba()?;
        let name = case["name"].as_str().unwrap();
        std::fs::write(output.join(format!("{name}.png")), capture.png_bytes()?)
            .map_err(|e| e.to_string())?;
        if engine.checkpoint()? != checkpoint {
            return Err("Rendering mutated state".into());
        }
        let restored = engine.restored_candidate(checkpoint)?;
        renderer.draw_entities(&restored.presentation(), &[])?;
        if renderer.capture_rgba()?.rgba != capture.rgba {
            return Err(format!("{name}: restore redraw differs"));
        }
        let mut observation =
            json!({"name":name,"pixel_sha256":capture.pixel_sha256(),"exact_restore_pixels":true});
        if name == "gpu_burst" {
            // Live count and draw instances equal the sum of the live bursts, and the
            // bursts actually reach the target (a blank frame is one flat colour).
            let capabilities: Value =
                serde_json::from_str(&renderer.capabilities_json()).map_err(|e| e.to_string())?;
            let draw = capabilities["gpu_particles"]["draws"][0].clone();
            if draw["mode"] != "burst"
                || draw["live"] != 512
                || draw["bursts"] != 2
                || draw["instances"] != 512
                || draw["workgroups"] != 8
            {
                return Err(format!("Unexpected GPU burst receipt {draw}"));
            }
            if capture
                .rgba
                .chunks(4)
                .all(|pixel| pixel == &capture.rgba[..4])
            {
                return Err("GPU bursts drew nothing".into());
            }
            observation["receipt"] = draw;
        }
        observations.push(observation);
    }
    for (a, b) in [(0, 1), (2, 3), (4, 5), (6, 7), (0, 8)] {
        if observations[a]["pixel_sha256"] == observations[b]["pixel_sha256"] {
            return Err("Expected visual difference absent".into());
        }
    }
    // Malformed candidate admission must leave the last usable configuration live.
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    let engine = builder.build(
        serde_json::from_value(cases[8]["scene"].clone()).unwrap(),
        17,
    )?;
    let valid = engine.presentation();
    let mut malformed = valid.clone();
    malformed[0]
        .procedural_mesh
        .as_mut()
        .ok_or("Fixture order changed")?
        .indices[0] = u32::MAX;
    if renderer.prepare_scene_render_pipeline(&malformed).is_ok() {
        return Err("Invalid mesh admission accepted".into());
    }
    let mut missing_view = valid.clone();
    missing_view[0].view_texture = Some(engine_model::ViewTexture {
        view: "missing".into(),
    });
    if renderer
        .prepare_scene_render_pipeline(&missing_view)
        .is_ok()
    {
        return Err("Missing camera source accepted".into());
    }
    renderer.draw_entities(&valid, &[])?;
    if renderer.capture_rgba()?.pixel_sha256() != observations[8]["pixel_sha256"].as_str().unwrap()
    {
        return Err("Rejected candidate changed active rendering".into());
    }
    // GPU candidates must preserve the live population when cancelled or superseded.
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    let gpu_engine = builder.build(serde_json::from_value(gpu_scene(30)).unwrap(), 17)?;
    let live_gpu = gpu_engine.presentation();
    pollster::block_on(renderer.prepare_scene_render_pipeline(&live_gpu)?)?;
    renderer.draw_entities(&live_gpu, &[])?;
    let baseline = renderer.capture_rgba()?.pixel_sha256();
    let population = |count| -> Result<Vec<engine_core::RenderEntity>, String> {
        let mut candidate = live_gpu.clone();
        let owner = candidate
            .iter_mut()
            .find(|e| e.gpu_particle_emitter.is_some())
            .unwrap();
        let source = owner.gpu_particle_emitter.as_mut().unwrap();
        source.count = count;
        owner.gpu_particle_state.as_mut().unwrap().source_hash =
            engine_features::gpu_particles::gpu_particle_source_hash(source)?;
        Ok(candidate)
    };
    let cancelled = renderer.prepare_scene_render_pipeline(&population(4096)?)?;
    drop(cancelled);
    renderer.draw_entities(&live_gpu, &[])?;
    if renderer.capture_rgba()?.pixel_sha256() != baseline {
        return Err("Cancelled GPU candidate changed live pixels".into());
    }
    let superseded = renderer.prepare_scene_render_pipeline(&population(4096)?)?;
    let accepted = renderer.prepare_scene_render_pipeline(&population(1024)?)?;
    if pollster::block_on(superseded).is_ok() {
        return Err("Superseded GPU candidate published".into());
    }
    pollster::block_on(accepted)?;
    renderer.draw_entities(&live_gpu, &[])?;
    if renderer.capture_rgba()?.pixel_sha256() != baseline {
        return Err("Candidate admission evicted live GPU population".into());
    }
    let report = json!({"passed":true,"gpu_candidate_cancellation_and_supersession":true,"rejected_candidates_preserved_pixels":2,"cases":observations,"capabilities":serde_json::from_str::<Value>(&renderer.capabilities_json()).unwrap()});
    std::fs::write(
        output.join("native.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    println!(
        "{}",
        json!({"passed":true,"cases":observations.len(),"output":output})
    );
    Ok(())
}
