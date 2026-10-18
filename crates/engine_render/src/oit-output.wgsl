// Weighted blended OIT, bounded to4096 transparent triangles per view. At most
// one fragment per triangle/pixel (no MSAA); RGB<=64 and weight<=1/8 bound sums.
struct _engine_OitOutput { accumulation: vec4<f32>, revealage: vec4<f32> };
fn _engine_oit(color:vec4<f32>, depth:f32) -> _engine_OitOutput {
    let alpha=clamp(color.a,0.,1.);
    let weight=0.125*max(0.01,pow(1.-clamp(depth,0.,1.)*0.9,3.));
    return _engine_OitOutput(vec4<f32>(clamp(color.rgb,vec3<f32>(0.),vec3<f32>(64.))*alpha,alpha)*weight,vec4<f32>(alpha));
}
