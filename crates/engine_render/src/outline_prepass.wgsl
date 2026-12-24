// Outline prepass with a third target: the facing world normal, octahedral in RG
// (RGBA8 unorm). Dot products between normals do not depend on the space they are
// in, so the crease pass compares world normals directly. Appended after arena.wgsl.
struct _engine_OutlineNormalDepth {
    @location(0) depth: vec4<f32>,
    @location(1) identity: vec4<f32>,
    @location(2) normal: vec4<f32>,
};
fn _engine_oct_encode(n: vec3<f32>) -> vec2<f32> {
    let p = n.xy / (abs(n.x) + abs(n.y) + abs(n.z));
    let folded = (vec2<f32>(1.) - abs(p.yx)) * select(vec2<f32>(-1.), vec2<f32>(1.), p >= vec2<f32>(0.));
    return select(folded, p, n.z >= 0.) * 0.5 + vec2<f32>(0.5);
}
@fragment fn _engine_fragment_outline_normal_depth(input: _engine_VertexOutput, @builtin(front_facing) front: bool) -> _engine_OutlineNormalDepth {
    let depth = _engine_packed_depth(input, front);
    let facing = select(front, !front, (u32(round(input.material.w)) & 2u) != 0u);
    let normal = select(-normalize(input.normal), normalize(input.normal), facing);
    return _engine_OutlineNormalDepth(depth, _engine_outline_identity(input), vec4<f32>(_engine_oct_encode(normal), 0., 1.));
}
