#![allow(dead_code)]
#[cfg(not(feature = "native"))]
#[path = "renderer_presentation_clock.rs"]
mod presentation_clock;
#[cfg(feature = "native")]
use super::{
    Vertex, camera, debug, decals, glb, gpu_bounds, gpu_particles_shader, lighting, lighting2d,
    local_shadows, material, morph, particles, primitives, program_shader, skin, sprites, texture,
    trails, transform,
};
#[cfg(not(feature = "native"))]
struct LineVertex {
    position: [f32; 3],
    color: [f32; 3],
}
#[cfg(not(feature = "native"))]
fn line(lines: &mut Vec<LineVertex>, a: glam::Vec3, b: glam::Vec3, color: [f32; 3]) {
    lines.extend([
        LineVertex {
            position: a.to_array(),
            color,
        },
        LineVertex {
            position: b.to_array(),
            color,
        },
    ]);
}
#[cfg(not(feature = "native"))]
fn pack_vertex_color(rgba: [f32; 4]) -> [u16; 4] {
    rgba.map(|c| {
        if c.is_finite() {
            (c.clamp(0.0, 1.0) * f32::from(u16::MAX)).round() as u16
        } else {
            u16::MAX
        }
    })
}
#[cfg(not(feature = "native"))]
#[derive(Clone)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    uv1: [f32; 2],
    joints: [u16; 4],
    color: [u16; 4],
    weights: [f32; 4],
    tangent: [f32; 4],
}
#[cfg(not(feature = "native"))]
#[path = "renderer_camera.rs"]
mod camera;
#[cfg(not(feature = "native"))]
#[path = "renderer_camera_snap.rs"]
mod camera_snap;
#[cfg(not(feature = "native"))]
#[path = "renderer_debug.rs"]
mod debug;
#[cfg(not(feature = "native"))]
#[path = "renderer_decals.rs"]
mod decals;
#[cfg(not(feature = "native"))]
#[path = "renderer_empty_vec.rs"]
mod empty_vec;
#[cfg(not(feature = "native"))]
#[path = "renderer_environment.rs"]
mod environment;
#[cfg(not(feature = "native"))]
#[path = "renderer_gltf.rs"]
mod glb;
#[cfg(not(feature = "native"))]
#[path = "renderer_gpu_bounds.rs"]
mod gpu_bounds;
#[cfg(not(feature = "native"))]
#[path = "renderer_gpu_particles_shader.rs"]
mod gpu_particles_shader;
#[cfg(not(feature = "native"))]
#[path = "renderer_lighting.rs"]
mod lighting;
#[cfg(not(feature = "native"))]
#[path = "renderer_lighting2d.rs"]
mod lighting2d;
#[cfg(not(feature = "native"))]
#[path = "renderer_local_shadows.rs"]
mod local_shadows;
#[cfg(not(feature = "native"))]
#[path = "renderer_material.rs"]
mod material;
#[cfg(not(feature = "native"))]
#[path = "renderer_morph.rs"]
mod morph;
#[cfg(not(feature = "native"))]
#[path = "renderer_particle_scratch.rs"]
mod particle_scratch;
#[cfg(not(feature = "native"))]
#[path = "renderer_particles.rs"]
mod particles;
#[cfg(not(feature = "native"))]
#[path = "renderer_primitives.rs"]
mod primitives;
#[cfg(not(feature = "native"))]
#[path = "renderer_program_shader.rs"]
mod program_shader;
#[cfg(not(feature = "native"))]
#[path = "renderer_skin.rs"]
mod skin;
#[cfg(not(feature = "native"))]
#[path = "renderer_sprites.rs"]
mod sprites;
#[path = "renderer_sprites_tests.rs"]
mod sprites_tests;
#[cfg(not(feature = "native"))]
#[path = "renderer_terrain.rs"]
mod terrain;
#[cfg(not(feature = "native"))]
#[path = "renderer_texture.rs"]
mod texture;
#[cfg(not(feature = "native"))]
#[path = "renderer_toon.rs"]
mod toon;
#[cfg(not(feature = "native"))]
#[path = "renderer_trails.rs"]
mod trails;
#[path = "renderer_trails_tests.rs"]
mod trails_tests;
#[cfg(not(feature = "native"))]
#[path = "renderer_transform.rs"]
mod transform;
use glam::Vec3;
#[cfg(feature = "gltf-3d")]
fn fixture() -> Vec<u8> {
    let mut buffer = Vec::new();
    for v in [0f32, 0., 0., 1., 0., 0., 0., 1., 0.] {
        buffer.extend(v.to_le_bytes());
    }
    for i in [0u16, 1, 2] {
        buffer.extend(i.to_le_bytes());
    }
    while !buffer.len().is_multiple_of(4) {
        buffer.push(0);
    }
    let json=serde_json::json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"translation":[3,0,0],"children":[1]},{"mesh":0,"translation":[0,2,0],"scale":[2,3,1]}],"meshes":[{"primitives":[{"attributes":{"POSITION":0},"indices":1,"material":0},{"attributes":{"POSITION":0},"indices":1,"material":1}]}],"materials":[{"pbrMetallicRoughness":{"baseColorFactor":[1,0,0,1],"roughnessFactor":0.3,"metallicFactor":0.7}},{"pbrMetallicRoughness":{"baseColorFactor":[0,1,0,1],"roughnessFactor":0.8,"metallicFactor":0.0}}],"buffers":[{"byteLength":buffer.len()}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":6}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[1,1,0]},{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}]}).to_string();
    let mut text = json.into_bytes();
    while !text.len().is_multiple_of(4) {
        text.push(b' ');
    }
    let mut out = Vec::new();
    out.extend(b"glTF");
    out.extend(2u32.to_le_bytes());
    out.extend(((12 + 8 + text.len() + 8 + buffer.len()) as u32).to_le_bytes());
    out.extend((text.len() as u32).to_le_bytes());
    out.extend(b"JSON");
    out.extend(text);
    out.extend((buffer.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(buffer);
    out
}
#[test]
fn shader_validates_and_translates_every_entrypoint_to_webgl() {
    let default = program_shader::default_program();
    for source in [
        program_shader::mesh(&default).as_str(),
        program_shader::sprite(&default).as_str(),
        program_shader::trail(&default).as_str(),
        include_str!("present.wgsl"),
        program_shader::TONE,
        program_shader::COMPOSE,
        program_shader::UI_VIEWS,
        include_str!("oit-resolve.wgsl"),
        include_str!("ui-overlay.wgsl"),
        &format!(
            "{}\n{}",
            include_str!("fullscreen.wgsl"),
            include_str!("outline.wgsl")
        ),
    ] {
        validate_shader(source);
    }
}

#[test]
fn programmable_shader_assembles_all_typed_resources_for_mesh_shadow_and_sprite() {
    use serde_json::json;
    let document = json!({
        "format":"engine-material-program","version":1,
        "parameters":{
            "amount":{"type":"float","default":0.5},
            "offset":{"type":"vec2","default":[0.1,0.2]},
            "tint":{"type":"vec3","default":[1,0.5,0.25]},
            "color":{"type":"vec4","default":[1,1,1,1]}
        },
        "textures":{
            "first":{"asset":"a".repeat(64),"role":"color"},
            "second":{"asset":"b".repeat(64),"role":"data"},
            "third":{"asset":"c".repeat(64),"role":"color"},
            "fourth":{"asset":"d".repeat(64),"role":"data"}
        },
        "source":r#"
            fn material_effect(input: MaterialInput) -> MaterialOutput {
                var output = material_default(input);
                output.uv = input.uv + param_offset();
                output.base_color = param_color() * vec4<f32>(param_tint(), param_amount());
                if input.uv.x > 0.5 {
                    output.base_color *= sample_first(output.uv) * sample_second(output.uv);
                } else {
                    output.base_color *= sample_third(output.uv) * sample_fourth(output.uv);
                }
                output.emission = abs(sin(input.world_position + vec3<f32>(input.time_seconds)));
                output.normal = normalize(input.normal + vec3<f32>(0.0,0.1,0.0));
                return output;
            }
        "#
    });
    let program =
        engine_assets::MaterialProgram::parse(&serde_json::to_vec(&document).unwrap()).unwrap();
    let compiled = program.compile().unwrap();
    for source in [
        program_shader::mesh(&compiled.wgsl),
        program_shader::sprite(&compiled.wgsl),
    ] {
        validate_shader(&source);
    }
}

#[test]
fn authored_helpers_cannot_collide_with_renderer_owned_declarations() {
    // Every one of these names was an engine declaration before namespacing.
    // They are valid public helper identifiers, independent of renderer changes.
    let source = r#"
        fn aces(value:f32)->f32 { return value; }
        fn camera()->f32 { return 0.1; }
        fn Camera()->f32 { return 0.2; }
        fn engine_material()->f32 { return 0.3; }
        fn vertex_main()->f32 { return 0.4; }
        fn fragment_shadow()->f32 { return 0.5; }
        fn sprite_vertex()->f32 { return 0.6; }
        fn SpriteInput()->f32 { return 0.7; }
        fn material_effect(input:MaterialInput)->MaterialOutput {
            var output=material_default(input);
            output.emission=vec3<f32>(aces(camera()+Camera()+engine_material()+vertex_main()+fragment_shadow()+sprite_vertex()+SpriteInput()));
            return output;
        }
    "#;
    let value = serde_json::json!({"format":"engine-material-program","version":1,"source":source});
    let program =
        engine_assets::MaterialProgram::parse(&serde_json::to_vec(&value).unwrap()).unwrap();
    for source in [
        program_shader::mesh(&program.compile().unwrap().wgsl),
        program_shader::sprite(&program.compile().unwrap().wgsl),
    ] {
        validate_shader(&source);
    }
}

fn validate_shader(source: &str) {
    let module = naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(source)));
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    for entry in &module.entry_points {
        let mut out = String::new();
        let options = naga::back::glsl::Options {
            version: naga::back::glsl::Version::Embedded {
                version: 300,
                is_webgl: true,
            },
            writer_flags: naga::back::glsl::WriterFlags::ADJUST_COORDINATE_SPACE,
            binding_map: Default::default(),
            zero_initialize_workgroup_memory: true,
        };
        let pipeline = naga::back::glsl::PipelineOptions {
            shader_stage: entry.stage,
            entry_point: entry.name.clone(),
            multiview: None,
        };
        let mut writer = naga::back::glsl::Writer::new(
            &mut out,
            &module,
            &info,
            &options,
            &pipeline,
            naga::proc::BoundsCheckPolicies::default(),
        )
        .unwrap();
        writer.write().unwrap();
        println!(
            "WGSL valid + GLSL ES 300 generated: {} ({} bytes)",
            entry.name,
            out.len()
        );
    }
}

#[test]
fn perspective_and_orthographic_center_rays_target_the_framed_bounds() {
    let mut camera = camera::Camera::default();
    let roundtrip = camera::Camera::parse(&camera.json()).unwrap();
    assert_eq!(roundtrip.eye(), camera.eye());
    for perspective in [true, false] {
        camera.perspective = perspective;
        camera.frame(Vec3::splat(-2.), Vec3::splat(2.), 1.5);
        let (o, d) = camera.ray(1.5, 0.5, 0.5);
        let closest = o + d * (camera.target - o).dot(d);
        assert!(closest.distance(camera.target) < 0.01);
    }
    assert!(camera::Camera::parse("{}").is_err());
    println!("Camera perspective/orthographic rays and serialization passed");
}

#[cfg(not(feature = "gltf-3d"))]
#[test]
fn glb_parse_reports_disabled_when_gltf_3d_feature_is_off() {
    let err = glb::parse(b"glTF").err().unwrap();
    assert!(err.contains("gltf-3d"), "unexpected error: {err}");
}

#[cfg(feature = "gltf-3d")]
#[test]
fn glb_preserves_hierarchy_geometry_and_primitive_materials() {
    let bytes = fixture();
    let asset = glb::parse(&bytes).unwrap();
    assert_eq!(asset.primitives.len(), 2);
    assert_eq!(asset.min, Vec3::new(3., 2., 0.));
    assert_eq!(asset.max, Vec3::new(5., 5., 0.));
    assert_eq!(asset.primitives[0].color, [1., 0., 0.]);
    assert!((asset.primitives[0].metallic - 0.7).abs() < 0.0001);
    assert_eq!(asset.primitives[0].vertices[0].normal, [0., 0., 1.]);
    assert!(glb::parse(&bytes[..20]).is_err());
    assert!(glb::parse(b"not a mesh").is_err());
    println!(
        "GLB nested transforms, two material primitives, indices, generated normals, bounds and invalid input passed"
    );
}

#[cfg(feature = "gltf-3d")]
#[test]
fn glb_rejects_out_of_range_triangle_indices() {
    let mut bytes = fixture();
    let index_start = bytes.len() - 8;
    bytes[index_start..index_start + 2].copy_from_slice(&u16::MAX.to_le_bytes());
    assert!(
        glb::parse(&bytes)
            .err()
            .unwrap()
            .contains("triangle_indices")
    );
}

#[cfg(feature = "gltf-3d")]
#[test]
fn glb_rejects_oversized_accessors_before_allocating_geometry() {
    let bytes = fixture();
    let old_length = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let mut json: serde_json::Value = serde_json::from_slice(&bytes[20..20 + old_length]).unwrap();
    json["accessors"][0]["count"] = 500_001.into();
    let mut text = json.to_string().into_bytes();
    while !text.len().is_multiple_of(4) {
        text.push(b' ');
    }
    let mut out = bytes[..12].to_vec();
    out.extend((text.len() as u32).to_le_bytes());
    out.extend(b"JSON");
    out.extend(text);
    out.extend(&bytes[20 + old_length..]);
    let length = out.len() as u32;
    out[8..12].copy_from_slice(&length.to_le_bytes());
    assert!(glb::parse(&out).err().unwrap().contains("accessor_bounds"));
}

fn png(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    use image::ImageEncoder;
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(pixels, width, height, image::ExtendedColorType::Rgba8)
        .unwrap();
    bytes
}

#[cfg(feature = "gltf-3d")]
fn unpack(bytes: &[u8]) -> (serde_json::Value, Vec<u8>) {
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    (
        serde_json::from_slice(&bytes[20..20 + len]).unwrap(),
        bytes[28 + len..].to_vec(),
    )
}
#[cfg(feature = "gltf-3d")]
fn pack(document: serde_json::Value, mut blob: Vec<u8>) -> Vec<u8> {
    let mut text = document.to_string().into_bytes();
    while !text.len().is_multiple_of(4) {
        text.push(b' ');
    }
    while !blob.len().is_multiple_of(4) {
        blob.push(0);
    }
    let mut out = Vec::from(*b"glTF");
    out.extend(2u32.to_le_bytes());
    out.extend((28 + text.len() as u32 + blob.len() as u32).to_le_bytes());
    out.extend((text.len() as u32).to_le_bytes());
    out.extend(b"JSON");
    out.extend(text);
    out.extend((blob.len() as u32).to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(blob);
    out
}
#[cfg(feature = "gltf-3d")]
fn textured_fixture() -> Vec<u8> {
    let (mut json, mut blob) = unpack(&fixture());
    let uv_offset = blob.len();
    for v in [0f32, 0., 1., 0., 0., 1.] {
        blob.extend(v.to_le_bytes());
    }
    let image_offset = blob.len();
    let encoded = png(2, 1, &[255, 0, 0, 255, 0, 0, 255, 255]);
    blob.extend(&encoded);
    json["bufferViews"].as_array_mut().unwrap().extend([
        serde_json::json!({"buffer":0,"byteOffset":uv_offset,"byteLength":24}),
        serde_json::json!({"buffer":0,"byteOffset":image_offset,"byteLength":encoded.len()}),
    ]);
    json["accessors"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"bufferView":2,"componentType":5126,"count":3,"type":"VEC2"}));
    json["images"] = serde_json::json!([{"bufferView":3,"mimeType":"image/png"}]);
    json["samplers"] = serde_json::json!([{"wrapS":33071,"wrapT":33648,"minFilter":9728,"magFilter":9728}, {"wrapS":10497,"minFilter":9987,"magFilter":9729}]);
    json["textures"] = serde_json::json!([{"source":0,"sampler":0},{"source":0,"sampler":1}]);
    for index in 0..2 {
        json["meshes"][0]["primitives"][index]["attributes"]["TEXCOORD_0"] = 2.into();
        json["materials"][index]["pbrMetallicRoughness"]["baseColorTexture"] =
            serde_json::json!({"index":index});
    }
    json["buffers"][0]["byteLength"] = blob.len().into();
    pack(json, blob)
}

#[test]
fn texture_decode_preserves_pixels_and_builds_linear_light_mipmaps() {
    let encoded = png(2, 1, &[0, 0, 0, 255, 255, 255, 255, 128]);
    let image = texture::decode(&encoded).unwrap();
    assert_eq!(image.levels[0].rgba, [0, 0, 0, 255, 255, 255, 255, 128]);
    assert_eq!(image.levels.len(), 2);
    assert_eq!(image.levels[1].rgba, [188, 188, 188, 192]);
    assert_eq!(image.bytes(), 12);
    assert!(image.has_alpha);
    assert!(
        texture::decode_with_budget(&encoded, 11)
            .err()
            .unwrap()
            .contains("budget")
    );
    let odd = texture::from_rgba(3, 1, vec![0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255, 255]);
    assert_eq!(
        odd.levels[1].rgba,
        [156, 156, 156, 255],
        "NPOT mip must include every source texel"
    );
}

