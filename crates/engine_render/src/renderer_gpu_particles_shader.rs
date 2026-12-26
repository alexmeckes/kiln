//! WGSL composition for the GPU particle pipeline, auto-offload CPU-emitter compute
//! simulation, and WebGL2-compatible 48-byte compact particle rendering.
//! Depends only on `std` so the standalone test build can include it without renderer internals.

pub(super) fn shader() -> String {
    format!(
        "{}\n{}\n{}",
        include_str!("soft-depth.wgsl").replace("@group(3)", "@group(2)"),
        include_str!("oit-output.wgsl"),
        include_str!("gpu_particles.wgsl")
    )
}

/// Native/WebGPU compute shader that evaluates auto-offloaded non-colliding standard
/// billboard `ParticleEmitter`s directly into 48-byte `CompactParticle` GPU instances.
pub(super) fn auto_offload_compute_shader() -> String {
    r#"
struct ColorKey {
    time: vec4<f32>,
    value: vec4<f32>,
}
struct AutoBatch {
    model: mat4x4<f32>,
    range: vec4<u32>, // draw_start, count, age_ticks, first_serial
}
struct AutoOffloadInput {
    model: mat4x4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    parameters: vec4<u32>,      // total_span, seed, batch_count, space_is_local
    lifetime: vec4<u32>,        // life_min, life_max, 0, 0
    position_min: vec4<f32>,
    position_max: vec4<f32>,
    velocity_min: vec4<f32>,
    velocity_max: vec4<f32>,
    acceleration: vec4<f32>,
    rotation_angvel: vec4<f32>, // rot_min, rot_max, angvel_min, angvel_max
    billboard: vec4<f32>,       // aspect (0 disables), velocity_aligned, stretch_seconds, max_length
    shape: vec4<f32>,           // kind (0=box,1=disk,2=sphere), inner, outer, 0
    cone: vec4<f32>,            // axis.xyz, half_angle
    speed: vec4<f32>,           // kind (0=box,1=cone), min_speed, max_speed, 0
    curves: vec4<u32>,          // size_count, color_count, textured, 0
    atlas: vec4<u32>,           // columns, rows, frame_ticks, looped
    size_keys: array<vec4<f32>, 8>,
    color_keys: array<ColorKey, 8>,
    batches: array<AutoBatch, 64>,
}
struct CompactParticle {
    position_width: vec4<f32>,
    color: vec4<f32>,
    height_angle: vec2<f32>,
    uv_packed: vec2<u32>,
}

@group(0) @binding(0) var<uniform> source: AutoOffloadInput;
@group(0) @binding(1) var<storage, read_write> particles: array<CompactParticle>;

fn cpu_sample(seed: u32, serial: u32, lane: u32) -> u32 {
    var value = seed ^ (serial * 0x9e3779b9u) ^ (lane * 0x85ebca6bu);
    value = (value ^ (value >> 16u)) * 0x7feb352du;
    value = (value ^ (value >> 15u)) * 0x846ca68bu;
    return value ^ (value >> 16u);
}

fn cpu_unit(seed: u32, serial: u32, lane: u32) -> f32 {
    return f32(cpu_sample(seed, serial, lane) >> 8u) / 16777216.0;
}

fn cpu_range(seed: u32, serial: u32, lane: u32, lo: f32, hi: f32) -> f32 {
    return lo + (hi - lo) * cpu_unit(seed, serial, lane);
}

fn pack_unorm2(v: vec2<f32>) -> u32 {
    let q = vec2<u32>(clamp(v, vec2<f32>(0.0), vec2<f32>(1.0)) * 65535.0 + 0.5);
    return (q.x & 0xffffu) | ((q.y & 0xffffu) << 16u);
}

fn size_curve(phase: f32) -> f32 {
    let count = source.curves.x;
    if count == 0u {
        return 0.0;
    }
    if phase <= 0.0 {
        return source.size_keys[0].y;
    }
    for (var i = 1u; i < 8u; i += 1u) {
        if i < count && phase <= source.size_keys[i].x {
            let a = source.size_keys[i - 1u];
            let b = source.size_keys[i];
            let blend = clamp((phase - a.x) / (b.x - a.x), 0.0, 1.0);
            return mix(a.y, b.y, blend);
        }
    }
    return source.size_keys[count - 1u].y;
}

fn color_curve(phase: f32) -> vec4<f32> {
    let count = source.curves.y;
    if count == 0u {
        return vec4<f32>(1.0);
    }
    if phase <= 0.0 {
        return source.color_keys[0].value;
    }
    for (var i = 1u; i < 8u; i += 1u) {
        if i < count && phase <= source.color_keys[i].time.x {
            let a = source.color_keys[i - 1u];
            let b = source.color_keys[i];
            let blend = clamp((phase - a.time.x) / (b.time.x - a.time.x), 0.0, 1.0);
            return mix(a.value, b.value, blend);
        }
    }
    return source.color_keys[count - 1u].value;
}

fn sample_position(seed: u32, serial: u32) -> vec3<f32> {
    if source.shape.x == 0.0 {
        return vec3<f32>(
            cpu_range(seed, serial, 1u, source.position_min.x, source.position_max.x),
            cpu_range(seed, serial, 2u, source.position_min.y, source.position_max.y),
            cpu_range(seed, serial, 3u, source.position_min.z, source.position_max.z),
        );
    }
    let inner = source.shape.y;
    let outer = source.shape.z;
    let angle = cpu_unit(seed, serial, 16u) * 6.283185307179586;
    let circle = vec2<f32>(cos(angle), sin(angle));
    let u = cpu_unit(seed, serial, 18u);
    if source.shape.x == 1.0 {
        let radius = sqrt(inner * inner + (outer * outer - inner * inner) * u);
        return vec3<f32>(circle * radius, 0.0);
    }
    let radius = pow(inner * inner * inner + (outer * outer * outer - inner * inner * inner) * u, 1.0 / 3.0);
    let z = 1.0 - 2.0 * cpu_unit(seed, serial, 17u);
    let ring = circle * sqrt(max(0.0, 1.0 - z * z));
    return vec3<f32>(ring, z) * radius;
}

fn sample_velocity(seed: u32, serial: u32) -> vec3<f32> {
    if source.speed.x == 0.0 {
        return vec3<f32>(
            cpu_range(seed, serial, 4u, source.velocity_min.x, source.velocity_max.x),
            cpu_range(seed, serial, 5u, source.velocity_min.y, source.velocity_max.y),
            cpu_range(seed, serial, 6u, source.velocity_min.z, source.velocity_max.z),
        );
    }
    let axis = normalize(source.cone.xyz);
    let reference = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(axis.x) < 0.9);
    let tangent = normalize(cross(axis, reference));
    let bitangent = cross(axis, tangent);
    let cosine = 1.0 - cpu_unit(seed, serial, 24u) * (1.0 - cos(source.cone.w));
    let angle = cpu_unit(seed, serial, 23u) * 6.283185307179586;
    let ring = vec2<f32>(cos(angle), sin(angle)) * sqrt(max(0.0, 1.0 - cosine * cosine));
    let direction = axis * cosine + tangent * ring.x + bitangent * ring.y;
    return direction * cpu_range(seed, serial, 25u, source.speed.y, source.speed.z);
}

