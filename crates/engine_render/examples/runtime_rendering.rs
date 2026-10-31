//! Small GPU contract fixture, no window or game. Writes shared browser inputs.
#[path = "../../engine_features/examples/support/presentation_surfaces.rs"]
mod surfaces;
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
fn post_scene(effects: Value, view: bool) -> Value {
    let mut value = scene([0.9, 0.1, 0.05], false, view, None);
    let pipeline = &mut value["entities"]["e5000000-0000-4000-8000-000000000001"]["components"]["engine.render_pipeline@1"];
    pipeline["post"] = json!({"effects":effects});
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
    let post_programs: Vec<_> = [
        ("distort", "fn post_effect(input: PostInput) -> vec4<f32> { return screen_color(input.uv + vec2<f32>(param_offset(),0.)); }"),
        ("depth", "fn post_effect(input: PostInput) -> vec4<f32> { return mix(input.color, vec4<f32>(0.,0.8,0.1,1.), select(0.,0.8,input.depth < 0.999)); }"),
    ].into_iter().map(|(name, source)| {
        let document = json!({"format":"engine-material-program","version":1,"domain":"post","parameters":{"offset":{"type":"float","default":0.18}},"source":source});
        let source = serde_json::to_string(&document).unwrap();
        json!({"name":name,"id":format!("{:x}",Sha256::digest(source.as_bytes())),"source":source})
    }).collect();
    let distortion = json!({"program":post_programs[0]["id"]});
    let depth = json!({"program":post_programs[1]["id"]});
    let mut cases = vec![
        json!({"name":"mesh_red","scene":scene([1.,0.,0.],true,false,None),"time":0}),
        json!({"name":"mesh_blue","scene":scene([0.,0.,1.],true,false,None),"time":0}),
        json!({"name":"vertex_start","scene":scene([1.,0.5,0.],true,false,Some(&id)),"time":0}),
        json!({"name":"vertex_shift","scene":scene([1.,0.5,0.],true,false,Some(&id)),"time":1.57}),
        json!({"name":"view_red","scene":scene([1.,0.,0.],false,true,None),"time":0}),
        json!({"name":"view_blue","scene":scene([0.,0.,1.],false,true,None),"time":0}),
        json!({"name":"gpu_start","scene":gpu_scene(0),"time":0,"requires_compute":true}),
        json!({"name":"gpu_shift","scene":gpu_scene(30),"time":0,"requires_compute":true}),
        json!({"name":"mesh_edited","scene":edited_mesh,"time":0}),
        json!({"name":"ui_view_red","scene":surfaces::scene([1.,0.,0.]),"time":0}),
        json!({"name":"ui_view_blue","scene":surfaces::scene([0.,0.,1.]),"time":0}),
    ];
    cases.extend([
        json!({"name":"post_identity","scene":post_scene(json!([{"program":post_programs[0]["id"],"parameters":{"offset":0}}]),false),"time":0}),
        json!({"name":"post_distortion","scene":post_scene(json!([distortion]),false),"time":0}),
        json!({"name":"post_depth","scene":post_scene(json!([depth]),false),"time":0}),
        json!({"name":"post_order_a","scene":post_scene(json!([distortion,depth]),false),"time":0}),
        json!({"name":"post_order_b","scene":post_scene(json!([depth,distortion]),false),"time":0}),
        json!({"name":"post_four","scene":post_scene(json!([distortion,depth,distortion,depth]),false),"time":0}),
        json!({"name":"post_secondary","scene":post_scene(json!([depth]),true),"time":0}),
    ]);
    let fixture = json!({"program":program,"program_id":id,"post_programs":post_programs,"camera":camera,"cases":cases});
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
    let probe = EngineBuilder::new().build(
        serde_json::from_value(cases[14]["scene"].clone()).unwrap(),
        17,
    )?;
    let missing: Vec<String> =
        serde_json::from_str(&renderer.missing_material_programs(&probe.presentation())).unwrap();
    let assets: Value =
        serde_json::from_str(&renderer.render_asset_ids(&probe.presentation(), Vec::new()))
            .unwrap();
    if missing.len() != 2 || assets["programs"].as_array().unwrap().len() != 2 {
        return Err("Post assets are absent from renderer discovery/lifetime ownership".into());
    }
    for program in &post_programs {
        pollster::block_on(renderer.import_material_program(
            program["id"].as_str().unwrap(),
            program["source"].as_str().unwrap().as_bytes(),
        )?)?;
    }
    let mut post_allocations = None;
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
        let layout = engine_features::resolve_world_ui_layout(
            engine.world(),
            &engine_features::UiLayoutRequest {
                device: None,
                viewport: [320., 240.],
                scroll: Default::default(),
            },
        )?;
        renderer.set_ui_views(layout.view_surfaces(1.)?)?;
        renderer.draw_entities(&entities, &[])?;
        let capture = renderer.capture_rgba()?;
        let capabilities: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        if case["name"].as_str().unwrap().starts_with("post_") && case["name"] != "post_secondary" {
            let allocations = capabilities["render_targets"].clone();
            if post_allocations
                .as_ref()
                .is_some_and(|prior| prior != &allocations)
            {
                return Err("Changing post parameters/order/count reallocated targets".into());
            }
            post_allocations = Some(allocations);
        }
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
        if name.starts_with("ui_view_") {
            let pick: Value = serde_json::from_str(&renderer.pick_ui_view(
                &entities,
                surfaces::VIEW,
                [84., 84.],
            )?)
            .unwrap();
            if pick["entity"] != surfaces::SOURCE
                || renderer.pick_ui_view(&entities, surfaces::VIEW, [21., 21.])? != "null"
                || !renderer.pick(&entities, 0.5, 0.5).is_empty()
            {
                return Err("UI view pick/mask/primary separation failed".into());
            }
            renderer.resize(640, 480)?;
            pollster::block_on(renderer.prepare_scene_render_pipeline(&entities)?)?;
            renderer.set_ui_views(layout.view_surfaces(2.)?)?;
            renderer.draw_entities(&entities, &[])?;
            let resized: Value = serde_json::from_str(&renderer.pick_ui_view(
                &entities,
                surfaces::VIEW,
                [168., 168.],
            )?)
            .unwrap();
            if resized != pick {
                return Err("Resized view pick differs".into());
            }
            renderer.resize(320, 240)?;
            pollster::block_on(renderer.prepare_scene_render_pipeline(&entities)?)?;
            renderer.set_ui_views(layout.view_surfaces(1.)?)?;
            renderer.draw_entities(&entities, &[])?;
            if renderer.capture_rgba()?.rgba != capture.rgba {
                return Err("Resize restoration changed pixels".into());
            }
        }
        let pixel =
            |x: usize, y: usize| capture.rgba[(y * 320 + x) * 4..(y * 320 + x) * 4 + 4].to_vec();
        if name == "post_depth" && pixel(160, 120)[1] <= pixel(160, 120)[0].saturating_add(40) {
            return Err("Depth effect did not identify opaque center".into());
        }
        observations.push(json!({"samples":{"center":pixel(160,120),"corner":pixel(5,5)},"name":name,"pixel_sha256":capture.pixel_sha256(),"exact_restore_pixels":true,"layout":layout}));
    }
    for (a, b) in [
        (0, 1),
        (2, 3),
        (4, 5),
        (6, 7),
        (0, 8),
        (9, 10),
        (11, 12),
        (11, 13),
        (14, 15),
        (15, 16),
    ] {
        if observations[a]["pixel_sha256"] == observations[b]["pixel_sha256"] {
            return Err("Expected visual difference absent".into());
        }
    }
    if observations[11]["samples"]["corner"] != observations[13]["samples"]["corner"] {
        return Err("Depth effect tinted the background sentinel".into());
    }
    renderer.set_ui_views(Vec::new())?;
    std::fs::write(
        output.join("ui-layouts.json"),
        serde_json::to_vec_pretty(&observations).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    let post_engine = builder.build(
        serde_json::from_value(cases[14]["scene"].clone()).unwrap(),
        17,
    )?;
    let post_entities = post_engine.presentation();
    pollster::block_on(renderer.prepare_scene_render_pipeline(&post_entities)?)?;
    renderer.draw_entities(&post_entities, &[])?;
    let baseline = renderer.capture_rgba()?.pixel_sha256();
    for program in [id.clone(), "f".repeat(64)] {
        let mut invalid = post_entities.clone();
        invalid
            .iter_mut()
            .find_map(|e| e.render_pipeline.as_mut())
            .unwrap()
            .post
            .effects[0]
            .program = program;
        if renderer.prepare_scene_render_pipeline(&invalid).is_ok() {
            return Err("Invalid post dependency/domain admitted".into());
        }
        renderer.draw_entities(&post_entities, &[])?;
        if renderer.capture_rgba()?.pixel_sha256() != baseline {
            return Err("Rejected post changed pixels".into());
        }
    }
    let invalid = br#"{"format":"engine-material-program","version":1,"domain":"post","source":"fn post_effect(input: PostInput) -> f32 { return 1.; }"}"#;
    if renderer
        .import_material_program(&format!("{:x}", Sha256::digest(invalid)), invalid)
        .is_ok()
    {
        return Err("Invalid post shader admitted".into());
    }
    renderer.resize(400, 300)?;
    pollster::block_on(renderer.prepare_scene_render_pipeline(&post_entities)?)?;
    renderer.draw_entities(&post_entities, &[])?;
    renderer.resize(320, 240)?;
    pollster::block_on(renderer.prepare_scene_render_pipeline(&post_entities)?)?;
    renderer.draw_entities(&post_entities, &[])?;
    if renderer.capture_rgba()?.pixel_sha256() != baseline {
        return Err("Post resize roundtrip changed pixels".into());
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
    let report = json!({"passed":true,"post_live_edits_reuse_targets":true,"post_resize_roundtrip":true,"post_rejected_candidates_preserved_pixels":true,"gpu_candidate_cancellation_and_supersession":true,"rejected_candidates_preserved_pixels":2,"cases":observations,"capabilities":serde_json::from_str::<Value>(&renderer.capabilities_json()).unwrap()});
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
