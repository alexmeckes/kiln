struct LocalLight {
    position_range: vec4<f32>,
    color_intensity: vec4<f32>,
    direction_outer: vec4<f32>,
    inner_kind: vec4<f32>,
};
struct Camera {
    view_projection: mat4x4<f32>,
    light_projection: mat4x4<f32>,
    eye: vec4<f32>,
    light_direction: vec4<f32>,
    light_color: vec4<f32>,
    ambient_exposure: vec4<f32>,
    fog_color_density: vec4<f32>,
    settings: vec4<f32>,
    lights_info: vec4<f32>,
    lights: array<LocalLight, 16>,
};
@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var shadow_map: texture_depth_2d;
@group(1) @binding(1) var shadow_sampler: sampler_comparison;
@group(2) @binding(0) var base_color_texture: texture_2d<f32>;
@group(2) @binding(1) var base_color_sampler: sampler;
@group(2) @binding(2) var normal_texture: texture_2d<f32>;
@group(2) @binding(3) var normal_sampler: sampler;
@group(2) @binding(4) var mr_texture: texture_2d<f32>;
@group(2) @binding(5) var mr_sampler: sampler;
@group(2) @binding(6) var emissive_texture: texture_2d<f32>;
@group(2) @binding(7) var emissive_sampler: sampler;
struct MaterialParameters {
    emissive_normal: vec4<f32>,
    alpha: vec4<f32>, // mode: opaque=0, mask=1, blend=2; cutoff; has normal map
};
@group(2) @binding(8) var<uniform> surface: MaterialParameters;
struct SkinPalette { matrices: array<mat4x4<f32>, 64> };
@group(3) @binding(0) var<uniform> skin_palette: SkinPalette;
struct VertexInput {
    @location(0) position: vec3<f32>, @location(1) normal: vec3<f32>,
    @location(2) model0: vec4<f32>, @location(3) model1: vec4<f32>,
    @location(4) model2: vec4<f32>, @location(5) model3: vec4<f32>,
    @location(6) normal0: vec4<f32>, @location(7) normal1: vec4<f32>, @location(8) normal2: vec4<f32>,
    @location(11) uv: vec2<f32>,
    @location(14) tangent: vec4<f32>,
    @location(12) joints: vec4<u32>, @location(13) weights: vec4<f32>,
    @location(9) color: vec4<f32>, @location(10) material: vec4<f32>,
};
struct VertexOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>, @location(1) color: vec4<f32>,
    @location(2) world: vec3<f32>, @location(3) material: vec4<f32>,
    @location(4) shadow_position: vec4<f32>,
    @location(5) uv: vec2<f32>,
    @location(6) tangent: vec4<f32>,
};
// Skin palettes are mesh-local; the mesh instance matrix is applied once after blending.
fn skin_matrix(input: VertexInput) -> mat4x4<f32> {
    if input.material.z < 0.5 {
        return mat4x4<f32>(vec4<f32>(1.0,0.0,0.0,0.0),vec4<f32>(0.0,1.0,0.0,0.0),
            vec4<f32>(0.0,0.0,1.0,0.0),vec4<f32>(0.0,0.0,0.0,1.0));
    }
    return skin_palette.matrices[input.joints.x] * input.weights.x
        + skin_palette.matrices[input.joints.y] * input.weights.y
        + skin_palette.matrices[input.joints.z] * input.weights.z
        + skin_palette.matrices[input.joints.w] * input.weights.w;
}
fn skin_normal(matrix: mat4x4<f32>, normal: vec3<f32>) -> vec3<f32> {
    // Cofactor / determinant is inverse-transpose. CPU admission rejects singular blends.
    let a = matrix[0].xyz;
    let b = matrix[1].xyz;
    let c = matrix[2].xyz;
    let transformed = mat3x3<f32>(cross(b,c),cross(c,a),cross(a,b)) * normal;
    return transformed / dot(a,cross(b,c));
}
@vertex fn vertex_main(input: VertexInput) -> VertexOutput {
    let model = mat4x4<f32>(input.model0, input.model1, input.model2, input.model3);
    let skin = skin_matrix(input);
    let local = skin * vec4<f32>(input.position, 1.0);
    // Match CPU affine point transforms even when normalized f32 weights sum to 1 +/- ULP.
    let world = model * vec4<f32>(local.xyz, 1.0);
    var output: VertexOutput;
    output.clip = camera.view_projection * world;
    output.normal = normalize(mat3x3<f32>(input.normal0.xyz, input.normal1.xyz, input.normal2.xyz) * skin_normal(skin, input.normal));
    let linear = mat3x3<f32>(model[0].xyz, model[1].xyz, model[2].xyz)
        * mat3x3<f32>(skin[0].xyz, skin[1].xyz, skin[2].xyz);
    let orientation = select(-1.0, 1.0, determinant(linear) >= 0.0);
    output.tangent = vec4<f32>(linear * input.tangent.xyz, input.tangent.w * orientation);
    output.color = input.color;
    output.uv = input.uv;
    output.world = world.xyz;
    output.material = input.material;
    output.shadow_position = camera.light_projection * world;
    return output;
}
struct ShadowOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) opacity: f32,
    @location(2) facing_flags: f32,
};
@vertex fn vertex_shadow(input: VertexInput) -> ShadowOutput {
    let model = mat4x4<f32>(input.model0, input.model1, input.model2, input.model3);
    let local = skin_matrix(input) * vec4<f32>(input.position, 1.0);
    var output: ShadowOutput;
    output.clip = camera.light_projection * model * vec4<f32>(local.xyz, 1.0);
    output.uv = input.uv;
    output.opacity = input.color.a;
    output.facing_flags = input.material.w;
    return output;
}
@fragment fn fragment_shadow(input: ShadowOutput, @builtin(front_facing) front: bool) {
    // Sample before divergent discard; mask color and shadow use the same alpha.
    let alpha = textureSample(base_color_texture, base_color_sampler, input.uv).a * input.opacity;
    let facing = select(front, !front, input.facing_flags >= 2.0);
    let double_sided = fract(input.facing_flags * 0.5) > 0.25;
    if (!double_sided && !facing) || (surface.alpha.x == 1.0 && alpha < surface.alpha.y) {
        discard;
    }
}
fn shadow_visibility(position: vec4<f32>, ndotl: f32) -> f32 {
    let p = position.xyz / position.w;
    let uv = p.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    // Sampling occurs uniformly; outside the light frustum is explicitly unshadowed.
    let depth = p.z - max(0.0003, 0.0012 * (1.0 - ndotl));
    let texel = camera.settings.x;
    var visibility = textureSampleCompare(shadow_map, shadow_sampler, uv + vec2<f32>(-0.5, -0.5) * texel, depth);
    visibility += textureSampleCompare(shadow_map, shadow_sampler, uv + vec2<f32>(0.5, -0.5) * texel, depth);
    visibility += textureSampleCompare(shadow_map, shadow_sampler, uv + vec2<f32>(-0.5, 0.5) * texel, depth);
    visibility += textureSampleCompare(shadow_map, shadow_sampler, uv + vec2<f32>(0.5, 0.5) * texel, depth);
    let outside = any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || p.z <= 0.0 || p.z >= 1.0;
    return select(visibility * 0.25, 1.0, outside || camera.settings.z < 0.5);
}
fn aces(color: vec3<f32>) -> vec3<f32> {
    return clamp((color * (2.51 * color + vec3<f32>(0.03))) / (color * (2.43 * color + vec3<f32>(0.59)) + vec3<f32>(0.14)), vec3<f32>(0.0), vec3<f32>(1.0));
}
fn brdf(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, base: vec3<f32>, roughness: f32, metallic: f32) -> vec3<f32> {
    // The safe half-vector also handles a light exactly opposite the eye direction.
    let sum = l + v;
    let h = sum / max(length(sum), 0.00001);
    let nl = max(dot(n, l), 0.0);
    let nv = max(dot(n, v), 0.001);
    let nh = max(dot(n, h), 0.0);
    let vh = max(dot(v, h), 0.0);
    let f0 = mix(vec3<f32>(0.04), base, metallic);
    let fresnel = f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - vh, 5.0);
    let a2 = pow(roughness, 4.0);
    let denominator = nh * nh * (a2 - 1.0) + 1.0;
    let distribution = a2 / max(3.14159265 * denominator * denominator, 0.00001);
    let k = (roughness + 1.0) * (roughness + 1.0) / 8.0;
    let geometry = (nv / (nv * (1.0 - k) + k)) * (nl / (nl * (1.0 - k) + k));
    let specular = distribution * geometry * fresnel / max(4.0 * nv * nl, 0.001);
    let diffuse = (vec3<f32>(1.0) - fresnel) * (1.0 - metallic) * base / 3.14159265;
    return (diffuse + specular) * nl;
}

