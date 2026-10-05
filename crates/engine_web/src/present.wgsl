@group(0) @binding(0) var scene_color:texture_2d<f32>;
@vertex fn present_vertex(@builtin(vertex_index) index:u32)->@builtin(position) vec4<f32> {
    let p=array<vec2<f32>,3>(vec2(-1.,-1.),vec2(3.,-1.),vec2(-1.,3.));
    return vec4(p[index],0.,1.);
}
@fragment fn present_linear(@builtin(position) position:vec4<f32>)->@location(0) vec4<f32> {
    return textureLoad(scene_color,vec2<i32>(position.xy),0);
}
@fragment fn present_encoded(@builtin(position) position:vec4<f32>)->@location(0) vec4<f32> {
    let c=textureLoad(scene_color,vec2<i32>(position.xy),0);
    let encoded=select(c.rgb*12.92,1.055*pow(max(c.rgb,vec3(0.)),vec3(1./2.4))-vec3(0.055),c.rgb>vec3(0.0031308));
    return vec4(encoded,c.a);
}
