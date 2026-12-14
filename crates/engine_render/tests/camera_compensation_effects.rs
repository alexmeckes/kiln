#![cfg(feature = "native")]
//! Reuses the runtime-rendering emitter contract to exercise the independent
//! compute billboard pass and soft-depth reconstruction in padded viewports.
use engine_core::RenderEntity;
use engine_features::{ParticleBlend, ParticleDimension, ParticleRenderInstance};
use engine_model::gpu_particles::GpuParticleEmitter;
use engine_render::{CapturedFrame, SceneRenderer};
use serde_json::{Value, json};

fn entity(id: &str, kind: &str, position: [f32; 3], scale: [f32; 3]) -> RenderEntity {
    serde_json::from_value(json!({"id":id,"label":id,"kind":kind,"translation":position,"rotation":[0,0,0,1],"scale":scale,"color":[0.1,0.1,0.1],"role":"object","active":true,"material_features":{"shading":"unlit"}})).unwrap()
}
fn sources(opaque: bool) -> Vec<RenderEntity> {
    let source = GpuParticleEmitter {
        billboard: None,
        shape: Default::default(),
        velocity_shape: Default::default(),
        count: 1,
        lifetime_ticks: 120,
        seed: 73,
        position_extent: [0.; 3],
        velocity_min: [0.; 3],
        velocity_max: [0.; 3],
        acceleration: [0.; 3],
        size: 0.8,
        color: [0., 1., 0., 1.],
        additive: false,
        playing: true,
        texture: None,
        size_curve: Vec::new(),
        color_curve: Vec::new(),
        rotation_curve: Vec::new(),
        emission: None,
        soft_distance: 0.,
    };
    let hash = engine_features::gpu_particles::gpu_particle_source_hash(&source).unwrap();
    let mut gpu = entity("gpu", "none", [0.7, 0.7, -0.3], [1.; 3]);
    gpu.gpu_particle_emitter = Some(Box::new(source));
    gpu.gpu_particle_state =
        Some(serde_json::from_value(json!({"source_hash":hash,"phase_tick":0})).unwrap());
    let mut result = vec![gpu];
    if opaque {
        result.push(entity("opaque", "box", [0.; 3], [1.5, 1.5, 0.2]));
    }
    result
}
fn particle(soft: bool) -> ParticleRenderInstance {
    ParticleRenderInstance {
        billboard: None,
        velocity: None,
        emitter: "cpu".into(),
        serial: 0,
        position: [0., 0., 0.3],
        size: 1.1,
        rotation: 0.,
        color: [1., 0., 0., 1.],
        uv_rect: [0., 0., 1., 1.],
        texture: None,
        mesh: None,
        soft_distance: if soft { 0.8 } else { 0. },
        dimension: ParticleDimension::Billboard,
        blend: ParticleBlend::Alpha,
        layer: 0,
    }
}
#[allow(clippy::too_many_arguments)]
fn render(
    renderer: &mut SceneRenderer,
    overscan: u32,
    compensated: bool,
    perspective: bool,
    target: f32,
    soft: bool,
    opaque: bool,
) -> CapturedFrame {
    let config = json!({"hdr":"required","resolution":{"size":[48,32],"filter":"nearest","overscan":overscan,"snap_camera":compensated,"subpixel_compensation":compensated},"post":{"tone_mapping":"none","fxaa":false,"bloom":{"enabled":false}},"environment":{"clear_color":[0,0,0],"fog_density":0,"shadows":false}});
    pollster::block_on(
        renderer
            .configure_render_pipeline(&config.to_string())
            .unwrap(),
    )
    .unwrap();
    let entities = sources(opaque);
    pollster::block_on(renderer.prepare_scene_render_pipeline(&entities).unwrap()).unwrap();
    renderer.set_camera(&json!({"projection":if perspective {"perspective"} else {"2d"},"target":[target,0,0],"yaw":0,"pitch":0,"distance":8,"ortho_height":4,"fov_y":0.8,"near":0.05,"far":100}).to_string()).unwrap();
    renderer
        .draw_entities(&entities, &[particle(soft)])
        .unwrap();
    renderer.capture_rgba().unwrap()
}
fn close(a: &CapturedFrame, b: &CapturedFrame) {
    assert_eq!([a.width, a.height], [b.width, b.height]);
    let error = a
        .rgba
        .iter()
        .zip(&b.rgba)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap();
    assert!(
        error <= 1,
        "padded effect viewport differs by {error} output codes"
    );
}
fn center_red(frame: &CapturedFrame) -> u8 {
    frame.rgba[((frame.height / 2 * frame.width + frame.width / 2) * 4) as usize]
}
fn green_pixels(frame: &CapturedFrame) -> usize {
    frame
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[1] > p[0].saturating_add(20))
        .count()
}

#[test]
fn padded_perspective_compute_billboards_and_soft_depth_match_visible_view() {
    let mut renderer =
        pollster::block_on(SceneRenderer::create_native_offscreen([192, 128])).unwrap();
    renderer.set_grid(false);
    renderer.set_gizmos(false);
    let plain_hard = render(&mut renderer, 0, false, true, 0., false, true);
    let padded_hard = render(&mut renderer, 2, false, true, 0., false, true);
    close(&plain_hard, &padded_hard);
    let plain_soft = render(&mut renderer, 0, false, true, 0., true, true);
    let padded_soft = render(&mut renderer, 2, false, true, 0., true, true);
    close(&plain_soft, &padded_soft);
    assert!(
        center_red(&padded_hard) > center_red(&padded_soft) + 20,
        "soft depth must visibly fade the intersecting red particle"
    );
    let unoccluded = render(&mut renderer, 2, false, true, 0., true, false);
    assert!(center_red(&unoccluded) > center_red(&padded_soft) + 20);
    assert!(
        green_pixels(&unoccluded) > green_pixels(&padded_soft),
        "opaque depth must occlude compute-driven billboards"
    );
    assert!(
        green_pixels(&padded_soft) > 0,
        "compute particle pass must be observed"
    );
    let before = render(&mut renderer, 2, true, false, 0., true, true);
    let after = render(&mut renderer, 2, true, false, 0.03125, true, true);
    for y in 0..128usize {
        for x in 0..191usize {
            let a = (y * 192 + x + 1) * 4;
            let b = (y * 192 + x) * 4;
            assert!(
                before.rgba[a..a + 4]
                    .iter()
                    .zip(&after.rgba[b..b + 4])
                    .all(|(a, b)| a.abs_diff(*b) <= 1),
                "compensated effects did not scroll one surface pixel at {x},{y}"
            );
        }
    }
    let caps: Value = serde_json::from_str(&renderer.capabilities_json()).unwrap();
    assert_eq!(
        caps["render_pipeline"]["resolved_resolution"]["target"],
        json!([52, 36])
    );
}
