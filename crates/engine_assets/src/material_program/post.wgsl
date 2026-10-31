// Engine-owned read-only inputs. UV origin is top-left; depth is normalized 0..1,
// with 1 for the far plane/background. Every pass sees the original opaque depth.
struct PostInput { uv: vec2<f32>, color: vec4<f32>, depth: f32, time_seconds: f32 };
struct _engine_post_Settings { time_seconds: f32, padding0: f32, padding1: f32, padding2: f32 };
@group(0) @binding(0) var _engine_post_color: texture_2d<f32>;
@group(0) @binding(1) var _engine_post_depth: texture_2d<f32>;
@group(0) @binding(2) var<uniform> _engine_post_settings: _engine_post_Settings;
struct _engine_program_Parameters { values: array<vec4<f32>, 16> };
@group(2) @binding(11) var<uniform> _engine_program_parameters: _engine_program_Parameters;
fn _engine_post_finite(value: vec4<f32>) -> vec4<f32> {
    return select(vec4<f32>(0.), clamp(value,vec4<f32>(0.),vec4<f32>(65504.)),value==value);
}
fn _engine_post_uv(uv: vec2<f32>) -> vec2<f32> {
    return select(vec2<f32>(0.),clamp(uv,vec2<f32>(0.),vec2<f32>(1.)),uv==uv);
}
fn screen_color(uv: vec2<f32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(_engine_post_color,0));
    let p = _engine_post_uv(uv)*vec2<f32>(size)-vec2<f32>(0.5);
    let base = vec2<i32>(floor(p));
    let f = fract(p);
    let high = size-vec2<i32>(1);
    let a = _engine_post_finite(textureLoad(_engine_post_color,clamp(base,vec2<i32>(0),high),0));
    let b = _engine_post_finite(textureLoad(_engine_post_color,clamp(base+vec2<i32>(1,0),vec2<i32>(0),high),0));
    let c = _engine_post_finite(textureLoad(_engine_post_color,clamp(base+vec2<i32>(0,1),vec2<i32>(0),high),0));
    let d = _engine_post_finite(textureLoad(_engine_post_color,clamp(base+vec2<i32>(1,1),vec2<i32>(0),high),0));
    return mix(mix(a,b,f.x),mix(c,d,f.x),f.y);
}
fn screen_depth(uv: vec2<f32>) -> f32 {
    let size = vec2<i32>(textureDimensions(_engine_post_depth,0));
    let pixel = clamp(vec2<i32>(_engine_post_uv(uv)*vec2<f32>(size)),vec2<i32>(0),size-vec2<i32>(1));
    let bytes = vec3<u32>(round(textureLoad(_engine_post_depth,pixel,0).rgb*255.));
    return f32((bytes.x<<16u)|(bytes.y<<8u)|bytes.z)/16777215.;
}