#[test]
fn png_and_jpeg_decode_have_explicit_format_dimension_and_source_limits() {
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 100)
        .encode(
            &[200, 80, 20].repeat(16),
            4,
            4,
            image::ExtendedColorType::Rgb8,
        )
        .unwrap();
    let decoded = texture::decode(&jpeg).unwrap();
    assert_eq!((decoded.levels[0].width, decoded.levels[0].height), (4, 4));
    for (actual, expected) in decoded.levels[0].rgba[..3].iter().zip([200u8, 80, 20]) {
        assert!((*actual as i16 - expected as i16).abs() <= 3);
    }
    assert!(texture::decode(b"invalid").is_err());
    assert!(
        texture::decode(&vec![0; texture::MAX_SOURCE_BYTES + 1])
            .err()
            .unwrap()
            .contains("encoded limit")
    );
    let too_wide = png(4097, 1, &vec![255; 4097 * 4]);
    assert!(texture::decode(&too_wide).is_err());
}

#[cfg(feature = "gltf-3d")]
#[test]
fn glb_textures_preserve_uvs_materials_samplers_and_share_decoded_images() {
    let parsed = glb::parse(&textured_fixture()).unwrap();
    assert_eq!(
        parsed.images.len(),
        1,
        "Two samplers must share one decoded image"
    );
    assert_eq!(parsed.textures.len(), 2);
    assert_eq!(parsed.primitives[0].color_texture, Some(0));
    assert_eq!(parsed.primitives[1].color_texture, Some(1));
    assert_eq!(parsed.primitives[0].vertices[2].uv, [0., 1.]);
    assert!(parsed.primitives.iter().all(|p| p.has_uv));
    assert_eq!(parsed.textures[&0].sampler.u, texture::Wrap::Clamp);
    assert_eq!(parsed.textures[&0].sampler.v, texture::Wrap::Mirror);
    assert!(!parsed.textures[&0].sampler.mipmaps);
    assert!(!parsed.textures[&0].sampler.mag_linear);
    assert!(parsed.textures[&1].sampler.mip_linear);
    assert_eq!(
        parsed.images[&0].levels[0].rgba,
        [255, 0, 0, 255, 0, 0, 255, 255]
    );
}

