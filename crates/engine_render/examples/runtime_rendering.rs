//! Small GPU contract fixture, no window or game. Writes shared browser inputs.
#[path = "support/thread_allocations.rs"]
mod allocations;
#[path = "support/decal_work.rs"]
mod decal_work;
#[path = "support/effect_materials.rs"]
mod effect_materials;
#[expect(
    dead_code,
    reason = "shared fixture module from engine_features; only scene() and OWNER are used here"
)]
#[path = "../../engine_features/examples/support/gpu_controls.rs"]
mod gpu_controls;
#[path = "support/gpu_shapes.rs"]
mod gpu_shapes;
#[path = "support/gpu_visibility.rs"]
mod gpu_visibility;
#[path = "support/particle_billboards.rs"]
mod particle_billboards;
#[path = "support/particle_trails.rs"]
mod particle_trails;
#[path = "support/soft_trails.rs"]
mod soft_trails;
#[path = "support/staging_work.rs"]
mod staging_work;
#[path = "../../engine_features/examples/support/presentation_surfaces.rs"]
mod surfaces;
#[global_allocator]
static ALLOCATOR: allocations::Allocator = allocations::Allocator;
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
        billboard: None,
        shape: Default::default(),
        velocity_shape: Default::default(),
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
        texture: None,
        size_curve: Vec::new(),
        color_curve: Vec::new(),
        rotation_curve: Vec::new(),
        emission: None,
        soft_distance: 0.,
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
fn gpu_effect_scene(texture: &str, phase: u32, style: &str) -> Value {
    let mut scene = gpu_scene(phase);
    let components = &mut scene["entities"]["e5000000-0000-4000-8000-000000000001"]["components"];
    let source = &mut components["engine.gpu_particle_emitter@1"];
    source["count"] = json!(1);
    source["position_extent"] = json!([0, 0, 0]);
    source["velocity_min"] = json!([0, 0, 0]);
    source["velocity_max"] = json!([0, 0, 0]);
    source["acceleration"] = json!([0, 0, 0]);
    source["size"] = json!(1.5);
    source["color"] = json!([1, 1, 1, 1]);
    source["additive"] = json!(false);
    source["texture"] =
        json!({"asset":texture,"columns":2,"rows":2,"frame_ticks":20,"looped":style != "clamp"});
    if style == "size" || style == "all" {
        source["size_curve"] = json!([{"time":0,"value":0.3},{"time":1,"value":0.8}]);
    }
    if style == "color" || style == "all" {
        source["color_curve"] =
            json!([{"time":0,"value":[0.2,0.3,0.1,0.9]},{"time":1,"value":[0.1,0.2,0.3,0.4]}]);
    }
    if style == "rotation" || style == "all" {
        source["rotation_curve"] = json!([{"time":0,"value":0.7},{"time":1,"value":1.5}]);
    }
    let parsed = serde_json::from_value(source.clone()).unwrap();
    components["engine.gpu_particle_state@1"]["source_hash"] =
        json!(engine_features::gpu_particles::gpu_particle_source_hash(&parsed).unwrap());
    scene
}
fn finite_cases(texture: &str) -> Result<Vec<Value>, String> {
    use engine_features::gpu_particles::*;
    const OWNER: &str = "e5000000-0000-4000-8000-000000000001";
    let mut cases = Vec::new();
    for space in ["world", "local"] {
        let mut value = gpu_effect_scene(texture, 0, "none");
        let components = value["entities"][OWNER]["components"]
            .as_object_mut()
            .unwrap();
        components.remove(GPU_PARTICLE_STATE);
        let source = &mut components[GPU_PARTICLE_EMITTER];
        source["count"] = json!(64);
        source["lifetime_ticks"] = json!(12);
        source["size"] = json!(0.35);
        source["position_extent"] = json!([0.15, 0.15, 0]);
        source["emission"] = json!({"space":space,"burst":4,"rate_per_second":60,"autoplay":true});
        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        let mut engine = builder.build(serde_json::from_value(value).unwrap(), 17)?;
        for x in [-0.8, -0.2, 0.4] {
            engine = engine.edited_candidate(|w| {
                let mut t = w.get::<engine_core::Transform>(OWNER).unwrap().clone();
                t.translation[0] = x;
                w.insert(OWNER, t)
            })?;
            engine.advance(1, engine_core::InputState::default())?;
        }
        let mut record = |name: String, run: &engine_core::Engine| -> Result<(), String> {
            cases.push(json!({"name":name,"scene":run.checkpoint()?.scene,"time":0,"requires_compute":run.world().get::<GpuParticleState>(OWNER).is_some()}));
            Ok(())
        };
        record(format!("finite_{space}_before"), &engine)?;
        engine = engine.edited_candidate(|w| {
            let mut t = w.get::<engine_core::Transform>(OWNER).unwrap().clone();
            t.translation[0] = 1.1;
            w.insert(OWNER, t)
        })?;
        record(format!("finite_{space}_moved"), &engine)?;
        if space == "world" {
            // Append control cases after both space comparisons below.
            let mut drained = engine.edited_candidate(|w| drain_gpu_particles(w, OWNER))?;
            drained.advance(12, engine_core::InputState::default())?;
            record("finite_drained".into(), &drained)?;
            let stopped = engine.edited_candidate(|w| stop_gpu_particles(w, OWNER))?;
            record("finite_stopped".into(), &stopped)?;
            let destroyed = engine.edited_candidate(|w| w.despawn(OWNER).map(|_| ()))?;
            record("finite_destroyed".into(), &destroyed)?;
            let mut restarted = engine.edited_candidate(|w| restart_gpu_particles(w, OWNER))?;
            restarted.advance(1, engine_core::InputState::default())?;
            record("finite_restarted".into(), &restarted)?;
            let high = engine.edited_candidate(|w| {
                let stream = w
                    .get_mut::<GpuParticleState>(OWNER)
                    .unwrap()
                    .0
                    .stream
                    .as_mut()
                    .unwrap();
                let base = u64::from(u32::MAX) - 2;
                stream.batches.truncate(1);
                stream.batches[0].first_serial = base;
                stream.next_serial = base + u64::from(stream.live_count());
                stream.dropped = base;
                stream.retired = 0;
                Ok(())
            })?;
            record("finite_high_serial".into(), &high)?;
        }
    }
    Ok(cases)
}
// Shared scenes for native/browser counterfactuals. No game startup or new project.
fn depth_blend_cases() -> Vec<Value> {
    const OWNER: &str = "e5000000-0000-4000-8000-000000000001";
    const WALL: &str = "e5000000-0000-4000-8000-000000000002";
    const OTHER: &str = "e5000000-0000-4000-8000-000000000003";
    let base = |soft: f32, wall: Option<f32>| {
        let mut value = gpu_scene(0);
        let c = &mut value["entities"][OWNER]["components"];
        let source = &mut c["engine.gpu_particle_emitter@1"];
        source["count"] = json!(1);
        source["size"] = json!(2.);
        source["color"] = json!([1., 0.1, 0.05, 0.8]);
        source["position_extent"] = json!([0, 0, 0]);
        source["velocity_min"] = json!([0, 0, 0]);
        source["velocity_max"] = json!([0, 0, 0]);
        source["acceleration"] = json!([0, 0, 0]);
        source["additive"] = json!(false);
        source["soft_distance"] = json!(soft);
        if let Some(z) = wall {
            let w = &mut value["entities"][WALL]["components"];
            w["engine.transform3d@1"]["translation"] = json!([0, 0, z]);
            w["engine.transform3d@1"]["scale"] = json!([3, 3, 1]);
            w["engine.material@1"] =
                json!({"shading":"unlit","color":[0.02,0.02,0.02],"roughness":1,"metallic":0});
        } else {
            value["entities"].as_object_mut().unwrap().remove(WALL);
        }
        value
    };
    let mut cases = Vec::new();
    for (name, soft, wall) in [
        ("depth_hard_near", 0., Some(-0.75)),
        ("depth_soft_near", 1., Some(-0.75)),
        ("depth_soft_far", 1., Some(-2.)),
        ("depth_soft_empty", 1., None),
        ("depth_perspective_hard", 0., Some(-0.75)),
        ("depth_perspective_soft", 1., Some(-0.75)),
        ("depth_secondary_hard", 0., Some(-0.75)),
        ("depth_secondary_soft", 1., Some(-0.75)),
    ] {
        let mut value = base(soft, wall);
        if name.contains("secondary") {
            value["entities"][OWNER]["components"]["engine.render_pipeline@1"]["views"] = json!([{"id":"smoke","size":[128,128],"camera":{"projection":"perspective","target":[0,0,0],"yaw":0.5,"pitch":0.2,"distance":4,"near":0.05,"far":100},"rect":[0,0,0.5,0.5],"opacity":1}]);
        }
        let mut case = json!({"name":name,"scene":value,"time":0,"requires_compute":true});
        if name.contains("perspective") {
            case["camera"] = json!({"projection":"perspective","target":[0,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100});
        }
        cases.push(case);
    }
    for (name, weighted, reverse, additive) in [
        ("blend_sorted_ab", false, false, false),
        ("blend_sorted_ba", false, true, false),
        ("blend_weighted_ab", true, false, false),
        ("blend_weighted_ba", true, true, false),
        ("blend_additive_ab", true, false, true),
        ("blend_additive_ba", true, true, true),
    ] {
        let mut value = base(0., None);
        let mut other = value["entities"][OWNER].clone();
        other["components"]
            .as_object_mut()
            .unwrap()
            .remove("engine.render_pipeline@1");
        other["components"]["engine.gpu_particle_emitter@1"]["color"] = json!([0.05, 0.1, 1., 0.8]);
        other["components"]["engine.gpu_particle_emitter@1"]["additive"] = json!(additive);
        value["entities"][OTHER] = other;
        value["entities"][WALL] = json!({"label":"Shared transparent mesh","parent":null,"components":{
            "engine.transform3d@1":{"translation":[0,0,0.2],"rotation":[0,0,0,1],"scale":[0.6,0.6,0.1]},
            "engine.shape@1":{"kind":"box","color":[1,1,1]},
            "engine.material@1":{"shading":"unlit","color":[0.1,1,0.1],"roughness":1,"metallic":0,"alpha_mode":"blend","opacity":0.35}
        }});
        if reverse {
            let a = value["entities"][OWNER]["components"]["engine.gpu_particle_emitter@1"].clone();
            value["entities"][OWNER]["components"]["engine.gpu_particle_emitter@1"] =
                value["entities"][OTHER]["components"]["engine.gpu_particle_emitter@1"].clone();
            value["entities"][OTHER]["components"]["engine.gpu_particle_emitter@1"] = a;
        }
        if weighted {
            value["entities"][OWNER]["components"]["engine.render_pipeline@1"]["transparency"] =
                json!("weighted");
        }
        cases.push(json!({"name":name,"scene":value,"time":0,"requires_compute":true}));
    }
    for case in &mut cases {
        for e in case["scene"]["entities"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            let c = &mut e["components"];
            if let Some(source) = c.get("engine.gpu_particle_emitter@1") {
                let source = serde_json::from_value(source.clone()).unwrap();
                c["engine.gpu_particle_state@1"]["source_hash"] = json!(
                    engine_features::gpu_particles::gpu_particle_source_hash(&source).unwrap()
                );
            }
        }
    }
    cases
}
fn particle_frame_cost(
    renderer: &mut SceneRenderer,
    output: &std::path::Path,
) -> Result<Value, String> {
    let cases = depth_blend_cases();
    let template = &cases
        .iter()
        .find(|c| c["name"] == "blend_weighted_ab")
        .unwrap()["scene"];
    let mut results = Vec::new();
    for (mode, soft) in [
        ("sorted", 0.),
        ("sorted", 1.),
        ("weighted", 0.),
        ("weighted", 1.),
    ] {
        let mut scene = template.clone();
        for e in scene["entities"].as_object_mut().unwrap().values_mut() {
            let c = &mut e["components"];
            if let Some(source) = c.get_mut("engine.gpu_particle_emitter@1") {
                source["count"] = json!(512);
                source["size"] = json!(0.15);
                source["position_extent"] = json!([1, 1, 0.5]);
                source["soft_distance"] = json!(soft);
                c.as_object_mut()
                    .unwrap()
                    .remove("engine.gpu_particle_state@1");
            }
            if let Some(pipeline) = c.get_mut("engine.render_pipeline@1") {
                pipeline["transparency"] = json!(mode);
            }
        }
        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        let engine = builder.build(serde_json::from_value(scene).unwrap(), 17)?;
        let entities = engine.presentation_ref();
        pollster::block_on(renderer.prepare_scene_render_pipeline(entities)?)?;
        for _ in 0..3 {
            renderer.draw_entities(entities, &[])?;
            renderer.capture_rgba()?;
        }
        let before: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        let mut elapsed = Vec::new();
        for _ in 0..15 {
            let start = std::time::Instant::now();
            renderer.draw_entities(entities, &[])?;
            renderer.capture_rgba()?;
            elapsed.push(start.elapsed().as_secs_f64() * 1000.);
        }
        let after: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        for key in ["render_targets", "gpu_particles"] {
            if before[key] != after[key] {
                return Err("Repeated GPU smoke draws changed resource receipts".into());
            }
        }
        elapsed.sort_by(f64::total_cmp);
        results.push(json!({"mode":mode,"soft_distance":soft,"particles":1024,"samples":elapsed.len(),"median_ms":elapsed[7],"p95_ms":elapsed[14],"stable_buffers_and_targets":true}));
    }
    let result = json!({"method":"Warm 320x240 native draw plus blocking RGBA readback; includes CPU submission, GPU completion and readback, not isolated GPU time or an FPS guarantee.","cases":results});
    std::fs::write(
        output.join("frame-cost.json"),
        serde_json::to_vec_pretty(&result).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    Ok(result)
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
    // Four asymmetric colored cells make frame selection and rotation observable.
    let atlas = image::RgbaImage::from_fn(64, 64, |x, y| {
        let colors = [
            [255, 20, 20, 255],
            [20, 255, 20, 255],
            [20, 20, 255, 255],
            [255, 220, 20, 255],
        ];
        let mut color = colors[(x / 32 + (y / 32) * 2) as usize];
        if y % 32 > 20 || x % 32 < 6 {
            color[3] = 0;
        }
        image::Rgba(color)
    });
    let mut encoded = std::io::Cursor::new(Vec::new());
    atlas
        .write_to(&mut encoded, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    let texture_bytes = encoded.into_inner();
    let texture_id = format!("{:x}", Sha256::digest(&texture_bytes));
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
    for (name, phase, style) in [
        ("gpu_texture", 0, "none"),
        ("gpu_flipbook", 30, "none"),
        ("gpu_size_curve", 0, "size"),
        ("gpu_color_curve", 0, "color"),
        ("gpu_rotation_curve", 0, "rotation"),
        ("gpu_all_curves", 30, "all"),
        ("gpu_frame_clamp", 30, "clamp"),
    ] {
        cases.push(json!({"name":name,"scene":gpu_effect_scene(&texture_id,phase,style),"time":0,"requires_compute":true}));
    }
    cases.extend(finite_cases(&texture_id)?);
    cases.extend(depth_blend_cases());
    for (name, ticks) in [
        ("sequence_gpu_empty", 0),
        ("sequence_gpu_burst", 3),
        ("sequence_gpu_drained", 14),
    ] {
        cases.push(json!({"name":name,"scene":gpu_controls::scene(),"time":0,"requires_compute":true,"preview_owner":gpu_controls::OWNER,"preview_ticks":ticks}));
    }
    cases.extend(gpu_visibility::cases(&cases, &camera)?);
    cases.extend(gpu_shapes::cases(gpu_scene(0))?);
    cases.extend(particle_billboards::cases(gpu_scene(0), &camera));
    cases.extend(particle_trails::cases(gpu_scene(0), &camera, &texture_id));
    cases.extend(soft_trails::cases(gpu_scene(0), &camera));
    let effect_program = effect_materials::program(&texture_id);
    cases.extend(effect_materials::cases(
        gpu_scene(0),
        &camera,
        effect_program["id"].as_str().unwrap(),
    ));
    cases.extend(decal_work::cases(&texture_id));
    cases.extend(staging_work::cases(&texture_id));
    let fixture = json!({"texture_id":texture_id,"texture_bytes":texture_bytes,"program":program,"program_id":id,"post_programs":post_programs,"effect_program":effect_program,"camera":camera,"cases":cases});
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
        serde_json::from_str(&renderer.missing_material_programs(probe.presentation_ref()))
            .unwrap();
    let assets: Value =
        serde_json::from_str(&renderer.render_asset_ids(probe.presentation_ref(), Vec::new()))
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
    // Textures participate in discovery, retention and pre-publication admission.
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    let textured = builder
        .build(
            serde_json::from_value(cases[18]["scene"].clone()).unwrap(),
            17,
        )?
        .presentation();
    let missing: Value =
        serde_json::from_str(&renderer.missing_textures(&textured, Vec::new())).unwrap();
    let assets: Value =
        serde_json::from_str(&renderer.render_asset_ids(&textured, Vec::new())).unwrap();
    if missing != json!([texture_id])
        || assets["textures"] != json!([texture_id])
        || renderer.prepare_scene_render_pipeline(&textured).is_ok()
    {
        return Err("GPU texture discovery/admission/ownership failed".into());
    }
    renderer.import_texture(&texture_id, &texture_bytes)?;
    pollster::block_on(renderer.import_material_program(
        effect_program["id"].as_str().unwrap(),
        effect_program["source"].as_str().unwrap().as_bytes(),
    )?)?;

    let mut wrong_grid = textured.clone();
    let owner = wrong_grid
        .iter_mut()
        .find(|e| e.gpu_particle_emitter.is_some())
        .unwrap();
    let source = owner.gpu_particle_emitter.as_mut().unwrap();
    source.texture.as_mut().unwrap().columns = 3;
    owner.gpu_particle_state.as_mut().unwrap().source_hash =
        engine_features::gpu_particles::gpu_particle_source_hash(source)?;
    // Offscreen active owners still require complete asset admission.
    owner.translation[0] = 1000.;
    owner.world_matrix = None;
    if renderer.prepare_scene_render_pipeline(&wrong_grid).is_ok() {
        return Err("Incompatible offscreen GPU atlas admitted".into());
    }

    let mut post_allocations = None;
    let mut gpu_allocations = None;
    let mut observations = Vec::new();
    let mut soft_trail_allocations = std::collections::BTreeMap::new();
    for case in &cases {
        renderer.set_camera(&case.get("camera").unwrap_or(&camera).to_string())?;
        let source: Scene =
            serde_json::from_value(case["scene"].clone()).map_err(|e| e.to_string())?;
        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        let mut engine = if let Some(owner) = case["preview_owner"].as_str() {
            engine_features::sequence_preview::preview_sequence(
                builder,
                source,
                owner,
                case["preview_ticks"].as_u64().unwrap() as u32,
                17,
            )?
        } else {
            builder.build(source, 17)?
        };
        if let Some(ticks) = case["advance_ticks"].as_u64() {
            engine.advance(ticks as u32, engine_core::InputState::default())?;
        }
        let checkpoint = engine.checkpoint()?;
        let entities = engine.presentation_ref();
        pollster::block_on(renderer.prepare_scene_render_pipeline(entities)?)?;
        renderer.set_presentation_time(
            if case["name"].as_str().unwrap().starts_with("effectmat_") {
                engine.tick() as f32 / 60.
            } else {
                case["time"].as_f64().unwrap() as f32
            },
        )?;
        let layout = engine_features::resolve_world_ui_layout(
            engine.world(),
            &engine_features::UiLayoutRequest {
                device: None,
                viewport: [320., 240.],
                scroll: Default::default(),
            },
        )?;
        renderer.set_ui_views(layout.view_surfaces(1.)?)?;
        renderer.draw_entities_with_trails(
            entities,
            &engine_features::extract_particles(engine.world())?,
            &engine_features::extract_trails(engine.world())?,
        )?;
        let mut decal_work = Value::Null;
        if case["name"].as_str().unwrap().starts_with("decal_work_") {
            let particles = engine_features::extract_particles(engine.world())?;
            let trails = engine_features::extract_trails(engine.world())?;
            let (draw, calls, bytes) = allocations::measure(|| {
                renderer.draw_entities_with_trails(entities, &particles, &trails)
            });
            draw?;
            let capabilities: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            decal_work = json!({"rust_allocation_calls":calls,"rust_requested_bytes":bytes,"effects":capabilities["effects_expansion"]});
        }
        let mut staging_work = Value::Null;
        if case["name"].as_str().unwrap().starts_with("staging_") {
            let particles = engine_features::extract_particles(engine.world())?;
            for _ in 0..2 {
                renderer.draw_entities(entities, &particles)?;
                renderer.capture_rgba()?;
            }
            let before: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            let mut samples = Vec::new();
            let mut pixels = Vec::new();
            for _ in 0..8 {
                #[cfg(feature = "allocation-tracing")]
                engine_render::allocation_probe::reset();
                let (draw, calls, bytes) =
                    allocations::measure(|| renderer.draw_entities(entities, &particles));
                draw?;
                let mut sample = json!({"calls":calls,"requested_bytes":bytes});
                #[cfg(feature = "allocation-tracing")]
                {
                    sample["stages"] = json!(engine_render::allocation_probe::counts());
                    sample["sorting"] = json!(engine_render::allocation_probe::sorting_counts());
                    sample["preparation"] =
                        json!(engine_render::allocation_probe::preparation_counts());
                    sample["environment_diagnostics"] =
                        json!(engine_render::allocation_probe::environment_counts());
                }
                sample["measurement"] = json!("caller_thread_rust_allocations");
                samples.push(sample);
                pixels.push(renderer.capture_rgba()?.pixel_sha256());
            }
            let after: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            staging_work = json!({"samples":samples,"pixels":pixels,"before":before.get("cpu_staging"),"after":after.get("cpu_staging"),"particle_before":before.get("cpu_particle_scratch"),"particle_after":after.get("cpu_particle_scratch")});
        }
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
        if name == "decal_work_clipped" {
            for excess in [false, true] {
                let mut invalid = entities.to_vec();
                if excess {
                    let mut extra = invalid.iter().find(|e| e.decal.is_some()).unwrap().clone();
                    extra.id = "e7700000-0000-4000-8000-999999999999".into();
                    extra.render_pipeline = None;
                    invalid.push(extra);
                } else {
                    invalid
                        .iter_mut()
                        .find(|e| e.decal.is_some())
                        .unwrap()
                        .decal
                        .as_mut()
                        .unwrap()
                        .receiver = "e7700000-0000-4000-8000-999999999999".into();
                }
                let message = renderer
                    .draw_entities(&invalid, &[])
                    .expect_err("Invalid decal draw admitted");
                if !message.contains(if excess {
                    "64 decals"
                } else {
                    "receiver is missing"
                }) {
                    return Err(format!("Unexpected decal admission error: {message}"));
                }
                renderer.draw_entities(entities, &[])?;
                if renderer.capture_rgba()?.pixel_sha256() != capture.pixel_sha256() {
                    return Err("Rejected decal draw retained stale scratch geometry".into());
                }
            }
        }
        if name == "effectmat_quad_tinted" {
            for vertex in [false, true] {
                let mut invalid = entities.to_vec();
                let owner = invalid.iter_mut().find(|e| e.surface.is_some()).unwrap();
                if vertex {
                    owner.surface.as_mut().unwrap().program = id.clone();
                    owner.surface.as_mut().unwrap().parameters.clear();
                } else {
                    owner
                        .surface
                        .as_mut()
                        .unwrap()
                        .parameters
                        .insert("not_declared".into(), json!(1));
                }
                if renderer.prepare_scene_render_pipeline(&invalid).is_ok() {
                    return Err("Invalid effect surface admitted".into());
                }
                renderer.draw_entities_with_trails(
                    entities,
                    &engine_features::extract_particles(engine.world())?,
                    &engine_features::extract_trails(engine.world())?,
                )?;
                if renderer.capture_rgba()?.pixel_sha256() != capture.pixel_sha256() {
                    return Err("Rejected effect surface replaced live pixels".into());
                }
            }
        }
        if name.starts_with("softtrail_") {
            let key = name
                .strip_suffix("_hard")
                .or_else(|| name.strip_suffix("_soft"));
            if let Some(key) = key {
                let allocations = json!({"targets":capabilities["render_targets"],"trail_capacity":capabilities["trails"]["vertex_capacity"]});
                if let Some(before) =
                    soft_trail_allocations.insert(key.to_owned(), allocations.clone())
                    && before != allocations
                {
                    return Err(format!(
                        "{name}: fade style reallocated targets or ribbon vertices"
                    ));
                }
            }
        }
        if let Some(expected) = case["expected_workgroups"].as_u64()
            && gpu_visibility::workgroups(&capabilities) != expected
        {
            return Err(format!("{name}: unexpected GPU workgroups"));
        }
        if let Some(expected) = case["expected_secondary_workgroups"].as_u64() {
            let groups: u64 = capabilities["render_pipeline"]["views"][0]["gpu_particles"]
                .as_array()
                .ok_or("Missing secondary GPU receipts")?
                .iter()
                .map(|v| v["workgroups"].as_u64().unwrap())
                .sum();
            if groups != expected {
                return Err("Secondary view reused primary visibility".into());
            }
        }
        let mut material_reuse = Value::Null;
        if name.starts_with("effectmat_") && name.ends_with("_animated") {
            let mut evolving = engine.restored_candidate(checkpoint.clone())?;
            for _ in 0..8 {
                evolving.advance(1, engine_core::InputState::default())?;
                renderer.set_presentation_time(evolving.tick() as f32 / 60.)?;
                renderer.draw_entities_with_trails(
                    evolving.presentation_ref(),
                    &engine_features::extract_particles(evolving.world())?,
                    &engine_features::extract_trails(evolving.world())?,
                )?;
                renderer.capture_rgba()?;
            }
            let after: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            for key in ["material_binding_creations", "material_buffer_creations"] {
                if capabilities["render_work"][key] != after["render_work"][key] {
                    return Err(format!("{name}: animated parameters allocated {key}"));
                }
            }
            let reused = after["render_work"]["material_binding_reuses"]
                .as_u64()
                .unwrap()
                - capabilities["render_work"]["material_binding_reuses"]
                    .as_u64()
                    .unwrap();
            if reused == 0 || capabilities["render_targets"] != after["render_targets"] {
                return Err(format!("{name}: missing warmed material reuse"));
            }
            material_reuse =
                json!({"ticks":8,"reused":reused,"continued_scene":evolving.checkpoint()?.scene});
            renderer.set_presentation_time(engine.tick() as f32 / 60.)?;
            renderer.draw_entities_with_trails(
                entities,
                &engine_features::extract_particles(engine.world())?,
                &engine_features::extract_trails(engine.world())?,
            )?;
            if renderer.capture_rgba()?.pixel_sha256() != capture.pixel_sha256() {
                return Err(format!("{name}: recycled uniforms changed restored pixels"));
            }
        }
        let mut visibility_continued = Value::Null;
        if case["visibility_probe"] == true {
            let resources = capabilities["gpu_particles"]["resources"].clone();
            let mut away = case.get("camera").unwrap_or(&camera).clone();
            away["target"] = json!([1000, 0, 0]);
            renderer.set_camera(&away.to_string())?;
            let mut evolving = engine.restored_candidate(checkpoint.clone())?;
            for _ in 0..12 {
                evolving.advance(1, engine_core::InputState::default())?;
                if name.starts_with("effectmat_") {
                    renderer.set_presentation_time(evolving.tick() as f32 / 60.)?;
                }
                renderer.draw_entities_with_trails(
                    evolving.presentation_ref(),
                    &engine_features::extract_particles(evolving.world())?,
                    &engine_features::extract_trails(evolving.world())?,
                )?;
            }
            renderer.set_camera(&case.get("camera").unwrap_or(&camera).to_string())?;
            if name.starts_with("effectmat_") {
                renderer.set_presentation_time(evolving.tick() as f32 / 60.)?;
            }
            renderer.draw_entities_with_trails(
                evolving.presentation_ref(),
                &engine_features::extract_particles(evolving.world())?,
                &engine_features::extract_trails(evolving.world())?,
            )?;
            let returned_frame = renderer.capture_rgba()?;
            if matches!(
                name,
                "softtrail_standalone_soft" | "softtrail_particle_soft"
            ) {
                let center = (120 * 320 + 160) * 4;
                if returned_frame.rgba[center] <= capture.rgba[center].saturating_add(20) {
                    return Err("Moving opaque intersection did not change ribbon fade".into());
                }
            }
            let returned = returned_frame.pixel_sha256();
            let continued = evolving.checkpoint()?;
            visibility_continued = serde_json::to_value(&continued.scene).unwrap();
            evolving.restore(checkpoint.clone())?;
            evolving.advance(12, engine_core::InputState::default())?;
            if evolving.checkpoint()? != continued {
                return Err("Offscreen continuation changed state".into());
            }
            if name.starts_with("effectmat_") {
                renderer.set_presentation_time(evolving.tick() as f32 / 60.)?;
            }
            renderer.draw_entities_with_trails(
                evolving.presentation_ref(),
                &engine_features::extract_particles(evolving.world())?,
                &engine_features::extract_trails(evolving.world())?,
            )?;
            if renderer.capture_rgba()?.pixel_sha256() != returned {
                return Err("Camera return changed restored pixels".into());
            }
            let after: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            if name.starts_with("effectmat_") {
                for pointer in [
                    "/particles/billboard_instance_capacity",
                    "/particles/shared_xy_instance_capacity",
                    "/trails/vertex_capacity",
                    "/render_targets",
                ] {
                    if capabilities.pointer(pointer) != after.pointer(pointer) {
                        return Err(format!("Effect material reallocated {pointer}"));
                    }
                }
            }
            if resources != after["gpu_particles"]["resources"] {
                return Err("Visibility reallocated GPU buffers".into());
            }
            if name.starts_with("effectmat_") {
                renderer.set_presentation_time(engine.tick() as f32 / 60.)?;
            }
            renderer.draw_entities_with_trails(
                entities,
                &engine_features::extract_particles(engine.world())?,
                &engine_features::extract_trails(engine.world())?,
            )?;
        }

        if cases[18..25].iter().any(|v| v["name"] == name) {
            let count =
                capabilities["gpu_particles"]["resources"]["allocated_owner_buffers"].clone();
            if gpu_allocations
                .as_ref()
                .is_some_and(|prior| prior != &count)
            {
                return Err("GPU texture/curve/phase edits allocated owner buffers".into());
            }
            gpu_allocations = Some(count);
            let before = capabilities["gpu_particles"]["resources"].clone();
            let mut moving = entities.to_vec();
            for _ in 0..60 {
                for entity in &mut moving {
                    if let (Some(source), Some(state)) =
                        (&entity.gpu_particle_emitter, &mut entity.gpu_particle_state)
                    {
                        state.phase_tick = (state.phase_tick + 1) % source.lifetime_ticks;
                    }
                }
                renderer.draw_entities(&moving, &[])?;
            }
            if name.starts_with("effectmat_") {
                renderer.set_presentation_time(engine.tick() as f32 / 60.)?;
            }
            renderer.draw_entities_with_trails(
                entities,
                &engine_features::extract_particles(engine.world())?,
                &engine_features::extract_trails(engine.world())?,
            )?;
            let after: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            if after["gpu_particles"]["resources"] != before {
                return Err("Steady-state GPU particles allocated buffers".into());
            }
        }
        if name == "blend_weighted_ab" {
            let mut oversized = entities.to_vec();
            for e in &mut oversized {
                if let Some(source) = &mut e.gpu_particle_emitter {
                    source.count = 2049;
                    e.gpu_particle_state.as_mut().unwrap().source_hash =
                        engine_features::gpu_particles::gpu_particle_source_hash(source)?;
                }
            }
            pollster::block_on(renderer.prepare_scene_render_pipeline(&oversized)?)?;
            let failure = renderer
                .draw_entities(&oversized, &[])
                .expect_err("GPU quads bypassed shared weighted limit");
            if !failure.to_string().contains("4096 transparent triangles") {
                return Err(failure.to_string());
            }
            if renderer.capture_rgba()?.rgba != capture.rgba {
                return Err("Oversized weighted draw changed pixels".into());
            }
            let rejected: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            if rejected["cpu_particle_scratch"]["length"] != 0 {
                return Err("Rejected draw retained borrowed particle records".into());
            }
            if rejected["environment_lighting"] != capabilities["environment_lighting"] {
                return Err("Rejected weighted draw changed environment diagnostics".into());
            }
            if rejected["cpu_staging"]["lengths"] != json!([0, 0, 0])
                || rejected["cpu_staging"]["last_view_success"] != false
            {
                return Err("Rejected weighted draw retained staging contents".into());
            }
            pollster::block_on(renderer.prepare_scene_render_pipeline(entities)?)?;
            if name.starts_with("effectmat_") {
                renderer.set_presentation_time(engine.tick() as f32 / 60.)?;
            }
            renderer.draw_entities_with_trails(
                entities,
                &engine_features::extract_particles(engine.world())?,
                &engine_features::extract_trails(engine.world())?,
            )?;
        }
        if name == "finite_world_before" {
            use engine_features::gpu_particles::*;
            let before = capabilities["gpu_particles"]["resources"].clone();
            let mut invalid = entities.to_vec();
            let state = invalid
                .iter_mut()
                .find_map(|e| e.gpu_particle_state.as_mut())
                .unwrap();
            state.stream.as_mut().unwrap().batches[0]
                .birth_frame
                .as_mut()
                .unwrap()[3][3] = 0.;
            if renderer.prepare_scene_render_pipeline(&invalid).is_ok() {
                return Err("Forged GPU birth frame admitted".into());
            }
            let mut evolving = engine.restored_candidate(checkpoint.clone())?;
            for _ in 0..20 {
                evolving.advance(1, engine_core::InputState::default())?;
                if name.starts_with("effectmat_") {
                    renderer.set_presentation_time(evolving.tick() as f32 / 60.)?;
                }
                renderer.draw_entities_with_trails(
                    evolving.presentation_ref(),
                    &engine_features::extract_particles(evolving.world())?,
                    &engine_features::extract_trails(evolving.world())?,
                )?;
            }
            evolving = evolving.edited_candidate(|w| {
                drain_gpu_particles(w, "e5000000-0000-4000-8000-000000000001")
            })?;
            evolving.advance(12, engine_core::InputState::default())?;
            if name.starts_with("effectmat_") {
                renderer.set_presentation_time(evolving.tick() as f32 / 60.)?;
            }
            renderer.draw_entities_with_trails(
                evolving.presentation_ref(),
                &engine_features::extract_particles(evolving.world())?,
                &engine_features::extract_trails(evolving.world())?,
            )?;
            if !gpu_particles_finished(evolving.world(), "e5000000-0000-4000-8000-000000000001")? {
                return Err("Finite fixture failed to drain".into());
            }
            let after: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
            if after["gpu_particles"]["resources"] != before {
                return Err("Finite births/retirement allocated buffers".into());
            }
            if name.starts_with("effectmat_") {
                renderer.set_presentation_time(engine.tick() as f32 / 60.)?;
            }
            renderer.draw_entities_with_trails(
                entities,
                &engine_features::extract_particles(engine.world())?,
                &engine_features::extract_trails(engine.world())?,
            )?;
            if renderer.capture_rgba()?.rgba != capture.rgba {
                return Err("Finite saved inputs did not reconstruct original pixels".into());
            }
        }
        std::fs::write(output.join(format!("{name}.png")), capture.png_bytes()?)
            .map_err(|e| e.to_string())?;
        if engine.checkpoint()? != checkpoint {
            return Err("Rendering mutated state".into());
        }
        let restored = engine.restored_candidate(checkpoint.clone())?;
        if name.starts_with("effectmat_") {
            renderer.set_presentation_time(restored.tick() as f32 / 60.)?;
        }
        renderer.draw_entities_with_trails(
            restored.presentation_ref(),
            &engine_features::extract_particles(restored.world())?,
            &engine_features::extract_trails(restored.world())?,
        )?;
        if renderer.capture_rgba()?.rgba != capture.rgba {
            return Err(format!("{name}: restore redraw differs"));
        }
        if name.starts_with("ui_view_") {
            let pick: Value = serde_json::from_str(&renderer.pick_ui_view(
                entities,
                surfaces::VIEW,
                [84., 84.],
            )?)
            .unwrap();
            if pick["entity"] != surfaces::SOURCE
                || renderer.pick_ui_view(entities, surfaces::VIEW, [21., 21.])? != "null"
                || !renderer.pick(entities, 0.5, 0.5).is_empty()
            {
                return Err("UI view pick/mask/primary separation failed".into());
            }
            renderer.resize(640, 480)?;
            pollster::block_on(renderer.prepare_scene_render_pipeline(entities)?)?;
            renderer.set_ui_views(layout.view_surfaces(2.)?)?;
            if name.starts_with("effectmat_") {
                renderer.set_presentation_time(engine.tick() as f32 / 60.)?;
            }
            renderer.draw_entities_with_trails(
                entities,
                &engine_features::extract_particles(engine.world())?,
                &engine_features::extract_trails(engine.world())?,
            )?;
            let resized: Value = serde_json::from_str(&renderer.pick_ui_view(
                entities,
                surfaces::VIEW,
                [168., 168.],
            )?)
            .unwrap();
            if resized != pick {
                return Err("Resized view pick differs".into());
            }
            renderer.resize(320, 240)?;
            pollster::block_on(renderer.prepare_scene_render_pipeline(entities)?)?;
            renderer.set_ui_views(layout.view_surfaces(1.)?)?;
            if name.starts_with("effectmat_") {
                renderer.set_presentation_time(engine.tick() as f32 / 60.)?;
            }
            renderer.draw_entities_with_trails(
                entities,
                &engine_features::extract_particles(engine.world())?,
                &engine_features::extract_trails(engine.world())?,
            )?;
            if renderer.capture_rgba()?.rgba != capture.rgba {
                return Err("Resize restoration changed pixels".into());
            }
        }
        let pixel =
            |x: usize, y: usize| capture.rgba[(y * 320 + x) * 4..(y * 320 + x) * 4 + 4].to_vec();
        if (name == "gpu_texture" || name == "gpu_frame_clamp")
            && (pixel(160, 120)[0] <= pixel(160, 120)[2]
                || pixel(160, 120)[1] <= pixel(160, 120)[2])
        {
            return Err("GPU atlas did not select yellow cell".into());
        }
        if name == "gpu_flipbook" && pixel(160, 120)[1] <= pixel(160, 120)[0] {
            return Err("GPU atlas did not wrap to green cell".into());
        }
        if name == "post_depth" && pixel(160, 120)[1] <= pixel(160, 120)[0].saturating_add(40) {
            return Err("Depth effect did not identify opaque center".into());
        }
        observations.push(json!({"samples":{"center":pixel(160,120),"corner":pixel(5,5)},"name":name,"pixel_sha256":capture.pixel_sha256(),"exact_restore_pixels":true,"layout":layout,"preview_scene":(case.get("preview_owner").is_some() || name.starts_with("visibility_") || name.starts_with("shape_") || name.starts_with("alignment_") || name.starts_with("tail_") || name.starts_with("softtrail_") || name.starts_with("effectmat_") || name.starts_with("decal_work_") || name.starts_with("staging_")).then_some(&checkpoint.scene),"gpu_visibility":capabilities["gpu_particles"]["draws"],"visibility_continued":visibility_continued,"material_reuse":material_reuse,"decal_work":decal_work,"staging_work":staging_work,"environment_diagnostics":capabilities["environment_lighting"]}));
    }
    for kind in ["standalone", "particle"] {
        let case = |name: &str| {
            observations
                .iter()
                .find(|v| v["name"] == format!("softtrail_{kind}_{name}"))
                .unwrap()
        };
        for (hard, soft) in [
            ("hard", "soft"),
            ("perspective_hard", "perspective_soft"),
            ("weighted_hard", "weighted_soft"),
            ("additive_hard", "additive_soft"),
            ("secondary_hard", "secondary_soft"),
            ("padded_hard", "padded_soft"),
        ] {
            if case(hard)["samples"]["center"][0].as_u64().unwrap()
                <= case(soft)["samples"]["center"][0].as_u64().unwrap() + 20
            {
                return Err(format!("{kind}: soft trail failed to fade {soft}"));
            }
        }
        if case("empty_hard")["pixel_sha256"] != case("empty_soft")["pixel_sha256"] {
            return Err("Soft trail faded without opaque depth".into());
        }
        if case("far")["samples"]["center"][0].as_u64().unwrap()
            <= case("soft")["samples"]["center"][0].as_u64().unwrap() + 20
        {
            return Err("Soft trail did not recover away from wall".into());
        }
    }
    let decal_pixels = |mode: &str| {
        observations
            .iter()
            .find(|v| v["name"] == format!("decal_work_{mode}"))
            .unwrap()["pixel_sha256"]
            .clone()
    };
    for mode in ["clipped", "shifted", "rotated"] {
        if decal_pixels(mode) == decal_pixels("hidden") {
            return Err("Decal fixture rendered no visible marks".into());
        }
    }
    if decal_pixels("clipped") == decal_pixels("shifted")
        || decal_pixels("clipped") == decal_pixels("rotated")
    {
        return Err("Moving or rotating the decal did not change pixels".into());
    }
    for kind in ["quad", "standalone", "attached"] {
        let item = |mode: &str| {
            observations
                .iter()
                .find(|v| v["name"] == format!("effectmat_{kind}_{mode}"))
                .unwrap()
        };
        for (a, b) in [
            ("default", "tinted"),
            ("tinted", "cut"),
            ("soft_hard", "soft_soft"),
            ("clockoff", "clockon"),
        ] {
            if item(a)["pixel_sha256"] == item(b)["pixel_sha256"] {
                return Err(format!("{kind}: material counterfactual {a}/{b} unchanged"));
            }
        }
        if item("tinted")["pixel_sha256"] != item("resurrect")["pixel_sha256"] {
            return Err(format!("{kind}: shader did not restore zero source alpha"));
        }
        if item("soft_hard")["samples"]["center"][2].as_u64().unwrap()
            <= item("soft_soft")["samples"]["center"][2].as_u64().unwrap() + 20
        {
            return Err("Material bypassed soft fade".into());
        }
    }
    let tail_pixels = |name: &str| {
        observations
            .iter()
            .find(|v| v["name"] == format!("tail_{name}"))
            .unwrap()["pixel_sha256"]
            .clone()
    };
    for (a, b) in [
        ("none", "curve"),
        ("curve", "textured"),
        ("curve", "straight"),
        ("curve", "camera"),
        ("detached", "cut"),
        ("detached", "expired"),
    ] {
        if tail_pixels(a) == tail_pixels(b) {
            return Err(format!("Missing particle trail visual difference {a}/{b}"));
        }
    }
    for (a, b) in [("none", "break"), ("cut", "expired")] {
        if tail_pixels(a) != tail_pixels(b) {
            return Err(format!("Particle trail leaked geometry {a}/{b}"));
        }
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
        (18, 19),
        (18, 20),
        (18, 21),
        (18, 22),
        (18, 23),
        (19, 24),
    ] {
        if observations[a]["pixel_sha256"] == observations[b]["pixel_sha256"] {
            return Err("Expected visual difference absent".into());
        }
    }
    let pixels = |name: &str| {
        observations.iter().find(|v| v["name"] == name).unwrap()["pixel_sha256"].clone()
    };
    if pixels("finite_world_before") != pixels("finite_world_moved")
        || pixels("finite_local_before") == pixels("finite_local_moved")
        || pixels("finite_drained") != pixels("finite_stopped")
        || pixels("finite_world_moved") == pixels("finite_restarted")
    {
        return Err("Finite world/local birth or lifetime control pixels failed".into());
    }
    for (a, b) in [
        ("shape_disk", "shape_ring"),
        ("shape_sphere", "shape_shell"),
        ("shape_line", "shape_full_cone"),
        ("shape_local_before", "shape_local_moved"),
    ] {
        if pixels(a) == pixels(b) {
            return Err(format!("Shaped pixels unchanged: {a}/{b}"));
        }
    }
    if pixels("shape_world_before") != pixels("shape_world_moved") {
        return Err("Shaped world births followed the owner".into());
    }
    for kind in ["cpu", "gpu"] {
        for (a, b) in [
            ("plain", "aspect"),
            ("aspect", "aligned"),
            ("aligned", "capped"),
            ("aligned", "camera"),
        ] {
            if pixels(&format!("alignment_{kind}_{a}")) == pixels(&format!("alignment_{kind}_{b}"))
            {
                return Err(format!(
                    "Missing billboard geometry difference: {kind} {a}/{b}"
                ));
            }
        }
        for (a, b) in [
            ("stationary", "stationary_fixed"),
            ("parallel", "parallel_fixed"),
        ] {
            if pixels(&format!("alignment_{kind}_{a}")) != pixels(&format!("alignment_{kind}_{b}"))
            {
                return Err(format!("Unstable billboard fallback: {kind} {a}/{b}"));
            }
        }
    }
    let center = |name: &str| {
        observations.iter().find(|v| v["name"] == name).unwrap()["samples"]["center"][0]
            .as_u64()
            .unwrap()
    };
    if center("depth_soft_near") + 10 >= center("depth_hard_near")
        || center("depth_soft_far") <= center("depth_soft_near") + 10
        || center("depth_perspective_soft") + 10 >= center("depth_perspective_hard")
        || pixels("depth_secondary_hard") == pixels("depth_secondary_soft")
        || pixels("blend_sorted_ab") == pixels("blend_sorted_ba")
        || pixels("blend_weighted_ab") == pixels("blend_additive_ab")
    {
        return Err("GPU soft depth or weighted/additive counterfactual failed".into());
    }
    for (a, b) in [
        ("blend_weighted_ab", "blend_weighted_ba"),
        ("blend_additive_ab", "blend_additive_ba"),
    ] {
        let a = image::open(output.join(format!("{a}.png")))
            .map_err(|e| e.to_string())?
            .into_rgba8();
        let b = image::open(output.join(format!("{b}.png")))
            .map_err(|e| e.to_string())?
            .into_rgba8();
        if a.as_raw()
            .iter()
            .zip(b.as_raw())
            .any(|(a, b)| a.abs_diff(*b) > 2)
        {
            return Err("Weighted order exceeds bounded rounding tolerance".into());
        }
    }
    if observations[11]["samples"]["corner"] != observations[13]["samples"]["corner"] {
        return Err("Depth effect tinted the background sentinel".into());
    }
    renderer.set_camera(&camera.to_string())?;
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
    let post_entities = post_engine.presentation_ref();
    pollster::block_on(renderer.prepare_scene_render_pipeline(post_entities)?)?;
    renderer.draw_entities(post_entities, &[])?;
    let baseline = renderer.capture_rgba()?.pixel_sha256();
    for program in [id.clone(), "f".repeat(64)] {
        let mut invalid = post_entities.to_vec();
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
        renderer.draw_entities(post_entities, &[])?;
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
    pollster::block_on(renderer.prepare_scene_render_pipeline(post_entities)?)?;
    renderer.draw_entities(post_entities, &[])?;
    renderer.resize(320, 240)?;
    pollster::block_on(renderer.prepare_scene_render_pipeline(post_entities)?)?;
    renderer.draw_entities(post_entities, &[])?;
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
    missing_view[0].view_texture = Some(Box::new(engine_model::ViewTexture {
        view: "missing".into(),
    }));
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
    let live_gpu = gpu_engine.presentation_ref();
    pollster::block_on(renderer.prepare_scene_render_pipeline(live_gpu)?)?;
    renderer.draw_entities(live_gpu, &[])?;
    let baseline = renderer.capture_rgba()?.pixel_sha256();
    let population = |count| -> Result<Vec<engine_core::RenderEntity>, String> {
        let mut candidate = live_gpu.to_vec();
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
    renderer.draw_entities(live_gpu, &[])?;
    if renderer.capture_rgba()?.pixel_sha256() != baseline {
        return Err("Cancelled GPU candidate changed live pixels".into());
    }
    let superseded = renderer.prepare_scene_render_pipeline(&population(4096)?)?;
    let accepted = renderer.prepare_scene_render_pipeline(&population(1024)?)?;
    if pollster::block_on(superseded).is_ok() {
        return Err("Superseded GPU candidate published".into());
    }
    pollster::block_on(accepted)?;
    renderer.draw_entities(live_gpu, &[])?;
    if renderer.capture_rgba()?.pixel_sha256() != baseline {
        return Err("Candidate admission evicted live GPU population".into());
    }
    let visibility_cost = gpu_visibility::benchmark(&mut renderer)?;
    std::fs::write(
        output.join("visibility-cost.json"),
        serde_json::to_vec_pretty(&visibility_cost).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    let frame_cost = particle_frame_cost(&mut renderer, &output)?;
    let pixels =
        |name| observations.iter().find(|v| v["name"] == name).unwrap()["pixel_sha256"].clone();
    if pixels("visibility_none") == pixels("visibility_secondary")
        || pixels("visibility_none") == pixels("visibility_curve_edge")
        || pixels("finite_world_before") != pixels("visibility_world_detached")
    {
        return Err("Visibility counterfactual pixels failed".into());
    }
    if pixels("sequence_gpu_empty") == pixels("sequence_gpu_burst")
        || pixels("sequence_gpu_empty") != pixels("sequence_gpu_drained")
    {
        return Err("Sequence GPU burst/stop pixels did not follow transport".into());
    }
    let report = json!({"frame_cost":frame_cost,"passed":true,"gpu_texture_curves_reuse_buffers":true,"post_live_edits_reuse_targets":true,"post_resize_roundtrip":true,"post_rejected_candidates_preserved_pixels":true,"gpu_candidate_cancellation_and_supersession":true,"rejected_candidates_preserved_pixels":2,"cases":observations,"capabilities":serde_json::from_str::<Value>(&renderer.capabilities_json()).unwrap()});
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
