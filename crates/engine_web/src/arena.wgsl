struct Camera {
    view_projection: mat4x4<f32>,
    light_projection: mat4x4<f32>,
    eye: vec4<f32>,
    light_direction: vec4<f32>,
    light_color: vec4<f32>,
    ambient_exposure: vec4<f32>,
    fog_color_density: vec4<f32>,
    settings: vec4<f32>,
};
@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var shadow_map: texture_depth_2d;
@group(1) @binding(1) var shadow_sampler: sampler_comparison;
@group(2) @binding(0) var base_color_texture: texture_2d<f32>;
@group(2) @binding(1) var base_color_sampler: sampler;
struct SkinPalette { matrices: array<mat4x4<f32>, 64> };
@group(3) @binding(0) var<uniform> skin_palette: SkinPalette;
struct VertexInput {
    @location(0) position: vec3<f32>, @location(1) normal: vec3<f32>,
    @location(2) model0: vec4<f32>, @location(3) model1: vec4<f32>,
    @location(4) model2: vec4<f32>, @location(5) model3: vec4<f32>,
    @location(6) normal0: vec4<f32>, @location(7) normal1: vec4<f32>, @location(8) normal2: vec4<f32>,
    @location(11) uv: vec2<f32>,
    @location(12) joints: vec4<u32>, @location(13) weights: vec4<f32>,
    @location(9) color: vec4<f32>, @location(10) material: vec4<f32>,
};
struct VertexOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>, @location(1) color: vec3<f32>,
    @location(2) world: vec3<f32>, @location(3) material: vec4<f32>,
    @location(4) shadow_position: vec4<f32>,
    @location(5) uv: vec2<f32>,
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
    output.color = input.color.rgb;
    output.uv = input.uv;
    output.world = world.xyz;
    output.material = input.material;
    output.shadow_position = camera.light_projection * world;
    return output;
}
@vertex fn vertex_shadow(input: VertexInput) -> @builtin(position) vec4<f32> {
    let model = mat4x4<f32>(input.model0, input.model1, input.model2, input.model3);
    let local = skin_matrix(input) * vec4<f32>(input.position, 1.0);
    return camera.light_projection * model * vec4<f32>(local.xyz, 1.0);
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
@fragment fn fragment_main(input: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let mirrored = input.material.w >= 2.0;
    let double_sided = fract(input.material.w * 0.5) > 0.25;
    let facing = select(front, !front, mirrored);
    if !double_sided && !facing { discard; }
    let n = normalize(select(-input.normal, input.normal, facing));
    let l = normalize(camera.light_direction.xyz);
    let v = normalize(camera.eye.xyz - input.world);
    let h = normalize(l + v);
    let nl = max(dot(n,l), 0.0);
    let nv = max(dot(n,v), 0.001);
    let nh = max(dot(n,h), 0.0);
    let vh = max(dot(v,h), 0.0);
    let roughness = clamp(input.material.x, 0.045, 1.0);
    let metallic = clamp(input.material.y, 0.0, 1.0);
    // Rgba8UnormSrgb sampling decodes RGB before filtering; factors remain linear.
    let texel = textureSample(base_color_texture, base_color_sampler, input.uv);
    let base = max(input.color * texel.rgb, vec3<f32>(0.0));
    let f0 = mix(vec3<f32>(0.04), base, metallic);
    let fresnel = f0 + (vec3<f32>(1.0) - f0) * pow(1.0-vh,5.0);
    let a2 = pow(roughness, 4.0);
    let denominator = nh*nh*(a2-1.0)+1.0;
    let distribution = a2 / max(3.14159265 * denominator * denominator, 0.00001);
    let k = (roughness+1.0)*(roughness+1.0)/8.0;
    let geometry = (nv/(nv*(1.0-k)+k))*(nl/(nl*(1.0-k)+k));
    let specular = distribution * geometry * fresnel / max(4.0*nv*nl,0.001);
    let diffuse = (vec3<f32>(1.0)-fresnel)*(1.0-metallic)*base/3.14159265;
    let shadow = shadow_visibility(input.shadow_position,nl);
    let sky = camera.ambient_exposure.rgb * (0.55+0.45*max(n.y,0.0));
    var color = sky * base * (1.0-metallic*0.65) + (diffuse+specular)*camera.light_color.rgb*nl*shadow;
    let distance = length(camera.eye.xyz-input.world);
    let fog = 1.0-exp(-camera.fog_color_density.w*camera.fog_color_density.w*distance*distance);
    color = mix(color, camera.fog_color_density.rgb, clamp(fog,0.0,1.0));
    color = aces(color*camera.ambient_exposure.w);
    // sRGB swapchains encode linear output; plain unorm swapchains need explicit encoding.
    if camera.settings.y > 0.5 {
        color = select(color * 12.92, 1.055 * pow(color,vec3<f32>(1.0/2.4)) - vec3<f32>(0.055), color > vec3<f32>(0.0031308));
    }
    return vec4<f32>(color,1.0);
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