#[cfg(feature = "gltf-3d")]
#[test]
fn glb_texture_failures_are_explicit_instead_of_silent_fallbacks() {
    let (base, blob) = unpack(&textured_fixture());
    let mut json = base.clone();
    json["meshes"][0]["primitives"][0]["attributes"]
        .as_object_mut()
        .unwrap()
        .remove("TEXCOORD_0");
    assert!(
        glb::parse(&pack(json, blob.clone()))
            .err()
            .unwrap()
            .contains("missing_uv")
    );
    let mut json = base.clone();
    json["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["texCoord"] = 1.into();
    assert!(
        glb::parse(&pack(json, blob.clone()))
            .err()
            .unwrap()
            .contains("missing_uv")
    );
    let mut json = base.clone();
    json["images"][0] = serde_json::json!({"uri":"outside.png"});
    assert!(
        glb::parse(&pack(json, blob.clone()))
            .err()
            .unwrap()
            .contains("external_image")
    );
    let mut json = base.clone();
    json["images"][0]["mimeType"] = "image/jpeg".into();
    assert!(
        glb::parse(&pack(json, blob.clone()))
            .err()
            .unwrap()
            .contains("MIME")
    );
    let mut json = base;
    json["materials"][0]["occlusionTexture"] = serde_json::json!({"index":0});
    let asset = glb::parse(&pack(json, blob)).unwrap();
    assert_eq!(asset.primitives[0].occlusion_texture, Some(0));
}

#[test]
fn generated_primitives_have_complete_uvs_and_a_duplicated_sphere_seam() {
    let (cube, _) = primitives::cube_geometry();
    for vertex in cube.iter().filter(|vertex| vertex.normal[1] == 0.) {
        // A vertical image's top must be world +Y, with +U to the viewer's
        // right for every side. This catches upside-down and mirrored logos.
        let normal = glam::Vec3::from_array(vertex.normal);
        let right = (-normal).cross(glam::Vec3::Y);
        let position = glam::Vec3::from_array(vertex.position);
        assert_eq!(vertex.uv[1], 0.5 - position.y);
        assert_eq!(vertex.uv[0], 0.5 + position.dot(right));
    }
    for face in cube.as_chunks::<4>().0 {
        for corner in [[0., 0.], [0., 1.], [1., 1.], [1., 0.]] {
            assert!(face.iter().any(|vertex| vertex.uv == corner));
        }
    }
    let (sphere, _) = primitives::sphere_geometry();
    let row = &sphere[6 * 21..7 * 21];
    assert!(
        (Vec3::from_array(row[0].position) - Vec3::from_array(row[20].position)).length() < 1e-6
    );
    assert_eq!(row[0].uv, [0., 0.5]);
    assert_eq!(row[20].uv, [1., 0.5]);
}

#[cfg(feature = "gltf-3d")]
#[test]
fn checked_in_texture_fixture_has_two_textured_parts_and_one_shared_image() {
    let bytes = include_bytes!(
        "../../../assets/775e4782601308d3727fa42c96802fefd184f1d64a4910381eb8dd3f8f2a6b79.glb"
    );
    let asset = glb::parse(bytes).unwrap();
    assert_eq!(asset.primitives.len(), 2);
    assert_eq!(asset.images.len(), 1);
    assert_eq!(asset.textures.len(), 2);
    assert_eq!(asset.images[&0].mip_count, 7);
    #[cfg(not(target_arch = "wasm32"))]
    assert!(asset.images[&0].needs_gpu_mipmaps());
    #[cfg(target_arch = "wasm32")]
    assert_eq!(asset.images[&0].levels.len(), 7);
    assert_eq!(asset.images[&0].bytes(), 21844);
    assert_eq!(asset.primitives[1].color, [0.4, 1., 0.8]);
    assert!(asset.min.x < -2.5 && asset.max.x > 3.0);
}

#[test]
fn parent_nonuniform_scale_and_child_rotation_keep_exact_shear_for_render_and_pick() {
    let parent = glam::Mat4::from_scale(Vec3::new(2., 1., 1.));
    let child = glam::Mat4::from_rotation_z(std::f32::consts::FRAC_PI_4);
    let composed = parent * child;
    let (scale, rotation, translation) = composed.to_scale_rotation_translation();
    let entity: engine_core::RenderEntity = serde_json::from_value(serde_json::json!({
        "id":"test","label":"Child","kind":"box","translation":translation.to_array(),
        "rotation":rotation.to_array(),"scale":scale.to_array(),"color":[1,1,1],
        "role":"object","active":true,"world_matrix":composed.to_cols_array_2d()
    }))
    .unwrap();
    let actual = transform::entity_matrix(&entity);
    let expected = Vec3::new(2.0f32.sqrt(), 0.5f32.sqrt(), 0.);
    assert!(actual.transform_point3(Vec3::X).distance(expected) < 1e-5);
    assert!(
        actual
            .inverse()
            .transform_point3(expected)
            .distance(Vec3::X)
            < 1e-5
    );
    let reconstructed = glam::Mat4::from_scale_rotation_translation(scale, rotation, translation);
    assert!(
        reconstructed.transform_point3(Vec3::X).distance(expected) > 0.01,
        "Regression fixture must distinguish matrix preservation from lossy TRS"
    );
}

fn sprite_entity(id: &str, layer: i32, z: f32) -> engine_core::RenderEntity {
    serde_json::from_value(serde_json::json!({"id":id,"label":"Sprite","kind":"none","translation":[0,0,z],"rotation":[0,0,0,1],"scale":[1,1,1],"color":[1,1,1],"role":"object","active":true,"sprite":{"texture":"a".repeat(64),"layer":layer}})).unwrap()
}
#[test]
fn sprite_layers_preserve_painter_order_and_picking_even_across_textures() {
    let mut entities = vec![
        sprite_entity("low", -1, 100.),
        sprite_entity("top", 1, 0.),
        sprite_entity("behind", 0, 3.),
        sprite_entity("same-layer", 0, 4.),
    ];
    entities[1].sprite.as_mut().unwrap().texture = "b".repeat(64);
    let quads = sprites::quads(&entities).unwrap();
    assert_eq!(
        quads.iter().map(|q| q.entity).collect::<Vec<_>>(),
        ["low", "behind", "same-layer", "top"]
    );
    assert_eq!(
        sprites::pick(&quads, Vec3::new(0., 0., 200.), -Vec3::Z),
        Some("top")
    );
    entities[1].sprite.as_mut().unwrap().tint[3] = 0.;
    let quads = sprites::quads(&entities).unwrap();
    assert_eq!(
        sprites::pick(&quads, Vec3::new(0., 0., 200.), -Vec3::Z),
        Some("same-layer")
    );
}
#[test]
fn tilemaps_expand_top_left_rows_and_atlas_frames_without_picking_empty_cells() {
    let mut map = sprite_entity("map", 0, 0.);
    map.sprite = None;
    map.translation = [10., 20., 0.];
    map.tilemap = Some(Box::new(engine_core::Tilemap {
        texture: "a".repeat(64),
        tile_size: [2., 3.],
        atlas_columns: 2,
        atlas_rows: 2,
        columns: 2,
        tiles: vec![Some(0), None, Some(3), Some(1)],
        ..Default::default()
    }));
    let entities = [map];
    let quads = sprites::quads(&entities).unwrap();
    assert_eq!(quads.len(), 3);
    assert_eq!(quads[1].instance.uv_rect, [0.5, 0.5, 1., 1.]);
    let center = glam::Mat4::from_cols_array_2d(&quads[1].instance.model)
        .transform_point3(Vec3::new(0.5, 0.5, 0.));
    assert_eq!(center, Vec3::new(11., 15.5, 0.));
    assert_eq!(
        sprites::pick(&quads, Vec3::new(13., 18.5, 10.), -Vec3::Z),
        None
    );
    assert_eq!(
        sprites::pick(&quads, Vec3::new(11., 18.5, 10.), -Vec3::Z),
        Some("map")
    );
}
#[test]
fn flat_camera_frame_pan_and_inverse_ray_preserve_xy_board_coordinates() {
    let mut camera = camera::Camera {
        flat_2d: true,
        perspective: false,
        yaw: 0.,
        pitch: 0.,
        ..Default::default()
    };
    camera.frame(Vec3::new(-5., -4., 0.), Vec3::new(5., 4., 0.), 2.);
    assert!((camera.ortho_height - 9.2).abs() < 0.001);
    let world = Vec3::new(2., -1., 0.);
    let projected = camera.matrix(2.).project_point3(world);
    let (origin, direction) = camera.ray(2., projected.x * 0.5 + 0.5, 0.5 - projected.y * 0.5);
    let unprojected = origin + direction * (-origin.z / direction.z);
    assert!(world.distance(unprojected) < 0.001);
    camera.pan(0.1, 0.2, 2.);
    assert_eq!(camera.target.z, 0.);
    assert!(camera.target.x < 0. && camera.target.y > 0.);
    let parsed = camera::Camera::parse(&camera.json()).unwrap();
    assert!(parsed.flat_2d);
}

#[test]
fn debug_point_projection_uses_draw_camera_and_preserves_camera_state() {
    for perspective in [true, false] {
        let camera = camera::Camera {
            target: Vec3::new(2., 3., 4.),
            yaw: 0.,
            pitch: 0.,
            distance: 10.,
            perspective,
            near: 1.,
            far: 100.,
            ..Default::default()
        };
        let before = camera.json();
        let points = [
            [2., 3., 4.],
            [3., 4., 4.],
            [2., 3., 15.],
            [2., 3., 13.5],
            [2., 3., -100.],
        ];
        let result: Vec<Option<[f32; 3]>> = serde_json::from_str(
            &camera
                .project_points_json(2., &serde_json::to_string(&points).unwrap())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(result[0].unwrap()[0..2], [0.5, 0.5]);
        let [x, y, _] = result[1].unwrap();
        assert!(x > 0.5 && y < 0.5);
        let (origin, direction) = camera.ray(2., x, y);
        let projected = origin + direction * ((4. - origin.z) / direction.z);
        assert!(projected.distance(Vec3::new(3., 4., 4.)) < 0.0001);
        assert!(result[2..].iter().all(Option::is_none));
        assert_eq!(camera.json(), before);
    }
    let flat = camera::Camera {
        flat_2d: true,
        perspective: false,
        yaw: 0.,
        pitch: 0.,
        ..Default::default()
    };
    let result: Vec<Option<[f32; 3]>> =
        serde_json::from_str(&flat.project_points_json(1., "[[100,0,0]]").unwrap()).unwrap();
    assert!(
        result[0].unwrap()[0] > 1.,
        "Offscreen points stay projectable for line clipping"
    );
}

#[test]
fn debug_point_projection_rejects_unbounded_or_malformed_requests() {
    let camera = camera::Camera::default();
    for input in ["null", "[[0,1]]", "[[0,0,100000.001]]", "[[0,0,1e300]]"] {
        assert!(camera.project_points_json(1., input).is_err(), "{input}");
    }
    assert!(camera.project_points_json(0., "[]").is_err());
    assert!(
        camera
            .project_points_json(1., &" ".repeat(128 * 1024 + 1))
            .is_err()
    );
    let many = serde_json::to_string(&vec![[0., 0., 0.]; 2049]).unwrap();
    assert!(camera.project_points_json(1., &many).is_err());
    assert_eq!(camera.project_points_json(1., "[]").unwrap(), "[]");
}

#[test]
fn authored_camera_reserves_css_ui_space_in_desktop_portrait_and_landscape() {
    let center = Vec3::new(7., -3., 0.);
    for viewport in [[994., 432.], [320., 568.], [740., 310.], [320., 240.]] {
        let [width, height] = viewport;
        let aspect = width / height;
        let camera =
            camera::Camera::authored_2d(center, 8.8, 11., [108., 12., 136., 12.], viewport, aspect);
        let project = |point| {
            let p = camera.matrix(aspect).project_point3(point);
            [(p.x * 0.5 + 0.5) * width, (0.5 - p.y * 0.5) * height]
        };
        let top_left = project(center + Vec3::new(-5., 4., 0.));
        let bottom_right = project(center + Vec3::new(5., -4., 0.));
        let scale = ((height - 1.) / 244.).min(1.);
        assert!(top_left[0] >= 12. - 0.01 && bottom_right[0] <= width - 12. + 0.01);
        assert!(top_left[1] >= 108. * scale - 0.01);
        assert!(bottom_right[1] <= height - 136. * scale + 0.01);
        let projected = project(center);
        let (o, d) = camera.ray(aspect, projected[0] / width, projected[1] / height);
        assert!((o + d * (-o.z / d.z)).distance(center) < 0.01);
        let restored = camera::Camera::parse(&camera.json()).unwrap();
        assert_eq!(restored.target, camera.target);
    }
    // A Retina-sized framebuffer uses the same aspect and CSS reservations.
    let a = camera::Camera::authored_2d(
        center,
        8.8,
        11.,
        [108., 12., 136., 12.],
        [320., 568.],
        320. / 568.,
    );
    let b = camera::Camera::authored_2d(
        center,
        8.8,
        11.,
        [108., 12., 136., 12.],
        [320., 568.],
        640. / 1136.,
    );
    assert_eq!(a.json(), b.json());
    let extreme = camera::Camera::authored_2d(center, 4000., 4000., [4096.; 4], [800., 800.], 1.);
    assert!(extreme.matrix(1.).is_finite());
    assert!(camera::Camera::parse(&extreme.json()).is_ok());
}

#[cfg(feature = "gltf-3d")]
fn character_entity(
    asset: &glb::ImportedAsset,
    node: usize,
    root: glam::Mat4,
) -> engine_core::RenderEntity {
    let source = &asset.nodes[node];
    let skin = source.skin.map(|i| serde_json::json!({
        "skin_index":i,"joint_world_matrices":asset.skins[i].joints.iter()
            .map(|j| (root*glam::Mat4::from_cols_array_2d(&asset.nodes[*j].world_matrix)).to_cols_array_2d()).collect::<Vec<_>>()
    }));
    serde_json::from_value(serde_json::json!({
        "id":"actor","label":"Actor","kind":"mesh","translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],
        "color":[1,1,1],"role":"object","active":true,"mesh_id":"asset","mesh_node":node,"skin":skin,
        "world_matrix":(root*glam::Mat4::from_cols_array_2d(&source.world_matrix)).to_cols_array_2d()
    })).unwrap()
}

#[cfg(feature = "gltf-3d")]
#[test]
fn two_real_characters_keep_palette_order_and_tight_deformed_bounds() {
    for bytes in [
        include_bytes!("../../../test-assets/characters/Fox/Fox.glb").as_slice(),
        include_bytes!("../../../test-assets/characters/CesiumMan/CesiumMan.glb").as_slice(),
    ] {
        let asset = glb::parse(bytes).unwrap();
        assert!(!asset.skins.is_empty() && asset.animated);
        let root = glam::Mat4::from_scale_rotation_translation(
            Vec3::new(2., 3., 4.),
            glam::Quat::from_rotation_y(0.4),
            Vec3::new(7., -2., 5.),
        );
        let mut rest = Vec::new();
        let mut transformed = Vec::new();
        for part in &asset.primitives {
            let entity = character_entity(&asset, part.node, glam::Mat4::IDENTITY);
            let palette = skin::palette(&entity, &asset.nodes, &asset.skins).unwrap();
            let points = skin::positions(
                &part.vertices,
                palette.as_deref(),
                transform::entity_matrix(&entity),
            )
            .unwrap();
            let second = character_entity(&asset, part.node, root);
            let second_palette = skin::palette(&second, &asset.nodes, &asset.skins).unwrap();
            let second_points = skin::positions(
                &part.vertices,
                second_palette.as_deref(),
                transform::entity_matrix(&second),
            )
            .unwrap();
            for (a, b) in points.iter().zip(&second_points) {
                assert!(
                    (root.transform_point3(*a) - *b).length() < 0.003,
                    "authored root transform applied exactly once"
                );
            }
            rest.extend(points);
            transformed.extend(second_points);
        }
        let bounds = skin::bounds(rest).unwrap();
        assert!((bounds.0 - asset.min).length() < 0.003);
        assert!((bounds.1 - asset.max).length() < 0.003);
        let transformed = skin::bounds(transformed).unwrap();
        assert!(transformed.0.is_finite() && transformed.1.is_finite());
    }
}

#[cfg(feature = "gltf-3d")]
#[test]
fn skin_binding_rejects_wrong_node_skin_count_and_singular_joint() {
    let asset = glb::parse(include_bytes!(
        "../../../test-assets/characters/CesiumMan/CesiumMan.glb"
    ))
    .unwrap();
    let node = asset
        .primitives
        .iter()
        .find(|p| asset.nodes[p.node].skin.is_some())
        .unwrap()
        .node;
    let good = character_entity(&asset, node, glam::Mat4::IDENTITY);
    assert!(skin::palette(&good, &asset.nodes, &asset.skins).is_ok());
    let mut bad = good.clone();
    bad.mesh_node = None;
    assert!(skin::palette(&bad, &asset.nodes, &asset.skins).is_err());
    let mut bad = good.clone();
    bad.mesh_node = Some(u32::MAX);
    assert!(skin::palette(&bad, &asset.nodes, &asset.skins).is_err());
    let mut bad = good.clone();
    bad.skin = None;
    assert!(skin::palette(&bad, &asset.nodes, &asset.skins).is_err());
    let mut bad = good.clone();
    bad.skin.as_mut().unwrap().skin_index = 31;
    assert!(skin::palette(&bad, &asset.nodes, &asset.skins).is_err());
    let mut bad = good.clone();
    bad.skin.as_mut().unwrap().joint_world_matrices.pop();
    assert!(skin::palette(&bad, &asset.nodes, &asset.skins).is_err());
    let mut bad = good;
    bad.skin.as_mut().unwrap().joint_world_matrices[0] = glam::Mat4::ZERO.to_cols_array_2d();
    assert!(skin::palette(&bad, &asset.nodes, &asset.skins).is_err());
}

#[test]
fn four_influence_deformation_moves_bounds_and_actual_triangle_pick() {
    let vertices = vec![
        Vertex {
            position: [0., 0., 0.],
            uv1: [0.; 2],
            normal: [0., 0., 1.],
            uv: [0., 0.],
            joints: [0, 1, 2, 3],
            color: [u16::MAX; 4],
            weights: [0.1, 0.2, 0.3, 0.4],
            tangent: [0., 0., 0., 1.],
        },
        Vertex {
            position: [1., 0., 0.],
            uv1: [0.; 2],
            normal: [0., 0., 1.],
            uv: [0., 0.],
            joints: [0, 1, 2, 3],
            color: [u16::MAX; 4],
            weights: [0.1, 0.2, 0.3, 0.4],
            tangent: [0., 0., 0., 1.],
        },
        Vertex {
            position: [0., 1., 0.],
            uv1: [0.; 2],
            normal: [0., 0., 1.],
            uv: [0., 0.],
            joints: [0, 1, 2, 3],
            color: [u16::MAX; 4],
            weights: [0.1, 0.2, 0.3, 0.4],
            tangent: [0., 0., 0., 1.],
        },
    ];
    let mut palette = [glam::Mat4::IDENTITY; engine_assets::MAX_JOINTS];
    for (index, matrix) in palette[..4].iter_mut().enumerate() {
        *matrix = glam::Mat4::from_translation(Vec3::X * index as f32);
    }
    let points = skin::positions(&vertices, Some(&palette), glam::Mat4::IDENTITY).unwrap();
    assert_eq!(
        skin::bounds(points.iter().copied()),
        Some((Vec3::new(2., 0., 0.), Vec3::new(3., 1., 0.)))
    );
    assert!(
        skin::ray_triangle(
            Vec3::new(2.2, 0.2, 1.),
            -Vec3::Z,
            points[0],
            points[1],
            points[2]
        )
        .is_some()
    );
    assert!(
        skin::ray_triangle(
            Vec3::new(0.2, 0.2, 1.),
            -Vec3::Z,
            points[0],
            points[1],
            points[2]
        )
        .is_none()
    );
    let reflected = glam::Mat4::from_scale(Vec3::new(-1., 1., 1.));
    palette[0] = reflected;
    palette[1] = reflected;
    palette[2] = glam::Mat4::IDENTITY;
    palette[3] = glam::Mat4::IDENTITY;
    let mut singular = vertices;
    singular[0].weights = [0.5, 0., 0.5, 0.];
    assert!(
        skin::positions(&singular, Some(&palette), glam::Mat4::IDENTITY)
            .unwrap_err()
            .contains("singular")
    );
}

#[cfg(feature = "gltf-3d")]
#[test]
fn selected_static_nodes_stay_local_and_legacy_reflections_stay_baked() {
    let original = fixture();
    let asset = glb::parse(&original).unwrap();
    assert_eq!(asset.primitives[0].vertices[0].position, [0., 0., 0.]);
    let selected = character_entity(&asset, 1, glam::Mat4::IDENTITY);
    assert!(
        skin::palette(&selected, &asset.nodes, &asset.skins)
            .unwrap()
            .is_none()
    );
    let points = skin::positions(
        &asset.primitives[0].vertices,
        None,
        transform::entity_matrix(&selected),
    )
    .unwrap();
    assert_eq!(points[0], Vec3::new(3., 2., 0.));
    let (mut json, blob) = unpack(&original);
    json["nodes"][1]["scale"] = serde_json::json!([-2, 3, 1]);
    let legacy = glb::parse(&pack(json, blob)).unwrap();
    assert!(legacy.nodes.is_empty());
    assert_eq!(legacy.min, Vec3::new(1., 2., 0.));
    assert_eq!(legacy.max, Vec3::new(3., 5., 0.));
    assert_eq!(legacy.primitives[0].vertices[0].position, [3., 2., 0.]);
    assert!(skin::palette(&selected, &legacy.nodes, &legacy.skins).is_err());
}

#[cfg(feature = "gltf-3d")]
#[test]
fn malformed_static_attributes_never_enter_unchecked_legacy_readers() {
    for reflected in [false, true] {
        for invalid_type in ["VEC2", "VEC4"] {
            let (mut json, blob) = unpack(&fixture());
            json["accessors"][0]["type"] = invalid_type.into();
            if reflected {
                json["nodes"][1]["scale"] = serde_json::json!([-2, 3, 1]);
            }
            let bytes = pack(json, blob);
            let result = std::panic::catch_unwind(|| glb::parse(&bytes));
            assert!(
                result.is_ok(),
                "malformed accessor must return an error rather than panic"
            );
            assert!(result.unwrap().is_err());
        }
    }
}

#[test]
fn nonexact_weight_sum_does_not_scale_large_mesh_translation() {
    let vertex = Vertex {
        position: [1., 0., 0.],
        uv1: [0.; 2],
        normal: [0., 1., 0.],
        uv: [0., 0.],
        joints: [0, 1, 2, 3],
        color: [u16::MAX; 4],
        weights: [0.33333334, 0.33333334, 0.33333325, 0.],
        tangent: [0., 0., 0., 1.],
    };
    let palette = [glam::Mat4::IDENTITY; engine_assets::MAX_JOINTS];
    let model = glam::Mat4::from_translation(Vec3::new(100_000., 0., 0.));
    let blend = skin::blend(&vertex, &palette);
    assert_ne!(blend.w_axis.w, 1.);
    let position =
        skin::positions(std::slice::from_ref(&vertex), Some(&palette), model).unwrap()[0];
    let local = blend * Vec3::from_array(vertex.position).extend(1.);
    assert_eq!(position, (model * local.truncate().extend(1.)).truncate());
    assert!((position - (model * local).truncate()).length() > 0.001);
}

#[test]
fn generated_solid_winding_agrees_with_surface_normals() {
    for (vertices, indices) in [primitives::cube_geometry(), primitives::sphere_geometry()] {
        for triangle in indices.as_chunks::<3>().0 {
            let [a, b, c] = [
                &vertices[triangle[0] as usize],
                &vertices[triangle[1] as usize],
                &vertices[triangle[2] as usize],
            ];
            let edge1 = Vec3::from_array(b.position) - Vec3::from_array(a.position);
            let edge2 = Vec3::from_array(c.position) - Vec3::from_array(a.position);
            let winding = edge1.cross(edge2);
            if winding.length_squared() > 1e-12 {
                assert!(winding.dot(Vec3::from_array(a.normal)) > 0.);
            }
        }
    }
}

#[cfg(feature = "gltf-3d")]
#[test]
fn material_adapter_preserves_all_roles_and_alpha_without_changing_geometry() {
    let (mut json, blob) = unpack(&textured_fixture());
    json["materials"][0]["normalTexture"] = serde_json::json!({"index":1,"scale":0.25});
    json["materials"][0]["pbrMetallicRoughness"]["metallicRoughnessTexture"] =
        serde_json::json!({"index":0});
    json["materials"][0]["emissiveTexture"] = serde_json::json!({"index":1});
    json["materials"][0]["emissiveFactor"] = serde_json::json!([0.2, 0.3, 0.4]);
    json["materials"][0]["alphaMode"] = "MASK".into();
    json["materials"][0]["alphaCutoff"] = 0.4.into();
    json["materials"][0]["doubleSided"] = true.into();
    json["materials"][0]["pbrMetallicRoughness"]["baseColorFactor"] =
        serde_json::json!([1, 1, 1, 0.6]);
    let original = glb::parse(&textured_fixture()).unwrap();
    let asset = glb::parse(&pack(json, blob)).unwrap();
    let part = &asset.primitives[0];
    assert_eq!(
        (
            part.color_texture,
            part.normal_texture,
            part.metallic_roughness_texture,
            part.emissive_texture
        ),
        (Some(0), Some(1), Some(0), Some(1))
    );
    assert_eq!(part.features.shading, engine_model::MaterialShading::Pbr);
    assert_eq!(part.features.alpha_mode, 1.);
    assert_eq!(part.features.alpha_cutoff, 0.4);
    assert_eq!(part.features.opacity, 0.6);
    assert_eq!(part.features.normal_scale, 0.25);
    assert_eq!(part.features.emissive, [0.2, 0.3, 0.4]);
    assert!(part.features.double_sided);
    assert_eq!(part.indices, original.primitives[0].indices);
    assert_eq!(
        part.vertices.iter().map(|v| v.position).collect::<Vec<_>>(),
        original.primitives[0]
            .vertices
            .iter()
            .map(|v| v.position)
            .collect::<Vec<_>>()
    );
    assert_eq!(asset.images.len(), 1);
    assert_eq!(asset.textures.len(), 2);
    assert_ne!(asset.textures[&0].sampler.u, asset.textures[&1].sampler.u);
}

#[test]
fn linear_material_data_mips_do_not_receive_srgb_transfer() {
    let color = texture::from_rgba(2, 1, vec![0, 0, 0, 0, 255, 255, 255, 255]);
    let data = texture::linear_image(&color);
    assert_eq!(color.levels[0].rgba, data.levels[0].rgba);
    assert_eq!(color.levels[1].rgba, [188, 188, 188, 128]);
    assert_eq!(data.levels[1].rgba, [128, 128, 128, 128]);
    assert_eq!(color.bytes(), data.bytes());
}

#[test]
fn punctual_lights_use_composed_position_direction_and_enforce_capacity() {
    let mut light = sprite_entity("light", 0, 0.);
    light.light = Some(Box::new(engine_core::RenderLight {
        cast_shadows: false,
        shadow_bias: engine_model::DEFAULT_SHADOW_BIAS,
        shadow_normal_bias: engine_model::DEFAULT_SHADOW_NORMAL_BIAS,
        area_size: [1., 1.],
        kind: engine_core::LightKind::Spot,
        color: [0.2, 0.4, 0.8],
        intensity: 12.,
        range: 7.,
        inner_cone: 0.1,
        outer_cone: 0.4,
        enabled: true,
    }));
    light.world_matrix = Some(
        glam::Mat4::from_scale_rotation_translation(
            Vec3::new(2., 3., 4.),
            glam::Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            Vec3::new(5., 6., 7.),
        )
        .to_cols_array_2d(),
    );
    let (uniforms, count) = lighting::extract(&[light.clone()]).unwrap();
    assert_eq!(count, 1);
    assert_eq!(uniforms[0].position_range, [5., 6., 7., 7.]);
    assert!(Vec3::from_slice(&uniforms[0].direction_outer[..3]).distance(Vec3::NEG_X) < 0.00001);
    assert_eq!(uniforms[0].color_intensity, [0.2, 0.4, 0.8, 12.]);
    assert_eq!(uniforms[0].inner_kind[1], 1.);
    assert!(lighting::extract(&vec![light.clone(); 17]).is_err());
    light.light.as_mut().unwrap().enabled = false;
    assert_eq!(lighting::extract(&vec![light; 17]).unwrap().1, 0);
}

#[test]
fn expanded_mesh_instances_are_admitted_before_draw_record_allocation() {
    assert_eq!(material::admit_instances(49_999, 1).unwrap(), 50_000);
    assert!(material::admit_instances(50_000, 1).is_err());
    assert!(material::admit_instances(4096, 2048 * 4096).is_err());
    assert!(material::admit_instances(1, usize::MAX).is_err());
}

#[test]
fn point_light_admission_does_not_require_an_unused_direction() {
    let mut entity = sprite_entity("point", 0, 0.);
    entity.world_matrix = Some(glam::Mat4::from_scale(Vec3::new(1., 1., 0.)).to_cols_array_2d());
    entity.light = Some(Box::new(engine_core::RenderLight {
        cast_shadows: false,
        shadow_bias: engine_model::DEFAULT_SHADOW_BIAS,
        shadow_normal_bias: engine_model::DEFAULT_SHADOW_NORMAL_BIAS,
        area_size: [1., 1.],
        kind: engine_core::LightKind::Point,
        color: [1.; 3],
        intensity: 1.,
        range: 2.,
        inner_cone: 0.,
        outer_cone: 0.5,
        enabled: true,
    }));
    assert_eq!(lighting::extract(&[entity.clone()]).unwrap().1, 1);
    entity.light.as_mut().unwrap().kind = engine_core::LightKind::Spot;
    assert!(lighting::extract(&[entity]).is_err());
}

fn particle_instance(emitter: &str) -> engine_features::ParticleRenderInstance {
    engine_features::ParticleRenderInstance {
        billboard: None,
        velocity: None,
        mesh: None,
        soft_distance: 0.,
        emitter: emitter.into(),
        serial: 0,
        position: [0.; 3],
        size: 2.,
        rotation: 0.,
        color: [0.2, 0.4, 0.7, 0.5],
        uv_rect: [0.25, 0.5, 0.5, 1.],
        texture: None,
        dimension: engine_features::ParticleDimension::Billboard,
        blend: engine_features::ParticleBlend::Alpha,
        layer: 0,
    }
}

#[test]
fn hdr_particles_keep_quad_radiance_and_split_mesh_emission() {
    let mut input = [particle_instance("effect")];
    input[0].color = [4., 2., 0.5, 0.25];
    let camera = camera::Camera::default();
    let frame = particles::frame(
        &input,
        &camera,
        1.,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(frame.billboards[0].quad.instance.tint, input[0].color);
    input[0].mesh = Some("a".repeat(64));
    let meshes = particles::meshes(&input, &Default::default()).unwrap();
    assert_eq!(meshes[0].color, [1., 1., 0.5]);
    let material = meshes[0].material_features.as_ref().unwrap();
    assert_eq!(material.emissive, [3., 1., 0.]);
    assert_eq!(material.opacity, 0.25);
    for color in [[64.01, 0., 0., 1.], [1., 1., 1., 1.01]] {
        input[0].color = color;
        assert!(
            particles::frame(
                &input,
                &camera,
                1.,
                &Default::default(),
                &Default::default()
            )
            .is_err()
        );
    }
}

#[test]
fn billboard_quads_face_camera_preserve_center_size_color_and_atlas() {
    let camera = camera::Camera::default();
    let input = [particle_instance("effect")];
    let frame = particles::frame(
        &input,
        &camera,
        1.5,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert!(frame.xy.is_empty());
    assert_eq!(frame.billboards.len(), 1);
    let quad = &frame.billboards[0].quad;
    let matrix = glam::Mat4::from_cols_array_2d(&quad.instance.model);
    let center = matrix.transform_point3(Vec3::new(0.5, 0.5, 0.));
    let x = matrix.transform_vector3(Vec3::X);
    let y = matrix.transform_vector3(Vec3::Y);
    let towards_camera = (camera.eye() - camera.target).normalize();
    assert!(center.length() < 1e-6);
    assert!((x.length() - 2.).abs() < 1e-6);
    assert!((y.length() - 2.).abs() < 1e-6);
    assert!(x.cross(y).normalize().distance(towards_camera) < 1e-6);
    assert_eq!(quad.instance.uv_rect, input[0].uv_rect);
    assert_eq!(quad.instance.tint, input[0].color);
}

#[test]
fn xy_particles_share_sprite_painter_order_and_do_not_group_across_layers() {
    let entities = [sprite_entity("back", -1, 0.), sprite_entity("front", 2, 0.)];
    let mut inputs = [particle_instance("middle"), particle_instance("top")];
    for particle in &mut inputs {
        particle.dimension = engine_features::ParticleDimension::Xy;
        particle.blend = engine_features::ParticleBlend::Additive;
    }
    inputs[0].layer = 0;
    inputs[1].layer = 3;
    let mut quads = sprites::quads(&entities).unwrap();
    quads.extend(
        particles::frame(
            &inputs,
            &camera::Camera::default(),
            1.,
            &Default::default(),
            &Default::default(),
        )
        .unwrap()
        .xy,
    );
    sprites::sort_quads(&mut quads);
    assert_eq!(
        quads.iter().map(|q| q.entity).collect::<Vec<_>>(),
        ["back", "middle", "front", "top"]
    );
    let batches = sprites::batches(&quads);
    assert_eq!(
        batches.len(),
        4,
        "compatible particles separated by a sprite must not be regrouped"
    );
    assert!(!batches[0].additive);
    assert!(batches[1].additive);
    assert_eq!(batches[1].texture, None);
}

#[test]
fn programmable_sprite_batches_preserve_order_and_complete_surface_identity() {
    let surface = engine_model::SurfaceDefinition {
        program: "a".repeat(64),
        parameters: std::collections::BTreeMap::from([("amount".into(), serde_json::json!(0.5))]),
    };
    let mut entities: Vec<_> = (0..6)
        .map(|i| sprite_entity(&format!("sprite{i}"), i, 0.))
        .collect();
    for entity in &mut entities {
        entity.surface = Some(Box::new(surface.clone()));
    }
    entities[2]
        .surface
        .as_mut()
        .unwrap()
        .parameters
        .insert("amount".into(), serde_json::json!(0.75));
    entities[3].surface.as_mut().unwrap().program = "b".repeat(64);
    entities[4].surface = None;
    let quads = sprites::quads(&entities).unwrap();
    let batches = sprites::batches(&quads);
    assert_eq!(
        batches
            .iter()
            .map(|batch| (batch.start, batch.end))
            .collect::<Vec<_>>(),
        [(0, 2), (2, 3), (3, 4), (4, 5), (5, 6)]
    );
    assert_eq!(batches[0].surface, Some(&surface));
    assert_eq!(
        batches[4].surface,
        Some(&surface),
        "A compatible later sprite must retain its painter position"
    );
    assert_eq!(
        quads.iter().map(|quad| quad.entity).collect::<Vec<_>>(),
        [
            "sprite0", "sprite1", "sprite2", "sprite3", "sprite4", "sprite5"
        ]
    );
}

#[test]
fn authored_surface_can_replace_zero_tint_alpha_on_sprites_and_tiles() {
    let mut sprite = sprite_entity("sprite", 0, 0.);
    sprite.sprite.as_mut().unwrap().tint[3] = 0.;
    let mut tilemap = sprite_entity("tiles", 1, 0.);
    tilemap.sprite = None;
    tilemap.tilemap = Some(
        serde_json::from_value(serde_json::json!({
            "texture":"a".repeat(64),"columns":2,"atlas_columns":1,"atlas_rows":1,"tile_size":[1,1],
            "tiles":[0,null],"tint":[1,1,1,0]
        }))
        .unwrap(),
    );
    let mut entities = [sprite, tilemap];
    assert!(
        sprites::quads(&entities).unwrap().is_empty(),
        "Default transparent quads retain their existing optimization"
    );
    for entity in &mut entities {
        entity.surface = Some(Box::new(engine_model::SurfaceDefinition {
            program: "a".repeat(64),
            parameters: Default::default(),
        }));
    }
    let quads = sprites::quads(&entities).unwrap();
    assert_eq!(
        quads.iter().map(|quad| quad.entity).collect::<Vec<_>>(),
        ["sprite", "tiles"],
        "A programmable alpha may make either geometry visible"
    );
    assert!(
        quads.iter().all(|quad| quad.instance.tint[3] == 0.),
        "Keep the authored input for the shader to interpret"
    );
}

#[test]
fn transparent_mesh_and_particle_centers_share_depth_and_stable_identity_order() {
    use particles::{TransparentEntry as Entry, TransparentItem as Item};
    let mut draws = [
        Entry {
            depth: 2.,
            entity: "near",
            index: 0,
            item: Item::Mesh(0),
        },
        Entry {
            depth: 9.,
            entity: "far",
            index: 2,
            item: Item::Particle(0),
        },
        Entry {
            depth: 9.,
            entity: "far",
            index: 1,
            item: Item::Particle(1),
        },
        Entry {
            depth: 9.,
            entity: "far",
            index: 0,
            item: Item::Mesh(1),
        },
        Entry {
            depth: 5.,
            entity: "middle",
            index: 0,
            item: Item::Particle(2),
        },
    ];
    particles::sort_transparent(&mut draws);
    assert_eq!(
        draws.map(|draw| draw.item),
        [
            Item::Mesh(1),
            Item::Particle(1),
            Item::Particle(0),
            Item::Particle(2),
            Item::Mesh(0)
        ]
    );
}

#[test]
fn particle_culling_retains_partial_quads_and_never_changes_runtime_input() {
    let camera = camera::Camera {
        target: Vec3::ZERO,
        yaw: 0.,
        pitch: 0.,
        perspective: false,
        ortho_height: 10.,
        ..Default::default()
    };
    let mut input = [
        particle_instance("outside"),
        particle_instance("partial"),
        particle_instance("behind"),
    ];
    input[0].position = [20., 0., 0.];
    input[1].position = [5.5, 0., 0.];
    input[2].position = [0., 0., 40.];
    let before = input.clone();
    let frame = particles::frame(
        &input,
        &camera,
        1.,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(frame.culled, 2);
    assert_eq!(frame.billboards.len(), 1);
    assert_eq!(frame.billboards[0].quad.entity, "partial");
    assert_eq!(input, before);
}

#[test]
fn hidden_emitters_suppress_output_without_culling_or_mutating_particle_values() {
    let input = [particle_instance("hidden"), particle_instance("shown")];
    let before = input.clone();
    let hidden = std::collections::BTreeSet::from(["hidden"]);
    let frame = particles::frame(
        &input,
        &camera::Camera::default(),
        1.,
        &hidden,
        &Default::default(),
    )
    .unwrap();
    assert_eq!(frame.hidden, 1);
    assert_eq!(frame.culled, 0);
    assert_eq!(frame.billboards.len(), 1);
    assert_eq!(frame.billboards[0].quad.entity, "shown");
    assert_eq!(input, before);
}

#[test]
fn sprite_flip_reverses_atlas_sampling_without_moving_pivot_bounds() {
    let mut actor = sprite_entity("flipped", 0, 0.);
    let sprite = actor.sprite.as_mut().unwrap();
    sprite.size = [4., 2.];
    sprite.anchor = [0.25, 0.];
    sprite.uv_rect = [0.25, 0.5, 0.75, 1.];
    let entities = [actor.clone()];
    let ordinary = sprites::quads(&entities).unwrap()[0].instance;
    let bounds = sprites::local_bounds(&actor).unwrap();
    actor.sprite.as_mut().unwrap().flip_x = true;
    actor.sprite.as_mut().unwrap().flip_y = true;
    let flipped = [actor];
    let quad = sprites::quads(&flipped).unwrap()[0].instance;
    assert_eq!(quad.model, ordinary.model);
    assert_eq!(quad.uv_rect, [0.75, 1., 0.25, 0.5]);
    assert_eq!(sprites::local_bounds(&flipped[0]).unwrap(), bounds);
    assert_eq!(bounds, (Vec3::new(-1., 0., 0.), Vec3::new(3., 2., 0.)));
}

#[test]
fn local_shadow_planner_covers_six_point_faces_and_bounds_capacity() {
    let mut entity = sprite_entity("shadow-light", 0, 0.);
    entity.translation = [3., 2., -1.];
    entity.world_matrix = None;
    entity.light = Some(Box::new(engine_core::RenderLight {
        kind: engine_core::LightKind::Point,
        color: [1.; 3],
        intensity: 3.,
        range: 20.,
        inner_cone: 0.,
        outer_cone: 0.5,
        enabled: true,
        cast_shadows: true,
        shadow_bias: engine_model::DEFAULT_SHADOW_BIAS,
        shadow_normal_bias: engine_model::DEFAULT_SHADOW_NORMAL_BIAS,
        area_size: [1., 1.],
    }));
    let entities = [entity.clone()];
    let (mut lights, _) = lighting::extract(&entities).unwrap();
    let plan = local_shadows::plan(&entities, &mut lights).unwrap();
    assert_eq!(plan.faces, 6);
    assert_eq!(lights[0].inner_kind[2..], [1., 6.]);
    for face in 0..6 {
        let point = Vec3::from_array(entity.translation) + local_shadows::cube_face(face).0 * 3.;
        let clip = glam::Mat4::from_cols_array_2d(&plan.projections[face]) * point.extend(1.);
        let projected = clip.truncate() / clip.w;
        assert!(projected.x.abs() < 1e-6 && projected.y.abs() < 1e-6);
        assert!((0. ..1.).contains(&projected.z));
    }
    let two = [entity.clone(), entity.clone()];
    let (mut lights, _) = lighting::extract(&two).unwrap();
    assert_eq!(local_shadows::plan(&two, &mut lights).unwrap().faces, 12);
    let three = [entity.clone(), entity.clone(), entity.clone()];
    let (mut lights, _) = lighting::extract(&three).unwrap();
    assert!(local_shadows::plan(&three, &mut lights).is_err());
    entity.light.as_mut().unwrap().kind = engine_core::LightKind::Spot;
    let spots = vec![entity; 12];
    let (mut lights, _) = lighting::extract(&spots).unwrap();
    assert_eq!(local_shadows::plan(&spots, &mut lights).unwrap().faces, 12);
}

#[test]
fn material_uniforms_keep_independent_uv_sets_and_occlusion_strength() {
    let mut authored = engine_core::RenderMaterialFeatures {
        occlusion_strength: 0.25,
        ..Default::default()
    };
    authored.texture_transforms.occlusion.tex_coord = 1;
    authored.texture_transforms.color.offset = [0.5, 0.25];
    authored.texture_transforms.normal.rotation = std::f32::consts::FRAC_PI_2;
    let values = material::Values::authored(&authored)
        .parameters(true)
        .map(f32::from_bits);
    assert_eq!(values[8], 0.25);
    assert_eq!(&values[12..16], &[0.5, 0.25, 1., 1.]);
    assert_eq!(values[12 + 4 * 8 + 6], 1.);
    assert_eq!(
        values[7], 0.,
        "rotated normal maps derive their tangent frame"
    );
}

#[test]
fn unlit_material_uniform_preserves_pbr_defaults_and_splits_batches() {
    let default = material::Values::default().parameters(false);
    let authored = engine_core::RenderMaterialFeatures::default();
    assert_eq!(
        material::Values::authored(&authored).parameters(false),
        default
    );
    assert_eq!(default[9], 0f32.to_bits());
    let unlit = engine_core::RenderMaterialFeatures {
        shading: engine_model::MaterialShading::Unlit,
        ..authored
    };
    let parameters = material::Values::authored(&unlit).parameters(false);
    for index in 0..52 {
        assert_eq!(
            parameters[index],
            if index == 9 {
                1f32.to_bits()
            } else {
                default[index]
            }
        );
    }
    #[cfg(feature = "native")]
    {
        let textures = [super::TextureKey::White; 5];
        let pbr_key = super::MaterialKey::new(textures, default);
        let unlit_key = super::MaterialKey::new(textures, parameters);
        assert!(
            pbr_key != unlit_key,
            "shading modes cannot share a material batch"
        );
    }
}

#[test]
fn camera_distance_lod_windows_are_adjacent_and_side_effect_free() {
    let near = engine_model::LodDefinition {
        min_distance: 0.,
        max_distance: Some(10.),
    };
    let far = engine_model::LodDefinition {
        min_distance: 10.,
        max_distance: None,
    };
    assert!(near.visible_at(9.99));
    assert!(!near.visible_at(10.));
    assert!(far.visible_at(10.));
    assert!(!far.visible_at(f32::NAN));
    assert!(
        engine_model::LodDefinition {
            min_distance: 10.,
            max_distance: Some(10.)
        }
        .validate()
        .is_err()
    );
}

#[test]
fn morph_sampling_precedes_skinning_and_does_not_mutate_shared_geometry() {
    let source = vec![Vertex {
        position: [1., 0., 0.],
        normal: [0., 1., 0.],
        uv: [0.; 2],
        uv1: [0.; 2],
        joints: [0; 4],
        color: [u16::MAX; 4],
        weights: [1., 0., 0., 0.],
        tangent: [1., 0., 0., 1.],
    }];
    let target = engine_assets::MorphTarget {
        positions: vec![[2., 0., 0.]],
        normals: vec![[0.; 3]],
        tangents: vec![[0.; 3]],
    };
    let sampled = morph::vertices(&source, &[target], &[0.5], None).unwrap();
    let mut palette = [glam::Mat4::IDENTITY; engine_assets::MAX_JOINTS];
    palette[0] = glam::Mat4::from_scale(Vec3::splat(3.));
    let positions = skin::positions(
        &sampled,
        Some(&palette),
        glam::Mat4::from_translation(Vec3::Y),
    )
    .unwrap();
    assert_eq!(positions, [Vec3::new(6., 1., 0.)]);
    assert_eq!(source[0].position, [1., 0., 0.]);
    assert!(
        morph::vertices(
            &source,
            &[],
            &[],
            Some(&engine_core::MorphWeights { weights: vec![1.] })
        )
        .is_err()
    );
}

#[cfg(feature = "gltf-3d")]
#[test]
fn legacy_transform_fallback_never_discards_supported_texture_transforms() {
    let (mut json, blob) = unpack(&textured_fixture());
    json["nodes"][0]["scale"] = serde_json::json!([-1, 1, 1]);
    json["extensionsUsed"] = serde_json::json!(["KHR_texture_transform"]);
    json["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["extensions"] =
        serde_json::json!({"KHR_texture_transform":{"offset":[0.2,0.3]}});
    assert!(
        glb::parse(&pack(json, blob))
            .err()
            .unwrap()
            .contains("cannot discard")
    );
}

#[cfg(feature = "gltf-3d")]
#[test]
fn legacy_transform_fallback_never_discards_static_morph_data() {
    for reflected in [false, true] {
        for morph_case in 0..4 {
            let (mut json, blob) = unpack(&fixture());
            if reflected {
                json["nodes"][1]["scale"] = serde_json::json!([-2, 3, 1]);
            } else {
                let node = json["nodes"][1].as_object_mut().unwrap();
                node.remove("translation");
                node.remove("rotation");
                node.remove("scale");
                node.insert(
                    "matrix".into(),
                    serde_json::json!([1, 0, 0, 0, 0.5, 1, 0, 0, 0, 0, 1, 0, 3, 2, 0, 1]),
                );
            }
            // Retain the compatibility path for genuinely static geometry.
            assert!(glb::parse(&pack(json.clone(), blob.clone())).is_ok());
            match morph_case {
                0 => {
                    json["meshes"][0]["primitives"][0]["targets"] =
                        serde_json::json!([{"POSITION":0}])
                }
                1 => json["meshes"][0]["weights"] = serde_json::json!([0]),
                2 => json["nodes"][1]["weights"] = serde_json::json!([0]),
                _ => {
                    json["meshes"][0]["primitives"][0]["targets"] =
                        serde_json::json!([{"POSITION":0}]);
                    json["meshes"][0]["weights"] = serde_json::json!([0.5]);
                }
            }
            assert!(
                glb::parse(&pack(json, blob)).is_err(),
                "reflected={reflected}, morph case={morph_case} must not bake away morph semantics"
            );
        }
    }
}

#[test]
fn lighting2d_extracts_exact_composed_geometry_and_keeps_legacy_unlit() {
    let mut receiver = sprite_entity("receiver", 7, 0.);
    let old = serde_json::to_value(&receiver).unwrap();
    let quads = sprites::quads(std::slice::from_ref(&receiver)).unwrap();
    assert_eq!(quads[0].instance.lighting, [0.; 4]);
    drop(quads);
    receiver.light2d_receiver = Some(Box::new(engine_model::Light2dReceiver {
        mask: 4,
        ..Default::default()
    }));
    let mut lamp = sprite_entity("lamp", 0, 0.);
    lamp.sprite = None;
    lamp.light2d = Some(Box::new(engine_model::Light2dDefinition {
        receiver_mask: 4,
        shadow_mask: 2,
        ..Default::default()
    }));
    lamp.world_matrix = Some(
        glam::Mat4::from_scale_rotation_translation(
            Vec3::new(2., 3., 1.),
            glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            Vec3::new(5., 6., 0.),
        )
        .to_cols_array_2d(),
    );
    let mut occluder = lamp.clone();
    occluder.light2d = None;
    occluder.light2d_occluder = Some(engine_model::Light2dOccluder {
        vertices: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
        mask: 2,
        enabled: true,
    });
    let entities = vec![receiver, lamp, occluder];
    let before = serde_json::to_value(&entities).unwrap();
    let frame = lighting2d::extract(&entities).unwrap();
    assert_eq!(frame.ambient_count, [0.1, 0.1, 0.1, 1.]);
    assert_eq!(frame.counts, [4, 1, 0, 0]);
    assert_eq!(frame.lights[0].position_radius, [5., 6., 5., 0.]);
    assert_eq!(frame.lights[0].masks_layers, [4., 2., -32768., 32767.]);
    assert_eq!(frame.edges[0].mask, [2, 0, 0, 0]);
    assert!((frame.edges[0].endpoints[2] - 5.).abs() < 0.00001);
    assert!((frame.edges[0].endpoints[3] - 8.).abs() < 0.00001);
    assert_eq!(
        sprites::quads(&entities).unwrap()[0].instance.lighting,
        [1., 4., 7., 0.]
    );
    assert_eq!(before, serde_json::to_value(&entities).unwrap());
    assert!(old.get("light2d_receiver").is_none());
    assert_eq!(std::mem::size_of::<lighting2d::Uniforms>(), 6688);
    assert!(std::mem::size_of::<lighting2d::Uniforms>() <= 16_384);
}

#[test]
fn lighting2d_raw_admission_rejects_budget_geometry_and_tilt() {
    let mut lamp = sprite_entity("lamp", 0, 0.);
    lamp.sprite = None;
    lamp.light2d = Some(Box::new(engine_model::Light2dDefinition::default()));
    assert!(lighting2d::extract(&vec![lamp.clone(); 32]).is_ok());
    assert!(lighting2d::extract(&vec![lamp.clone(); 33]).is_err());
    lamp.rotation = glam::Quat::from_rotation_x(0.2).to_array();
    assert!(lighting2d::extract(std::slice::from_ref(&lamp)).is_err());
    lamp.rotation = [0., 0., 0., 1.];
    lamp.light2d.as_mut().unwrap().enabled = false;
    assert!(lighting2d::extract(&vec![lamp.clone(); 33]).is_ok());
    lamp.light2d_receiver = Some(Box::new(engine_model::Light2dReceiver::default()));
    assert!(lighting2d::extract(&[lamp]).is_err());
}

#[test]
fn lighting2d_rejects_duplicate_ambient_and_polygon_overflow_without_mutating_input() {
    let mut entity = sprite_entity("occluder", 0, 0.);
    entity.sprite = None;
    entity.light2d_environment = Some(Box::new(engine_model::Light2dEnvironment::default()));
    assert!(lighting2d::extract(&[entity.clone(), entity.clone()]).is_err());
    entity.light2d_environment = None;
    entity.light2d_occluder = Some(engine_model::Light2dOccluder {
        vertices: vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.]],
        mask: 1,
        enabled: true,
    });
    let mut entities = vec![entity.clone(); 32];
    assert_eq!(
        lighting2d::extract(&entities).unwrap().counts,
        [128, 32, 0, 0]
    );
    entities.push(entity.clone());
    let before = serde_json::to_value(&entities).unwrap();
    assert!(lighting2d::extract(&entities).is_err());
    assert_eq!(serde_json::to_value(&entities).unwrap(), before);
    entity.light2d_occluder.as_mut().unwrap().vertices[1] = [10000., 0.];
    entity.scale = [1000., 1000., 1.];
    assert!(lighting2d::extract(&[entity]).is_err());
}

#[test]
fn lighting2d_skips_zero_output_and_offscreen_ortho_lights_while_preserving_budget() {
    let make_lamp = |id: &str, x: f32, intensity: f32, color: [f32; 3]| {
        let mut e = sprite_entity(id, 0, 0.0);
        e.sprite = None;
        e.translation = [x, 0.0, 0.0];
        e.light2d = Some(Box::new(engine_model::Light2dDefinition {
            color,
            intensity,
            radius: 3.0,
            ..Default::default()
        }));
        e
    };
    let visible = make_lamp("vis", 1.0, 2.0, [1.0, 0.8, 0.5]);
    let zero_intensity = make_lamp("zero-i", 0.0, 0.0, [1.0, 1.0, 1.0]);
    let zero_color = make_lamp("zero-c", 0.0, 2.0, [0.0, 0.0, 0.0]);
    let offscreen = make_lamp("off", 500.0, 2.0, [1.0, 1.0, 1.0]);
    let edge_touching = make_lamp("edge", 12.5, 1.5, [0.5, 1.0, 0.5]); // radius 3 reaches 9.5 <= 10

    let entities = vec![
        visible.clone(),
        zero_intensity.clone(),
        zero_color.clone(),
        offscreen.clone(),
        edge_touching.clone(),
    ];
    let ortho = glam::Mat4::orthographic_rh(-10.0, 10.0, -10.0, 10.0, -10.0, 10.0);
    let mut scratch = None;
    assert!(
        lighting2d::extract_if_active_for_view_into(&entities, Some(ortho), &mut scratch).unwrap()
    );
    let u = scratch.as_ref().unwrap();
    // Only `visible` and `edge_touching` are packed for the orthographic view.
    assert_eq!(u.ambient_count[3], 2.0);
    assert_eq!(u.lights[0].position_radius[0], 1.0);
    assert_eq!(u.lights[1].position_radius[0], 12.5);

    // Perspective / tilted cameras fail open on frustum culling (keep `offscreen`) while still
    // skipping zero-intensity and zero-color lights whose GPU output is strictly zero.
    let persp = glam::Mat4::perspective_rh(1.0, 1.0, 0.1, 100.0)
        * glam::Mat4::look_at_rh(
            glam::Vec3::new(0.0, 0.0, 10.0),
            glam::Vec3::ZERO,
            glam::Vec3::Y,
        );
    assert!(
        lighting2d::extract_if_active_for_view_into(&entities, Some(persp), &mut scratch).unwrap()
    );
    assert_eq!(scratch.as_ref().unwrap().ambient_count[3], 3.0);

    // Admission budget MAX_LIGHTS2D still counts all enabled active lights even when zero-output or offscreen.
    let over_budget = vec![zero_intensity; engine_model::MAX_LIGHTS2D + 1];
    assert!(
        lighting2d::extract_if_active_for_view_into(&over_budget, Some(ortho), &mut scratch)
            .is_err()
    );
    assert!(scratch.is_none());
}

#[test]
fn sort_transparent_with_scratch_matches_reference_stable_order() {
    let mut entries: Vec<particles::TransparentEntry<'static>> = (0..160usize)
        .map(|i| particles::TransparentEntry {
            depth: ((i * 13) % 19) as f32 * 0.5 - 4.0,
            entity: if i % 3 == 0 { "b" } else { "a" },
            index: (i * 7) % 11,
            item: match i % 3 {
                0 => particles::TransparentItem::Mesh(i),
                1 => particles::TransparentItem::Particle(i),
                _ => particles::TransparentItem::Trail(i),
            },
        })
        .collect();
    let mut expected: Vec<(f32, &str, u8, usize, usize)> = entries
        .iter()
        .enumerate()
        .map(|(orig, e)| {
            let k = match e.item {
                particles::TransparentItem::Mesh(_) => 0,
                particles::TransparentItem::Particle(_) => 1,
                particles::TransparentItem::Trail(_) => 2,
            };
            (e.depth, e.entity, k, e.index, orig)
        })
        .collect();
    expected.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.cmp(b.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });
    let mut scratch = Vec::new();
    particles::sort_transparent_with_scratch(&mut entries, &mut scratch);
    let actual_ids: Vec<usize> = entries
        .iter()
        .map(|e| match e.item {
            particles::TransparentItem::Mesh(id)
            | particles::TransparentItem::Particle(id)
            | particles::TransparentItem::Trail(id) => id,
        })
        .collect();
    let expected_ids: Vec<usize> = expected.iter().map(|e| e.4).collect();
    assert_eq!(actual_ids, expected_ids);
}

#[test]
fn weighted_sprite_triangles_share_deformed_picking_bounds_uvs_and_visibility() {
    use engine_core::{RenderSpriteSkin2d, SpriteBone2d, SpriteSkin2d, SpriteVertex2d};
    let mut e = sprite_entity("weighted", 0, 0.);
    e.sprite.as_mut().unwrap().flip_x = true;
    e.sprite.as_mut().unwrap().uv_rect = [0.25, 0.25, 0.75, 0.75];
    let vertex = |p, uv| SpriteVertex2d {
        position: p,
        uv,
        joints: [0; 4],
        weights: [1., 0., 0., 0.],
    };
    e.sprite_skin = Some(Box::new(RenderSpriteSkin2d {
        source: SpriteSkin2d {
            bones: vec![SpriteBone2d {
                entity: "76000000-0000-4000-8000-000000000002".into(),
                inverse_bind: glam::Mat3::IDENTITY.to_cols_array_2d(),
            }],
            vertices: vec![
                vertex([0., 0.], [0., 1.]),
                vertex([1., 0.], [1., 1.]),
                vertex([0., 1.], [0., 0.]),
            ],
            triangles: vec![[0, 1, 2]],
        },
        bone_world: vec![
            glam::Mat3::from_translation(glam::Vec2::new(0.2, 0.1)).to_cols_array_2d(),
        ],
    }));
    let before = e.clone();
    let entities = [e];
    let q = sprites::quads(&entities).unwrap();
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].instance.triangle_uv01, [0.75, 0.75, 0.25, 0.75]);
    assert_eq!(q[0].instance.triangle_uv2, [0.75, 0.25, 1., 0.]);
    assert_eq!(
        sprites::pick(&q, Vec3::new(0.3, 0.2, 10.), -Vec3::Z),
        Some("weighted")
    );
    assert_eq!(
        sprites::pick(&q, Vec3::new(1.1, 1., 10.), -Vec3::Z),
        None,
        "Outside triangle but inside its affine square"
    );
    assert_eq!(
        sprites::local_bounds(&entities[0]),
        Some((Vec3::new(0.2, 0.1, 0.), Vec3::new(1.2, 1.1, 0.)))
    );
    assert_eq!(
        sprites::visible_quads(
            &entities,
            glam::Mat4::from_translation(Vec3::new(10., 0., 0.))
        )
        .unwrap()
        .quads
        .len(),
        0
    );
    assert_eq!(entities[0], before);
    let mut hidden = entities[0].clone();
    hidden.active = false;
    hidden.sprite_skin.as_mut().unwrap().source.vertices[0].weights = [0.; 4];
    assert!(sprites::visible_quads(&[hidden], glam::Mat4::IDENTITY).is_err());
}

#[test]
fn lighting_normal_identity_splits_batches_and_soft_parameters_upload() {
    let mut a = sprite_entity("a", 0, 0.);
    a.light2d_receiver = Some(Box::new(engine_model::Light2dReceiver {
        normal_texture: Some("a".repeat(64)),
        ..Default::default()
    }));
    let mut b = a.clone();
    b.id = "b".into();
    b.light2d_receiver.as_mut().unwrap().normal_texture = Some("b".repeat(64));
    let entities = [a, b];
    let quads = sprites::quads(&entities).unwrap();
    assert_eq!(sprites::batches(&quads).len(), 2);
    assert_eq!(quads[0].instance.lighting[3], 1.);
    let mut lamp = sprite_entity("light", 0, 0.);
    lamp.light2d = Some(Box::new(engine_model::Light2dDefinition {
        height: 3.,
        soft_radius: 0.5,
        ..Default::default()
    }));
    assert_eq!(
        lighting2d::extract(&[lamp]).unwrap().lights[0].shape,
        [3., 0.5, 1., 0.]
    );
}

#[test]
fn lighting2d_spot_cone_falloff_32_lights_and_receiver_emissive_extraction() {
    let mut spot = sprite_entity("spot", 0, 0.);
    spot.sprite = None;
    spot.rotation = glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2).to_array();
    spot.light2d = Some(Box::new(engine_model::Light2dDefinition {
        direction: Some([1., 0.]),
        cone_angle_deg: 60.,
        inner_cone_angle_deg: 30.,
        falloff: 2.5,
        ..Default::default()
    }));
    let mut point = sprite_entity("point", 0, 0.);
    point.sprite = None;
    point.light2d = Some(Box::new(engine_model::Light2dDefinition::default()));

    let mut entities = vec![spot, point.clone()];
    for i in 2..engine_model::MAX_LIGHTS2D {
        let mut extra = point.clone();
        extra.id = format!("light-{i}");
        entities.push(extra);
    }
    let frame = lighting2d::extract(&entities).unwrap();
    assert_eq!(frame.ambient_count[3], 32.);
    // Spot light rotated +90 deg around Z aims along +Y.
    assert_eq!(frame.lights[0].shape, [1., 0., 2.5, 1.]);
    assert!(frame.lights[0].spot[0].abs() < 1e-5);
    assert!((frame.lights[0].spot[1] - 1.).abs() < 1e-5);
    assert!((frame.lights[0].spot[2] - 30f32.to_radians().cos()).abs() < 1e-6);
    assert!((frame.lights[0].spot[3] - 15f32.to_radians().cos()).abs() < 1e-6);
    // Default point light keeps exact omnidirectional defaults.
    assert_eq!(frame.lights[1].shape, [1., 0., 1., 0.]);
    assert_eq!(frame.lights[1].spot, [0., 0., -1., -1.]);

    // Emissive/normal/specular receiver packs into Quad material while keeping 160B Instance stride.
    let mut glowing = sprite_entity("glow", 0, 0.);
    glowing.light2d_receiver = Some(Box::new(engine_model::Light2dReceiver {
        emissive_color: [0.5, 0.25, 1.0],
        emissive_intensity: 4.0,
        normal_strength: 2.0,
        specular_intensity: 1.25,
        shininess: 64.0,
        emissive_texture: Some("c".repeat(64)),
        ..Default::default()
    }));
    let mut plain = sprite_entity("plain", 0, 0.);
    plain.light2d_receiver = Some(Box::new(engine_model::Light2dReceiver::default()));
    let glowing_entities = [glowing, plain];
    let quads = sprites::quads(&glowing_entities).unwrap();
    assert_eq!(
        quads[0].receiver_material.emissive.map(f32::from_bits),
        [2.0, 1.0, 4.0]
    );
    assert_eq!(
        f32::from_bits(quads[0].receiver_material.normal_strength),
        2.0
    );
    assert_eq!(
        f32::from_bits(quads[0].receiver_material.specular_intensity),
        1.25
    );
    assert_eq!(f32::from_bits(quads[0].receiver_material.shininess), 64.0);
    assert_eq!(quads[0].emissive_texture, Some("c".repeat(64).as_str()));
    assert_eq!(sprites::batches(&quads).len(), 2);
    assert_eq!(std::mem::size_of::<sprites::Instance>(), 160);
}

