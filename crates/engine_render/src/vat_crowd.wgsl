// GPU Vertex Animation Texture (VAT) instanced crowd shader.
// Validated for both WGSL (WebGPU / native) and GLSL ES 300 (WebGL2):
// - Zero storage buffers in vertex stage.
// - Single vertex-stage non-filterable 2D float texture (`textureLoad` / `texelFetch`).
// - Zero fragment textures (`MAX_TEXTURE_IMAGE_UNITS` unaffected).
// - 10 vertex attributes (`@location(0..=9)`), well within WebGL2's 16-attribute limit.

struct VatCameraUniforms {
    view_projection: mat4x4<f32>,
    light_direction: vec4<f32>, // xyz = normalized light direction, w = ambient intensity
    light_color: vec4<f32>,     // rgb = directional light color, w = exposure
    ambient_color: vec4<f32>,   // rgb = hemisphere ambient color, w = render mode (0 = lit, 1 = normal debug)
};

struct VatAtlasUniforms {
    info: vec4<u32>, // (vertex_count, atlas_width, rows_per_frame, total_frames)
};

@group(0) @binding(0) var<uniform> vat_camera: VatCameraUniforms;
@group(0) @binding(1) var<uniform> vat_atlas_info: VatAtlasUniforms;
@group(0) @binding(2) var vat_atlas_tex: texture_2d<f32>;

struct VatVertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) model0: vec4<f32>,
    @location(4) model1: vec4<f32>,
    @location(5) model2: vec4<f32>,
    @location(6) model3: vec4<f32>,
    @location(7) clip_params: vec2<u32>, // (clip_row_offset, frame_count)
    @location(8) phase_flags: vec2<f32>, // (phase, loop_mode: 0.0 = loop, 1.0 = clamp)
    @location(9) tint: vec4<f32>,
};

struct VatVertexOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) world_normal: vec3<f32>,
    @location(1) tint: vec4<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) world_pos: vec3<f32>,
};

fn vat_load_texel(vertex_index: u32, frame_row: u32, lane: u32) -> vec4<f32> {
    let atlas_width = max(vat_atlas_info.info.y, 2u);
    let rows_per_frame = max(vat_atlas_info.info.z, 1u);
    let max_frame = max(vat_atlas_info.info.w, 1u) - 1u;
    let clamped_row = min(frame_row, max_frame);
    let linear_x = vertex_index * 2u + lane;
    let tx = i32(linear_x % atlas_width);
    let ty = i32(clamped_row * rows_per_frame + (linear_x / atlas_width));
    return textureLoad(vat_atlas_tex, vec2<i32>(tx, ty), 0);
}

fn vat_sample_pose(
    vertex_index: u32,
    clip_row_offset: u32,
    frame_count: u32,
    phase: f32,
    loop_mode: f32,
) -> mat2x4<f32> {
    let fc = max(frame_count, 1u);
    var f0 = 0u;
    var f1 = 0u;
    var alpha = 0.0;
    if fc > 1u {
        if loop_mode > 0.5 {
            let p = clamp(phase, 0.0, 1.0);
            let scaled = p * f32(fc - 1u);
            f0 = min(u32(floor(scaled)), fc - 1u);
            f1 = min(f0 + 1u, fc - 1u);
            alpha = scaled - f32(f0);
        } else {
            let p = phase - floor(phase);
            let scaled = p * f32(fc);
            f0 = u32(floor(scaled)) % fc;
            f1 = (f0 + 1u) % fc;
            alpha = scaled - floor(scaled);
        }
    }
    let pos0 = vat_load_texel(vertex_index, clip_row_offset + f0, 0u).xyz;
    let pos1 = vat_load_texel(vertex_index, clip_row_offset + f1, 0u).xyz;
    let nrm0 = vat_load_texel(vertex_index, clip_row_offset + f0, 1u).xyz;
    let nrm1 = vat_load_texel(vertex_index, clip_row_offset + f1, 1u).xyz;
    let pos = mix(pos0, pos1, alpha);
    let nrm_mix = mix(nrm0, nrm1, alpha);
    let nrm = select(nrm0, normalize(nrm_mix), dot(nrm_mix, nrm_mix) > 1e-12);
    return mat2x4<f32>(vec4<f32>(pos, 1.0), vec4<f32>(nrm, 0.0));
}

fn vat_transform_normal(model: mat4x4<f32>, normal: vec3<f32>) -> vec3<f32> {
    let a = model[0].xyz;
    let b = model[1].xyz;
    let c = model[2].xyz;
    let det = dot(a, cross(b, c));
    let safe_det = select(1.0, det, abs(det) > 1e-12);
    let transformed = mat3x3<f32>(cross(b, c), cross(c, a), cross(a, b)) * normal / safe_det;
    let len2 = dot(transformed, transformed);
    return select(vec3<f32>(0.0, 1.0, 0.0), normalize(transformed), len2 > 1e-12);
}

@vertex
fn vs_vat_crowd(
    input: VatVertexInput,
    @builtin(vertex_index) vertex_index: u32,
) -> VatVertexOutput {
    let sampled = vat_sample_pose(
        vertex_index,
        input.clip_params.x,
        input.clip_params.y,
        input.phase_flags.x,
        input.phase_flags.y,
    );
    let local_pos = sampled[0].xyz;
    let local_nrm = sampled[1].xyz;
    let model = mat4x4<f32>(input.model0, input.model1, input.model2, input.model3);
    let world = model * vec4<f32>(local_pos, 1.0);
    var out: VatVertexOutput;
    out.clip = vat_camera.view_projection * world;
    out.world_normal = vat_transform_normal(model, local_nrm);
    out.tint = input.tint;
    out.uv = input.uv;
    out.world_pos = world.xyz;
    return out;
}

@vertex
fn vs_vat_crowd_shadow(
    input: VatVertexInput,
    @builtin(vertex_index) vertex_index: u32,
) -> @builtin(position) vec4<f32> {
    let sampled = vat_sample_pose(
        vertex_index,
        input.clip_params.x,
        input.clip_params.y,
        input.phase_flags.x,
        input.phase_flags.y,
    );
    let model = mat4x4<f32>(input.model0, input.model1, input.model2, input.model3);
    return vat_camera.view_projection * (model * vec4<f32>(sampled[0].xyz, 1.0));
}

@fragment
fn fs_vat_crowd(input: VatVertexOutput) -> @location(0) vec4<f32> {
    let n = select(
        vec3<f32>(0.0, 1.0, 0.0),
        normalize(input.world_normal),
        dot(input.world_normal, input.world_normal) > 1e-12,
    );
    if vat_camera.ambient_color.w > 0.5 {
        return vec4<f32>(n * 0.5 + vec3<f32>(0.5), 1.0);
    }
    let l_raw = vat_camera.light_direction.xyz;
    let l = select(
        vec3<f32>(0.0, 1.0, 0.0),
        normalize(l_raw),
        dot(l_raw, l_raw) > 1e-12,
    );
    let ndl = max(dot(n, l), 0.0);
    let hemi = n.y * 0.5 + 0.5;
    let ambient = vat_camera.ambient_color.rgb * vat_camera.light_direction.w * mix(0.45, 1.0, hemi);
    let direct = vat_camera.light_color.rgb * ndl;
    let lit = input.tint.rgb * (ambient + direct) * vat_camera.light_color.w;
    return vec4<f32>(clamp(lit, vec3<f32>(0.0), vec3<f32>(1.0)), input.tint.a);
}