fn mapped_normal(input: VertexOutput, normal_texel: vec3<f32>, facing: bool) -> vec3<f32> {
    let geometric = normalize(input.normal);
    // Evaluate derivatives uniformly even when an authored tangent exists.
    let px = dpdx(input.world);
    let py = dpdy(input.world);
    let ux = dpdx(input.uv);
    let uy = dpdy(input.uv);
    let determinant_uv = ux.x * uy.y - ux.y * uy.x;
    var tangent = input.tangent.xyz;
    var handedness = input.tangent.w;
    if dot(tangent, tangent) < 0.00000001 {
        // Divide by the UV determinant: a numerator-only tangent shrinks with
        // screen resolution and can incorrectly trip the geometric fallback.
        let uv_scale = max(length(ux) * length(uy), 1e-30);
        if abs(determinant_uv) > uv_scale * 0.000001 {
            tangent = (px * uy.y - py * ux.y) / determinant_uv;
            let bitangent = (py * ux.x - px * uy.x) / determinant_uv;
            handedness = select(-1.0, 1.0, dot(cross(geometric, tangent), bitangent) >= 0.0);
        } else {
            tangent = vec3<f32>(0.0);
        }
    }
    tangent -= geometric * dot(geometric, tangent);
    var mapped = geometric;
    if surface.alpha.z > 0.5 && dot(tangent, tangent) > 0.00000001 {
        let t = normalize(tangent);
        let b = cross(geometric, t) * handedness;
        let encoded = normal_texel * 2.0 - vec3<f32>(1.0);
        let sampled = vec3<f32>(encoded.xy * surface.emissive_normal.w, encoded.z);
        let candidate = mat3x3<f32>(t, b, geometric) * sampled;
        if dot(candidate, candidate) > 0.00000001 { mapped = normalize(candidate); }
    }
    return select(-mapped, mapped, facing);
}

