// GPU-native instanced UI quad + cached R8Unorm glyph atlas shader.
// Validated cleanly with wgpu/naga across Metal, DX12, Vulkan, and software adapters.

struct UiUniforms {
    viewport_size: vec2<f32>,
    inv_viewport_size: vec2<f32>,
};

@group(0) @binding(0)
var<uniform> ui_uniforms: UiUniforms;
@group(0) @binding(1)
var glyph_atlas: texture_2d<f32>;
@group(0) @binding(2)
var glyph_sampler: sampler;

const FLAG_GLYPH_MASK: u32 = 1u;
const FLAG_ALIASED: u32 = 2u;
const FLAG_ROUNDED: u32 = 4u;
const FLAG_BORDER: u32 = 8u;
const FLAG_MASKED: u32 = 16u;
const FLAG_TEXTURED: u32 = 32u;
const FLAG_TEXTURE_ALPHA_SOLID: u32 = 64u;

struct QuadInstance {
    @location(0) rect: vec4<f32>,
    @location(1) clip_rect: vec4<f32>,
    @location(2) fill_color: vec4<f32>,
    @location(3) border_color: vec4<f32>,
    @location(4) uv_rect: vec4<f32>,
    @location(5) shape_params: vec2<f32>,
    @location(6) flags_page: vec2<u32>,
};

struct VertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) local_pos: vec2<f32>,
    @location(1) quad_size: vec2<f32>,
    @location(2) pixel_pos: vec2<f32>,
    @location(3) @interpolate(flat) clip_rect: vec4<f32>,
    @location(4) @interpolate(flat) fill_color: vec4<f32>,
    @location(5) @interpolate(flat) border_color: vec4<f32>,
    @location(6) uv: vec2<f32>,
    @location(7) @interpolate(flat) shape_params: vec2<f32>,
    @location(8) @interpolate(flat) flags: u32,
    @location(9) @interpolate(flat) mask_rect: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, inst: QuadInstance) -> VertexOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );
    let corner = corners[vid % 6u];
    let local_pos = corner * inst.rect.zw;
    let pixel_pos = inst.rect.xy + local_pos;
    let ndc_x = pixel_pos.x * ui_uniforms.inv_viewport_size.x * 2.0 - 1.0;
    let ndc_y = 1.0 - pixel_pos.y * ui_uniforms.inv_viewport_size.y * 2.0;

    var out: VertexOut;
    out.clip_pos = vec4<f32>(ndc_x, ndc_y, 0.0, 1.0);
    out.local_pos = local_pos;
    out.quad_size = inst.rect.zw;
    out.pixel_pos = pixel_pos;
    out.clip_rect = inst.clip_rect;
    out.fill_color = inst.fill_color;
    out.border_color = inst.border_color;
    out.uv = mix(inst.uv_rect.xy, inst.uv_rect.zw, corner);
    out.shape_params = inst.shape_params;
    out.flags = inst.flags_page.x;
    out.mask_rect = inst.uv_rect;
    return out;
}

