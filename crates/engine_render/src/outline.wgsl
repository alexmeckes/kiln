@group(0) @binding(0) var packed_depth: texture_2d<f32>;
@group(0) @binding(1) var object_ids: texture_2d<f32>;
// Per-view data for the pixel-mode tests: pixel to world and view depth, the
// `pixel.outlines` thresholds and the kernel. `mode.x` is 1 when pixel.outlines is enabled.
struct OutlineFrame {
    inverse_view_projection: mat4x4<f32>,
    viewport: vec4<f32>,
    depth_row: vec4<f32>,
    thresholds: vec4<f32>,
    mode: vec4<f32>,
};
// One style per owner: rgb is the flat linear colour (or the strength in all three
// channels) and w is `width + 4 * strength_mode + crease / 2`, which keeps the table at
// 16 bytes per owner.
struct OutlineStyles { values: array<vec4<f32>,512>, frame: OutlineFrame };
@group(0) @binding(2) var<uniform> styles: OutlineStyles;
// Only the crease pass binds the octahedral normals (RG).
@group(0) @binding(3) var normals: texture_2d<f32>;
fn outline_id(pixel:vec2<i32>) -> u32 {
    let bytes=vec4<u32>(round(textureLoad(object_ids,pixel,0)*255.));
    return (bytes.x<<24u)|(bytes.y<<16u)|(bytes.z<<8u)|bytes.w;
}
fn outline_depth(pixel:vec2<i32>) -> u32 {
    let bytes=vec3<u32>(round(textureLoad(packed_depth,pixel,0).rgb*255.));
    return (bytes.x<<16u)|(bytes.y<<8u)|bytes.z;
}
fn style_of(id:u32) -> vec4<f32> { return styles.values[(id>>16u)-1u]; }
fn style_is_strength(style:vec4<f32>) -> bool { return floor(style.w)>4.5; }
fn style_width(style:vec4<f32>) -> f32 {
    let whole=floor(style.w);
    return select(whole,whole-4.,whole>4.5);
}
fn style_crease(style:vec4<f32>) -> f32 { return (style.w-floor(style.w))*2.; }
fn world_position(pixel:vec2<i32>, packed:u32) -> vec3<f32> {
    let frame=styles.frame;
    let ndc=vec2<f32>(
        (f32(pixel.x)+0.5-frame.viewport.x)/frame.viewport.z*2.-1.,
        1.-(f32(pixel.y)+0.5-frame.viewport.y)/frame.viewport.w*2.);
    let h=frame.inverse_view_projection*vec4<f32>(ndc,f32(packed)/16777215.,1.);
    return h.xyz/h.w;
}
fn view_depth(position:vec3<f32>) -> f32 {
    return dot(styles.frame.depth_row.xyz,position)+styles.frame.depth_row.w;
}
// The frontmost eligible source around `center`, or 0. Without pixel.outlines this is
// the square (Chebyshev) dilation that rejects sources behind the destination by more
// than one 24-bit depth unit. With it, the kernel is `cross` (Manhattan) or `square`
// and a source must be nearer than the destination by `depth_threshold +
// depth_slope * source view depth` metres.
fn select_source(center:vec2<i32>) -> u32 {
    let size=vec2<i32>(textureDimensions(object_ids,0));
    let center_id=outline_id(center);
    let center_depth=outline_depth(center);
    let pixel_mode=styles.frame.mode.x>0.5;
    let manhattan=pixel_mode && styles.frame.mode.y<0.5;
    var center_view=0.;
    if pixel_mode {center_view=view_depth(world_position(center,center_depth));}
    var selected=0u;
    var best_depth=16777216u;
    var best_distance=9;
    for(var y=-4;y<=4;y+=1) {
        let abs_y = abs(y);
        for(var x=-4;x<=4;x+=1) {
            if x == 0 && y == 0 { continue; }
            let abs_x = abs(x);
            let radius = select(max(abs_x, abs_y), abs_x + abs_y, manhattan);
            if radius > 4 { continue; }
            let pixel=center+vec2<i32>(x,y);
            if any(pixel<vec2<i32>(0)) || any(pixel>=size) {continue;}
            let id=outline_id(pixel);
            let owner=id>>16u;
            if owner==0u || id==center_id {continue;}
            if f32(radius)>style_width(styles.values[owner-1u]) {continue;}
            let depth=outline_depth(pixel);
            if pixel_mode {
                let source_view=view_depth(world_position(pixel,depth));
                if center_view-source_view<=styles.frame.thresholds.x+styles.frame.thresholds.y*source_view {continue;}
            } else if depth>min(center_depth+1u,16777215u) {
                // One 24-bit quantization unit tolerates equal coplanar boundaries.
                continue;
            }
            if depth<best_depth || (depth==best_depth && (radius<best_distance || (radius==best_distance && id<selected))) {
                selected=id; best_depth=depth; best_distance=radius;
            }
        }
    }
    return selected;
}
@fragment fn outline_fragment(input:FullscreenOutput)->@location(0) vec4<f32> {
    let selected=select_source(vec2<i32>(input.position.xy));
    if selected==0u {discard;}
    let style=style_of(selected);
    if style_is_strength(style) {discard;}
    return vec4<f32>(style.rgb,1.);
}
// DstColor x Src: the blend multiplies the scene colour by `strength`.
@fragment fn outline_strength_fragment(input:FullscreenOutput)->@location(0) vec4<f32> {
    let selected=select_source(vec2<i32>(input.position.xy));
    if selected==0u {discard;}
    let style=style_of(selected);
    if !style_is_strength(style) {discard;}
    return vec4<f32>(style.rgb,1.);
}
fn oct_decode(encoded:vec2<f32>) -> vec3<f32> {
    let f=encoded*2.-vec2<f32>(1.);
    var n=vec3<f32>(f.x,f.y,1.-abs(f.x)-abs(f.y));
    if n.z<0. {
        let folded=(vec2<f32>(1.)-abs(n.yx))*select(vec2<f32>(-1.),vec2<f32>(1.),n.xy>=vec2<f32>(0.));
        n=vec3<f32>(folded,n.z);
    }
    return normalize(n);
}
// Interior creases: a pixel is marked when a kernel neighbour of the same owner and
// instance, within the depth tolerance, has `1 - dot(n_p, n_q) > normal_threshold` and
// lies behind the pixel's tangent plane (a convex edge). Additive blend of `crease`.
@fragment fn crease_fragment(input:FullscreenOutput)->@location(0) vec4<f32> {
    let size=vec2<i32>(textureDimensions(object_ids,0));
    let center=vec2<i32>(input.position.xy);
    let center_id=outline_id(center);
    if (center_id>>16u)==0u {discard;}
    let crease=style_crease(style_of(center_id));
    if crease<=0. {discard;}
    let center_depth=outline_depth(center);
    let center_position=world_position(center,center_depth);
    let center_view=view_depth(center_position);
    let center_normal=oct_decode(textureLoad(normals,center,0).rg);
    let tolerance=styles.frame.thresholds.x+styles.frame.thresholds.y*center_view;
    let square=styles.frame.mode.y>0.5;
    var marked=false;
    for(var y=-1;y<=1;y+=1) {
        for(var x=-1;x<=1;x+=1) {
            if (x==0 && y==0) || (!square && x!=0 && y!=0) {continue;}
            let pixel=center+vec2<i32>(x,y);
            if any(pixel<vec2<i32>(0)) || any(pixel>=size) || outline_id(pixel)!=center_id {continue;}
            let position=world_position(pixel,outline_depth(pixel));
            if abs(view_depth(position)-center_view)>tolerance {continue;}
            if dot(position-center_position,center_normal)>=0. {continue;}
            let normal=oct_decode(textureLoad(normals,pixel,0).rg);
            if 1.-dot(center_normal,normal)>styles.frame.thresholds.z {
                marked=true;
                break;
            }
        }
        if marked {break;}
    }
    if !marked {discard;}
    return vec4<f32>(crease,crease,crease,0.);
}
