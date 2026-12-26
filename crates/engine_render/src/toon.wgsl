// Bounded toon shading assembled into every mesh material-program variant.
// Textures are fetched at integer coordinates in mip zero; no sampler, alpha,
// interpolation or image lighting can alter the selected palette swatch.
// Glint, dither and row_index are inert at their defaults: the uniform lanes are
// zero, so no arithmetic of the original ramp changes.
@group(2) @binding(25) var _engine_toon_palette: texture_2d<f32>;
struct _engine_ToonParameters {
    thresholds: array<vec4<f32>, 2>,
    bands: array<vec4<f32>, 8>,
    settings: vec4<f32>, // count, texture mode (0 none, 1 multiply, 2 row_index), light scale, ambient scale
    palette: vec4<f32>, // atlas present, base row, row offset, reserved
    glint: vec4<f32>, // threshold, shininess, enabled, dither
    glint_color: vec4<f32>, // linear RGB, reserved
};
@group(2) @binding(26) var<uniform> _engine_toon: _engine_ToonParameters;
fn _engine_toon_luminance(color: vec3<f32>) -> f32 {
    return dot(color, vec3<f32>(0.2126, 0.7152, 0.0722));
}
fn _engine_toon_intensity(input: _engine_VertexOutput, n: vec3<f32>, l: vec3<f32>, nl: f32, shadow: f32) -> f32 {
    var local = 0.;
    let light_count = u32(_engine_camera.lights_info.x);
    for (var index = 0u; index < 16u; index += 1u) {
        if index >= light_count { break; }
        let light = _engine_camera.lights[index];
        let range_sq = light.position_range.w * light.position_range.w;
        let inv_range_sq = 1.0 / range_sq;
        let samples = select(1u,4u,light.inner_kind.y>1.5);
        let light_scale = _engine_toon_luminance(light.color_intensity.rgb) * light.color_intensity.w;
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
            if distance_squared >= range_sq { continue; }
            let direction=delta*inverseSqrt(max(distance_squared,1e-10));
            let ndotl=dot(n,direction);
            if ndotl <= 0.0 { continue; }
            let relative=distance_squared*inv_range_sq;
            let range_falloff=1.0-relative*relative;
            var attenuation=range_falloff*range_falloff/max(distance_squared,0.01);
            if light.inner_kind.y>1.5 {
                let facing_area=dot(-direction,light.direction_outer.xyz);
                if facing_area <= 0.0 { continue; }
                attenuation*=facing_area*0.25;
            } else if light.inner_kind.y>0.5 {
                let cosine=dot(-direction,light.direction_outer.xyz);
                if cosine < light.direction_outer.w { continue; }
                let width=light.inner_kind.x-light.direction_outer.w;
                let cone=select(1.0,clamp((cosine-light.direction_outer.w)/max(width,0.00001),0.,1.),width>0.00001);
                attenuation*=cone*cone;
            }
            let local_shadow=select(_engine_local_shadow_visibility(emitter,input.world,ndotl,input.clip.xy),1.,input.no_shadows > 0.5);
            local += light_scale * attenuation * ndotl * local_shadow;
        }
    }
    let direct = _engine_toon_luminance(_engine_camera.light_color.rgb) * nl * shadow + local;
    let ambient = _engine_toon_luminance(_engine_camera.ambient_exposure.rgb) * (0.55 + 0.45 * max(n.y, 0.));
    return max(_engine_toon.settings.z * direct + _engine_toon.settings.w * ambient, 0.);
}
// Blinn term compared against the glint threshold; zero while glint is disabled.
fn _engine_toon_glint(n: vec3<f32>, l: vec3<f32>, v: vec3<f32>, shadow: f32) -> f32 {
    if _engine_toon.glint.z < 0.5 || shadow <= 0.0 { return 0.; }
    let half_sum = l + v;
    let h = half_sum * inverseSqrt(max(dot(half_sum, half_sum), 1e-10));
    let nh = dot(n, h);
    if nh <= 0.0 { return 0.; }
    return _engine_toon.settings.z * _engine_toon_luminance(_engine_camera.light_color.rgb)
        * pow(nh, _engine_toon.glint.y) * shadow;
}
// row_index: the base-color texture's red byte at mip zero, wrapped as repeat. The
// colour map is bound through its undecoded view, so the byte is the row.
fn _engine_toon_texel_row(uv: vec2<f32>) -> f32 {
    if _engine_toon.settings.y < 1.5 { return 0.; }
    let size = textureDimensions(_engine_base_color_texture, 0);
    let wrapped = uv - floor(uv);
    let texel = min(vec2<u32>(wrapped * vec2<f32>(size)), size - vec2<u32>(1u, 1u));
    return round(textureLoad(_engine_base_color_texture, vec2<i32>(texel), 0).r * 255.);
}
// Same 4x4 Bayer pattern and pixel coordinates as the LOD dither fade.
fn _engine_toon_bayer(pixel: vec2<f32>) -> f32 {
    let cx = u32(pixel.x) & 3u;
    let cy = u32(pixel.y) & 3u;
    let x = cx ^ cy;
    let bayer = ((x & 1u) << 3u) | ((cy & 1u) << 2u) | (((x >> 1u) & 1u) << 1u) | ((cy >> 1u) & 1u);
    return (f32(bayer) + 0.5) * 0.0625;
}
fn _engine_toon_color(pixel: vec2<f32>, intensity: f32, glint: f32, instance_row: f32, texel_row: f32, base: vec3<f32>) -> vec3<f32> {
    let dither = _engine_toon.glint.w;
    var slide = 0.;
    if dither > 0. { slide = (_engine_toon_bayer(pixel) - 0.5) * dither; }
    let count = u32(_engine_toon.settings.x);
    var band = 0u;
    for (var index = 1u; index < 8u; index += 1u) {
        if index >= count { break; }
        var threshold = _engine_toon.thresholds[index / 4u][index % 4u];
        if dither > 0. {
            // Slide the boundary down by up to half the band below it, or up by up to
            // half the band above it (the top boundary uses the band below), so a slid
            // boundary never passes its neighbour and a pixel moves at most one band.
            var width = threshold - _engine_toon.thresholds[(index - 1u) / 4u][(index - 1u) % 4u];
            if slide > 0. && index + 1u < count {
                width = _engine_toon.thresholds[(index + 1u) / 4u][(index + 1u) % 4u] - threshold;
            }
            threshold += slide * width;
        }
        if intensity >= threshold { band = index; }
    }
    if _engine_toon.glint.z > 0.5 && glint >= _engine_toon.glint.x { return _engine_toon.glint_color.rgb; }
    var color = _engine_toon.bands[band].rgb;
    if _engine_toon.palette.x > 0.5 {
        let dimensions = textureDimensions(_engine_toon_palette, 0);
        let base_row = select(_engine_toon.palette.y, texel_row, _engine_toon.settings.y > 1.5);
        let requested = u32(max(base_row + _engine_toon.palette.z + instance_row, 0.));
        let row = min(requested, dimensions.y - 1u);
        color = textureLoad(_engine_toon_palette, vec2<i32>(i32(band), i32(row)), 0).rgb;
    }
    if _engine_toon.settings.y > 0.5 && _engine_toon.settings.y < 1.5 { color *= base; }
    return color;
}
