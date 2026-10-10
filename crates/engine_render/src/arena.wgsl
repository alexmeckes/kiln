struct _engine_LocalLight {
    position_range: vec4<f32>,
    color_intensity: vec4<f32>,
    direction_outer: vec4<f32>,
    inner_kind: vec4<f32>,
};
struct _engine_Camera {
    view_projection: mat4x4<f32>,
    light_projection: mat4x4<f32>,
    eye: vec4<f32>,
    light_direction: vec4<f32>,
    light_color: vec4<f32>,
    ambient_exposure: vec4<f32>,
    fog_color_density: vec4<f32>,
    settings: vec4<f32>,
    lights_info: vec4<f32>,
    lights: array<_engine_LocalLight, 16>,
    local_projections: array<mat4x4<f32>, 12>,
};
@group(0) @binding(0) var<uniform> _engine_camera: _engine_Camera;
@group(1) @binding(0) var _engine_shadow_map: texture_depth_2d;
@group(1) @binding(1) var _engine_shadow_sampler: sampler_comparison;
@group(1) @binding(2) var _engine_local_shadow_map: texture_depth_2d;
@group(2) @binding(0) var _engine_base_color_texture: texture_2d<f32>;
@group(2) @binding(1) var _engine_base_color_sampler: sampler;
@group(2) @binding(2) var _engine_normal_texture: texture_2d<f32>;
@group(2) @binding(3) var _engine_normal_sampler: sampler;
@group(2) @binding(4) var _engine_mr_texture: texture_2d<f32>;
@group(2) @binding(5) var _engine_mr_sampler: sampler;
@group(2) @binding(6) var _engine_emissive_texture: texture_2d<f32>;
@group(2) @binding(7) var _engine_emissive_sampler: sampler;
@group(2) @binding(8) var _engine_occlusion_texture: texture_2d<f32>;
@group(2) @binding(9) var _engine_occlusion_sampler: sampler;
struct _engine_UvTransform { offset_scale: vec4<f32>, rotation_set: vec4<f32> };
struct _engine_MaterialParameters {
    emissive_normal: vec4<f32>,
    alpha: vec4<f32>, // mode; cutoff; has normal map; use authored tangent
    occlusion: vec4<f32>,
    transforms: array<_engine_UvTransform, 5>,
};
@group(2) @binding(10) var<uniform> _engine_surface: _engine_MaterialParameters;
struct _engine_SkinPalette { matrices: array<mat4x4<f32>, 64> };
@group(3) @binding(0) var<uniform> _engine_skin_palette: _engine_SkinPalette;
struct _engine_VertexInput {
    @location(0) position: vec3<f32>, @location(1) normal: vec3<f32>,
    @location(2) model0: vec4<f32>, @location(3) model1: vec4<f32>,
    @location(4) model2: vec4<f32>, @location(5) model3: vec4<f32>,
    @location(6) normal0: vec4<f32>, @location(7) normal1: vec4<f32>, @location(8) normal2: vec4<f32>,
    @location(11) uv: vec2<f32>,
    @location(14) tangent: vec4<f32>,
    @location(15) uv1: vec2<f32>,
    @location(12) joints: vec4<u32>, @location(13) weights: vec4<f32>,
    @location(9) color: vec4<f32>, @location(10) material: vec4<f32>,
};
struct _engine_VertexOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>, @location(1) color: vec4<f32>,
    @location(2) world: vec3<f32>, @location(3) material: vec4<f32>,
    @location(4) shadow_position: vec4<f32>,
    @location(5) uv: vec2<f32>,
    @location(6) tangent: vec4<f32>,
    @location(7) uv1: vec2<f32>,
};
// ENGINE_MATERIAL_PROGRAM
// Skin palettes are mesh-local; the mesh instance matrix is applied once after blending.
fn _engine_skin_matrix(input: _engine_VertexInput) -> mat4x4<f32> {
    if input.material.z < 0.5 {
        return mat4x4<f32>(vec4<f32>(1.0,0.0,0.0,0.0),vec4<f32>(0.0,1.0,0.0,0.0),
            vec4<f32>(0.0,0.0,1.0,0.0),vec4<f32>(0.0,0.0,0.0,1.0));
    }
    return _engine_skin_palette.matrices[input.joints.x] * input.weights.x
        + _engine_skin_palette.matrices[input.joints.y] * input.weights.y
        + _engine_skin_palette.matrices[input.joints.z] * input.weights.z
        + _engine_skin_palette.matrices[input.joints.w] * input.weights.w;
}
fn _engine_skin_normal(matrix: mat4x4<f32>, normal: vec3<f32>) -> vec3<f32> {
    // Cofactor / determinant is inverse-transpose. CPU admission rejects singular blends.
    let a = matrix[0].xyz;
    let b = matrix[1].xyz;
    let c = matrix[2].xyz;
    let transformed = mat3x3<f32>(cross(b,c),cross(c,a),cross(a,b)) * normal;
    return transformed / dot(a,cross(b,c));
}
@vertex fn _engine_vertex_main(input: _engine_VertexInput) -> _engine_VertexOutput {
    let model = mat4x4<f32>(input.model0, input.model1, input.model2, input.model3);
    let skin = _engine_skin_matrix(input);
    let local = skin * vec4<f32>(input.position, 1.0);
    // Match CPU affine point transforms even when normalized f32 weights sum to 1 +/- ULP.
    let world = model * vec4<f32>(local.xyz, 1.0);
    var output: _engine_VertexOutput;
    output.clip = _engine_camera.view_projection * world;
    output.normal = normalize(mat3x3<f32>(input.normal0.xyz, input.normal1.xyz, input.normal2.xyz) * _engine_skin_normal(skin, input.normal));
    let linear = mat3x3<f32>(model[0].xyz, model[1].xyz, model[2].xyz)
        * mat3x3<f32>(skin[0].xyz, skin[1].xyz, skin[2].xyz);
    let orientation = select(-1.0, 1.0, determinant(linear) >= 0.0);
    output.tangent = vec4<f32>(linear * input.tangent.xyz, input.tangent.w * orientation);
    output.color = input.color;
    output.uv = input.uv;
    output.uv1 = input.uv1;
    output.world = world.xyz;
    output.material = input.material;
    output.shadow_position = _engine_camera.light_projection * world;
    return output;
}
struct _engine_ShadowOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) opacity: f32,
    @location(2) facing_flags: f32,
    @location(3) uv1: vec2<f32>,
    @location(4) world: vec3<f32>,
    @location(5) normal: vec3<f32>,
    @location(6) color: vec3<f32>,
};
@vertex fn _engine_vertex_shadow(input: _engine_VertexInput) -> _engine_ShadowOutput {
    let model = mat4x4<f32>(input.model0, input.model1, input.model2, input.model3);
    let local = _engine_skin_matrix(input) * vec4<f32>(input.position, 1.0);
    var output: _engine_ShadowOutput;
    output.clip = _engine_camera.light_projection * model * vec4<f32>(local.xyz, 1.0);
    output.uv = input.uv;
    output.uv1 = input.uv1;
    output.opacity = input.color.a;
    output.facing_flags = input.material.w;
    output.world = (model * vec4<f32>(local.xyz,1.)).xyz;
    output.normal = normalize(mat3x3<f32>(input.normal0.xyz,input.normal1.xyz,input.normal2.xyz)*_engine_skin_normal(_engine_skin_matrix(input),input.normal));
    output.color = input.color.rgb;
    return output;
}
fn _engine_mapped_uv(index: u32, uv0: vec2<f32>, uv1: vec2<f32>) -> vec2<f32> {
    let transform = _engine_surface.transforms[index];
    let uv = select(uv0, uv1, transform.rotation_set.z > 0.5) * transform.offset_scale.zw;
    let c = transform.rotation_set.x;
    let s = transform.rotation_set.y;
    return transform.offset_scale.xy + vec2<f32>(c * uv.x - s * uv.y, s * uv.x + c * uv.y);
}
@fragment fn _engine_fragment_shadow(input: _engine_ShadowOutput, @builtin(front_facing) front: bool) {
    // Sample before divergent discard; mask color and shadow use the same alpha.
    let effect = _engine_material(MaterialInput(vec4(input.color,input.opacity),_engine_surface.emissive_normal.rgb,input.normal,input.uv,input.world,_engine_camera.lights_info.z));
    let alpha = textureSample(_engine_base_color_texture, _engine_base_color_sampler, _engine_mapped_uv(0u, effect.uv, input.uv1)).a * effect.base_color.a;
    let facing = select(front, !front, input.facing_flags >= 2.0);
    let double_sided = fract(input.facing_flags * 0.5) > 0.25;
    if (!double_sided && !facing) || (_engine_surface.alpha.x == 1.0 && alpha < _engine_surface.alpha.y) {
        discard;
    }
}
fn _engine_shadow_visibility(position: vec4<f32>, ndotl: f32) -> f32 {
    let p = position.xyz / position.w;
    let uv = p.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    // Sampling occurs uniformly; outside the light frustum is explicitly unshadowed.
    let depth = p.z - max(0.0003, 0.0012 * (1.0 - ndotl));
    let texel = _engine_camera.settings.x;
    var visibility = textureSampleCompare(_engine_shadow_map, _engine_shadow_sampler, uv + vec2<f32>(-0.5, -0.5) * texel, depth);
    visibility += textureSampleCompare(_engine_shadow_map, _engine_shadow_sampler, uv + vec2<f32>(0.5, -0.5) * texel, depth);
    visibility += textureSampleCompare(_engine_shadow_map, _engine_shadow_sampler, uv + vec2<f32>(-0.5, 0.5) * texel, depth);
    visibility += textureSampleCompare(_engine_shadow_map, _engine_shadow_sampler, uv + vec2<f32>(0.5, 0.5) * texel, depth);
    let outside = any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || p.z <= 0.0 || p.z >= 1.0;
    return select(visibility * 0.25, 1.0, outside || _engine_camera.settings.z < 0.5);
}
// Cube-face order matches the CPU atlas planner: +X,-X,+Y,-Y,+Z,-Z.
fn _engine_point_shadow_face(delta: vec3<f32>) -> u32 {
    let a = abs(delta);
    if a.x >= a.y && a.x >= a.z { return select(1u, 0u, delta.x >= 0.0); }
    if a.y >= a.z { return select(3u, 2u, delta.y >= 0.0); }
    return select(5u, 4u, delta.z >= 0.0);
}
fn _engine_local_shadow_visibility(light: _engine_LocalLight, world: vec3<f32>, ndotl: f32) -> f32 {
    if light.inner_kind.z < 0.5 || _engine_camera.settings.z < 0.5 { return 1.0; }
    var index = u32(light.inner_kind.z) - 1u;
    if light.inner_kind.w > 1.5 { index += _engine_point_shadow_face(world - light.position_range.xyz); }
    let clip = _engine_camera.local_projections[index] * vec4<f32>(world, 1.0);
    let p = clip.xyz / clip.w;
    let face_uv = p.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    let origin = vec2<f32>(f32(index % 4u), f32(index / 4u)) * 0.25;
    let texel = _engine_camera.settings.w;
    let low = origin + vec2<f32>(texel * 0.5);
    let high = origin + vec2<f32>(0.25 - texel * 0.5);
    let uv = origin + face_uv * 0.25;
    let depth = p.z - max(0.0003, 0.0012 * (1.0 - ndotl));
    // Explicit level avoids implicit-derivative uniformity requirements inside
    // per-light branches on WebGL2. Clamp each tap to its own atlas rectangle.
    var visible = textureSampleCompareLevel(_engine_local_shadow_map, _engine_shadow_sampler, clamp(uv + vec2<f32>(-0.5,-0.5) * texel,low,high),depth);
    visible += textureSampleCompareLevel(_engine_local_shadow_map, _engine_shadow_sampler, clamp(uv + vec2<f32>(0.5,-0.5) * texel,low,high),depth);
    visible += textureSampleCompareLevel(_engine_local_shadow_map, _engine_shadow_sampler, clamp(uv + vec2<f32>(-0.5,0.5) * texel,low,high),depth);
    visible += textureSampleCompareLevel(_engine_local_shadow_map, _engine_shadow_sampler, clamp(uv + vec2<f32>(0.5,0.5) * texel,low,high),depth);
    let outside = any(face_uv < vec2<f32>(0.0)) || any(face_uv > vec2<f32>(1.0)) || p.z <= 0.0 || p.z >= 1.0 || clip.w <= 0.0;
    return select(visible * 0.25, 1.0, outside);
}
fn _engine_aces(color: vec3<f32>) -> vec3<f32> {
    return clamp((color * (2.51 * color + vec3<f32>(0.03))) / (color * (2.43 * color + vec3<f32>(0.59)) + vec3<f32>(0.14)), vec3<f32>(0.0), vec3<f32>(1.0));
}
fn _engine_brdf(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, base: vec3<f32>, roughness: f32, metallic: f32) -> vec3<f32> {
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

fn _engine_mapped_normal(input: _engine_VertexOutput, uv: vec2<f32>, normal_texel: vec3<f32>, facing: bool) -> vec3<f32> {
    let geometric = normalize(input.normal);
    // Evaluate derivatives uniformly even when an authored tangent exists.
    let px = dpdx(input.world);
    let py = dpdy(input.world);
    let ux = dpdx(uv);
    let uy = dpdy(uv);
    let determinant_uv = ux.x * uy.y - ux.y * uy.x;
    var tangent = input.tangent.xyz;
    var handedness = input.tangent.w;
    if dot(tangent, tangent) < 0.00000001 || _engine_surface.alpha.w < 0.5 {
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
    if _engine_surface.alpha.z > 0.5 && dot(tangent, tangent) > 0.00000001 {
        let t = normalize(tangent);
        let b = cross(geometric, t) * handedness;
        let encoded = normal_texel * 2.0 - vec3<f32>(1.0);
        let sampled = vec3<f32>(encoded.xy * _engine_surface.emissive_normal.w, encoded.z);
        let candidate = mat3x3<f32>(t, b, geometric) * sampled;
        if dot(candidate, candidate) > 0.00000001 { mapped = normalize(candidate); }
    }
    return select(-mapped, mapped, facing);
}

@fragment fn _engine_fragment_main(input: _engine_VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let effect = _engine_material(MaterialInput(input.color,_engine_surface.emissive_normal.rgb,input.normal,input.uv,input.world,_engine_camera.lights_info.z));
    var shaded_input = input;
    shaded_input.normal = effect.normal;
    shaded_input.uv = effect.uv;
    // All sampled/derivative expressions precede alpha/backface discard for WebGL derivatives.
    let texel = textureSample(_engine_base_color_texture, _engine_base_color_sampler, _engine_mapped_uv(0u, effect.uv, input.uv1));
    let normal_uv = _engine_mapped_uv(1u, effect.uv, input.uv1);
    let normal_texel = textureSample(_engine_normal_texture, _engine_normal_sampler, normal_uv).rgb;
    let mr = textureSample(_engine_mr_texture, _engine_mr_sampler, _engine_mapped_uv(2u, effect.uv, input.uv1));
    let emissive = textureSample(_engine_emissive_texture, _engine_emissive_sampler, _engine_mapped_uv(3u, effect.uv, input.uv1)).rgb;
    let facing = select(front, !front, input.material.w >= 2.0);
    let double_sided = fract(input.material.w * 0.5) > 0.25;
    let n = _engine_mapped_normal(shaded_input, normal_uv, normal_texel, facing);
    let occlusion = mix(1.0, textureSample(_engine_occlusion_texture, _engine_occlusion_sampler, _engine_mapped_uv(4u, effect.uv, input.uv1)).r, _engine_surface.occlusion.x);
    let l = normalize(_engine_camera.light_direction.xyz);
    let nl = max(dot(n, l), 0.0);
    let shadow = _engine_shadow_visibility(input.shadow_position, nl);
    let alpha = effect.base_color.a * texel.a;
    if (!double_sided && !facing) || (_engine_surface.alpha.x == 1.0 && alpha < _engine_surface.alpha.y) { discard; }
    let v = normalize(_engine_camera.eye.xyz - input.world);
    let roughness = clamp(input.material.x * mr.g, 0.045, 1.0);
    let metallic = clamp(input.material.y * mr.b, 0.0, 1.0);
    let base = max(effect.base_color.rgb * texel.rgb, vec3<f32>(0.0));
    let sky = _engine_camera.ambient_exposure.rgb * (0.55 + 0.45 * max(n.y, 0.0));
    var color = sky * base * (1.0 - metallic * 0.65) * occlusion
        + _engine_brdf(n, v, l, base, roughness, metallic) * _engine_camera.light_color.rgb * shadow;
    for (var index = 0u; index < 16u; index += 1u) {
        if f32(index) >= _engine_camera.lights_info.x { break; }
        let light = _engine_camera.lights[index];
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
        color += _engine_brdf(n, v, direction, base, roughness, metallic)
            * light.color_intensity.rgb * light.color_intensity.w * attenuation
            * _engine_local_shadow_visibility(light, input.world, max(dot(n, direction), 0.0));
    }
    color += effect.emission * emissive;
    let distance = length(_engine_camera.eye.xyz - input.world);
    let fog = 1.0 - exp(-_engine_camera.fog_color_density.w * _engine_camera.fog_color_density.w * distance * distance);
    color = mix(color, _engine_camera.fog_color_density.rgb, clamp(fog, 0.0, 1.0));
    // Accumulate radiance before blending. Exposure and tone mapping belong to
    // the final view pass; LDR fallback explicitly clamps at its target format.
    return vec4<f32>(_engine_radiance(color), select(1.0, alpha, _engine_surface.alpha.x == 2.0));
}
struct _engine_LineInput { @location(0) position: vec3<f32>, @location(1) color: vec3<f32> };
struct _engine_LineOutput { @builtin(position) clip: vec4<f32>, @location(0) color: vec3<f32> };
@vertex fn _engine_vertex_line(input: _engine_LineInput) -> _engine_LineOutput {
    var out:_engine_LineOutput; out.clip=_engine_camera.view_projection*vec4<f32>(input.position,1.0); out.color=input.color; return out;
}
@fragment fn _engine_fragment_line(input:_engine_LineOutput) -> @location(0) vec4<f32> {
    // Editor line colors are display sRGB colors, independent of the swapchain transfer function.
    var color=input.color;
    if _engine_camera.settings.y < 0.5 {
        color=select(color/12.92,pow((color+vec3<f32>(0.055))/1.055,vec3<f32>(2.4)),color>vec3<f32>(0.04045));
    }
    return vec4<f32>(color,1.0);
}
