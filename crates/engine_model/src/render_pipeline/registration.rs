use super::{
    MAX_POST_EFFECTS, MAX_RENDER_VIEW_PIXELS, MAX_RENDER_VIEWS, RenderPipeline, SurfaceDefinition,
    validate_surface_value,
};
use crate::{
    AssetKind, AssetPathSegment, AssetReferenceDeclaration, ComponentRegistry, Diagnostic,
};
use serde_json::json;

pub(crate) fn register(registry: &mut ComponentRegistry) {
    registry.register::<SurfaceDefinition>("engine.surface@1", json!({
        "description":"Portable authored material asset with typed scalar/vec2/vec3/vec4 overrides. Optional bounded vertex hooks support static meshes/primitives; fragments also support sprites/tiles, CPU particle quads and standalone/attached trails through the emitter owner. Effect geometry rejects vertex hooks, mesh particles and compute particles. Program-specific names and types validate with the immutable asset. Simulation and collision remain unchanged.",
        "fields":{"program":{"type":"string","format":"sha256","asset_kind":"material_program"},"parameters":{"type":"object","default":{},"max_properties":16,"values":"finite scalar or vec2/vec3/vec4 within +/-10000; names 1..32 ASCII identifiers"}}
    }), SurfaceDefinition::validate).expect("unique surface contract");
    registry.set_borrowed_validator("engine.surface@1", |value, path| {
        validate_surface_value(value)
            .err()
            .map(|message| Diagnostic::new("invalid_component", path, message))
            .into_iter()
            .collect()
    });
    registry.register_raw("engine.render_pipeline@1", json!({
        "description":"Read-only rendering configuration: primary scene plus up to four explicit offscreen camera views. Targets compose by (order,id); engine.view_texture@1 can sample their output as base color in the primary view. Consumers are excluded from all secondary views; no recursive feedback. Adapter HDR fallback is observable, never a simulation change.",
        "fields":{"resolution":{"description":"Optional primary world target policy; UI and secondary view composition remain full-surface. Omission preserves legacy rendering.","size":"optional integer [width,height], each 16..4096; requires scale 1","scale":"0.125..1 default 1; multiplies surface dimensions when size is absent","filter":"linear (default) or nearest","fit":"stretch (default), contain or integer; contain/integer require size; integer falls back to contain below 1x","backdrop":"sRGB float3 0..1 default [0,0,0]; letterbox fill","overscan":"integer 0..4 default 0; extra internal texels on each side, excluded from visible dimensions and included in target budgets","subpixel_compensation":"bool default false; requires snap_camera and overscan >=1; compensate the supported primary camera residual during composition without changing simulation","snap_camera":"bool default false; snap primary orthographic/2d presentation camera in its view plane to internal-pixel world steps; perspective unsupported and unchanged, reported by viewport mapping; does not snap objects"},"environment":"optional {light_direction:nonzero float3 -1..1,light_color:linear float3 0..100,ambient:linear float3 0..100,fog_color:linear float3 0..1,clear_color:sRGB float3 0..1,exposure:0.01..20,fog_density:0..1,fog:optional {height_falloff:0..2 default 0,base_height:-10000..10000 default 0,sun_scatter:0..2 default 0 directional Mie-like forward sun in-scattering,start_distance:0..10000 default 0 camera distance before exponential fog begins},sky:optional {enabled:bool default false,zenith_color:linear float3 0..1 default [0.12,0.3,0.68],horizon_color:linear float3 0..1 default [0.58,0.76,0.94],ground_color:linear float3 0..1 default [0.18,0.16,0.14],sun_disc_size:0..15 default 1.5,sun_disc_intensity:0..20 default 4,cloud_coverage:0..1 default 0,cloud_density:0..2 default 0.75,cloud_speed:0..2 default 0,star_intensity:0..4 default 0} procedural 3D sky dome synced with ibl_specular,ibl_specular:0..4 default 0 analytic sky/ground hemisphere Fresnel specular reflection,hemisphere_ambient:0..1 default 0 sky-to-ground hemisphere diffuse GI bounce blend,specular_aa:0..1 default 0 Kaplanyan/Toksvig geometric specular anti-aliasing,contact_shadow:0..1 default 0 near-ground ambient contact shadow attenuation,edge_glow:0..1 default 0 stylized Fresnel ambient silhouette edge glow on non-splatmap PBR meshes,shadows:bool,shadow:optional {bounds:{center:float3 within +-10000 metres,radius:0.1..1000 metres},map_size:512|1024|2048 part of the allocation key,snap:bool default true,pcf_radius:0..4 default 1 soft PCF filter radius,cascades:1|2 default 1 directional shadow cascade count,cascade_split:0.1..0.9 default 0.35 near-cascade radius fraction,cascade_blend:0..0.5 default 0.1 smooth cascade transition band} a fixed light-space box centred on bounds.center whose light-space translation snaps to shadow texels (2*radius/map_size); absent keeps the per-frame scene refit and the 2048 map}; defaults match host environment","transparency":{"enum":["sorted","weighted"],"default":"sorted","description":"Weighted OIT requires float blending, bounds transparent triangles to4096 and radiance to64; additive effects follow resolve."},"hdr":{"enum":["off","auto","required"],"default":"auto"},"msaa":{"enum":[1,4],"default":1,"description":"Hardware multisample anti-aliasing sample count (1 or 4). Incompatible with pixel mode and weighted OIT; falls back gracefully to 1 on adapters lacking 4x support."},"post":{"effects":"ordered array, at most4 {program:material_program SHA-256 with domain post, parameters:typed overrides}; preceding linear color and original normalized opaque depth, before tone/UI; omission preserves rendering","tone_mapping":"aces|agx|reinhard|none default aces; agx smoothly desaturates bright HDR highlights; reinhard applies c/(1+c); none is clamp(color*exposure*tint) with saturation and contrast in the usual order, no curve","exposure":"0..16 default1","bloom":"{enabled:false,strength:0..4 default0.25,threshold:0..64 default1,radius:0.5..8 default2,knee:0..1 default0 soft-knee transition}","ssao":"{enabled:false,radius:0.05..4 default0.5,bias:0..0.5 default0.025,intensity:0..2 default1}; portable packed-depth horizon SSAO","dof":"{enabled:false,focus_distance:0.1..10000 default8,focus_range:0.1..10000 default4,max_blur:0..16 default4}; linear-HDR 12-tap Vogel-disc bokeh depth of field","contact_shadows":"{enabled:false,length:0.05..4 default0.45,thickness:0.005..1 default0.08,intensity:0..1 default0.75}; 8-step depth-raymarched screen-space contact shadows toward the active sun","saturation":"0..4 default1","contrast":"0..4 default1","tint":"float3 0..4 default[1,1,1]","fxaa":"bool defaultfalse","vignette":"0..1 default0; smooth radial edge darkening","chromatic_aberration":"0..1 default0; radial RGB edge channel split","film_grain":"0..1 default0; deterministic UV+time luma grain","crt_scanlines":"0..1 default0; horizontal scanline modulation","sharpen":"0..1 default0; 5-tap Contrast-Adaptive Sharpening (CAS-lite)","dither":"bool defaultfalse; 8-bit IGN triangular-PDF sRGB debanding","lut_preset":"none|cinematic_warm|cool_noir|vibrant_arcade|golden_hour|crisp_daylight default none; built-in procedural 16^3 sRGB colour-grading LUT preset (mutually exclusive with post.lut)","lut":"optional {texture:sha256 texture asset of an N*N by N PNG strip,size:16|32,filter:nearest|linear default nearest,blend_to:optional sha256 texture of a second strip,blend:0..1 default0 and needs blend_to,blend_mode:dither|mix default dither}; the strip texel for sRGB channel indices (r,g,b) is x=b*N+r,y=g with row0 at the top; applied after tone mapping on each view's display image; dither picks one strip per internal pixel by a 4x4 Bayer threshold with blend quantized to 1/16, so a palette both strips map into is preserved; mix interpolates; both textures are declared references even while dormant"},"views":"up to4 {id:ASCII identifier,size:[16..2048,16..2048],camera:{target,yaw,pitch,distance,ortho_height,projection,fov_y,near,far},rect:normalized xywh drawn over the composed surface,pixel_rect:[x,y,w,h] integer internal pixels composited before upscaling (needs pixel, w and h equal size, inside min_internal), exactly one of rect and pixel_rect,order:+/-1024 default0,opacity:0..1 default1}","pixel":"optional pixel mode {pixel_world_size:0.0001..100 metres per internal pixel required,min_internal:[64..1024,64..1024] required,max_internal:[64..1024,64..1024] required and at least min_internal,fallback:letterbox|sharp_bilinear default letterbox,backdrop:sRGB float3 0..1 default[0,0,0],overscan:integer 0..4 default1,snap_camera:bool defaulttrue,subpixel_compensation:bool defaulttrue and requires snap_camera and overscan>=1,outlines:{enabled:false,depth_threshold:0..100 default0.6,depth_slope:0..1 default0.0067,normal_threshold:0..2 default0.6,kernel:cross|square default cross}}; integer scale k, internal size and origin are device state reported by the renderer, not saved. Requires post.fxaa false"},
        "limits":{"additional_view_pixels":MAX_RENDER_VIEW_PIXELS,"additional_views":MAX_RENDER_VIEWS,"feedback":false}
    }), |value, path| {
        RenderPipeline::parse_value_ref(value).err().map(|message| Diagnostic::new("invalid_render_pipeline",path,message)).into_iter().collect()
    }).expect("unique render pipeline contract");
    // A LUT used only at night is still a dependency: validation and export list both strips.
    let lut = |field| {
        [
            AssetPathSegment::optional_field("post"),
            AssetPathSegment::optional_field("lut"),
            field,
        ]
    };
    registry
        .register_component_asset_references(
            "engine.render_pipeline@1",
            vec![
                AssetReferenceDeclaration::new(
                    AssetKind::MaterialProgram,
                    [
                        AssetPathSegment::optional_field("post"),
                        AssetPathSegment::optional_field("effects"),
                        AssetPathSegment::array_items(MAX_POST_EFFECTS as u32),
                        AssetPathSegment::field("program"),
                    ],
                ),
                AssetReferenceDeclaration::new(
                    AssetKind::Texture,
                    lut(AssetPathSegment::field("texture")),
                ),
                AssetReferenceDeclaration::new(
                    AssetKind::Texture,
                    lut(AssetPathSegment::optional_field("blend_to")),
                ),
            ],
        )
        .expect("render pipeline asset references");
}
