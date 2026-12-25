// GPU pre-skinning compute pass (`@workgroup_size(64, 1, 1)`).
//
// Evaluates four-weight skeletal matrix blending once per animated vertex into a transient
// deformed vertex buffer (`VERTEX | STORAGE | COPY_SRC`), matching `renderer_skin.rs` and
// `arena.wgsl` byte-for-byte. Downstream shadow cascades, Z-prepass, outline prepass, and
// color passes can bind the pre-skinned vertex slice directly without re-running skinning.
//
// Pure scalar `f32`/`u32` fields guarantee a strict 4-byte WGSL storage alignment and exact
// 88-byte stride matching `renderer::Vertex` and `gpu_skinning::GpuSkinVertex` with zero
// struct padding.

struct SkinVertex {
    pos_x: f32,
    pos_y: f32,
    pos_z: f32,
    nrm_x: f32,
    nrm_y: f32,
    nrm_z: f32,
    uv_x: f32,
    uv_y: f32,
    uv1_x: f32,
    uv1_y: f32,
    joints_01: u32,
    joints_23: u32,
    color_rg: u32,
    color_ba: u32,
    weight_0: f32,
    weight_1: f32,
    weight_2: f32,
    weight_3: f32,
    tan_x: f32,
    tan_y: f32,
    tan_z: f32,
    tan_w: f32,
};

struct SkinDispatchHeader {
    src_vertex_offset: u32,
    dst_vertex_offset: u32,
    vertex_count: u32,
    palette_offset: u32,
};

@group(0) @binding(0) var<storage, read> src_vertices: array<SkinVertex>;
@group(0) @binding(1) var<storage, read_write> dst_vertices: array<SkinVertex>;
@group(0) @binding(2) var<storage, read> joint_palette: array<mat4x4<f32>>;
@group(0) @binding(3) var<uniform> dispatch: SkinDispatchHeader;

fn skin_normal(matrix: mat4x4<f32>, normal: vec3<f32>) -> vec3<f32> {
    let a = matrix[0].xyz;
    let b = matrix[1].xyz;
    let c = matrix[2].xyz;
    let c0 = cross(b, c);
    let det = dot(a, c0);
    if abs(det) < 1e-12 {
        return normal;
    }
    let transformed = (mat3x3<f32>(c0, cross(c, a), cross(a, b)) * normal) / det;
    let len_sq = dot(transformed, transformed);
    if len_sq > 1e-24 {
        return transformed * inverseSqrt(len_sq);
    }
    return normal;
}

@compute @workgroup_size(64, 1, 1)
fn skin_vertices(@builtin(global_invocation_id) global_id: vec3<u32>) {
    let idx = global_id.x;
    if idx >= dispatch.vertex_count {
        return;
    }
    let v = src_vertices[dispatch.src_vertex_offset + idx];
    let max_joint = arrayLength(&joint_palette) - 1u;
    let base = dispatch.palette_offset;
    // Joints fit in 8 bits; morph sources keep their vertex index in the high bytes.
    let j0 = min(base + (v.joints_01 & 0xffu), max_joint);
    let j1 = min(base + ((v.joints_01 >> 16u) & 0xffu), max_joint);
    let j2 = min(base + (v.joints_23 & 0xffu), max_joint);
    let j3 = min(base + ((v.joints_23 >> 16u) & 0xffu), max_joint);

    let skin = joint_palette[j0] * v.weight_0
        + joint_palette[j1] * v.weight_1
        + joint_palette[j2] * v.weight_2
        + joint_palette[j3] * v.weight_3;

    let pos = (skin * vec4<f32>(v.pos_x, v.pos_y, v.pos_z, 1.0)).xyz;
    let nrm = skin_normal(skin, vec3<f32>(v.nrm_x, v.nrm_y, v.nrm_z));

    let linear = mat3x3<f32>(skin[0].xyz, skin[1].xyz, skin[2].xyz);
    let raw_tan = linear * vec3<f32>(v.tan_x, v.tan_y, v.tan_z);
    let tan_len_sq = dot(raw_tan, raw_tan);
    var tan_xyz = vec3<f32>(v.tan_x, v.tan_y, v.tan_z);
    if tan_len_sq > 1e-24 {
        tan_xyz = raw_tan * inverseSqrt(tan_len_sq);
    }

    var out: SkinVertex;
    out.pos_x = pos.x;
    out.pos_y = pos.y;
    out.pos_z = pos.z;
    out.nrm_x = nrm.x;
    out.nrm_y = nrm.y;
    out.nrm_z = nrm.z;
    out.uv_x = v.uv_x;
    out.uv_y = v.uv_y;
    out.uv1_x = v.uv1_x;
    out.uv1_y = v.uv1_y;
    out.joints_01 = 0u;
    out.joints_23 = 0u;
    out.color_rg = v.color_rg;
    out.color_ba = v.color_ba;
    out.weight_0 = 0.0;
    out.weight_1 = 0.0;
    out.weight_2 = 0.0;
    out.weight_3 = 0.0;
    out.tan_x = tan_xyz.x;
    out.tan_y = tan_xyz.y;
    out.tan_z = tan_xyz.z;
    out.tan_w = v.tan_w;

    dst_vertices[dispatch.dst_vertex_offset + idx] = out;
}
