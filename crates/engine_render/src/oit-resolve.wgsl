@group(0) @binding(0) var accumulation:texture_2d<f32>;
@group(0) @binding(1) var revealage:texture_2d<f32>;
struct VertexOutput { @builtin(position) position:vec4<f32>, @location(0) uv:vec2<f32> };
@vertex fn vertex(@builtin(vertex_index) index:u32)->VertexOutput {
    let points=array<vec2<f32>,3>(vec2(-1.,-1.),vec2(3.,-1.),vec2(-1.,3.));
    return VertexOutput(vec4(points[index],0.,1.),points[index]*vec2(0.5,-0.5)+vec2(0.5));
}
@fragment fn fragment(input:VertexOutput)->@location(0) vec4<f32> {
    let pixel=clamp(vec2<i32>(input.uv*vec2<f32>(textureDimensions(accumulation))),vec2<i32>(0),vec2<i32>(textureDimensions(accumulation))-vec2<i32>(1));
    let sum=textureLoad(accumulation,pixel,0);
    let alpha=1.-textureLoad(revealage,pixel,0).r;
    return vec4(sum.rgb/max(sum.a,0.000001),clamp(alpha,0.,1.));
}