#[test]
fn rectangular_emitters_use_world_orientation_four_shadow_origins_and_capacity() {
    let mut entity = sprite_entity("area", 0, 0.);
    entity.light=Some(serde_json::from_value(serde_json::json!({"kind":"rect","color":[1,1,1],"intensity":20,"range":10,"area_size":[4,2],"cast_shadows":true})).unwrap());
    entity.world_matrix = Some(
        glam::Mat4::from_scale_rotation_translation(
            Vec3::splat(3.),
            glam::Quat::from_rotation_y(0.4),
            Vec3::new(2., 3., 4.),
        )
        .to_cols_array_2d(),
    );
    let (mut lights, n) = lighting::extract(&[entity.clone()]).unwrap();
    assert_eq!(n, 1);
    assert!((Vec3::from_slice(&lights[0].area_x).length() - 2. / 3_f32.sqrt()).abs() < 0.00001);
    let plan = local_shadows::plan(&[entity.clone()], &mut lights).unwrap();
    assert_eq!(plan.faces, 4);
    assert_eq!(lights[0].inner_kind[2..], [1., 4.]);
    let mut mean = Vec3::ZERO;
    for sample in 0..4 {
        let position = lighting::area_sample(&lights[0], sample);
        mean += position;
        let point = position + Vec3::from_slice(&lights[0].direction_outer) * 2.;
        let clip = glam::Mat4::from_cols_array_2d(&plan.projections[sample]) * point.extend(1.);
        let ndc = clip.truncate() / clip.w;
        assert!(ndc.x.abs() < 0.00001 && ndc.y.abs() < 0.00001 && (0. ..1.).contains(&ndc.z));
    }
    assert!((mean / 4. - Vec3::new(2., 3., 4.)).length() < 0.00001);
    let three = vec![entity.clone(); 3];
    let (mut lights, _) = lighting::extract(&three).unwrap();
    assert_eq!(local_shadows::plan(&three, &mut lights).unwrap().faces, 12);
    let four = vec![entity.clone(); 4];
    let (mut lights, _) = lighting::extract(&four).unwrap();
    assert!(local_shadows::plan(&four, &mut lights).is_err());
    let mut shear = glam::Mat4::IDENTITY;
    shear.y_axis.x = 0.3;
    entity.world_matrix = Some(shear.to_cols_array_2d());
    assert!(lighting::extract(&[entity.clone()]).is_err());
    entity.world_matrix = None;
    entity.light.as_mut().unwrap().area_size = [0., 1.];
    assert!(lighting::extract(&[entity]).is_err());
}

