struct _engine_Camera {
    view_projection: mat4x4<f32>,
    light_projection: mat4x4<f32>,
    eye: vec4<f32>, light_direction: vec4<f32>, light_color: vec4<f32>,
    ambient_exposure: vec4<f32>, fog_color_density: vec4<f32>, settings: vec4<f32>,
    lights_info: vec4<f32>,
};
@group(0) @binding(0) var<uniform> _engine_camera: _engine_Camera;
@group(1) @binding(0) var _engine_atlas: texture_2d<f32>;
@group(1) @binding(1) var _engine_atlas_sampler: sampler;
@group(2) @binding(2) var _engine_normal_atlas: texture_2d<f32>;
@group(2) @binding(3) var _engine_normal_sampler: sampler;
@group(2) @binding(6) var _engine_emissive_atlas: texture_2d<f32>;
@group(2) @binding(7) var _engine_emissive_sampler: sampler;
struct _engine_SpriteMaterial {
    emissive_normal: vec4<f32>,
    alpha: vec4<f32>,
    specular: vec4<f32>, // z = specular_intensity, w = shininess
    rest: array<vec4<f32>, 10>,
};
@group(2) @binding(10) var<uniform> _engine_sprite_material: _engine_SpriteMaterial;
struct _engine_SpriteInput {
    @location(0) model0: vec4<f32>, @location(1) model1: vec4<f32>,
    @location(2) model2: vec4<f32>, @location(3) model3: vec4<f32>,
    @location(4) uv_rect: vec4<f32>, @location(5) tint: vec4<f32>,
    @location(6) lighting: vec4<f32>,
    @location(7) triangle_uv01: vec4<f32>, @location(8) triangle_uv2: vec4<f32>,
    // Pixel sprites: pivot flag, pivot clip-space z, cutout flag, outline owner.
    @location(9) pixel: vec4<f32>,
};
struct _engine_SpriteOutput {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>, @location(1) tint: vec4<f32>,
    @location(2) @interpolate(flat) uv_rect: vec4<f32>,
    @location(3) world: vec3<f32>,
    @location(4) normal: vec3<f32>,
    @location(5) @interpolate(flat) lighting: vec4<f32>,
    @location(6) @interpolate(flat) pixel: vec4<f32>,
};
struct _engine_Light2d {
    position_radius: vec4<f32>,
    color_intensity: vec4<f32>,
    masks_layers: vec4<f32>,
    shape: vec4<f32>,
    spot: vec4<f32>,
};
struct _engine_OccluderEdge2d {
    endpoints: vec4<f32>,
    mask: vec4<u32>,
};
struct _engine_Lighting2d {
    ambient_count: vec4<f32>,
    counts: vec4<u32>,
    lights: array<_engine_Light2d,32>,
    edges: array<_engine_OccluderEdge2d,128>,
};
@group(0) @binding(1) var<uniform> _engine_lighting2d: _engine_Lighting2d;
fn _engine_cross2(a: vec2<f32>, b: vec2<f32>) -> f32 {
    return a.x*b.y-a.y*b.x;
}
fn _engine_shadow2d(origin: vec2<f32>, point: vec2<f32>, mask: u32) -> bool {
    if mask == 0u || _engine_lighting2d.counts.x == 0u { return false; }
    let ray = point-origin;
    // Open ray endpoints avoid surface self-shadow and zero-length rays.
    let endpoint_bias = min(0.001,0.0001*inverseSqrt(max(dot(ray,ray),1e-8)));
    let max_along = 1.-endpoint_bias;
    let edge_count = _engine_lighting2d.counts.x;
    for (var index=0u; index<128u; index+=1u) {
        if index >= edge_count { break; }
        let edge = _engine_lighting2d.edges[index];
        if (edge.mask.x & mask) == 0u { continue; }
        let direction = edge.endpoints.zw-edge.endpoints.xy;
        let denominator = _engine_cross2(ray,direction);
        if abs(denominator) < 0.0000001 { continue; }
        let inv_denom = 1./denominator;
        let offset = edge.endpoints.xy-origin;
        let along_ray = _engine_cross2(offset,direction)*inv_denom;
        if along_ray <= endpoint_bias || along_ray >= max_along { continue; }
        let along_edge = _engine_cross2(offset,ray)*inv_denom;
        if along_edge >= 0. && along_edge <= 1. { return true; }
    }
    return false;
}
fn _engine_visibility2d(origin: vec2<f32>, point: vec2<f32>, mask: u32, radius: f32) -> f32 {
    if mask == 0u || _engine_lighting2d.counts.x == 0u { return 1.; }
    if radius == 0. { return select(1.,0.,_engine_shadow2d(origin,point,mask)); }
    let ray = point - origin;
    let dist_sq = dot(ray, ray);
    if dist_sq <= 1e-8 { return 1.; }
    let dist = sqrt(dist_sq);
    let ray_dir = ray / dist;
    let perp = vec2(-ray_dir.y, ray_dir.x);
    let eps = min(0.001 * dist, 0.0001);
    let max_x = dist - eps;
    let inv_diameter = 0.5 / radius;
    let edge_count = _engine_lighting2d.counts.x;
    let b0 = vec4(0., 1., 2., 3.);
    let b1 = vec4(4., 5., 6., 7.);
    var cov0 = vec4(0.);
    var cov1 = vec4(0.);
    for (var index=0u; index<128u; index+=1u) {
        if index >= edge_count { break; }
        let edge = _engine_lighting2d.edges[index];
        if (edge.mask.x & mask) == 0u { continue; }
        let ra = edge.endpoints.xy - origin;
        let rb = edge.endpoints.zw - origin;
        var ax = dot(ra, ray_dir);
        var ay = dot(ra, perp);
        var bx = dot(rb, ray_dir);
        var by = dot(rb, perp);
        if (ax <= eps && bx <= eps) || (ax >= max_x && bx >= max_x) { continue; }
        let dx = bx - ax;
        if abs(dx) > 1e-7 {
            if ax < eps {
                let t = (eps - ax) / dx;
                ay = ay + (by - ay) * t;
                ax = eps;
            } else if bx < eps {
                let t = (eps - bx) / (-dx);
                by = by + (ay - by) * t;
                bx = eps;
            }
            let dx2 = bx - ax;
            if abs(dx2) > 1e-7 {
                if ax > max_x {
                    let t = (max_x - ax) / dx2;
                    ay = ay + (by - ay) * t;
                    ax = max_x;
                } else if bx > max_x {
                    let t = (max_x - bx) / (-dx2);
                    by = by + (ay - by) * t;
                    bx = max_x;
                }
            }
        }
        let sa = ay * dist / max(dist - ax, eps);
        let sb = by * dist / max(dist - bx, eps);
        let lo = min(sa, sb);
        let hi = max(sa, sb);
        if hi <= -radius || lo >= radius { continue; }
        let u0 = clamp((lo + radius) * inv_diameter, 0., 1.);
        let u1 = clamp((hi + radius) * inv_diameter, 0., 1.);
        let c0 = clamp(vec4(u1 * 8.) - b0, vec4(0.), vec4(1.)) - clamp(vec4(u0 * 8.) - b0, vec4(0.), vec4(1.));
        let c1 = clamp(vec4(u1 * 8.) - b1, vec4(0.), vec4(1.)) - clamp(vec4(u0 * 8.) - b1, vec4(0.), vec4(1.));
        cov0 = max(cov0, c0);
        cov1 = max(cov1, c1);
    }
    // Circular disc chord weights across the 8 equal-width strata (sum = 1.0).
    let w0 = vec4(0.068, 0.128, 0.150, 0.154);
    let w1 = vec4(0.154, 0.150, 0.128, 0.068);
    let blocked = dot(cov0, w0) + dot(cov1, w1);
    return clamp(1. - blocked, 0., 1.);
}
struct _engine_Lit2d {
    diffuse: vec3<f32>,
    specular: vec3<f32>,
};
fn _engine_illumination2d(world: vec3<f32>, receiver: vec4<f32>, normal: vec3<f32>) -> _engine_Lit2d {
    if receiver.x == 0. { return _engine_Lit2d(vec3(1.), vec3(0.)); }
    let point = world.xy;
    var light_sum = _engine_lighting2d.ambient_count.rgb;
    var spec_sum = vec3(0.);
    let light_count = u32(_engine_lighting2d.ambient_count.w);
    let receiver_mask = u32(receiver.y);
    let spec_intensity = _engine_sprite_material.specular.z;
    let shininess = max(_engine_sprite_material.specular.w, 1.);
    let view_vec = _engine_camera.eye.xyz - world;
    let view_dir = view_vec * inverseSqrt(max(dot(view_vec, view_vec), 1e-12));
    for (var index=0u; index<32u; index+=1u) {
        if index >= light_count { break; }
        let light = _engine_lighting2d.lights[index];
        if (receiver_mask & u32(light.masks_layers.x)) == 0u || receiver.z < light.masks_layers.z || receiver.z > light.masks_layers.w { continue; }
        let relative = point-light.position_radius.xy;
        let radius_sq = light.position_radius.z*light.position_radius.z;
        let dist_sq = dot(relative,relative);
        if dist_sq >= radius_sq { continue; }
        var spot_factor = 1.;
        if light.shape.w > 0.5 && dist_sq > 1e-12 {
            let dir_to_point = relative * inverseSqrt(dist_sq);
            let cos_theta = dot(dir_to_point, light.spot.xy);
            let cos_outer = light.spot.z;
            let cos_inner = light.spot.w;
            if cos_theta <= cos_outer { continue; }
            if cos_inner > cos_outer + 1e-6 {
                spot_factor = smoothstep(cos_outer, cos_inner, cos_theta);
            }
        }
        let light_vec = vec3(-relative, light.shape.x);
        let light_dir = light_vec * inverseSqrt(max(dot(light_vec, light_vec), 1e-12));
        let n_dot_l = max(0., dot(normal, light_dir));
        var diffuse = 1.;
        if receiver.w > 0. {
            diffuse = n_dot_l;
            if diffuse <= 0. { continue; }
        }
        let visibility = _engine_visibility2d(light.position_radius.xy,point,u32(light.masks_layers.y),light.shape.y);
        if visibility <= 0. { continue; }
        let base_atten = 1.-dist_sq/radius_sq;
        var radial = base_atten*base_atten;
        if light.shape.z != 1. {
            radial = pow(max(base_atten, 0.), 2.*light.shape.z);
        }
        let energy = light.color_intensity.rgb*(light.color_intensity.w*radial*spot_factor*visibility);
        light_sum += energy*diffuse;
        if spec_intensity > 0. && n_dot_l > 0. {
            let half_vec = light_dir + view_dir;
            let half_dir = half_vec * inverseSqrt(max(dot(half_vec, half_vec), 1e-12));
            let n_dot_h = max(0., dot(normal, half_dir));
            let spec = select(0., pow(max(n_dot_h, 1e-6), shininess), n_dot_h > 0.);
            spec_sum += energy*(spec_intensity*spec);
        }
    }
    return _engine_Lit2d(light_sum, spec_sum);
}
fn _engine_receiver_emissive(uv: vec2<f32>, frame_min: vec2<f32>, frame_max: vec2<f32>, frame_half: vec2<f32>) -> vec3<f32> {
    let base = _engine_sprite_material.emissive_normal.rgb;
    if dot(base, base) <= 0. { return vec3(0.); }
    let texel = 0.5 / vec2<f32>(textureDimensions(_engine_emissive_atlas, 0));
    let inset = min(texel, frame_half);
    let clamped = clamp(uv, frame_min + inset, frame_max - inset);
    return base * textureSampleLevel(_engine_emissive_atlas, _engine_emissive_sampler, clamped, 0.).rgb;
}
// ENGINE_MATERIAL_PROGRAM
@vertex fn _engine_sprite_vertex(input: _engine_SpriteInput, @builtin(vertex_index) index: u32) -> _engine_SpriteOutput {
    let positions = array<vec2<f32>,6>(vec2(0.,0.),vec2(1.,0.),vec2(1.,1.),vec2(0.,0.),vec2(1.,1.),vec2(0.,1.));
    var p = positions[index];
    if input.triangle_uv2.z > 0. {
        let triangle = array<vec2<f32>,6>(vec2(0.,0.),vec2(1.,0.),vec2(0.,1.),vec2(0.,0.),vec2(0.,1.),vec2(0.,1.));
        p = triangle[index];
    }
    let model = mat4x4<f32>(input.model0,input.model1,input.model2,input.model3);
    let world = model * vec4(p,0.,1.);
    var output: _engine_SpriteOutput;
    output.clip = _engine_camera.view_projection * world;
    // Pivot depth: every fragment takes the entity pivot's clip depth, so the sprite
    // is wholly in front of or behind whatever the pivot is.
    if input.pixel.x > 0.5 {
        output.clip.z = input.pixel.y * output.clip.w;
    }
    output.pixel = input.pixel;
    if input.triangle_uv2.z > 0. {
        output.uv = input.triangle_uv01.xy + p.x*(input.triangle_uv01.zw-input.triangle_uv01.xy) + p.y*(input.triangle_uv2.xy-input.triangle_uv01.xy);
    } else {
        output.uv = mix(input.uv_rect.xy,input.uv_rect.zw,vec2(p.x,1.-p.y));
    }
    output.uv_rect = input.uv_rect;
    output.tint = input.tint;
    output.lighting = input.lighting;
    output.world = world.xyz;
    let normal = cross(model[0].xyz,model[1].xyz);
    output.normal = normal * inverseSqrt(max(dot(normal,normal),1e-12));
    return output;
}
fn _engine_shade_sprite(input:_engine_SpriteOutput) -> vec4<f32> {
    // Derivatives preserve tangent direction through atlas flips and weighted triangles.
    let dx = dpdx(input.world); let dy = dpdy(input.world);
    let ux = dpdx(input.uv); let uy = dpdy(input.uv);
    let determinant = ux.x*uy.y-ux.y*uy.x;
    let frame_min = min(input.uv_rect.xy,input.uv_rect.zw);
    let frame_max = max(input.uv_rect.xy,input.uv_rect.zw);
    let frame_half = (frame_max-frame_min)*0.5;
    var normal = input.normal;
    if input.lighting.w > 0. {
        normal = vec3(0.,0.,1.);
        if abs(determinant) > 0.00000001 {
            let texel_n = 0.5/vec2<f32>(textureDimensions(_engine_normal_atlas,0));
            let inset_n = min(texel_n,frame_half);
            let sampled = textureSampleLevel(_engine_normal_atlas,_engine_normal_sampler,clamp(input.uv,frame_min+inset_n,frame_max-inset_n),0.).xyz*2.-1.;
            let strength = _engine_sprite_material.emissive_normal.w;
            let scaled = vec3(sampled.xy*strength,sampled.z);
            let inv_det = 1./determinant;
            let tangent = normalize((dx*uy.y-dy*ux.y)*inv_det);
            let bitangent = normalize((dy*ux.x-dx*uy.x)*inv_det);
            let mapped = tangent*scaled.x-bitangent*scaled.y+vec3(0.,0.,1.)*scaled.z;
            normal = mapped*inverseSqrt(max(dot(mapped,mapped),1e-12));
        }
    }
    let effect = _engine_material(MaterialInput(input.tint,vec3(0.),normal,input.uv,input.world,_engine_camera.lights_info.z));
    let texel = 0.5 / vec2<f32>(textureDimensions(_engine_atlas,0));
    // Clamp inside the selected frame to prevent adjacent _engine_atlas bleed.
    // Pre-clamp gradients enable trilinear mip selection for linear samplers while
    // nearest samplers clamp lod_max to 0 for crisp mip-0 pixel art.
    let inset = min(texel,frame_half);
    let uv = clamp(effect.uv,frame_min+inset,frame_max-inset);
    let color = textureSampleGrad(_engine_atlas,_engine_atlas_sampler,uv,dpdx(effect.uv),dpdy(effect.uv)) * effect.base_color;
    let lit = _engine_illumination2d(input.world,input.lighting,effect.normal);
    let receiver_emissive = _engine_receiver_emissive(effect.uv,frame_min,frame_max,frame_half);
    let fade = _engine_soft_fade(input.clip.xy,input.world,max(0.,-input.lighting.w));
    return vec4(_engine_radiance(color.rgb*lit.diffuse+lit.specular+effect.emission+receiver_emissive),color.a*fade);
}

