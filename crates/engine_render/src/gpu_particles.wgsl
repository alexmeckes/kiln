struct ColorKey { time: vec4<f32>, value: vec4<f32> }
struct BirthBatch { model: mat4x4<f32>, range: vec4<u32>, serial: vec4<u32> }
struct Input {
    model: mat4x4<f32>,
    view_projection: mat4x4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    parameters: vec4<u32>, // count, phase ticks, lifetime ticks, seed
    extent_size: vec4<f32>,
    billboard: vec4<f32>, // zero disables; aspect, aligned, stretch seconds, max length
    shape: vec4<f32>, // kind, inner radius, outer radius
    cone: vec4<f32>, // axis, half angle
    speed: vec4<f32>, // kind, min speed, max speed
    velocity_min: vec4<f32>,
    velocity_max: vec4<f32>,
    acceleration: vec4<f32>,
    color: vec4<f32>,
    curves: vec4<u32>, // size, color, rotation key counts; textured
    atlas: vec4<u32>, // columns, rows, ticks per frame, looped
    size_keys: array<vec4<f32>,8>,
    rotation_keys: array<vec4<f32>,8>,
    color_keys: array<ColorKey,8>,
    emission: vec4<u32>,
    batches: array<BirthBatch,64>,
}
struct Particle { position_size: vec4<f32>, color: vec4<f32>, age: vec4<f32> }
@group(0) @binding(0) var<uniform> source: Input;
@group(0) @binding(1) var<storage,read_write> particles: array<Particle>;
fn hash(value: u32) -> u32 {
    var n = value;
    n = (n ^ (n >> 16u)) * 0x7feb352du;
    n = (n ^ (n >> 15u)) * 0x846ca68bu;
    return n ^ (n >> 16u);
}
fn random(value: u32) -> f32 {return f32(hash(value) & 0x00ffffffu) / 16777216.0;}
// Legacy loops use seeded age offsets; finite batches carry exact accepted tick ages.
fn phase_tick(i: u32) -> u32 {
    let offset = hash(hash(i ^ source.parameters.w) ^ 17u) % source.parameters.z;
    return (source.parameters.y + offset) % source.parameters.z;
}
fn scalar_curve(keys: array<vec4<f32>,8>, count: u32, age: f32, fallback: f32) -> f32 {
    if count == 0u { return fallback; }
    // Devices may flush subnormal key times to zero. Age zero is the first key.
    if age == 0.0 { return keys[0].y; }
    for (var i = 1u; i < 8u; i += 1u) {
        if i < count && age <= keys[i].x {
            let a = keys[i-1u]; let b = keys[i];
            return mix(a.y,b.y,(age-a.x)/(b.x-a.x));
        }
    }
    return keys[count-1u].y;
}
fn color_curve(age: f32) -> vec4<f32> {
    if source.curves.y == 0u { return vec4<f32>(source.color.rgb,source.color.a*(1.0-age)); }
    if age == 0.0 { return source.color_keys[0].value; }
    for (var i = 1u; i < 8u; i += 1u) {
        if i < source.curves.y && age <= source.color_keys[i].time.x {
            let a = source.color_keys[i-1u]; let b = source.color_keys[i];
            return mix(a.value,b.value,(age-a.time.x)/(b.time.x-a.time.x));
        }
    }
    return source.color_keys[source.curves.y-1u].value;
}
// Independent lanes preserve the original box path and avoid coupling position
// and velocity. Area/volume and solid-angle measures match CPU shape semantics.
fn shaped_position(key: u32) -> vec3<f32> {
    let inner=source.shape.y; let outer=source.shape.z;
    let angle=6.283185307179586*random(key ^ 16u);
    let circle=vec2<f32>(cos(angle),sin(angle));
    let u=random(key ^ 18u);
    if source.shape.x == 1.0 {
        let radius=sqrt(inner*inner+(outer*outer-inner*inner)*u);
        return vec3<f32>(circle*radius,0.0);
    }
    let radius=pow(inner*inner*inner+(outer*outer*outer-inner*inner*inner)*u,1.0/3.0);
    let z=1.0-2.0*random(key ^ 17u);
    let ring=circle*sqrt(max(0.0,1.0-z*z));
    return vec3<f32>(ring,z)*radius;
}
fn cone_velocity(key: u32) -> vec3<f32> {
    let axis=normalize(source.cone.xyz);
    let reference=select(vec3<f32>(0.0,1.0,0.0),vec3<f32>(1.0,0.0,0.0),abs(axis.x)<0.9);
    let tangent=normalize(cross(axis,reference));
    let bitangent=cross(axis,tangent);
    let cosine=1.0-random(key ^ 24u)*(1.0-cos(source.cone.w));
    let angle=6.283185307179586*random(key ^ 23u);
    let ring=vec2<f32>(cos(angle),sin(angle))*sqrt(max(0.0,1.0-cosine*cosine));
    let direction=axis*cosine+tangent*ring.x+bitangent*ring.y;
    return direction*mix(source.speed.y,source.speed.z,random(key ^ 25u));
}
@compute @workgroup_size(64)
fn simulate(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if i >= source.parameters.x {return;}
    var key = 0u;
    var phase = 0u;
    var model = source.model;
    var matched_batch = false;
    if source.emission.x != 0u {
        // Cohorts are disjoint compact draw ranges, bounded to 64 per owner.
        let batch_count = source.emission.y;
        for (var b=0u; b<64u; b+=1u) {
            if b >= batch_count { break; }
            let batch=source.batches[b];
            if i >= batch.range.x && i < batch.range.x+batch.range.y {
                let low=batch.range.w+(i-batch.range.x);
                let high=batch.serial.x+select(0u,1u,low<batch.range.w);
                key=hash(low ^ (high*0x9e3779b9u) ^ source.parameters.w);
                phase=batch.range.z;
                model=batch.model;
                matched_batch = true;
                break;
            }
        }
    }
    if !matched_batch {
        key = hash(i ^ source.parameters.w);
        phase = phase_tick(i);
    }
    let age = f32(phase) / 60.0;
    let fraction = f32(phase) / f32(source.parameters.z);
    // The box branches retain their original random lanes and arithmetic.
    // Uniform modes avoid evaluating an unused distribution for every particle.
    var position: vec3<f32>;
    if source.shape.x == 0.0 {
        position = (vec3<f32>(random(key),random(key ^ 1u),random(key ^ 2u))*2.0-1.0)*source.extent_size.xyz;
    } else {
        position = shaped_position(key);
    }
    var velocity: vec3<f32>;
    if source.speed.x == 0.0 {
        velocity = mix(source.velocity_min.xyz,source.velocity_max.xyz,vec3<f32>(random(key ^ 3u),random(key ^ 4u),random(key ^ 5u)));
    } else {
        velocity = cone_velocity(key);
    }
    let world = model * vec4<f32>(position + velocity*age + source.acceleration.xyz*(0.5*age*age),1.0);
    let size = scalar_curve(source.size_keys,source.curves.x,fraction,source.extent_size.w);
    particles[i].color = color_curve(fraction);
    if source.billboard.x != 0.0 {
        var height = min(size, source.billboard.w);
        let angle = scalar_curve(source.rotation_keys,source.curves.z,fraction,0.0);
        var right = vec2<f32>(1.0,0.0);
        if angle != 0.0 { right = vec2<f32>(cos(angle),sin(angle)); }
        if source.billboard.z != 0.0 || source.billboard.y != 0.0 {
            let world_velocity=(model*vec4<f32>(velocity+source.acceleration.xyz*age,0.0)).xyz;
            let speed_squared=dot(world_velocity,world_velocity);
            if source.billboard.z != 0.0 {
                height=min(size+sqrt(speed_squared)*source.billboard.z,source.billboard.w);
            }
            if source.billboard.y != 0.0 {
                let projected=vec2<f32>(dot(world_velocity,source.right.xyz),dot(world_velocity,source.up.xyz));
                let squared=dot(projected,projected);
                if squared > 1e-12*max(1.0,speed_squared) {
                    let direction=projected*inverseSqrt(squared);
                    right=vec2<f32>(direction.y,-direction.x)*right.x+direction*right.y;
                }
            }
        }
        // Compute geometry once per particle/view, retaining the 48-byte output.
        particles[i].position_size = vec4<f32>(world.xyz, size * source.billboard.x);
        particles[i].age = vec4<f32>(f32(phase), height, right);
    } else {
        particles[i].position_size = vec4<f32>(world.xyz, size);
        particles[i].age = vec4<f32>(f32(phase), 0., 0., 0.);
    }
}
struct VertexOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) frame: u32,
    @location(3) world: vec3<f32>,
}
@vertex
fn vertex(@builtin(vertex_index) index: u32, @location(0) position_size:vec4<f32>, @location(1) color:vec4<f32>, @location(2) age:vec4<f32>) -> VertexOut {
    let corners = array<vec2<f32>,6>(vec2<f32>(-0.5,-0.5),vec2<f32>(0.5,-0.5),vec2<f32>(0.5,0.5),vec2<f32>(-0.5,-0.5),vec2<f32>(0.5,0.5),vec2<f32>(-0.5,0.5));
    let corner=corners[index];
    let phase = u32(age.x);
    var world: vec3<f32>;
    if source.billboard.x != 0.0 {
        let right=age.zw;
        let offset=right*(corner.x*position_size.w)+vec2<f32>(-right.y,right.x)*(corner.y*age.y);
        world=position_size.xyz+source.right.xyz*offset.x+source.up.xyz*offset.y;
    } else {
        let angle = scalar_curve(source.rotation_keys,source.curves.z,f32(phase)/f32(source.parameters.z),0.0);
        var rotated = corner;
        if angle != 0.0 {
            let c = cos(angle);
            let s = sin(angle);
            rotated = vec2<f32>(c*corner.x-s*corner.y,s*corner.x+c*corner.y);
        }
        world=position_size.xyz + (source.right.xyz*rotated.x+source.up.xyz*rotated.y)*position_size.w;
    }
    var output:VertexOut;
    output.clip=source.view_projection*vec4<f32>(world,1.0);
    output.world=world;
    output.uv=corner*2.0;
    output.color=color;
    if source.curves.w != 0u {
        let frames=source.atlas.x*source.atlas.y;
        let frame=phase/source.atlas.z;
        output.frame=select(min(frame,frames-1u),frame%frames,source.atlas.w != 0u);
    } else {
        output.frame = 0u;
    }
    return output;
}
@group(1) @binding(0) var atlas_texture: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;
fn shade(input:VertexOut)->vec4<f32> {
    if source.curves.w != 0u {
        let fade=_engine_soft_fade(input.clip.xy,input.world,source.right.w);
        let grid = vec2<f32>(source.atlas.xy);
        let cell = vec2<f32>(f32(input.frame % source.atlas.x),f32(input.frame / source.atlas.x));
        let half_texel = 0.5 / vec2<f32>(textureDimensions(atlas_texture));
        let local = vec2<f32>(input.uv.x,-input.uv.y)*0.5+0.5;
        let uv = clamp((cell+local)/grid,cell/grid+half_texel,(cell+1.0)/grid-half_texel);
        let color=textureSample(atlas_texture,atlas_sampler,uv)*input.color;
        return vec4<f32>(color.rgb,color.a*fade);
    }
    let dist_sq = dot(input.uv, input.uv);
    if dist_sq > 1.0 { discard; }
    let fade=_engine_soft_fade(input.clip.xy,input.world,source.right.w);
    let radius=sqrt(dist_sq);
    return vec4<f32>(input.color.rgb,input.color.a*(1.0-smoothstep(0.5,1.0,radius))*fade);
}

@fragment fn fragment(input:VertexOut)->@location(0) vec4<f32> { return shade(input); }
@fragment fn accumulation(input:VertexOut)->@location(0) vec4<f32> { return _engine_oit(shade(input),input.clip.z).accumulation; }
@fragment fn revealage(input:VertexOut)->@location(0) vec4<f32> { return _engine_oit(shade(input),input.clip.z).revealage; }