#[test]
fn curved_primitives_have_outward_triangles_and_geometric_holes() {
    for kind in ["capsule", "cylinder", "ring"] {
        let (vertices, indices) = primitives::curved_geometry(kind);
        assert!(vertices.len() < u16::MAX as usize);
        for vertex in &vertices {
            let normal = Vec3::from_array(vertex.normal);
            assert!((normal.length() - 1.).abs() < 1e-5);
            assert!(
                vertex
                    .position
                    .iter()
                    .all(|x| x.is_finite() && x.abs() <= 0.500001)
            );
            assert!(vertex.uv.iter().all(|x| (0. ..=1.).contains(x)));
        }
        for tri in indices.as_chunks::<3>().0 {
            let [a, b, c] = tri.map(|i| &vertices[i as usize]);
            let cross = (Vec3::from_array(b.position) - Vec3::from_array(a.position))
                .cross(Vec3::from_array(c.position) - Vec3::from_array(a.position));
            assert!(
                cross.dot(
                    Vec3::from_array(a.normal)
                        + Vec3::from_array(b.normal)
                        + Vec3::from_array(c.normal)
                ) >= -1e-7,
                "{kind}"
            );
        }
        let hit = |x: f32, z: f32| {
            indices
                .as_chunks::<3>()
                .0
                .iter()
                .filter_map(|tri| {
                    let [a, b, c] = tri.map(|i| Vec3::from_array(vertices[i as usize].position));
                    skin::ray_triangle(Vec3::new(x, 2., z), -Vec3::Y, a, b, c)
                })
                .min_by(f32::total_cmp)
        };
        if kind == "ring" {
            assert!(
                hit(0., 0.).is_none(),
                "ring hole must not pick a bounding box"
            );
            assert!(hit(0.35, 0.).is_some());
        } else {
            assert!(hit(0., 0.).is_some());
            assert!(hit(0.49, 0.49).is_none());
        }
    }
}