@fragment fn fragment_main(input: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    // All sampled/derivative expressions precede alpha/backface discard for WebGL derivatives.
    let texel = textureSample(base_color_texture, base_color_sampler, input.uv);
    let normal_texel = textureSample(normal_texture, normal_sampler, input.uv).rgb;
    let mr = textureSample(mr_texture, mr_sampler, input.uv);
    let emissive = textureSample(emissive_texture, emissive_sampler, input.uv).rgb;
    let facing = select(front, !front, input.material.w >= 2.0);
    let double_sided = fract(input.material.w * 0.5) > 0.25;
    let n = mapped_normal(input, normal_texel, facing);
    let l = normalize(camera.light_direction.xyz);
    let nl = max(dot(n, l), 0.0);
    let shadow = shadow_visibility(input.shadow_position, nl);
    let alpha = input.color.a * texel.a;
    if (!double_sided && !facing) || (surface.alpha.x == 1.0 && alpha < surface.alpha.y) { discard; }
    let v = normalize(camera.eye.xyz - input.world);
    let roughness = clamp(input.material.x * mr.g, 0.045, 1.0);
    let metallic = clamp(input.material.y * mr.b, 0.0, 1.0);
    let base = max(input.color.rgb * texel.rgb, vec3<f32>(0.0));
    let sky = camera.ambient_exposure.rgb * (0.55 + 0.45 * max(n.y, 0.0));
    var color = sky * base * (1.0 - metallic * 0.65)
        + brdf(n, v, l, base, roughness, metallic) * camera.light_color.rgb * shadow;
    for (var index = 0u; index < 16u; index += 1u) {
        if f32(index) >= camera.lights_info.x { break; }
        let light = camera.lights[index];
        let delta = light.position_range.xyz - input.world;
        let distance_squared = dot(delta, delta);
        let direction = delta / max(sqrt(distance_squared), 0.00001);
        let relative = distance_squared / (light.position_range.w * light.position_range.w);
        let range_falloff = max(1.0 - relative * relative, 0.0);
        var attenuation = range_falloff * range_falloff / max(distance_squared, 0.01);
        if light.inner_kind.y > 0.5 {
            let cosine = dot(-direction, light.direction_outer.xyz);
            let width = light.inner_kind.x - light.direction_outer.w;
            // Coincident inner/outer cones represent a hard edge; avoid smoothstep(0,0).
            let cone = select(select(0.0, 1.0, cosine >= light.direction_outer.w),
                clamp((cosine - light.direction_outer.w) / max(width, 0.00001), 0.0, 1.0), width > 0.00001);
            attenuation *= cone * cone;
        }
        color += brdf(n, v, direction, base, roughness, metallic)
            * light.color_intensity.rgb * light.color_intensity.w * attenuation;
    }
    color += surface.emissive_normal.rgb * emissive;
    let distance = length(camera.eye.xyz - input.world);
    let fog = 1.0 - exp(-camera.fog_color_density.w * camera.fog_color_density.w * distance * distance);
    color = mix(color, camera.fog_color_density.rgb, clamp(fog, 0.0, 1.0));
    color = aces(color * camera.ambient_exposure.w);
    if camera.settings.y > 0.5 {
        color = select(color * 12.92, 1.055 * pow(color, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055), color > vec3<f32>(0.0031308));
    }
    return vec4<f32>(color, select(1.0, alpha, surface.alpha.x == 2.0));
}
struct LineInput { @location(0) position: vec3<f32>, @location(1) color: vec3<f32> };
struct LineOutput { @builtin(position) clip: vec4<f32>, @location(0) color: vec3<f32> };
@vertex fn vertex_line(input: LineInput) -> LineOutput {
    var out:LineOutput; out.clip=camera.view_projection*vec4<f32>(input.position,1.0); out.color=input.color; return out;
}
@fragment fn fragment_line(input:LineOutput) -> @location(0) vec4<f32> {
    // Editor line colors are display sRGB colors, independent of the swapchain transfer function.
    var color=input.color;
    if camera.settings.y < 0.5 {
        color=select(color/12.92,pow((color+vec3<f32>(0.055))/1.055,vec3<f32>(2.4)),color>vec3<f32>(0.04045));
    }
    return vec4<f32>(color,1.0);
}
