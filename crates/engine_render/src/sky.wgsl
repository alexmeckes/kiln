// Portable procedural 3D sky dome rendered at far depth (z = 1.0).
// WebGPU + WebGL2 GLSL ES 300 compatible; bypassed when environment.sky.enabled is false.
struct SkyUniforms {
    inv_view_projection: mat4x4<f32>,
    eye_sun_cos: vec4<f32>,       // eye.xyz, cos(radians(sun_disc_size))
    sun_dir_intensity: vec4<f32>, // normalize(light_direction).xyz, sun_disc_intensity
    zenith: vec4<f32>,            // linear zenith_color.rgb, sun_scatter_rgb.r
    horizon: vec4<f32>,           // linear horizon_color.rgb, sun_scatter_rgb.g
    ground: vec4<f32>,            // linear ground_color.rgb, sun_scatter_rgb.b
};
@group(0) @binding(0) var<uniform> sky: SkyUniforms;

struct SkyVertexOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex fn sky_vertex(@builtin(vertex_index) index: u32) -> SkyVertexOutput {
    let points = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let pos = points[index];
    var out: SkyVertexOutput;
    out.clip = vec4<f32>(pos, 1.0, 1.0);
    out.ndc = pos;
    return out;
}

@fragment fn sky_fragment(input: SkyVertexOutput) -> @location(0) vec4<f32> {
    let near_h = sky.inv_view_projection * vec4<f32>(input.ndc, 0.0, 1.0);
    let far_h = sky.inv_view_projection * vec4<f32>(input.ndc, 1.0, 1.0);
    let near_p = near_h.xyz / select(near_h.w, 1.0, abs(near_h.w) < 1e-6);
    let far_p = far_h.xyz / select(far_h.w, 1.0, abs(far_h.w) < 1e-6);
    let delta = far_p - near_p;
    let ray = delta * inverseSqrt(max(dot(delta, delta), 1e-12));

    let up = clamp(ray.y, -1.0, 1.0);
    let sky_t = smoothstep(0.0, 0.75, up);
    let ground_t = smoothstep(0.0, -0.55, up);
    var color = mix(mix(sky.horizon.rgb, sky.zenith.rgb, sky_t), sky.ground.rgb, ground_t);

    let sun_intensity = sky.sun_dir_intensity.w;
    let sun_cos = sky.eye_sun_cos.w;
    if sun_intensity > 0.0 && sun_cos < 0.9999995 {
        let sun_dir = sky.sun_dir_intensity.xyz;
        let cos_angle = dot(ray, sun_dir);
        let edge_soft = max((1.0 - sun_cos) * 0.28, 0.0001);
        let disc = smoothstep(sun_cos - edge_soft, sun_cos + edge_soft * 0.25, cos_angle);
        let halo = pow(max(cos_angle, 0.0), 64.0) * 0.25;
        let sun_color = sky.horizon.rgb * 0.25 + vec3<f32>(0.75, 0.72, 0.65);
        color += sun_color * ((disc + halo) * sun_intensity);
    }

    let scatter_rgb = vec3<f32>(sky.zenith.w, sky.horizon.w, sky.ground.w);
    if scatter_rgb.r + scatter_rgb.g + scatter_rgb.b > 0.0 {
        let sun_align = max(dot(ray, sky.sun_dir_intensity.xyz), 0.0);
        let s2 = sun_align * sun_align;
        let s4 = s2 * s2;
        color += scatter_rgb * (s4 * s4);
    }

    return vec4<f32>(clamp(color, vec3<f32>(0.0), vec3<f32>(65504.0)), 1.0);
}