#[test]
fn debug_geometry_respects_composed_frames_depth_and_complete_capacity() {
    let mut entity = sprite_entity("debug", 0, 0.);
    entity.translation = [10., 20., 30.];
    entity.scale = [2., 3., 4.];
    entity.debug_draw=Some(serde_json::from_value(serde_json::json!({"local":true,"lines":[{"start":[0,0,0],"end":[1,1,1],"color":[1,0,0]}],"circles":[{"center":[0,0,0],"normal":[0,1,0],"radius":1,"color":[0,1,0]}]})).unwrap());
    let before = entity.clone();
    let frame = debug::extract(&[entity.clone()]).unwrap();
    assert_eq!(frame.depth.len(), 66);
    assert!(frame.overlay.is_empty());
    assert_eq!(frame.depth[0].position, [10., 20., 30.]);
    assert_eq!(frame.depth[1].position, [12., 23., 34.]);
    assert_eq!(frame.depth[2].position, frame.depth[65].position);
    assert_eq!(entity, before);
    entity.debug_draw.as_mut().unwrap().depth_test = false;
    let frame = debug::extract(&[entity.clone()]).unwrap();
    assert_eq!(frame.overlay.len(), 66);
    assert!(frame.depth.is_empty());
    entity.active = false;
    entity.debug_draw.as_mut().unwrap().circles =
        vec![entity.debug_draw.as_ref().unwrap().circles[0].clone(); 16];
    assert!(debug::extract(&vec![entity; 9]).is_err());
}

#[test]
fn vertex_program_assembles_identical_color_and_shadow_deformation() {
    let document = serde_json::json!({
        "format":"engine-material-program", "version":1,
        "vertex":{"max_displacement":0.5},
        "parameters":{"amount":{"type":"float","default":0.25}},
        "source":"fn vertex_effect(input: VertexInput) -> VertexOutput { var result = vertex_default(input); result.position.y += param_amount() * sin(input.time_seconds + input.position.x); return result; } fn material_effect(input: MaterialInput) -> MaterialOutput { return material_default(input); }"
    });
    let program =
        engine_assets::MaterialProgram::parse(&serde_json::to_vec(&document).unwrap()).unwrap();
    let shader = program_shader::mesh(&program.compile().unwrap().wgsl);
    validate_shader(&shader);
    assert_eq!(
        shader
            .matches("let deformed = _engine_vertex_deform(")
            .count(),
        4
    );
}

#[test]
fn gpu_particle_shader_has_valid_compute_and_billboard_entrypoints() {
    let module = naga::front::wgsl::parse_str(&gpu_particles_shader::shader()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    let entrypoints: Vec<_> = module
        .entry_points
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(
        entrypoints,
        [
            "simulate",
            "vertex",
            "fragment",
            "accumulation",
            "revealage"
        ]
    );
    assert_eq!(module.entry_points[0].workgroup_size, [64, 1, 1]);
}

#[test]
fn auto_offload_compute_and_compact_webgl2_particle_shaders_validate() {
    // 1. Native/WebGPU auto-offload compute shader validates under strict Naga WGSL checks.
    let compute_wgsl = gpu_particles_shader::auto_offload_compute_shader();
    let compute_module = naga::front::wgsl::parse_str(&compute_wgsl).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&compute_module)
    .unwrap();
    let compute_eps: Vec<_> = compute_module
        .entry_points
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    assert_eq!(compute_eps, ["simulate_auto_cpu"]);
    assert_eq!(compute_module.entry_points[0].workgroup_size, [64, 1, 1]);

    // 2. 48-byte compact CPU/GPU particle render shader validates AND translates every
    //    entrypoint cleanly to WebGL2 GLSL ES 300 (zero compute shaders required).
    let compact_wgsl = gpu_particles_shader::compact_particle_render_shader();
    validate_shader(&compact_wgsl);
    assert_eq!(std::mem::size_of::<particles::CompactParticleGpu>(), 48);
}

#[test]
fn compact_48byte_particle_assembly_sorts_merges_and_frustum_culls() {
    use engine_features::{
        CompactParticleBatch, CompactParticleInstance, CompactParticleSortKey, ParticleBlend,
        ParticleDimension, ParticleFrameScratch, pack_unorm16,
    };
    let mut scratch = ParticleFrameScratch::default();
    scratch
        .compact_billboard_emitters
        .push(CompactParticleBatch {
            emitter: "emitter-a".into(),
            texture: None,
            soft_distance: 0.0,
            dimension: ParticleDimension::Billboard,
            blend: ParticleBlend::Alpha,
            layer: 0,
            start: 0,
            end: 3,
        });
    let uv = [0, 0, pack_unorm16(1.0), pack_unorm16(1.0)];
    // Two visible particles at different depths + one far offscreen particle.
    let pts = [
        ([0.0, 0.0, -2.0, 0.5], 0u32),
        ([0.0, 0.0, -5.0, 0.5], 1u32),
        ([500.0, 0.0, -2.0, 0.5], 2u32),
    ];
    for (idx, (pos_w, serial)) in pts.into_iter().enumerate() {
        scratch.compact_billboards.push(CompactParticleInstance {
            position_width: pos_w,
            color: [1.0, 0.5, 0.25, 1.0],
            height_angle: [0.5, 0.0],
            uv_rect_packed: uv,
        });
        scratch.compact_billboard_keys.push(CompactParticleSortKey {
            depth: 0.0,
            emitter_index: 0,
            serial,
            layer: 0,
            particle_index: idx as u32,
        });
    }
    let camera = camera::Camera::default();
    let vp = camera.matrix(1.0);
    let frustum = gpu_bounds::FrustumPlanes::new(vp);
    let mut out = particles::CompactFrameBuffer::default();
    particles::assemble_compact_frame(&scratch, &camera, Some(&frustum), &mut out);

    assert_eq!(out.frustum_culled, 1);
    assert_eq!(out.billboard_instances.len(), 2);
    assert_eq!(out.billboard_batches.len(), 1);
    assert_eq!(out.billboard_batches[0].start, 0);
    assert_eq!(out.billboard_batches[0].end, 2);
    // Farther particle (-5.0) sorts before nearer particle (-2.0).
    assert_eq!(out.billboard_instances[0].position_width[2], -5.0);
    assert_eq!(out.billboard_instances[1].position_width[2], -2.0);
}

#[cfg(feature = "native")]
#[test]
fn post_shader_assembles_the_real_portable_fullscreen_interface() {
    let source = serde_json::json!({"format":"engine-material-program","version":1,"domain":"post","source":"fn post_effect(input: PostInput) -> vec4<f32> { return mix(screen_color(input.uv),input.color,screen_depth(input.uv)); }"});
    let program =
        engine_assets::MaterialProgram::parse(&serde_json::to_vec(&source).unwrap()).unwrap();
    validate_shader(&super::effects::shader(&program.compile().unwrap().wgsl));
}

#[test]
fn particle_billboard_geometry_aligns_caps_and_falls_back_without_mutating_inputs() {
    use engine_features::{ParticleBillboard, ParticleDimension};
    let mut particle = particle_instance("aligned");
    particle.dimension = ParticleDimension::Xy;
    particle.size = 0.5;
    particle.billboard = Some(ParticleBillboard {
        aspect_ratio: 0.25,
        velocity_aligned: true,
        stretch_seconds: 2.,
        max_length: 3.,
    });
    particle.velocity = Some([2., 0., 0.]);
    let camera = camera::Camera::default();
    let model = |p: &engine_features::ParticleRenderInstance| {
        let input = [p.clone()];
        let frame = particles::frame(
            &input,
            &camera,
            1.,
            &Default::default(),
            &Default::default(),
        )
        .unwrap();
        glam::Mat4::from_cols_array_2d(&frame.xy[0].instance.model)
    };
    let before = particle.clone();
    let m = model(&particle);
    assert!((m.x_axis.truncate().length() - 0.125).abs() < 1e-6);
    assert!((m.y_axis.truncate() - Vec3::new(3., 0., 0.)).length() < 1e-6);
    assert_eq!(particle, before);
    particle.velocity = Some([0.; 3]);
    let stationary = model(&particle);
    assert!((stationary.y_axis.truncate() - Vec3::new(0., 0.5, 0.)).length() < 1e-6);
    particle.velocity = Some([0., 0., 2.]);
    let parallel = model(&particle);
    assert!((parallel.y_axis.truncate() - Vec3::new(0., 3., 0.)).length() < 1e-6);
    particle.rotation = std::f32::consts::FRAC_PI_2;
    particle.velocity = Some([2., 0., 0.]);
    let rotated = model(&particle);
    assert!((rotated.y_axis.truncate() - Vec3::new(0., 3., 0.)).length() < 1e-5);
    particle.billboard.as_mut().unwrap().max_length = 0.1;
    assert!(
        particles::frame(
            &[particle],
            &camera,
            1.,
            &Default::default(),
            &Default::default()
        )
        .is_err()
    );
}

#[test]
fn sprite_domain_shaders_and_stdlib_prelude_translate_to_webgl_glsl() {
    let cases = [
        serde_json::json!({
            "format": "engine-material-program",
            "version": 1,
            "domain": "sprite",
            "parameters": {
                "threshold": {"type": "float", "default": 0.45},
                "edge": {"type": "vec3", "default": [1.0, 0.4, 0.0]}
            },
            "source": r#"
                fn sprite_effect(input: SpriteInput) -> SpriteOutput {
                    var out = sprite_default(input);
                    let n = engine_fbm2d(input.uv * 8.0 + input.world_position * 0.1);
                    let m = smoothstep(param_threshold() - 0.04, param_threshold() + 0.04, n);
                    let rim = smoothstep(param_threshold() - 0.08, param_threshold(), n) * (1.0 - m);
                    out.base_color.a *= m;
                    out.emission = param_edge() * rim;
                    return out;
                }
            "#
        }),
        serde_json::json!({
            "format": "engine-material-program",
            "version": 1,
            "domain": "sprite",
            "parameters": {
                "flash": {"type": "float", "default": 1.0}
            },
            "source": r#"
                fn sprite_effect(input: SpriteInput) -> SpriteOutput {
                    var out = sprite_default(input);
                    let f = clamp(param_flash(), 0.0, 1.0);
                    out.base_color = vec4<f32>(mix(out.base_color.rgb, vec3<f32>(1.0), f), out.base_color.a);
                    out.emission = vec3<f32>(f);
                    return out;
                }
            "#
        }),
        serde_json::json!({
            "format": "engine-material-program",
            "version": 1,
            "domain": "sprite",
            "source": r#"
                fn sprite_effect(input: SpriteInput) -> SpriteOutput {
                    var out = sprite_default(input);
                    let h = engine_hash21(input.uv * 10.0);
                    let vn = engine_value_noise2d(input.uv * 6.0);
                    let dc = engine_sdf_circle(input.uv - vec2<f32>(0.5), 0.4);
                    let db = engine_sdf_box(input.uv - vec2<f32>(0.5), vec2<f32>(0.3, 0.25));
                    let hsv = engine_rgb_to_hsv(out.base_color.rgb);
                    let rgb = engine_hsv_to_rgb(vec3<f32>(fract(hsv.x + input.time_seconds * 0.25), hsv.y, hsv.z));
                    let fr = engine_fresnel(clamp(abs(dc + db), 0.0, 1.0), 2.5);
                    let rm = engine_remap(vn, 0.0, 1.0, 0.2, 0.8);
                    let pal = engine_palette_cos(rm + h * 0.05, vec3<f32>(0.5), vec3<f32>(0.5), vec3<f32>(1.0), vec3<f32>(0.0, 0.33, 0.67));
                    let d = engine_dither_bayer4(input.world_position * 8.0);
                    out.base_color = vec4<f32>(mix(rgb, pal, fr) * (0.75 + 0.25 * d), out.base_color.a);
                    out.emission = pal * fr * 0.5;
                    return out;
                }
            "#
        }),
    ];
    for doc in cases {
        let program =
            engine_assets::MaterialProgram::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
        let compiled = program.compile().unwrap();
        let wgsl = program_shader::sprite_domain(&compiled.wgsl);
        validate_shader(&wgsl);
    }
}

#[test]
fn sky_wgsl_translates_to_wgsl_and_webgl2_glsl_es_300() {
    validate_shader(include_str!("sky.wgsl"));
}

#[test]
fn arena_wgsl_with_two_cascade_shadows_translates_to_wgsl_and_webgl2_glsl_es_300() {
    let shader = program_shader::mesh(&program_shader::default_program());
    assert!(shader.contains("light_projection_far"));
    assert!(shader.contains("_engine_shadow_atlas_sample"));
    validate_shader(&shader);
}

#[test]
fn wave24_local_light_shadow_bias_packs_into_uniforms_and_validates_in_glsl() {
    let mut spot = sprite_entity("spot-bias", 0, 0.);
    spot.light = Some(Box::new(
        serde_json::from_value(serde_json::json!({
            "kind": "spot",
            "color": [1.0, 0.8, 0.6],
            "intensity": 16.0,
            "range": 15.0,
            "outer_cone": 0.65,
            "cast_shadows": true,
            "shadow_bias": 0.0025,
            "shadow_normal_bias": 0.0045
        }))
        .unwrap(),
    ));
    let (uniforms, count) = lighting::extract(&[spot]).unwrap();
    assert_eq!(count, 1);
    assert_eq!(uniforms[0].area_x[3], 0.0025);
    assert_eq!(uniforms[0].area_y[3], 0.0045);

    let shader = program_shader::mesh(&program_shader::default_program());
    assert!(shader.contains("max(light.area_x.w, light.area_y.w * (1.0 - ndotl))"));
    validate_shader(&shader);
}

#[test]
fn wave26_tone_wgsl_with_agx_and_reinhard_translates_to_wgsl_and_webgl2_glsl_es_300() {
    assert!(program_shader::TONE.contains("fn agx("));
    assert!(program_shader::TONE.contains("fn agx_default_contrast_approx("));
    assert!(program_shader::TONE.contains("fn reinhard("));
    validate_shader(program_shader::TONE);
}

#[test]
fn wave30_arena_wgsl_with_fog_sun_scatter_translates_to_wgsl_and_webgl2_glsl_es_300() {
    let shader = program_shader::mesh(&program_shader::default_program());
    assert!(shader.contains("let sun_scatter = _engine_camera.sky_ground.w;"));
    assert!(shader.contains("let sun_align = max(dot(-v, l), 0.0);"));
    validate_shader(&shader);
}

#[test]
fn wave31_sky_and_arena_wgsl_halo_and_shadow_edge_fade_translate_to_wgsl_and_webgl2_glsl_es_300() {
    let sky = include_str!("sky.wgsl");
    assert!(
        sky.contains("let scatter_rgb = vec3<f32>(sky.zenith.w, sky.horizon.w, sky.ground.w);")
    );
    assert!(sky.contains("let sun_align = max(dot(ray, sky.sun_dir_intensity.xyz), 0.0);"));
    validate_shader(sky);

    let mesh = program_shader::mesh(&program_shader::default_program());
    assert!(mesh.contains("fn _engine_shadow_edge_fade("));
    assert!(mesh.contains("smoothstep(0.9, 1.0, edge)"));
    validate_shader(&mesh);
}

#[test]
fn wave32_tone_wgsl_with_cas_sharpen_translates_to_wgsl_and_webgl2_glsl_es_300() {
    assert!(program_shader::TONE.contains("fn cas_sharpen("));
    assert!(program_shader::TONE.contains("if settings.ssao_eye.w > 0.0"));
    validate_shader(program_shader::TONE);
}

#[test]
fn wave33_tone_wgsl_with_ign_debanding_translates_to_wgsl_and_webgl2_glsl_es_300() {
    assert!(program_shader::TONE.contains("fn ign_noise("));
    assert!(program_shader::TONE.contains("if settings.ssao_forward.w > 0.5"));
    validate_shader(program_shader::TONE);
}

#[test]
fn wave34_tone_wgsl_with_bloom_soft_knee_translates_to_wgsl_and_webgl2_glsl_es_300() {
    assert!(program_shader::TONE.contains("let knee = settings.tint.w;"));
    assert!(program_shader::TONE.contains("let soft = clamp(br - threshold + k, 0.0, 2.0 * k);"));
    validate_shader(program_shader::TONE);
}

