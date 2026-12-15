@group(0) @binding(0) var source_image: texture_2d<f32>;
struct Mask { rect:vec4<f32>, data:vec4<f32>, points:array<vec4<f32>,32> };
struct Settings { rect:vec4<f32>, clip:vec4<f32>, output:vec4<f32>, masks:array<Mask,8> };
@group(0) @binding(1) var<uniform> settings:Settings;
fn inside(p:vec2<f32>, r:vec4<f32>)->bool { return all(p>=r.xy) && all(p<r.xy+r.zw); }
fn cross2(a:vec2<f32>,b:vec2<f32>,c:vec2<f32>)->f32 {let u=b-a;let v=c-b;return u.x*v.y-u.y*v.x;}
@fragment fn ui_view_fragment(input:FullscreenOutput)->@location(0) vec4<f32> {
    let p=input.position.xy;
    if !inside(p,settings.rect) || !inside(p,settings.clip) {discard;}
    for(var i=0u;i<u32(settings.output.x);i++) {
        let m=settings.masks[i];
        if !inside(p,m.rect) {discard;}
        if m.data.x==1. {
            let q=(p-m.rect.xy)/(m.rect.zw*0.5)-vec2(1.);
            if dot(q,q)>1. {discard;}
        } else if m.data.x==2. {
            let r=min(m.data.y,min(m.rect.z,m.rect.w)*0.5);
            let q=p-clamp(p,m.rect.xy+vec2(r),m.rect.xy+m.rect.zw-vec2(r));
            if dot(q,q)>r*r {discard;}
        } else {
            let q=(p-m.rect.xy)/m.rect.zw;
            let count=u32(m.data.y);
            let winding=sign(cross2(m.points[0].xy,m.points[1].xy,m.points[2].xy));
            for(var j=0u;j<count;j++) {
                if cross2(m.points[j].xy,m.points[(j+1u)%count].xy,q)*winding<0. {discard;}
            }
        }
    }
    var color=sample_image(source_image,(p-settings.rect.xy)/settings.rect.zw).rgb;
    if settings.output.y>0.5 {color=select(color*12.92,1.055*pow(max(color,vec3(0.)),vec3(1./2.4))-vec3(0.055),color>vec3(0.0031308));}
    return vec4(color,1.);
}
