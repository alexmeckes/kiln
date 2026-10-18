struct _engine_SoftView { inverse_view_projection: mat4x4<f32>, forward: vec4<f32>, size: vec4<f32> };
@group(3) @binding(0) var _engine_opaque_depth: texture_2d<f32>;
@group(3) @binding(2) var _engine_depth_sampler: sampler;
@group(3) @binding(1) var<uniform> _engine_soft_view: _engine_SoftView;
struct _engine_Camera {
    view_projection: mat4x4<f32>,
    light_projection: mat4x4<f32>,
    eye: vec4<f32>, light_direction: vec4<f32>, light_color: vec4<f32>,
    ambient_exposure: vec4<f32>, fog_color_density: vec4<f32>, settings: vec4<f32>,
    lights_info: vec4<f32>,
};
@group(0) @binding(0) var<uniform> _engine_camera: _engine_Camera;
@group(1) @binding(0) var _engine_atlas: texture_2d<f32>;
@group(1) @binding(1) var _engine_atlas_sampler: sampler;
@group(2) @binding(2) var _engine_normal_atlas: texture_2d<f32>;
@group(2) @binding(3) var _engine_normal_sampler: sampler;
struct _engine_SpriteInput {
    @location(0) model0: vec4<f32>, @location(1) model1: vec4<f32>,
    @location(2) model2: vec4<f32>, @location(3) model3: vec4<f32>,
    @location(4) uv_rect: vec4<f32>, @location(5) tint: vec4<f32>,
    @location(6) lighting: vec4<f32>,
    @location(7) triangle_uv01: vec4<f32>, @location(8) triangle_uv2: vec4<f32>,
};
struct _engine_SpriteOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>, @location(1) tint: vec4<f32>,
    @location(2) @interpolate(flat) uv_rect: vec4<f32>,
    @location(3) world: vec3<f32>,
    @location(4) normal: vec3<f32>,
    @location(5) @interpolate(flat) lighting: vec4<f32>,
};
struct _engine_Light2d {
    position_radius: vec4<f32>,
    color_intensity: vec4<f32>,
    masks_layers: vec4<f32>,
    shape: vec4<f32>,
};
struct _engine_OccluderEdge2d {
    endpoints: vec4<f32>,
    mask: vec4<u32>,
};
struct _engine_Lighting2d {
    ambient_count: vec4<f32>,
    counts: vec4<u32>,
    lights: array<_engine_Light2d,8>,
    edges: array<_engine_OccluderEdge2d,128>,
};
@group(0) @binding(1) var<uniform> _engine_lighting2d: _engine_Lighting2d;
fn _engine_cross2(a: vec2<f32>, b: vec2<f32>) -> f32 {
    return a.x*b.y-a.y*b.x;
}
fn _engine_shadow2d(origin: vec2<f32>, point: vec2<f32>, mask: u32) -> bool {
    if mask == 0u { return false; }
    let ray = point-origin;
    // Open ray endpoints avoid surface self-shadow and zero-length rays.
    let endpoint_bias = min(0.001,0.0001/max(length(ray),0.0001));
    for (var index=0u; index<128u; index+=1u) {
        if index >= _engine_lighting2d.counts.x { break; }
        let edge = _engine_lighting2d.edges[index];
        if (edge.mask.x & mask) == 0u { continue; }
        let direction = edge.endpoints.zw-edge.endpoints.xy;
        let denominator = _engine_cross2(ray,direction);
        if abs(denominator) < 0.0000001 { continue; }
        let offset = edge.endpoints.xy-origin;
        let along_ray = _engine_cross2(offset,direction)/denominator;
        let along_edge = _engine_cross2(offset,ray)/denominator;
        if along_ray > endpoint_bias && along_ray < 1.-endpoint_bias && along_edge >= 0. && along_edge <= 1. { return true; }
    }
    return false;
}
fn _engine_visibility2d(origin: vec2<f32>, point: vec2<f32>, mask: u32, radius: f32) -> f32 {
    if radius == 0. { return select(1.,0.,_engine_shadow2d(origin,point,mask)); }
    let taps = array<vec2<f32>,8>(vec2(1.,0.),vec2(-1.,0.),vec2(0.,1.),vec2(0.,-1.),vec2(0.70710678,0.70710678),vec2(-0.70710678,0.70710678),vec2(0.70710678,-0.70710678),vec2(-0.70710678,-0.70710678));
    var visible = 0.;
    for(var i=0u;i<8u;i+=1u) { visible += select(1.,0.,_engine_shadow2d(origin+taps[i]*radius,point,mask)); }
    return visible/8.;
}
fn _engine_illumination2d(point: vec2<f32>, receiver: vec4<f32>, normal: vec3<f32>) -> vec3<f32> {
    if receiver.x == 0. { return vec3(1.); }
    var light_sum = _engine_lighting2d.ambient_count.rgb;
    for (var index=0u; index<8u; index+=1u) {
        if index >= u32(_engine_lighting2d.ambient_count.w) { break; }
        let light = _engine_lighting2d.lights[index];
        if (u32(receiver.y) & u32(light.masks_layers.x)) == 0u || receiver.z < light.masks_layers.z || receiver.z > light.masks_layers.w { continue; }
        let relative = point-light.position_radius.xy;
        let distance_fraction = length(relative)/light.position_radius.z;
        if distance_fraction >= 1. { continue; }
        let visibility = _engine_visibility2d(light.position_radius.xy,point,u32(light.masks_layers.y),light.shape.y);
        var diffuse = 1.;
        if receiver.w > 0. { diffuse = max(0.,dot(normal,normalize(vec3(-relative,light.shape.x)))); }
        let falloff = 1.-distance_fraction*distance_fraction;
        light_sum += light.color_intensity.rgb*light.color_intensity.w*falloff*falloff*visibility*diffuse;
    }
    return light_sum;
}
// ENGINE_MATERIAL_PROGRAM
@vertex fn _engine_sprite_vertex(input: _engine_SpriteInput, @builtin(vertex_index) index: u32) -> _engine_SpriteOutput {
    let positions = array<vec2<f32>,6>(vec2(0.,0.),vec2(1.,0.),vec2(1.,1.),vec2(0.,0.),vec2(1.,1.),vec2(0.,1.));
    var p = positions[index];
    if input.triangle_uv2.z > 0. {
        let triangle = array<vec2<f32>,6>(vec2(0.,0.),vec2(1.,0.),vec2(0.,1.),vec2(0.,0.),vec2(0.,1.),vec2(0.,1.));
        p = triangle[index];
    }
    let model = mat4x4<f32>(input.model0,input.model1,input.model2,input.model3);
    var output: _engine_SpriteOutput;
    output.clip = _engine_camera.view_projection * model * vec4(p,0.,1.);
    output.uv = mix(input.uv_rect.xy,input.uv_rect.zw,vec2(p.x,1.-p.y));
    if input.triangle_uv2.z > 0. {
        output.uv = input.triangle_uv01.xy + p.x*(input.triangle_uv01.zw-input.triangle_uv01.xy) + p.y*(input.triangle_uv2.xy-input.triangle_uv01.xy);
    }
    output.uv_rect = input.uv_rect;
    output.tint = input.tint;
    output.lighting = input.lighting;
    output.world = (model * vec4(p,0.,1.)).xyz;
    let normal = cross(model[0].xyz,model[1].xyz);
    output.normal = normal / max(length(normal),0.000001);
    return output;
}
fn _engine_shade_sprite(input:_engine_SpriteOutput) -> vec4<f32> {
    // Derivatives preserve tangent direction through atlas flips and weighted triangles.
    let dx = dpdx(input.world); let dy = dpdy(input.world);
    let ux = dpdx(input.uv); let uy = dpdy(input.uv);
    let determinant = ux.x*uy.y-ux.y*uy.x;
    var normal = input.normal;
    if input.lighting.w > 0. { normal = vec3(0.,0.,1.); }
    if input.lighting.w > 0. && abs(determinant) > 0.00000001 {
        let texel_n = 0.5/vec2<f32>(textureDimensions(_engine_normal_atlas,0));
        let lo = min(input.uv_rect.xy,input.uv_rect.zw); let hi = max(input.uv_rect.xy,input.uv_rect.zw);
        let inset_n = min(texel_n,(hi-lo)*0.5);
        let sampled = textureSampleLevel(_engine_normal_atlas,_engine_normal_sampler,clamp(input.uv,lo+inset_n,hi-inset_n),0.).xyz*2.-1.;
        let tangent = normalize((dx*uy.y-dy*ux.y)/determinant);
        let bitangent = normalize((dy*ux.x-dx*uy.x)/determinant);
        let mapped = tangent*sampled.x-bitangent*sampled.y+vec3(0.,0.,1.)*sampled.z;
        normal = mapped/max(length(mapped),0.000001);
    }
    let effect = _engine_material(MaterialInput(input.tint,vec3(0.),normal,input.uv,input.world,_engine_camera.lights_info.z));
    let texel = 0.5 / vec2<f32>(textureDimensions(_engine_atlas,0));
    // Sampling mip zero and clamping inside the selected frame prevents adjacent _engine_atlas bleed.
    let frame_min = min(input.uv_rect.xy,input.uv_rect.zw);
    let frame_max = max(input.uv_rect.xy,input.uv_rect.zw);
    let inset = min(texel,(frame_max-frame_min)*0.5);
    let uv = clamp(effect.uv,frame_min+inset,frame_max-inset);
    let color = textureSampleLevel(_engine_atlas,_engine_atlas_sampler,uv,0.) * effect.base_color;
    var fade = 1.;
    if input.lighting.w < 0. {
        let uv = input.clip.xy/_engine_soft_view.size.xy;
        let packed = textureSampleLevel(_engine_opaque_depth,_engine_depth_sampler,uv,0.).rgb;
        let depth = dot(packed,vec3<f32>(65536.,256.,1.))*(255./16777215.);
        let homogeneous = _engine_soft_view.inverse_view_projection*vec4<f32>(uv.x*2.-1.,1.-uv.y*2.,depth,1.);
        let world = homogeneous.xyz/homogeneous.w;
        fade = clamp(dot(world-input.world,_engine_soft_view.forward.xyz)/(-input.lighting.w),0.,1.);
    }
    return vec4(_engine_radiance(color.rgb*_engine_illumination2d(input.world.xy,input.lighting,effect.normal)+effect.emission),color.a*fade);
}

@fragment fn _engine_sprite_fragment(input:_engine_SpriteOutput) -> @location(0) vec4<f32> { return _engine_shade_sprite(input); }
@fragment fn _engine_sprite_oit(input:_engine_SpriteOutput) -> @location(0) vec4<f32> { return _engine_oit(_engine_shade_sprite(input),input.clip.z).accumulation; }
@fragment fn _engine_sprite_reveal(input:_engine_SpriteOutput) -> @location(0) vec4<f32> { return _engine_oit(_engine_shade_sprite(input),input.clip.z).revealage; }