@compute @workgroup_size(64)
fn simulate_auto_cpu(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if i >= source.parameters.x {
        return;
    }
    let batch_count = source.parameters.z;
    var serial = 0u;
    var age_ticks = 0u;
    var birth_model = source.model;
    var matched = false;
    for (var b = 0u; b < 64u; b += 1u) {
        if b >= batch_count {
            break;
        }
        let batch = source.batches[b];
        if i >= batch.range.x && i < batch.range.x + batch.range.y {
            serial = batch.range.w + (i - batch.range.x);
            age_ticks = batch.range.z;
            birth_model = batch.model;
            matched = true;
            break;
        }
    }
    if !matched {
        particles[i].position_width = vec4<f32>(0.0);
        particles[i].color = vec4<f32>(0.0);
        particles[i].height_angle = vec2<f32>(0.0);
        particles[i].uv_packed = vec2<u32>(0u, 0u);
        return;
    }
    let seed = source.parameters.y;
    let life_span = max(1u, source.lifetime.y - source.lifetime.x + 1u);
    let particle_life = source.lifetime.x + (cpu_sample(seed, serial, 0u) % life_span);
    if age_ticks >= particle_life {
        particles[i].position_width = vec4<f32>(0.0);
        particles[i].color = vec4<f32>(0.0);
        particles[i].height_angle = vec2<f32>(0.0);
        particles[i].uv_packed = vec2<u32>(0u, 0u);
        return;
    }
    let pos_sample = sample_position(seed, serial);
    let vel_sample = sample_velocity(seed, serial);
    let start = (birth_model * vec4<f32>(pos_sample, 1.0)).xyz;
    let init_vel = (birth_model * vec4<f32>(vel_sample, 0.0)).xyz;
    let t = f32(age_ticks) / 60.0;
    let local_pos = start + init_vel * t + source.acceleration.xyz * (0.5 * t * t);
    let local_vel = init_vel + source.acceleration.xyz * t;
    var world_pos = local_pos;
    var world_vel = local_vel;
    if source.parameters.w != 0u {
        world_pos = (source.model * vec4<f32>(local_pos, 1.0)).xyz;
        world_vel = (source.model * vec4<f32>(local_vel, 0.0)).xyz;
    }
    let phase = f32(age_ticks) / f32(particle_life);
    let size = size_curve(phase);
    let color = color_curve(phase);
    if size <= 0.0 || color.a <= 0.0 {
        particles[i].position_width = vec4<f32>(0.0);
        particles[i].color = vec4<f32>(0.0);
        particles[i].height_angle = vec2<f32>(0.0);
        particles[i].uv_packed = vec2<u32>(0u, 0u);
        return;
    }
    let base_rot = select(
        cpu_range(seed, serial, 7u, source.rotation_angvel.x, source.rotation_angvel.y),
        source.rotation_angvel.x,
        source.rotation_angvel.x == source.rotation_angvel.y,
    );
    let ang_vel = select(
        cpu_range(seed, serial, 8u, source.rotation_angvel.z, source.rotation_angvel.w),
        source.rotation_angvel.z,
        source.rotation_angvel.z == source.rotation_angvel.w,
    );
    let rotation = base_rot + ang_vel * t;
    var width = size;
    var height = size;
    var effective_angle = rotation;
    if source.billboard.x != 0.0 {
        width = size * source.billboard.x;
        let speed_sq = dot(world_vel, world_vel);
        height = min(size + sqrt(speed_sq) * source.billboard.z, source.billboard.w);
        if source.billboard.y != 0.0 {
            let px = dot(world_vel, source.right.xyz);
            let py = dot(world_vel, source.up.xyz);
            let proj_sq = px * px + py * py;
            if proj_sq > 1e-12 * max(1.0, speed_sq) {
                effective_angle = atan2(-px, py) + rotation;
            }
        }
    }
    var uv_min = vec2<f32>(0.0, 0.0);
    var uv_max = vec2<f32>(1.0, 1.0);
    if source.curves.z != 0u {
        let frames = source.atlas.x * source.atlas.y;
        let clock = age_ticks / source.atlas.z;
        let frame = select(min(clock, frames - 1u), clock % frames, source.atlas.w != 0u);
        let col = f32(frame % source.atlas.x);
        let row = f32(frame / source.atlas.x);
        let grid = vec2<f32>(f32(source.atlas.x), f32(source.atlas.y));
        uv_min = vec2<f32>(col, row) / grid;
        uv_max = vec2<f32>(col + 1.0, row + 1.0) / grid;
    }
    particles[i].position_width = vec4<f32>(world_pos, width);
    particles[i].color = color;
    particles[i].height_angle = vec2<f32>(height, effective_angle);
    particles[i].uv_packed = vec2<u32>(pack_unorm2(uv_min), pack_unorm2(uv_max));
}
"#
    .to_owned()
}