@fragment fn _engine_sprite_fragment(input:_engine_SpriteOutput) -> @location(0) vec4<f32> { return _engine_shade_sprite(input); }
@fragment fn _engine_sprite_oit(input:_engine_SpriteOutput) -> @location(0) vec4<f32> { return _engine_oit(_engine_shade_sprite(input),input.clip.z).accumulation; }
@fragment fn _engine_sprite_reveal(input:_engine_SpriteOutput) -> @location(0) vec4<f32> { return _engine_oit(_engine_shade_sprite(input),input.clip.z).revealage; }

// Cutout sprites draw in the opaque pass with depth write: alpha below 0.5 is
// discarded and the rest is fully opaque.
@fragment fn _engine_sprite_cutout(input:_engine_SpriteOutput) -> @location(0) vec4<f32> {
    let color = _engine_shade_sprite(input);
    if color.a < 0.5 { discard; }
    return vec4(color.rgb,1.);
}
// The outline prepass cannot sample the soft-depth target it renders into, so it
// shares only the atlas sample: the frame-clamped texel alpha times the tint.
fn _engine_sprite_cutout_alpha(input:_engine_SpriteOutput) -> f32 {
    let texel = 0.5 / vec2<f32>(textureDimensions(_engine_atlas,0));
    let frame_min = min(input.uv_rect.xy,input.uv_rect.zw);
    let frame_max = max(input.uv_rect.xy,input.uv_rect.zw);
    let inset = min(texel,(frame_max-frame_min)*0.5);
    let uv = clamp(input.uv,frame_min+inset,frame_max-inset);
    return textureSampleLevel(_engine_atlas,_engine_atlas_sampler,uv,0.).a * input.tint.a;
}
fn _engine_sprite_packed_depth(input:_engine_SpriteOutput) -> vec4<f32> {
    if _engine_sprite_cutout_alpha(input) < 0.5 { discard; }
    let packed = u32(clamp(input.clip.z,0.,1.)*16777215.);
    return vec4<f32>(f32((packed>>16u)&255u),f32((packed>>8u)&255u),f32(packed&255u),255.)/255.;
}
// The owner index is the instance's outline identity, the same `owner << 16` the
// mesh prepass writes with a zero serial.
fn _engine_sprite_outline_identity(input:_engine_SpriteOutput) -> vec4<f32> {
    let id = u32(input.pixel.w)<<16u;
    return vec4<f32>(f32((id>>24u)&255u),f32((id>>16u)&255u),f32((id>>8u)&255u),f32(id&255u))/255.;
}
struct _engine_SpriteOutline {
    @location(0) depth: vec4<f32>,
    @location(1) identity: vec4<f32>,
};
struct _engine_SpriteOutlineNormal {
    @location(0) depth: vec4<f32>,
    @location(1) identity: vec4<f32>,
    @location(2) normal: vec4<f32>,
};
@fragment fn _engine_sprite_cutout_outline(input:_engine_SpriteOutput) -> _engine_SpriteOutline {
    return _engine_SpriteOutline(_engine_sprite_packed_depth(input),_engine_sprite_outline_identity(input));
}
@fragment fn _engine_sprite_cutout_outline_normal(input:_engine_SpriteOutput, @builtin(front_facing) front: bool) -> _engine_SpriteOutlineNormal {
    let depth = _engine_sprite_packed_depth(input);
    let normal = select(-input.normal,input.normal,front);
    let p = normal.xy / (abs(normal.x) + abs(normal.y) + abs(normal.z));
    let folded = (vec2<f32>(1.) - abs(p.yx)) * select(vec2<f32>(-1.), vec2<f32>(1.), p >= vec2<f32>(0.));
    let encoded = select(folded, p, normal.z >= 0.) * 0.5 + vec2<f32>(0.5);
    return _engine_SpriteOutlineNormal(depth,_engine_sprite_outline_identity(input),vec4<f32>(encoded,0.,1.));
}
