// Bounded toon shading assembled into every mesh material-program variant.
// Textures are fetched at integer coordinates in mip zero; no sampler, alpha,
// interpolation or image lighting can alter the selected palette swatch.
@group(2) @binding(25) var _engine_toon_palette: texture_2d<f32>;
struct _engine_ToonParameters {
    thresholds: array<vec4<f32>, 2>,
    bands: array<vec4<f32>, 8>,
    settings: vec4<f32>, // count, multiply base, light scale, ambient scale
    palette: vec4<f32>, // atlas present, base row, row offset, reserved
};
@group(2) @binding(26) var<uniform> _engine_toon: _engine_ToonParameters;
fn _engine_toon_luminance(color: vec3<f32>) -> f32 {
    return dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
}
fn _engine_toon_intensity(input: _engine_VertexOutput, n: vec3<f32>, l: vec3<f32>, nl: f32, shadow: f32) -> f32 {
    var local = 0.;
    for (var index = 0u; index < 16u; index += 1u) {
        if f32(index) >= _engine_camera.lights_info.x { break; }
        let light = _engine_camera.lights[index];
        let samples = select(1u,4u,light.inner_kind.y>1.5);
        for (var sample=0u; sample<samples; sample+=1u) {
            var emitter=light;
            if samples==4u {
                emitter.position_range=vec4<f32>(light.position_range.xyz
                    + light.area_x.xyz*select(-1.,1.,(sample&1u)!=0u)
                    + light.area_y.xyz*select(-1.,1.,(sample&2u)!=0u),light.position_range.w);
                if light.inner_kind.z>0.5 { emitter.inner_kind.z+=f32(sample); }
            }
            let delta=emitter.position_range.xyz-input.world;
            let distance_squared=dot(delta,delta);
            let direction=delta/max(sqrt(distance_squared),0.00001);
            let relative=distance_squared/(light.position_range.w*light.position_range.w);
            let range_falloff=max(1.-relative*relative,0.);
            var attenuation=range_falloff*range_falloff/max(distance_squared,0.01);
            if light.inner_kind.y>1.5 {
                attenuation*=max(dot(-direction,light.direction_outer.xyz),0.)/4.;
            } else if light.inner_kind.y>0.5 {
                let cosine=dot(-direction,light.direction_outer.xyz);
                let width=light.inner_kind.x-light.direction_outer.w;
                let cone=select(select(0.,1.,cosine>=light.direction_outer.w),clamp((cosine-light.direction_outer.w)/max(width,0.00001),0.,1.),width>0.00001);
                attenuation*=cone*cone;
            }
            local += _engine_toon_luminance(light.color_intensity.rgb) * light.color_intensity.w * attenuation * max(dot(n,direction),0.)
                *select(_engine_local_shadow_visibility(emitter,input.world,max(dot(n,direction),0.)),1.,input.no_shadows > 0.5);
        }
    }
    let direct = _engine_toon_luminance(_engine_camera.light_color.rgb) * nl * shadow + local;
    let ambient = _engine_toon_luminance(_engine_camera.ambient_exposure.rgb) * (0.55 + 0.45 * max(n.y, 0.));
    return max(_engine_toon.settings.z * direct + _engine_toon.settings.w * ambient, 0.);
}
fn _engine_toon_color(intensity: f32, instance_row: f32, base: vec3<f32>) -> vec3<f32> {
    var band = 0u;
    for (var index = 1u; index < 8u; index += 1u) {
        if index >= u32(_engine_toon.settings.x) { break; }
        if intensity >= _engine_toon.thresholds[index / 4u][index % 4u] { band = index; }
    }
    var color = _engine_toon.bands[band].rgb;
    if _engine_toon.palette.x > 0.5 {
        let dimensions = textureDimensions(_engine_toon_palette, 0);
        let requested = u32(max(_engine_toon.palette.y + _engine_toon.palette.z + instance_row, 0.));
        let row = min(requested, dimensions.y - 1u);
        color = textureLoad(_engine_toon_palette, vec2<i32>(i32(band), i32(row)), 0).rgb;
    }
    if _engine_toon.settings.y > 0.5 { color *= base; }
    return color;
}