#[test]
fn wave35_clearcoat_packs_into_uniform_lanes_splits_batches_and_validates_glsl() {
    let default = material::Values::default().parameters(false);
    assert_eq!(default[19], 0f32.to_bits());
    assert_eq!(default[27], 0f32.to_bits());

    let coated = engine_core::RenderMaterialFeatures {
        clearcoat: 0.75,
        clearcoat_roughness: 0.125,
        ..Default::default()
    };
    let params = material::Values::authored(&coated).parameters(false);
    assert_eq!(f32::from_bits(params[19]), 0.75);
    assert_eq!(f32::from_bits(params[27]), 0.125);
    // Outline / 2D sprite lanes (10, 11) must remain untouched.
    assert_eq!(params[10], 0f32.to_bits());
    assert_eq!(params[11], 0f32.to_bits());
    #[cfg(feature = "native")]
    {
        let textures = [super::TextureKey::White; 5];
        let base_key = super::MaterialKey::new(textures, default);
        let coat_key = super::MaterialKey::new(textures, params);
        assert!(
            base_key != coat_key,
            "clearcoat materials cannot share a material batch with non-clearcoat materials"
        );
    }

    let shader = program_shader::mesh(&program_shader::default_program());
    assert!(shader.contains("fn _engine_clearcoat_spec("));
    assert!(shader.contains(
        "let clearcoat = clamp(_engine_surface.transforms[0].rotation_set.w, 0.0, 1.0);"
    ));
    validate_shader(&shader);
}

#[test]
fn wave36_sheen_packs_into_uniform_lanes_splits_batches_and_validates_glsl() {
    let default = material::Values::default().parameters(false);
    assert_eq!(default[35], 0f32.to_bits());
    assert_eq!(default[43], 0f32.to_bits());

    let velvet = engine_core::RenderMaterialFeatures {
        sheen: 0.75,
        sheen_roughness: 0.375,
        ..Default::default()
    };
    let params = material::Values::authored(&velvet).parameters(false);
    assert_eq!(f32::from_bits(params[35]), 0.75);
    assert_eq!(f32::from_bits(params[43]), 0.375);
    // Outline/sprite lanes (10, 11) and clearcoat lanes (19, 27) must remain untouched.
    assert_eq!(params[10], 0f32.to_bits());
    assert_eq!(params[11], 0f32.to_bits());
    assert_eq!(params[19], 0f32.to_bits());
    assert_eq!(params[27], 0f32.to_bits());
    #[cfg(feature = "native")]
    {
        let textures = [super::TextureKey::White; 5];
        let base_key = super::MaterialKey::new(textures, default);
        let sheen_key = super::MaterialKey::new(textures, params);
        assert!(
            base_key != sheen_key,
            "sheen materials cannot share a material batch with non-sheen materials"
        );
    }

    let shader = program_shader::mesh(&program_shader::default_program());
    assert!(shader.contains("fn _engine_sheen_lobe("));
    assert!(
        shader
            .contains("let sheen = clamp(_engine_surface.transforms[2].rotation_set.w, 0.0, 1.0);")
    );
    validate_shader(&shader);
}

#[test]
fn wave37_rim_packs_into_uniform_lane_splits_batches_and_validates_glsl() {
    let default = material::Values::default().parameters(false);
    assert_eq!(default[51], 0f32.to_bits());

    let rimmed = engine_core::RenderMaterialFeatures {
        rim: 2.25,
        ..Default::default()
    };
    let params = material::Values::authored(&rimmed).parameters(false);
    assert_eq!(f32::from_bits(params[51]), 2.25);
    // Outline/sprite (10, 11), clearcoat (19, 27), and sheen (35, 43) lanes stay untouched.
    for lane in [10usize, 11, 19, 27, 35, 43] {
        assert_eq!(params[lane], 0f32.to_bits());
    }
    #[cfg(feature = "native")]
    {
        let textures = [super::TextureKey::White; 5];
        let base_key = super::MaterialKey::new(textures, default);
        let rim_key = super::MaterialKey::new(textures, params);
        assert!(
            base_key != rim_key,
            "rim materials cannot share a material batch with non-rim materials"
        );
    }

    let shader = program_shader::mesh(&program_shader::default_program());
    assert!(shader.contains("let rim = max(_engine_surface.transforms[4].rotation_set.w, 0.0);"));
    validate_shader(&shader);
}

#[test]
fn wave37_transparent_sort_and_mesh_particle_scratch_reuse_zero_realloc() {
    let make_entries = || -> Vec<particles::TransparentEntry<'static>> {
        (0..128usize)
            .map(|i| particles::TransparentEntry {
                depth: ((i * 37) % 128) as f32 * 0.25,
                entity: "mesh",
                index: i,
                item: particles::TransparentItem::Mesh(i),
            })
            .collect()
    };
    let mut reference = make_entries();
    particles::sort_transparent(&mut reference);

    let mut scratch_order = Vec::<u32>::new();
    let mut entries = make_entries();
    particles::sort_transparent_with_scratch(&mut entries, &mut scratch_order);
    let order_ptr = scratch_order.as_ptr();
    let order_cap = scratch_order.capacity();
    assert!(order_cap >= 128);
    for _ in 0..3 {
        entries = make_entries();
        particles::sort_transparent_with_scratch(&mut entries, &mut scratch_order);
        assert_eq!(scratch_order.as_ptr(), order_ptr);
        assert_eq!(scratch_order.capacity(), order_cap);
        assert_eq!(
            entries.iter().map(|e| e.index).collect::<Vec<_>>(),
            reference.iter().map(|e| e.index).collect::<Vec<_>>()
        );
    }

    let samples: Vec<engine_features::ParticleRenderInstance> = (0..16u32)
        .map(|serial| {
            let mut inst = particle_instance("burst");
            inst.serial = serial;
            inst.position = [serial as f32, 0.0, 0.0];
            inst.size = 0.5;
            inst.color = [1.0, 0.8, 0.4, 0.75];
            inst.mesh =
                Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into());
            inst
        })
        .collect();
    let mut mesh_scratch = Vec::new();
    particles::fill_meshes_sorted_into(&samples, &[], &mut mesh_scratch).unwrap();
    assert_eq!(mesh_scratch.len(), 16);
    let mesh_ptr = mesh_scratch.as_ptr();
    let mesh_cap = mesh_scratch.capacity();
    for _ in 0..3 {
        particles::fill_meshes_sorted_into(&samples, &[], &mut mesh_scratch).unwrap();
        assert_eq!(mesh_scratch.len(), 16);
        assert_eq!(mesh_scratch.as_ptr(), mesh_ptr);
        assert_eq!(mesh_scratch.capacity(), mesh_cap);
    }
}

#[test]
fn wave38_decal_frustum_culling_culls_offscreen_keeps_boundary_and_non_finite() {
    let view = glam::Mat4::orthographic_rh(-2.0, 2.0, -2.0, 2.0, 0.1, 20.0)
        * glam::Mat4::look_at_rh(
            glam::Vec3::new(0.0, 0.0, 10.0),
            glam::Vec3::ZERO,
            glam::Vec3::Y,
        );
    let frustum = gpu_bounds::FrustumPlanes::new(view);

    let make_decal =
        |translation: [f64; 3], size: [f32; 3], yaw: f32| -> engine_core::RenderEntity {
            let mut e: engine_core::RenderEntity = serde_json::from_value(serde_json::json!({
                "id": "e8380000-0000-4000-8000-000000000001",
                "label": "DecalTest",
                "kind": "none",
                "translation": translation,
                "rotation": glam::Quat::from_rotation_y(yaw).to_array(),
                "scale": [1.0, 1.0, 1.0],
                "color": [1.0, 1.0, 1.0],
                "role": "object",
                "active": true
            }))
            .unwrap();
            e.decal = Some(Box::new(engine_model::DecalDefinition {
                receiver: "64000000-0000-4000-8000-000000000001".into(),
                texture: "a".repeat(64),
                size,
                offset: 0.01,
                color: [1.0, 1.0, 1.0, 1.0],
                normal_cos: 0.5,
            }));
            e
        };

    let center = make_decal([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0.0);
    let boundary = make_decal([2.4, 0.0, 0.0], [1.0, 1.0, 1.0], 0.0);
    let rotated_boundary = make_decal(
        [2.6, 0.0, 0.0],
        [1.0, 1.0, 1.0],
        std::f32::consts::FRAC_PI_4,
    );
    let offscreen = make_decal([25.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0.0);
    let mut non_finite = make_decal([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], 0.0);
    non_finite.translation[0] = f32::NAN;

    assert!(decals::is_visible(&center, Some(&frustum)));
    assert!(decals::is_visible(&boundary, Some(&frustum)));
    assert!(decals::is_visible(&rotated_boundary, Some(&frustum)));
    assert!(!decals::is_visible(&offscreen, Some(&frustum)));
    assert!(decals::is_visible(&offscreen, None));
    assert!(decals::is_visible(&non_finite, Some(&frustum)));
}

#[test]
fn wave39_sky_wgsl_clouds_translate_to_wgsl_and_webgl2_glsl_es_300() {
    let sky = include_str!("sky.wgsl");
    assert!(sky.contains("clouds: vec4<f32>,"));
    assert!(sky.contains("fn cloud_fbm("));
    assert!(sky.contains("if sky.clouds.x > 0.0 && up > 0.015"));
    validate_shader(sky);
}

#[test]
fn wave40_sky_wgsl_starfield_translates_to_wgsl_and_webgl2_glsl_es_300() {
    let sky = include_str!("sky.wgsl");
    assert!(sky.contains("if sky.clouds.w > 0.0 && up > 0.02"));
    assert!(sky.contains("1.0 - cloud_alpha"));
    validate_shader(sky);
}

#[test]
fn wave41_arena_wgsl_fog_start_distance_translates_to_wgsl_and_webgl2_glsl_es_300() {
    let mesh = program_shader::mesh(&program_shader::default_program());
    assert!(mesh.contains("let fog_start = _engine_camera.sky_horizon.w;"));
    assert!(mesh.contains("if fog_start > 0.0"));
    validate_shader(&mesh);
}

#[test]
fn wave41_particle_frustum_culling_culls_offscreen_keeps_boundary_stretched_and_non_finite() {
    let cam = camera::Camera {
        perspective: false,
        target: glam::Vec3::ZERO,
        yaw: 0.0,
        pitch: 0.0,
        distance: 10.0,
        ortho_height: 4.0,
        ..Default::default()
    };
    let vp = cam.matrix(1.0);
    let frustum = gpu_bounds::FrustumPlanes::new(vp);

    let mut center = particle_instance("p-center");
    center.position = [0.0, 0.0, 0.0];
    center.size = 1.0;

    // Frustum spans x in [-2, 2]. Position at x=2.6 with size=1.0 -> radius=0.75 -> reaches x=1.85 inside [-2, 2].
    let mut boundary = particle_instance("p-boundary");
    boundary.position = [2.6, 0.0, 0.0];
    boundary.size = 1.0;

    // Stretched billboard at x=4.0: base size=0.5 would be outside [-2, 2],
    // but velocity stretch up to max_length=6.0 -> radius=4.5 -> reaches x=-0.5 inside [-2, 2].
    let mut stretched = particle_instance("p-stretched");
    stretched.position = [4.0, 0.0, 0.0];
    stretched.size = 0.5;
    stretched.velocity = Some([10.0, 0.0, 0.0]);
    stretched.billboard = Some(engine_model::ParticleBillboard {
        velocity_aligned: true,
        aspect_ratio: 1.0,
        stretch_seconds: 0.5,
        max_length: 6.0,
    });

    let mut offscreen = particle_instance("p-offscreen");
    offscreen.position = [25.0, 0.0, 0.0];
    offscreen.size = 1.0;

    let mut non_finite = particle_instance("p-nan");
    non_finite.position = [f32::NAN, 0.0, 0.0];

    assert!(particles::is_visible(&center, Some(&frustum)));
    assert!(particles::is_visible(&boundary, Some(&frustum)));
    assert!(particles::is_visible(&stretched, Some(&frustum)));
    assert!(!particles::is_visible(&offscreen, Some(&frustum)));
    assert!(particles::is_visible(&offscreen, None));
    assert!(particles::is_visible(&non_finite, Some(&frustum)));

    let mut zero_alpha = particle_instance("p-alpha0");
    zero_alpha.position = [0.0, 0.0, 0.0];
    zero_alpha.color[3] = 0.0;

    let inputs = [center, offscreen, zero_alpha];
    let hidden = std::collections::BTreeSet::new();
    let surfaces = std::collections::BTreeMap::new();
    let frame = particles::frame(&inputs, &cam, 1.0, &hidden, &surfaces).unwrap();
    assert_eq!(frame.billboards.len(), 1);
    assert_eq!(frame.culled, 2);
    assert_eq!(frame.frustum_culled, 1);
}

#[test]
fn wave43_arena_wgsl_cascade_3d_box_blend_translates_to_wgsl_and_webgl2_glsl_es_300() {
    let mesh = program_shader::mesh(&program_shader::default_program());
    assert!(mesh.contains("let edge = max(max(abs(p0.x), abs(p0.y)), abs(p0.z * 2.0 - 1.0));"));
    validate_shader(&mesh);
}

#[test]
fn wave45_arena_wgsl_hemisphere_ambient_and_specular_aa_translate_to_wgsl_and_webgl2_glsl_es_300() {
    let mesh = program_shader::mesh(&program_shader::default_program());
    assert!(mesh.contains("env_fx: vec4<f32>,"));
    assert!(mesh.contains("fn _engine_hemisphere_ambient(n: vec3<f32>) -> vec3<f32>"));
    assert!(mesh.contains("let hemi_weight = _engine_camera.env_fx.x;"));
    assert!(mesh.contains("let spec_aa = _engine_camera.env_fx.y;"));
    assert!(mesh.contains("let dndx = dpdx(n);"));
    assert!(mesh.contains("let dndy = dpdy(n);"));
    assert!(mesh.contains("normal_variance * spec_aa * 0.5"));
    validate_shader(&mesh);
}

#[test]
fn wave46_tone_wgsl_bilateral_ssao_translates_to_wgsl_and_webgl2_glsl_es_300() {
    assert!(program_shader::TONE.contains("fn reconstruct_normal("));
    assert!(program_shader::TONE.contains("fn sample_ssao_raw("));
    assert!(program_shader::TONE.contains("ign_noise(vec2<f32>(pixel))"));
    assert!(program_shader::TONE.contains("fn pack_linear_depth("));
    assert!(program_shader::TONE.contains("fn unpack_linear_depth("));
    assert!(program_shader::TONE.contains("let delta = abs(zn - z0) / sigma;"));
    assert!(program_shader::TONE.contains("let w = spatial * exp(-delta * delta);"));
    validate_shader(program_shader::TONE);
    validate_shader(&program_shader::tone_filtered());
}

#[test]
fn wave47_material_uv_scroll_wraps_deterministically_and_preserves_zero_bit_exact() {
    let base = engine_core::RenderMaterialFeatures::default();
    let default_params = material::Values::default().parameters(false);
    assert_eq!(
        material::Values::authored_at(&base, 0.0).parameters(false),
        default_params
    );
    assert_eq!(
        material::Values::authored_at(&base, 123.45).parameters(false),
        default_params,
        "zero uv_scroll must be bit-exact across arbitrary presentation times"
    );

    let mut scrolling = engine_core::RenderMaterialFeatures {
        uv_scroll: [0.5, -0.25],
        ..Default::default()
    };
    scrolling.texture_transforms.color.offset = [0.125, 0.25];

    let at_zero = material::Values::authored_at(&scrolling, 0.0).parameters(false);
    let at_half = material::Values::authored_at(&scrolling, 0.5).parameters(false);
    let at_full_cycle = material::Values::authored_at(&scrolling, 4.0).parameters(false);
    assert_eq!(
        at_full_cycle, at_zero,
        "exact integer UV scroll cycle must wrap bit-for-bit back to time=0"
    );
    assert_ne!(at_half, at_zero);

    // Slot 0 (color) starts at offset [0.125, 0.25]; at t=0.5, du=+0.25, dv=(-0.125).rem_euclid(1)=+0.875.
    assert_eq!(f32::from_bits(at_half[12]), 0.125 + 0.25);
    assert_eq!(f32::from_bits(at_half[13]), 0.25 + 0.875);
    // All remaining 4 map slots (normal, MR, emissive, occlusion) advance by the same (du, dv).
    for slot in 1..5 {
        let start = 12 + slot * 8;
        assert_eq!(f32::from_bits(at_half[start]), 0.25);
        assert_eq!(f32::from_bits(at_half[start + 1]), 0.875);
    }

    // Long-session f64 wrap avoids f32 drift after 100,000 seconds.
    let at_long = material::Values::authored_at(&scrolling, 100_000.0).parameters(false);
    assert_eq!(at_long, at_zero);
}

#[test]
fn wave48_arena_wgsl_contact_shadow_translates_to_wgsl_and_webgl2_glsl_es_300() {
    let mesh = program_shader::mesh(&program_shader::default_program());
    assert!(mesh.contains("let contact_strength = _engine_camera.env_fx.z;"));
    assert!(mesh.contains("let height_dist = abs(input.world.y - _engine_camera.light_color.w);"));
    assert!(mesh.contains("let facing_ground = 1.0 - max(surf_n.y, 0.0);"));
    assert!(mesh.contains("pbr_occlusion *= mix(1.0, contact_factor, contact_strength);"));
    validate_shader(&mesh);
}

#[test]
fn edge_glow_arena_wgsl_translates_to_wgsl_and_webgl2_glsl_es_300() {
    let mesh = program_shader::mesh(&program_shader::default_program());
    assert!(mesh.contains("let edge_glow = _engine_camera.env_fx.w;"));
    assert!(mesh.contains("if edge_glow > 0.0 {"));
    assert!(mesh.contains("rim_fresnel * 0.14 * edge_glow * pbr_occlusion"));
    validate_shader(&mesh);
}

#[test]
fn pr3_half_res_ssao_passes_and_early_z_opaque_culled_entry_translate_to_webgl2() {
    // 1. Half-res SSAO + separable bilateral blur replaces the 5x inline compute_ssao loop.
    assert!(!program_shader::TONE.contains("fn compute_ssao("));
    assert!(program_shader::TONE.contains("fn ssao_raw_fragment("));
    assert!(program_shader::TONE.contains("fn ssao_blur_horizontal("));
    assert!(program_shader::TONE.contains("fn ssao_blur_vertical("));
    assert!(program_shader::TONE.contains("fn sample_ssao_upsample("));
    validate_shader(program_shader::TONE);

    // 2. Opaque single-sided culled fragment entry has zero `discard` for hardware early-Z.
    let mesh = program_shader::mesh(&program_shader::default_program());
    let start = mesh
        .find("fn _engine_fragment_opaque(")
        .expect("_engine_fragment_opaque must exist");
    let end = mesh[start..]
        .find("\n@fragment")
        .map_or(mesh.len(), |off| start + off);
    let opaque_fn = &mesh[start..end];
    assert!(
        !opaque_fn.contains("discard"),
        "_engine_fragment_opaque must not contain discard to preserve hardware early-Z"
    );
    let helper_start = mesh
        .find("fn _engine_shade_surface(")
        .expect("_engine_shade_surface must exist");
    let helper_end = mesh[helper_start..]
        .find("fn _engine_shade_mesh(")
        .map_or(mesh.len(), |off| helper_start + off);
    assert!(
        !mesh[helper_start..helper_end].contains("discard"),
        "_engine_shade_surface must not contain discard to preserve hardware early-Z"
    );
    validate_shader(&mesh);
}

#[test]
fn ggx_scene_vertex_inputs_leave_slot_for_webgl2_instance_id() {
    // WebGL2/ANGLE reserves one of the 16 vertex attribute slots for gl_InstanceID
    // when `@builtin(instance_index)` is used in `_engine_vertex_main`.
    assert_eq!(std::mem::size_of::<Vertex>(), 88);
    #[cfg(feature = "native")]
    assert_eq!(std::mem::size_of::<super::StaticVertex>(), 40);
    #[cfg(feature = "native")]
    assert_eq!(std::mem::size_of::<super::Instance>(), 96);
    assert_eq!(
        std::mem::offset_of!(Vertex, uv1),
        std::mem::offset_of!(Vertex, uv) + std::mem::size_of::<[f32; 2]>(),
        "uv and uv1 must stay contiguous for packed Float32x4 @location(11)"
    );
    assert_eq!(
        std::mem::offset_of!(Vertex, color),
        std::mem::offset_of!(Vertex, joints) + std::mem::size_of::<[u16; 4]>(),
        "joints and color must stay contiguous for packed Uint32x4 @location(12)"
    );
    let mesh = program_shader::mesh(&program_shader::default_program());
    for struct_name in [
        "struct _engine_VertexInput {",
        "struct _engine_StaticVertexInput {",
    ] {
        let start = mesh
            .find(struct_name)
            .unwrap_or_else(|| panic!("{struct_name} must exist"));
        let end = start
            + mesh[start..]
                .find("};")
                .unwrap_or_else(|| panic!("{struct_name} end"));
        let vertex_input = &mesh[start..end];
        let attr_count = vertex_input.matches("@location(").count();
        assert!(
            attr_count <= 15,
            "{struct_name} declares {attr_count} attributes; WebGL2 + gl_InstanceID allows at most 15"
        );
        assert!(
            !vertex_input.contains("@location(15)"),
            "{struct_name} must not occupy @location(15)"
        );
    }
    validate_shader(&mesh);
}

#[test]
fn tiled_light_cull_wgsl_and_mesh_tiled_validate_while_mesh_stays_webgl2_portable() {
    // 1. Validate light_cull.wgsl compute shader via naga.
    let cull_src = crate::tiled_lighting::LIGHT_CULL_WGSL;
    let cull_module = naga::front::wgsl::parse_str(cull_src).unwrap_or_else(|e| {
        panic!(
            "light_cull.wgsl parse failed:\n{}",
            e.emit_to_string(cull_src)
        )
    });
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&cull_module)
    .expect("light_cull.wgsl must pass naga validation");
    assert!(
        cull_module
            .entry_points
            .iter()
            .any(|ep| ep.stage == naga::ShaderStage::Compute && ep.name == "main"),
        "light_cull.wgsl must define @compute fn main"
    );

    // 2. Validate desktop Tiled Forward+ mesh_tiled WGSL via naga.
    let default_prog = program_shader::default_program();
    let tiled_mesh = program_shader::mesh_tiled(&default_prog);
    assert!(tiled_mesh.contains("@group(1) @binding(3) var<uniform> _engine_tiled_params:"));
    assert!(tiled_mesh.contains("@group(1) @binding(4) var<storage, read> _engine_tiled_lights:"));
    assert!(
        tiled_mesh.contains("@group(1) @binding(5) var<storage, read> _engine_tile_light_lists:")
    );
    let tiled_module = naga::front::wgsl::parse_str(&tiled_mesh).unwrap_or_else(|e| {
        panic!(
            "mesh_tiled WGSL parse failed:\n{}",
            e.emit_to_string(&tiled_mesh)
        )
    });
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&tiled_module)
    .expect("mesh_tiled WGSL must pass naga validation");
    // Preserve discard-free early-Z on _engine_fragment_opaque in tiled variant too.
    let start = tiled_mesh
        .find("fn _engine_fragment_opaque(")
        .expect("_engine_fragment_opaque must exist in mesh_tiled");
    let end = tiled_mesh[start..]
        .find("\n@fragment")
        .map_or(tiled_mesh.len(), |off| start + off);
    assert!(
        !tiled_mesh[start..end].contains("discard"),
        "mesh_tiled _engine_fragment_opaque must remain discard-free"
    );

    // 3. Default WebGL2 mesh() path must remain 100% WebGL2 GLSL ES 300 portable with zero storage buffers.
    let webgl_mesh = program_shader::mesh(&default_prog);
    assert!(!webgl_mesh.contains("var<storage"));
    validate_shader(&webgl_mesh);
}