/// WebGL2-compatible (GLSL ES 300) and native vertex/fragment shader consuming
/// 48-byte `CompactParticleGpu` instances directly (zero compute shaders required).
pub(super) fn compact_particle_render_shader() -> String {
    format!(
        "{}\n{}\n{}",
        include_str!("soft-depth.wgsl").replace("@group(3)", "@group(2)"),
        include_str!("oit-output.wgsl"),
        r#"
struct CompactViewUniform {
    view_projection: mat4x4<f32>,
    right_soft: vec4<f32>, // xyz = basis right, w = soft_distance
    up_flags: vec4<f32>,   // xyz = basis up, w = reserved
}

@group(0) @binding(0) var<uniform> view: CompactViewUniform;
@group(1) @binding(0) var atlas_texture: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;

struct CompactVertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) uv_rect: vec4<f32>,
    @location(3) world: vec3<f32>,
}

@vertex
fn vertex(
    @builtin(vertex_index) index: u32,
    @location(0) position_width: vec4<f32>,
    @location(1) color: vec4<f32>,
    @location(2) height_angle: vec2<f32>,
    @location(3) uv_rect: vec4<f32>,
) -> CompactVertexOut {
    let corners = array<vec2<f32>, 6>(
        vec2<f32>(-0.5, -0.5),
        vec2<f32>(0.5, -0.5),
        vec2<f32>(0.5, 0.5),
        vec2<f32>(-0.5, -0.5),
        vec2<f32>(0.5, 0.5),
        vec2<f32>(-0.5, 0.5),
    );
    let corner = corners[index];
    let width = position_width.w;
    let height = height_angle.x;
    var output: CompactVertexOut;
    if width <= 0.0 || height <= 0.0 || color.a <= 0.0 {
        output.clip = vec4<f32>(0.0, 0.0, 2.0, 1.0);
        output.uv = vec2<f32>(0.0, 0.0);
        output.color = vec4<f32>(0.0);
        output.uv_rect = vec4<f32>(0.0, 0.0, 1.0, 1.0);
        output.world = vec3<f32>(0.0);
        return output;
    }
    let angle = height_angle.y;
    let c = cos(angle);
    let s = sin(angle);
    let sx = corner.x * width;
    let sy = corner.y * height;
    let rx = c * sx - s * sy;
    let ry = s * sx + c * sy;
    let world = position_width.xyz + view.right_soft.xyz * rx + view.up_flags.xyz * ry;
    output.clip = view.view_projection * vec4<f32>(world, 1.0);
    let p = corner + vec2<f32>(0.5, 0.5);
    output.uv = mix(uv_rect.xy, uv_rect.zw, vec2<f32>(p.x, 1.0 - p.y));
    output.color = color;
    output.uv_rect = uv_rect;
    output.world = world;
    return output;
}

fn shade_compact(input: CompactVertexOut) -> vec4<f32> {
    let frame_min = min(input.uv_rect.xy, input.uv_rect.zw);
    let frame_max = max(input.uv_rect.xy, input.uv_rect.zw);
    let frame_half = (frame_max - frame_min) * 0.5;
    let texel = 0.5 / vec2<f32>(textureDimensions(atlas_texture, 0));
    let inset = min(texel, frame_half);
    let clamped = clamp(input.uv, frame_min + inset, frame_max - inset);
    let sampled = textureSample(atlas_texture, atlas_sampler, clamped) * input.color;
    let fade = _engine_soft_fade(input.clip.xy, input.world, view.right_soft.w);
    return vec4<f32>(sampled.rgb, sampled.a * fade);
}

@fragment fn fragment(input: CompactVertexOut) -> @location(0) vec4<f32> {
    return shade_compact(input);
}

@fragment fn accumulation(input: CompactVertexOut) -> @location(0) vec4<f32> {
    return _engine_oit(shade_compact(input), input.clip.z).accumulation;
}

@fragment fn revealage(input: CompactVertexOut) -> @location(0) vec4<f32> {
    return _engine_oit(shade_compact(input), input.clip.z).revealage;
}
"#
    )
}
