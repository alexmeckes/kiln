struct Input {
    model: mat4x4<f32>,
    view_projection: mat4x4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    parameters: vec4<u32>, // count, phase ticks, lifetime ticks, seed
    extent_size: vec4<f32>,
    velocity_min: vec4<f32>,
    velocity_max: vec4<f32>,
    acceleration: vec4<f32>,
    color: vec4<f32>,
    burst: vec4<u32>, // mode (0 loop, 1 burst), live particles, live bursts, unused
    burst_range: array<vec4<u32>, 16>, // per burst: first instance, count, serial, age ticks
    burst_origin: array<vec4<f32>, 16>, // per burst: world origin
}
struct Particle { position_size: vec4<f32>, color: vec4<f32> }
@group(0) @binding(0) var<uniform> source: Input;
@group(0) @binding(1) var<storage,read_write> particles: array<Particle>;
fn hash(value: u32) -> u32 {
    var n = value;
    n = (n ^ (n >> 16u)) * 0x7feb352du;
    n = (n ^ (n >> 15u)) * 0x846ca68bu;
    return n ^ (n >> 16u);
}
fn random(value: u32) -> f32 {return f32(hash(value) & 0x00ffffffu) / 16777216.0;}
// One-shot bursts: instances [0, live) are the live bursts back to back, oldest
// first. Randomness is keyed by the burst-local index and serial, so a particle
// keeps its look when an earlier burst retires and shifts the prefix offsets.
fn simulate_burst(i: u32) {
    if i >= source.burst.y {return;}
    var slot = 0u;
    for (var b = 1u; b < source.burst.z; b = b + 1u) {
        if i >= source.burst_range[b].x {slot = b;}
    }
    let burst = source.burst_range[slot];
    let key = hash((i - burst.x) ^ source.parameters.w ^ hash(burst.z));
    let age = f32(burst.w) / 60.0;
    let fraction = f32(burst.w) / f32(source.parameters.z);
    let position = (vec3<f32>(random(key),random(key ^ 1u),random(key ^ 2u))*2.0-1.0)*source.extent_size.xyz;
    let velocity = mix(source.velocity_min.xyz,source.velocity_max.xyz,vec3<f32>(random(key ^ 3u),random(key ^ 4u),random(key ^ 5u)));
    let world = source.burst_origin[slot].xyz + position + velocity*age + source.acceleration.xyz*(0.5*age*age);
    particles[i].position_size = vec4<f32>(world,source.extent_size.w);
    particles[i].color = vec4<f32>(source.color.rgb,source.color.a*(1.0-fraction));
}
@compute @workgroup_size(64)
fn simulate(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if source.burst.x == 1u {
        simulate_burst(i);
        return;
    }
    if i >= source.parameters.x {return;}
    let key = hash(i ^ source.parameters.w);
    let offset = hash(key ^ 17u) % source.parameters.z;
    let phase = (source.parameters.y + offset) % source.parameters.z;
    let age = f32(phase) / 60.0;
    let fraction = f32(phase) / f32(source.parameters.z);
    let position = (vec3<f32>(random(key),random(key ^ 1u),random(key ^ 2u))*2.0-1.0)*source.extent_size.xyz;
    let velocity = mix(source.velocity_min.xyz,source.velocity_max.xyz,vec3<f32>(random(key ^ 3u),random(key ^ 4u),random(key ^ 5u)));
    let world = source.model * vec4<f32>(position + velocity*age + source.acceleration.xyz*(0.5*age*age),1.0);
    particles[i].position_size = vec4<f32>(world.xyz,source.extent_size.w);
    particles[i].color = vec4<f32>(source.color.rgb,source.color.a*(1.0-fraction));
}
struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
}
@vertex
fn vertex(@builtin(vertex_index) index: u32, @location(0) position_size:vec4<f32>, @location(1) color:vec4<f32>) -> VertexOut {
    let corners = array<vec2<f32>,6>(vec2<f32>(-0.5,-0.5),vec2<f32>(0.5,-0.5),vec2<f32>(0.5,0.5),vec2<f32>(-0.5,-0.5),vec2<f32>(0.5,0.5),vec2<f32>(-0.5,0.5));
    let corner=corners[index];
    let world=position_size.xyz + (source.right.xyz*corner.x+source.up.xyz*corner.y)*position_size.w;
    var output:VertexOut;
    output.clip=source.view_projection*vec4<f32>(world,1.0);
    output.uv=corner*2.0;
    output.color=color;
    return output;
}
@fragment
fn fragment(input:VertexOut)->@location(0) vec4<f32> {
    let radius=length(input.uv);
    if radius>1.0 {discard;}
    return vec4<f32>(input.color.rgb,input.color.a*(1.0-smoothstep(0.5,1.0,radius)));
}