fn sd_rounded_box(p: vec2<f32>, half_size: vec2<f32>, radius: f32) -> f32 {
    let q = abs(p) - half_size + vec2<f32>(radius, radius);
    return length(max(q, vec2<f32>(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - radius;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    let low = clamped / 12.92;
    let high = pow((clamped + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(high, low, clamped <= vec3<f32>(0.04045));
}

fn evaluate_ui_fragment(in: VertexOut) -> vec4<f32> {
    // Sample bound texture (glyph R8 atlas or external RGBA8 UI texture) in uniform control flow
    // before per-fragment clipping/discard.
    let tex_sample = textureSample(glyph_atlas, glyph_sampler, in.uv);

    if (in.pixel_pos.x < in.clip_rect.x
        || in.pixel_pos.y < in.clip_rect.y
        || in.pixel_pos.x > in.clip_rect.z
        || in.pixel_pos.y > in.clip_rect.w) {
        discard;
    }

    if ((in.flags & FLAG_TEXTURED) != 0u) {
        var out_col: vec4<f32>;
        if ((in.flags & FLAG_TEXTURE_ALPHA_SOLID) != 0u) {
            out_col = vec4<f32>(in.fill_color.rgb, tex_sample.a * in.fill_color.a);
        } else {
            out_col = tex_sample * in.fill_color;
        }
        if ((in.flags & FLAG_MASKED) != 0u) {
            let mask_half = in.border_color.zw * 0.5;
            let mask_radius = min(in.shape_params.x, min(mask_half.x, mask_half.y));
            let mask_dist = sd_rounded_box(
                in.pixel_pos - in.border_color.xy - mask_half,
                mask_half,
                mask_radius,
            );
            out_col.a *= clamp(0.5 - mask_dist, 0.0, 1.0);
        }
        if (out_col.a <= 0.0) {
            discard;
        }
        return out_col;
    }

    if ((in.flags & FLAG_GLYPH_MASK) != 0u) {
        var cov = tex_sample.r;
        if ((in.flags & FLAG_ALIASED) != 0u) {
            cov = select(0.0, 1.0, cov >= 0.5);
        }
        let alpha = in.fill_color.a * cov;
        if (alpha <= 0.0) {
            discard;
        }
        return vec4<f32>(in.fill_color.rgb, alpha);
    }

    if ((in.flags & FLAG_MASKED) != 0u) {
        let mask_half = in.mask_rect.zw * 0.5;
        let mask_radius = min(in.shape_params.x, min(mask_half.x, mask_half.y));
        let mask_dist = sd_rounded_box(in.pixel_pos - in.mask_rect.xy - mask_half, mask_half, mask_radius);
        let alpha = in.fill_color.a * clamp(0.5 - mask_dist, 0.0, 1.0);
        if (alpha <= 0.0) {
            discard;
        }
        return vec4<f32>(in.fill_color.rgb, alpha);
    }

    let half_size = in.quad_size * 0.5;
    let p = in.local_pos - half_size;
    let has_rounded = (in.flags & FLAG_ROUNDED) != 0u && in.shape_params.x > 0.0;
    let has_border = (in.flags & FLAG_BORDER) != 0u
        && in.shape_params.y > 0.0
        && in.border_color.a > 0.0;

    if (!has_rounded) {
        if (has_border) {
            let bw = min(in.shape_params.y, min(half_size.x, half_size.y));
            let is_border = (in.local_pos.x < bw)
                || (in.local_pos.y < bw)
                || (in.local_pos.x >= in.quad_size.x - bw)
                || (in.local_pos.y >= in.quad_size.y - bw);
            let out_col = select(in.fill_color, in.border_color, is_border);
            if (out_col.a <= 0.0) {
                discard;
            }
            return out_col;
        }
        if (in.fill_color.a <= 0.0) {
            discard;
        }
        return in.fill_color;
    }

    let radius = min(in.shape_params.x, min(half_size.x, half_size.y));
    let outer_dist = sd_rounded_box(p, half_size, radius);
    let outer_cov = clamp(0.5 - outer_dist, 0.0, 1.0);
    if (outer_cov <= 0.0) {
        discard;
    }

    if (has_border) {
        let bw = min(in.shape_params.y, min(half_size.x, half_size.y));
        let inner_half = max(half_size - vec2<f32>(bw, bw), vec2<f32>(0.0, 0.0));
        let inner_radius = max(radius - bw, 0.0);
        let inner_dist = sd_rounded_box(p, inner_half, inner_radius);
        let border_mix = clamp(inner_dist + 0.5, 0.0, 1.0);
        let fill_a = in.fill_color.a * (1.0 - border_mix);
        let border_a = in.border_color.a * border_mix;
        let combined_a = fill_a + border_a;
        if (combined_a <= 0.0) {
            discard;
        }
        let rgb = (in.fill_color.rgb * fill_a + in.border_color.rgb * border_a) / combined_a;
        return vec4<f32>(rgb, combined_a * outer_cov);
    }

    let alpha = in.fill_color.a * outer_cov;
    if (alpha <= 0.0) {
        discard;
    }
    return vec4<f32>(in.fill_color.rgb, alpha);
}

@fragment
fn fs_srgb(in: VertexOut) -> @location(0) vec4<f32> {
    let col = evaluate_ui_fragment(in);
    return vec4<f32>(srgb_to_linear(col.rgb), col.a);
}

@fragment
fn fs_encoded(in: VertexOut) -> @location(0) vec4<f32> {
    return evaluate_ui_fragment(in);
}
