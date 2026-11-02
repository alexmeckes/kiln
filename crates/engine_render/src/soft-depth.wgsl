struct _engine_SoftView { inverse_view_projection: mat4x4<f32>, forward: vec4<f32>, size: vec4<f32> };
@group(3) @binding(0) var _engine_opaque_depth: texture_2d<f32>;
@group(3) @binding(2) var _engine_depth_sampler: sampler;
@group(3) @binding(1) var<uniform> _engine_soft_view: _engine_SoftView;

// Shared by CPU billboards/trails and compute particles. Packed depth belongs to
// this view, includes opaque/masked geometry only, and is never a live attachment.
fn _engine_soft_fade(pixel:vec2<f32>, particle_world:vec3<f32>, distance:f32) -> f32 {
    if distance <= 0. { return 1.; }
    let uv = pixel/_engine_soft_view.size.xy;
    let packed = textureSampleLevel(_engine_opaque_depth,_engine_depth_sampler,uv,0.).rgb;
    let depth = dot(packed,vec3<f32>(65536.,256.,1.))*(255./16777215.);
    let homogeneous = _engine_soft_view.inverse_view_projection*vec4<f32>(uv.x*2.-1.,1.-uv.y*2.,depth,1.);
    let world = homogeneous.xyz/homogeneous.w;
    return clamp(dot(world-particle_world,_engine_soft_view.forward.xyz)/distance,0.,1.);
}