#[test]
fn tiled_light_extract_supports_256_sorted_lights_and_preserves_16_light_forward_cap() {
    let make_light = |idx: usize, kind: &str| -> engine_core::RenderEntity {
        serde_json::from_value(serde_json::json!({
            "id": format!("light-{idx:03}"),
            "label": format!("light-{idx:03}"),
            "kind": "none",
            "translation": [idx as f32, 2.0, -(idx as f32) * 0.5],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0],
            "color": [1.0, 1.0, 1.0],
            "role": "object",
            "active": true,
            "light": {
                "kind": kind,
                "color": [1.0, 0.8, 0.6],
                "intensity": 10.0 + idx as f32,
                "range": 8.0,
                "inner_cone": 0.3,
                "outer_cone": 0.6,
                "area_size": [1.0, 1.0],
                "cast_shadows": false,
                "enabled": true
            }
        }))
        .unwrap()
    };

    // Build 256 lights in reversed order across all 3 light kinds.
    let mut entities = Vec::with_capacity(256);
    for idx in (0..256).rev() {
        let kind = match idx % 3 {
            0 => "point",
            1 => "spot",
            _ => "rect",
        };
        entities.push(make_light(idx, kind));
    }

    let extracted = lighting::extract_tiled(&entities, crate::tiled_lighting::MAX_TILED_LIGHTS)
        .expect("extract_tiled must accept 256 lights");
    assert_eq!(extracted.len(), 256);
    for (i, light) in extracted.iter().enumerate() {
        assert_eq!(
            light.position_range[0], i as f32,
            "extract_tiled must deterministically sort lights by entity id"
        );
        assert_eq!(light.color_intensity[3], 10.0 + i as f32);
    }

    // 257 enabled lights must be rejected.
    let mut over_cap = entities.clone();
    over_cap.push(make_light(256, "point"));
    assert!(
        lighting::extract_tiled(&over_cap, crate::tiled_lighting::MAX_TILED_LIGHTS).is_err(),
        "extract_tiled must reject > 256 lights"
    );

    // WebGL2 forward UBO extract() must remain capped at 16 lights.
    assert!(
        lighting::extract(&entities[..16]).is_ok(),
        "standard extract must still accept 16 lights"
    );
    assert!(
        lighting::extract(&entities[..17]).is_err(),
        "standard extract must still reject 17 lights for WebGL2 UBO safety"
    );
}

#[test]
fn gpu_mipmap_blit_and_halfres_contact_shadow_tone_translate_to_webgl2_glsl_es_300() {
    assert!(crate::gpu_mipmaps::MIPMAP_BLIT_WGSL.contains("fn vs_main("));
    assert!(crate::gpu_mipmaps::MIPMAP_BLIT_WGSL.contains("fn fs_main("));
    assert!(crate::gpu_mipmaps::MIPMAP_BLIT_WGSL.contains("textureSample("));
    validate_shader(crate::gpu_mipmaps::MIPMAP_BLIT_WGSL);

    assert!(program_shader::TONE.contains("fn bilateral_depth_sigma()"));
    assert!(
        program_shader::TONE
            .contains("let clip_start = settings.ssao_vp * vec4<f32>(origin, 1.0);")
    );
    assert!(program_shader::TONE.contains("fn sample_contact_shadow("));
    assert!(program_shader::TONE.contains("fn sample_ssao_upsample("));
    validate_shader(program_shader::TONE);
}

#[test]
fn composed_shader_permutations_and_bindless_validate_with_naga_and_strip_dead_features() {
    use program_shader::{MeshShaderOptions, ShaderPermutation};

    let default = program_shader::default_program();
    let validate_naga = |label: &str, wgsl: &str| {
        let module = naga::front::wgsl::parse_str(wgsl).unwrap_or_else(|err| {
            panic!("{label}: WGSL parse failed:\n{}", err.emit_to_string(wgsl))
        });
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|err| {
            panic!(
                "{label}: Naga validation failed:\n{}",
                err.emit_to_string(wgsl)
            )
        });
    };

    // 1. Monolithic arena.wgsl MUST keep 100% WebGL2 GLSL ES 300 translation parity.
    let monolithic = program_shader::mesh(&default);
    validate_shader(&monolithic);
    assert!(
        monolithic.contains("_engine_sample_environment_texel"),
        "arena.wgsl must use single-tap prefiltered environment sampling"
    );
    assert!(
        !monolithic.contains("for (var i = 0u; i < 16u; i += 1u)"),
        "legacy 16-tap atan2/acos LDR IBL loop must be removed from arena.wgsl"
    );
    assert!(
        monolithic.contains("let needs_shadow = nl > 0.0"),
        "arena.wgsl must gate 9-tap shadow PCF on nl > 0.0"
    );

    // 2. Validate ALL 6 specialized permutations x {standard, tiled}.
    let all_perms = [
        ShaderPermutation::Monolithic,
        ShaderPermutation::PbrBasic,
        ShaderPermutation::PbrAdvanced,
        ShaderPermutation::SplatmapTerrain,
        ShaderPermutation::Toon,
        ShaderPermutation::Unlit,
    ];
    for perm in all_perms {
        for tiled in [false, true] {
            let wgsl = program_shader::compose_mesh(
                &default,
                MeshShaderOptions {
                    permutation: perm,
                    tiled,
                    bindless_capacity: None,
                },
            );
            validate_naga(&format!("standard {perm:?} tiled={tiled}"), &wgsl);

            if perm == ShaderPermutation::PbrBasic {
                for forbidden in [
                    "_engine_moldpack_splatmap",
                    "_engine_voronoi_cobble",
                    "_engine_clearcoat_spec",
                    "_engine_sheen_lobe",
                    "_engine_subsurface_sss",
                    "_engine_toon_color",
                ] {
                    assert!(
                        !wgsl.contains(forbidden),
                        "PbrBasic (tiled={tiled}) must strip {forbidden}"
                    );
                }
            }
            if perm == ShaderPermutation::Toon {
                for forbidden in [
                    "_engine_brdf(",
                    "_engine_environment_specular",
                    "_engine_moldpack_splatmap",
                ] {
                    assert!(
                        !wgsl.contains(forbidden),
                        "Toon (tiled={tiled}) must strip {forbidden}"
                    );
                }
            }
            if perm == ShaderPermutation::Unlit {
                for forbidden in [
                    "_engine_shadow_visibility",
                    "_engine_brdf(",
                    "_engine_environment_specular",
                    "_engine_moldpack_splatmap",
                    "_engine_toon_color",
                ] {
                    assert!(
                        !wgsl.contains(forbidden),
                        "Unlit (tiled={tiled}) must strip {forbidden}"
                    );
                }
            }
        }
    }

    // 3. Validate native bindless PBR shaders composed from the single shared arena.wgsl source
    //    across capacities (256, 1024), permutations (PbrBasic, PbrAdvanced), and tiled mode.
    for cap in [256u32, 1024u32] {
        for perm in [ShaderPermutation::PbrBasic, ShaderPermutation::PbrAdvanced] {
            for tiled in [false, true] {
                let wgsl = program_shader::mesh_bindless(cap, perm, tiled);
                validate_naga(&format!("bindless cap={cap} {perm:?} tiled={tiled}"), &wgsl);
                assert!(wgsl.contains(&format!("binding_array<texture_2d<f32>, {cap}>")));
                if perm == ShaderPermutation::PbrBasic {
                    assert!(!wgsl.contains("_engine_moldpack_splatmap"));
                    assert!(!wgsl.contains("_engine_clearcoat_spec"));
                    assert!(!wgsl.contains("_engine_sheen_lobe"));
                    assert!(!wgsl.contains("_engine_toon_color"));
                }
            }
        }
    }
}

/// Draw scratch for thousands of groups stays allocated between frames.
#[cfg(feature = "native")]
#[test]
fn many_group_scene_reuses_its_draw_scratch() {
    use sha2::Digest;
    const PRIMITIVES: usize = 70;
    const OVERLAY: usize = 32;
    const GROUPS: usize = PRIMITIVES * OVERLAY;

    let (mut document, blob) = unpack(&fixture());
    document["nodes"] = serde_json::json!([{"mesh":0}]);
    let primitive = document["meshes"][0]["primitives"][0].clone();
    document["meshes"][0]["primitives"] = vec![primitive; PRIMITIVES].into();
    let bytes = pack(document, blob);
    let mesh = format!("{:x}", sha2::Sha256::digest(&bytes));

    let entity = |index: usize, kind: &str| -> engine_core::RenderEntity {
        let x = (index % 8) as f32 * 1.2 - 4.5;
        let y = (index / 8) as f32 * 1.2 - 2.;
        serde_json::from_value(serde_json::json!({
            "id":format!("e6100000-0000-4000-8000-{index:012}"),"label":"Grouped","kind":kind,
            "translation":[x,y,0],"rotation":[0,0,0,1],"scale":[1,1,1],
            "color":[0.8,0.6,0.4],"role":"decoration","active":true
        }))
        .unwrap()
    };
    let mut entities: Vec<_> = (0..OVERLAY)
        .map(|index| {
            let mut e = entity(index, "mesh");
            e.mesh_id = Some(mesh.clone());
            e.material_override = true;
            e.material_features = Some(Box::new(engine_core::RenderMaterialFeatures {
                shading: engine_model::MaterialShading::Toon,
                toon: Some(
                    serde_json::from_value(serde_json::json!({
                        "thresholds":[0,0.5],"bands":[[0.3,0.3,0.3],[1,1,1]]
                    }))
                    .unwrap(),
                ),
                emissive: [index as f32 / 64., 0., 0.],
                ..Default::default()
            }));
            e
        })
        .collect();
    entities.push(entity(OVERLAY, "box"));

    for retained in [false, true] {
        let Ok(mut renderer) =
            pollster::block_on(super::SceneRenderer::create_native_offscreen([128, 128]))
        else {
            return;
        };
        renderer.set_retained_scene_enabled(retained);
        renderer.import_glb(&mesh, &bytes).unwrap();
        renderer
            .set_camera(
                &serde_json::json!({
                    "projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,
                    "distance":20,"ortho_height":12,"fov_y":0.8,"near":0.05,"far":100
                })
                .to_string(),
            )
            .unwrap();
        let draw = |renderer: &mut super::SceneRenderer| {
            renderer.draw_entities(&entities, &[]).unwrap();
            sha2::Sha256::digest(&renderer.capture_rgba().unwrap().rgba)
        };
        let capacities = |renderer: &super::SceneRenderer| {
            let c = &renderer.view_containers;
            [
                (
                    c.group_map.capacity(),
                    size_of::<(super::GroupKey, usize)>(),
                ),
                (c.group_keys.capacity(), size_of::<super::GroupKey>()),
                (
                    c.group_materials.capacity(),
                    size_of::<std::sync::Arc<super::MaterialKey>>(),
                ),
                (c.batches.capacity(), size_of::<super::Batch>()),
            ]
        };

        draw(&mut renderer);
        if retained {
            let stats = renderer.retained_scene_stats();
            assert!(stats.active, "the hybrid path is covered");
            assert_eq!(stats.overlay_entities, OVERLAY);
        }
        let pixels = draw(&mut renderer);
        let steady = capacities(&renderer);
        for (capacity, size) in steady {
            assert!(
                capacity >= GROUPS && capacity * size <= super::staging::PER_BUFFER_LIMIT,
                "retained={retained}: {steady:?}"
            );
        }
        for _ in 0..3 {
            assert_eq!(draw(&mut renderer), pixels);
            assert_eq!(capacities(&renderer), steady);
            assert_eq!(renderer.mesh_batch_count, GROUPS + 1);
            assert!(renderer.view_containers.materials.keys.len() <= OVERLAY + 1);
        }
        println!("retained={retained}: draw scratch (capacity, element bytes) {steady:?}");
        println!(
            "size_of Batch={} GroupKey={} MaterialKey={}",
            size_of::<super::Batch>(),
            size_of::<super::GroupKey>(),
            size_of::<super::MaterialKey>()
        );
    }
}
