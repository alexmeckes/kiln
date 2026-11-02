@group(0) @binding(0) var packed_depth: texture_2d<f32>;
@group(0) @binding(1) var object_ids: texture_2d<f32>;
struct OutlineStyles { values: array<vec4<f32>,512> };
@group(0) @binding(2) var<uniform> styles: OutlineStyles;
fn outline_id(pixel:vec2<i32>) -> u32 {
    let bytes=vec4<u32>(round(textureLoad(object_ids,pixel,0)*255.));
    return (bytes.x<<24u)|(bytes.y<<16u)|(bytes.z<<8u)|bytes.w;
}
fn outline_depth(pixel:vec2<i32>) -> u32 {
    let bytes=vec3<u32>(round(textureLoad(packed_depth,pixel,0).rgb*255.));
    return (bytes.x<<16u)|(bytes.y<<8u)|bytes.z;
}
@fragment fn outline_fragment(input:FullscreenOutput)->@location(0) vec4<f32> {
    let size=vec2<i32>(textureDimensions(object_ids,0));
    let center=vec2<i32>(input.position.xy);
    let center_id=outline_id(center);
    let center_depth=outline_depth(center);
    var selected=0u;
    var best_depth=16777216u;
    var best_distance=9;
    for(var y=-4;y<=4;y+=1) {
        for(var x=-4;x<=4;x+=1) {
            let pixel=center+vec2<i32>(x,y);
            if any(pixel<vec2<i32>(0)) || any(pixel>=size) {continue;}
            let id=outline_id(pixel);
            let owner=id>>16u;
            if owner==0u || id==center_id {continue;}
            let radius=max(abs(x),abs(y));
            if f32(radius)>styles.values[owner-1u].w {continue;}
            let depth=outline_depth(pixel);
            // One 24-bit quantization unit tolerates equal coplanar boundaries.
            if depth>min(center_depth+1u,16777215u) {continue;}
            if depth<best_depth || (depth==best_depth && (radius<best_distance || (radius==best_distance && id<selected))) {
                selected=id; best_depth=depth; best_distance=radius;
            }
        }
    }
    if selected==0u {discard;}
    return vec4<f32>(styles.values[(selected>>16u)-1u].rgb,1.);
}
