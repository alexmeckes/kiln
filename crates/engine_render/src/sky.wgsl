// Portable procedural 3D sky dome rendered at far depth (z = 1.0).
// WebGPU + WebGL2 GLSL ES 300 compatible; bypassed when environment.sky.enabled is false.
struct SkyUniforms {
    inv_view_projection: mat4x4<f32>,
    eye_sun_cos: vec4<f32>,       // eye.xyz, cos(radians(sun_disc_size))
    sun_dir_intensity: vec4<f32>, // normalize(light_direction).xyz, sun_disc_intensity
    zenith: vec4<f32>,            // linear zenith_color.rgb, sun_scatter_rgb.r
    horizon: vec4<f32>,           // linear horizon_color.rgb, sun_scatter_rgb.g
    ground: vec4<f32>,            // linear ground_color.rgb, sun_scatter_rgb.b
    clouds: vec4<f32>,            // cloud_coverage, cloud_density, drift_phase, star_intensity
};
@group(0) @binding(0) var<uniform> sky: SkyUniforms;

fn cloud_hash(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    p3 += vec3<f32>(dot(p3, p3.yzx + vec3<f32>(33.33, 33.33, 33.33)));
    return fract((p3.x + p3.y) * p3.z);
}

fn cloud_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (vec2<f32>(3.0, 3.0) - 2.0 * f);
    let a = cloud_hash(i);
    let b = cloud_hash(i + vec2<f32>(1.0, 0.0));
    let c = cloud_hash(i + vec2<f32>(0.0, 1.0));
    let d = cloud_hash(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn cloud_fbm(p: vec2<f32>) -> f32 {
    let q = p * 2.2;
    let n0 = cloud_noise(q);
    let n1 = cloud_noise(q * 2.03 + vec2<f32>(17.1, 31.7));
    let n2 = cloud_noise(q * 4.07 + vec2<f32>(43.3, 11.9));
    let raw = n0 * 0.5714286 + n1 * 0.2857143 + n2 * 0.1428571;
    return clamp((raw - 0.15) * 1.4285714, 0.0, 1.0);
}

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
    let sky_t = smoothstep(0.0, 0.48, up);
    let ground_t = smoothstep(0.0, -0.45, up);
    var color = mix(mix(sky.horizon.rgb, sky.zenith.rgb, sky_t), sky.ground.rgb, ground_t);

    // Subtle atmospheric distant mountain ridge silhouette along the horizon band when
    // procedural clouds/atmosphere are active (seamless 2D ring sample, WebGL2-safe).
    if sky.clouds.x > 0.0 && up > -0.06 && up < 0.14 {
        let horiz_len2 = max(dot(ray.xz, ray.xz), 1e-6);
        let dir_xz = ray.xz * inverseSqrt(horiz_len2);
        let ridge_far = 0.025 + 0.055 * cloud_fbm(dir_xz * 1.9 + vec2<f32>(3.1, 7.7));
        let ridge_near = 0.010 + 0.036 * cloud_fbm(dir_xz * 3.4 + vec2<f32>(19.4, 5.2));
        let far_mask = (1.0 - smoothstep(ridge_far - 0.008, ridge_far + 0.008, up))
            * smoothstep(-0.05, 0.0, up);
        let near_mask = (1.0 - smoothstep(ridge_near - 0.007, ridge_near + 0.007, up))
            * smoothstep(-0.05, 0.0, up);
        let far_col = mix(sky.zenith.rgb * 0.55 + sky.horizon.rgb * 0.45, sky.horizon.rgb, 0.45);
        let near_col = mix(sky.ground.rgb * 0.85 + sky.zenith.rgb * 0.25, sky.horizon.rgb, 0.28);
        color = mix(color, far_col, far_mask * 0.72);
        color = mix(color, near_col, near_mask * 0.86);
    }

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

    var cloud_alpha = 0.0;
    if sky.clouds.x > 0.0 && up > 0.015 {
        let cloud_uv = ray.xz / (up + 0.16) * 0.65 + vec2<f32>(sky.clouds.z * 0.18, sky.clouds.z * 0.07);
        let n = cloud_fbm(cloud_uv);
        let thresh = 1.0 - sky.clouds.x;
        let mask = smoothstep(thresh * 0.85, min(thresh * 0.85 + 0.35, 1.0), n);
        let horizon_fade = smoothstep(0.015, 0.24, up);
        cloud_alpha = clamp(mask * sky.clouds.y * horizon_fade, 0.0, 0.92);
        let sun_align = max(dot(ray, sky.sun_dir_intensity.xyz), 0.0);
        let underside = mix(sky.zenith.rgb, sky.horizon.rgb, 0.75);
        let crown = vec3<f32>(1.0, 0.98, 0.95) * (0.85 + 0.45 * sun_align * sun_align);
        let cloud_color = mix(underside, crown, clamp(0.35 + 0.65 * mask, 0.0, 1.0));
        color = mix(color, cloud_color, cloud_alpha);
    }

    if sky.clouds.w > 0.0 && up > 0.02 {
        let cell_uv = ray.xz / (up + 0.45) * 95.0;
        let cell = floor(cell_uv);
        let local = fract(cell_uv) - vec2<f32>(0.5, 0.5);
        let h = cloud_hash(cell);
        if h > 0.965 {
            let h2 = cloud_hash(cell + vec2<f32>(37.0, 91.0));
            let h3 = cloud_hash(cell + vec2<f32>(113.0, 53.0));
            let offset = (vec2<f32>(h2, h3) - vec2<f32>(0.5, 0.5)) * 0.48;
            let dist = length(local - offset);
            let spot = 1.0 - smoothstep(0.02, 0.18, dist);
            if spot > 0.0 {
                let brightness = 0.45 + 0.55 * ((h - 0.965) / 0.035);
                let horizon_fade = smoothstep(0.02, 0.28, up);
                let star_tint = mix(vec3<f32>(0.82, 0.90, 1.0), vec3<f32>(1.0, 0.93, 0.80), h2);
                color += star_tint * (spot * brightness * horizon_fade * (1.0 - cloud_alpha) * sky.clouds.w);
            }
        }
    }

    return vec4<f32>(clamp(color, vec3<f32>(0.0), vec3<f32>(65504.0)), 1.0);
}
