//! Paired rendering benchmark: work counts are gates, timings are load-sensitive.
#[path = "support/thread_allocations.rs"]
mod allocations;
#[global_allocator]
static ALLOCATOR: allocations::Allocator = allocations::Allocator;
use engine_core::{EngineBuilder, InputState};
use engine_render::SceneRenderer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::PathBuf, time::Instant};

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
fn main() -> Result<(), String> {
    let output = PathBuf::from(std::env::args().nth(1).ok_or("Pass a fresh report path")?);
    if output.exists() {
        return Err("Report exists".into());
    }
    let source=json!({"format":"engine-material-program","version":1,"parameters":{"amount":{"type":"float","default":0}},"source":"fn material_effect(input: MaterialInput) -> MaterialOutput { var output=material_default(input); output.base_color=vec4<f32>(param_amount(),0.2,1.-param_amount(),0.8); return output; }"}).to_string();
    let program = format!("{:x}", Sha256::digest(source.as_bytes()));
    let mut renderer = pollster::block_on(SceneRenderer::create_native_offscreen([96, 96]))?;
    pollster::block_on(renderer.import_material_program(&program, source.as_bytes())?)?;
    renderer.set_camera(&json!({"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,"distance":4,"ortho_height":3,"fov_y":0.8,"near":0.05,"far":100}).to_string())?;
    let mut cases = Vec::new();
    for (name, owners, views, animated) in [
        ("culled_scene", 0, 0, false),
        ("static_effects", 32, 0, false),
        ("animated_effects", 32, 0, true),
        ("animated_multiview", 32, 2, true),
    ] {
        let mut builder = EngineBuilder::new();
        builder.add_plugin(engine_features::FeaturesPlugin)?;
        let mut engine = builder.build(scene(&program, owners, views), 17)?;
        engine.advance(1, InputState::default())?;
        let checkpoint = serde_json::to_vec(&engine.checkpoint()?).unwrap();
        let mut entities = engine.presentation();
        let particles = engine_features::extract_particles(engine.world())?;
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities)?)?;
        for _ in 0..3 {
            renderer.draw_entities(&entities, &particles)?;
            renderer.capture_rgba()?;
        }
        let before: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
        let mut samples = Vec::new();
        let mut pixels = Vec::new();
        for frame in 0..24 {
            if animated {
                for (index, entity) in entities.iter_mut().enumerate() {
                    if let Some(surface) = entity.surface.as_mut() {
                        surface.parameters.insert(
                            "amount".into(),
                            json!(0.02 + index as f32 * 0.007 + frame as f32 * 0.013),
                        );
                    }
                }
            }
            #[cfg(feature = "allocation-tracing")]
            engine_render::allocation_probe::reset();
            let start = Instant::now();
            let (result, calls, bytes) =
                allocations::measure(|| renderer.draw_entities(&entities, &particles));
            let ms = start.elapsed().as_secs_f64() * 1000.;
            result?;
            let mut sample =
                json!({"submit_ms":ms,"rust_allocation_calls":calls,"rust_requested_bytes":bytes});
            #[cfg(feature = "allocation-tracing")]
            {
                sample["stages"] = json!(engine_render::allocation_probe::counts());
                sample["preparation"] =
                    json!(engine_render::allocation_probe::preparation_counts());
                sample["sorting"] = json!(engine_render::allocation_probe::sorting_counts());
            }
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
        cases.push(json!({"name":name,"entities":entities.len(),"particles":particles.len(),"views":views+1,"animated":animated,"samples":samples,"pixels":pixels,"checkpoint_sha256":format!("{:x}",Sha256::digest(&checkpoint)),"work":work,"render_targets_unchanged":before["render_targets"]==after["render_targets"]}));
    }
    let report = json!({"format":"engine.render-hotpaths@1","profile":if cfg!(debug_assertions){"debug"}else{"release"},"method":"96x96 warmed Metal draw CPU submission; blocking readback outside timing. Rust allocation traffic is benchmark-thread-only, not RSS or driver memory. External load is uncontrolled; compare alternating executable runs and deterministic work counts, not FPS.","cases":cases});
    std::fs::write(output, serde_json::to_vec_pretty(&report).unwrap())
        .map_err(|e| e.to_string())?;
    Ok(())
}
