//! Pixel sprites in 3D (docs/pixel-presentation.md, "Pixel sprites in 3D"): a frame of
//! `w × h` atlas texels covers exactly `w × h` internal pixels at any camera residual,
//! cutout sprites occlude and outline like opaque geometry, `depth: pivot` keeps a
//! sprite wholly in front of or behind a prop, and picking uses the drawn rectangle.
//! Every expectation derives from the atlas bytes and the scene, never from a stored
//! hash. The atlas is `test-assets/pixel-art/sprites/sprites.png`
//! (`make_sprites.py` lays out the four frames used here).
use crate::images::{Image, blocks_uniform};
use crate::{Assertion, Case, Ctx};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

const ATLAS: &[u8] = include_bytes!("../../../../../test-assets/pixel-art/sprites/sprites.png");
const ATLAS_SIZE: f64 = 64.;

/// Metres per internal pixel and the fit's scale, as in the snap cases.
const S: f64 = 0.0260417;
const K: u32 = 4;
const SURFACE: [u32; 2] = [1080, 1920];

type Rgb = [u8; 3];
const CLEAR: Rgb = [0, 0, 0];
const MAGENTA: Rgb = [255, 0, 255];
const GREEN: Rgb = [0, 255, 0];
const OUTLINE: Rgb = [255, 255, 0];
/// The atlas is sRGB bytes through an sRGB target; allow rounding in the round trip.
const TOLERANCE: u8 = 2;

/// An atlas frame: `[x, y, width, height]` in texels from the top left.
type Frame = [u32; 4];
const A: Frame = [0, 0, 16, 24];
const B: Frame = [16, 0, 15, 23];
const C: Frame = [32, 0, 16, 24];
const D: Frame = [0, 32, 16, 24];

fn id(index: usize) -> String {
    format!("e9100000-0000-4000-8000-{:012}", index + 1)
}
fn texture_id() -> String {
    format!("{:x}", Sha256::digest(ATLAS))
}
fn uv_rect(frame: Frame) -> Value {
    let [x, y, w, h] = frame.map(f64::from);
    json!([
        x / ATLAS_SIZE,
        y / ATLAS_SIZE,
        (x + w) / ATLAS_SIZE,
        (y + h) / ATLAS_SIZE
    ])
}
fn linear(byte: u8) -> f64 {
    let c = f64::from(byte) / 255.;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}
fn transform(at: [f64; 3], rotation: [f64; 4], scale: [f64; 3]) -> Value {
    json!({"translation": at, "rotation": rotation, "scale": scale})
}
fn entity(index: usize, components: Value) -> (String, Value) {
    (
        id(index),
        json!({"label": format!("Pixel sprite {index}"), "parent": null, "components": components}),
    )
}
/// A sprite showing `frame`; `fields` adds the pixel-sprite fields and other overrides.
fn sprite(
    index: usize,
    frame: Frame,
    at: [f64; 3],
    rotation: [f64; 4],
    fields: Value,
) -> (String, Value) {
    let mut component = json!({"texture": texture_id(), "uv_rect": uv_rect(frame),
        "size": [f64::from(frame[2]) * S, f64::from(frame[3]) * S], "filter": "nearest"});
    for (key, value) in fields.as_object().expect("sprite fields are an object") {
        component[key] = value.clone();
    }
    entity(
        index,
        json!({"engine.transform3d@1": transform(at, rotation, [1., 1., 1.]),
            "engine.sprite@1": component}),
    )
}
/// The pixel-sprite fields of the exactness cases.
fn pixel_fields() -> Value {
    json!({"orientation": "camera_plane", "pixel_scale": true, "alpha": "cutout"})
}
/// A face-on, unlit box (the occluding prop).
fn wall(index: usize, centre: [f64; 3], scale: [f64; 3], colour: Rgb) -> (String, Value) {
    entity(
        index,
        json!({"engine.transform3d@1": transform(centre, [0., 0., 0., 1.], scale),
            "engine.shape@1": {"kind": "box", "color": colour.map(|c| f64::from(c) / 255.)},
            "engine.material@1": {"color": colour.map(linear), "roughness": 0.9,
                "metallic": 0, "shading": "unlit"}}),
    )
}
fn pipeline(compensate: bool, outlines: bool) -> (String, Value) {
    let mut pixel = json!({"pixel_world_size": S, "min_internal": [240, 480],
        "max_internal": [420, 760], "fallback": "letterbox", "backdrop": [0.055, 0.043, 0.086],
        "overscan": 1, "snap_camera": true, "subpixel_compensation": compensate});
    if outlines {
        pixel["outlines"] = json!({"enabled": true, "kernel": "square", "depth_threshold": 0.05,
            "depth_slope": 0, "normal_threshold": 0.3});
    }
    entity(
        99,
        json!({"engine.transform3d@1": transform([0., 0., 0.], [0., 0., 0., 1.], [1., 1., 1.]),
            "engine.render_pipeline@1": {"hdr": "off",
                "post": {"tone_mapping": "none", "exposure": 1, "fxaa": false},
                "environment": {"light_direction": [0, 0, 1], "light_color": [0, 0, 0],
                    "ambient": [0, 0, 0], "fog_density": 0, "shadows": false, "exposure": 1,
                    "clear_color": [0, 0, 0]},
                "pixel": pixel, "views": []}}),
    )
}
fn scene(entities: Vec<(String, Value)>) -> Value {
    let map: serde_json::Map<String, Value> = entities.into_iter().collect();
    json!({"schema_version": 1, "id": "e9100000-0000-4000-8000-000000000000",
        "label": "Pixel sprite fixture", "entities": map})
}
/// An orthographic camera looking along -z whose target sits at lattice coordinates
/// `(a, b)` (right and up are +x and +y at yaw and pitch 0).
fn camera(a: f64, b: f64) -> Value {
    json!({"projection": "orthographic", "target": [a * S, b * S, 0], "yaw": 0, "pitch": 0,
        "distance": 30, "ortho_height": 12.5, "fov_y": 0.8, "near": 0.05, "far": 100})
}

fn image(frame: engine_render::CapturedFrame) -> Image {
    Image {
        width: frame.width,
        height: frame.height,
        rgba: frame.rgba,
    }
}
/// Draw the scene in `ctx`; the composed surface and the internal image.
fn draw(ctx: &mut Ctx) -> Result<(Image, Image), String> {
    ctx.prepare_and_draw()?;
    Ok((
        image(ctx.renderer.capture_rgba()?),
        image(ctx.renderer.capture_internal_rgba()?),
    ))
}
fn close(a: Rgb, b: Rgb) -> bool {
    a.iter().zip(b).all(|(p, q)| p.abs_diff(q) <= TOLERANCE)
}
/// The atlas, decoded.
fn atlas() -> image::RgbaImage {
    image::load_from_memory(ATLAS)
        .expect("the atlas is a PNG")
        .to_rgba8()
}
/// Bounding box `[x0, y0, x1, y1]` (inclusive) and count of the pixels matching `wanted`.
fn find(image: &Image, wanted: impl Fn(Rgb) -> bool) -> (Option<[u32; 4]>, usize) {
    let (mut bounds, mut count): (Option<[u32; 4]>, usize) = (None, 0);
    for y in 0..image.height {
        for x in 0..image.width {
            if wanted(image.rgb(x, y)) {
                count += 1;
                bounds = Some(bounds.map_or([x, y, x, y], |b| {
                    [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]
                }));
            }
        }
    }
    (bounds, count)
}
fn verdict(name: &str, failures: Vec<String>, detail: String) -> Assertion {
    let passed = failures.is_empty();
    Assertion::check(
        name,
        passed,
        if passed {
            detail
        } else {
            failures
                .iter()
                .take(4)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        },
    )
}

fn case(name: &str, scene: Value, run: fn(&mut Ctx) -> Result<Vec<Assertion>, String>) -> Case {
    Case {
        name: format!("pixel_sprites/{name}"),
        surface: SURFACE,
        scene,
        run,
    }
}
pub fn cases() -> Vec<Case> {
    vec![
        case("exact_16x24", exact_scene(A), |ctx| exact(ctx, A)),
        case("exact_15x23", exact_scene(B), |ctx| exact(ctx, B)),
        case(
            "occlusion_pivot",
            occlusion_scene(0.0, "pivot", false),
            occlusion_pivot,
        ),
        case("cutout_outline", outline_scene(true), cutout_outline),
        case("pick_rect", pick_scene(), pick_rect),
        case("default_unchanged", default_scene(false), default_unchanged),
    ]
}

// ---- exact_16x24 and exact_15x23 -----------------------------------------------------

/// The pivot is a fraction of a texel off the lattice on both axes, so the corner snap
/// has work to do at every camera position.
const PIVOT: [f64; 3] = [0.37 * S, -0.61 * S, 0.];
fn exact_scene(frame: Frame) -> Value {
    exact_scene_at(frame, PIVOT)
}
fn exact_scene_at(frame: Frame, pivot: [f64; 3]) -> Value {
    scene(vec![
        sprite(0, frame, pivot, [0., 0., 0., 1.], pixel_fields()),
        pipeline(false, false),
    ])
}
const SWEEP: usize = 11;
const SWEEP_STEP: f64 = 0.1;
/// A pan of 0.1 texel per step over one texel on both axes, as an 11 × 11 sweep. The
/// start is off the rounding ties of the camera snap.
const SWEEP_START: f64 = 0.05;
/// The frame's internal image: exactly `w × h` pixels in a `w × h` box, every texel
/// where the atlas has it. Returns the box's top left.
fn check_frame(
    internal: &Image,
    atlas: &image::RgbaImage,
    frame: Frame,
) -> Result<[u32; 2], String> {
    let [fx, fy, fw, fh] = frame;
    let (bounds, count) = find(internal, |c| c != CLEAR);
    let Some([x0, y0, x1, y1]) = bounds else {
        return Err("the sprite is not drawn".into());
    };
    if count != (fw * fh) as usize || x1 - x0 + 1 != fw || y1 - y0 + 1 != fh {
        return Err(format!(
            "{count} sprite pixels in a {}x{} box, expected {}x{}",
            x1 - x0 + 1,
            y1 - y0 + 1,
            fw,
            fh
        ));
    }
    for y in 0..fh {
        for x in 0..fw {
            let want = atlas.get_pixel(fx + x, fy + y).0;
            if !close(internal.rgb(x0 + x, y0 + y), [want[0], want[1], want[2]]) {
                return Err(format!(
                    "texel ({x},{y}) is {:?}, atlas has {want:?}",
                    internal.rgb(x0 + x, y0 + y)
                ));
            }
        }
    }
    Ok([x0, y0])
}
/// The drawn rectangle's world corners, in lattice units (metres / S).
fn drawn_corners(ctx: &Ctx) -> Result<[f64; 4], String> {
    let bounds: Value = serde_json::from_str(
        &ctx.renderer
            .entity_bounds_json(&ctx.entities(), &id(0))
            .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let at = |end: &str, axis: usize| bounds[end][axis].as_f64().ok_or("no bounds");
    Ok([
        at("min", 0)? / S,
        at("min", 1)? / S,
        at("max", 0)? / S,
        at("max", 1)? / S,
    ])
}

fn exact(ctx: &mut Ctx, frame: Frame) -> Result<Vec<Assertion>, String> {
    ctx.import_texture("sprites", ATLAS)?;
    let atlas = atlas();
    let [_, _, fw, fh] = frame;
    // The contact sheet: each camera position's frame with a one-pixel margin.
    let (cell_w, cell_h) = (fw + 2, fh + 2);
    let mut sheet = Image {
        width: cell_w * SWEEP as u32,
        height: cell_h * SWEEP as u32,
        rgba: vec![0; (cell_w * cell_h) as usize * SWEEP * SWEEP * 4],
    };
    let (mut failures, mut block_failures, mut draws) = (Vec::new(), Vec::new(), 0);
    let mut residuals = BTreeSet::new();
    for column in 0..SWEEP {
        for row in 0..SWEEP {
            let value = camera(
                SWEEP_START + SWEEP_STEP * column as f64,
                SWEEP_START + SWEEP_STEP * row as f64,
            );
            ctx.set_camera(&format!("sweep{column:02}{row:02}"), &value)?;
            let (composed, internal) = draw(ctx)?;
            draws += 1;
            residuals.insert(ctx.capabilities()["pixel"]["residual"].to_string());
            let label = format!("({column},{row})");
            let [x0, y0] = match check_frame(&internal, &atlas, frame) {
                Ok(origin) => origin,
                Err(message) => {
                    failures.push(format!("{label}: {message}"));
                    continue;
                }
            };
            if let Err(message) = blocks_uniform(&composed, [0, 0], K) {
                block_failures.push(format!("{label}: {message}"));
            }
            for y in 0..cell_h {
                for x in 0..cell_w {
                    let (sx, sy) = ((x0 + x).checked_sub(1), (y0 + y).checked_sub(1));
                    if let (Some(sx), Some(sy)) = (sx, sy)
                        && sx < internal.width
                        && sy < internal.height
                    {
                        let at = ((row as u32 * cell_h + y) * sheet.width
                            + column as u32 * cell_w
                            + x) as usize
                            * 4;
                        sheet.rgba[at..at + 3].copy_from_slice(&internal.rgb(sx, sy));
                        sheet.rgba[at + 3] = 255;
                    }
                }
            }
            if (column, row) == (0, 0) || (column, row) == (SWEEP - 1, SWEEP - 1) {
                ctx.capture(&label)?;
            }
        }
    }
    ctx.save_png("sheet", &sheet)?;
    // The pivot sweeps a whole texel in 0.1 steps under a fixed camera, through the
    // exact-tie offsets of both frame parities: the drawn corners stay on the lattice
    // and the frame stays exact.
    ctx.set_camera("pivot-sweep", &camera(0.3, 0.2))?;
    let (mut pivot_failures, mut lattice_failures, mut moved) = (Vec::new(), Vec::new(), 0);
    let mut origins = BTreeSet::new();
    for column in 0..SWEEP {
        for row in 0..SWEEP {
            let pivot = [
                SWEEP_STEP * column as f64 * S,
                SWEEP_STEP * row as f64 * S,
                0.,
            ];
            ctx.set_scene(
                &format!("pivot{column:02}{row:02}"),
                &exact_scene_at(frame, pivot),
            )?;
            let (_, internal) = draw(ctx)?;
            draws += 1;
            let label = format!("pivot ({column},{row})");
            match check_frame(&internal, &atlas, frame) {
                Ok(origin) => {
                    origins.insert(origin);
                    moved += 1;
                }
                Err(message) => pivot_failures.push(format!("{label}: {message}")),
            }
            let corners = drawn_corners(ctx)?;
            let off = corners
                .iter()
                .map(|v| (v - v.round()).abs())
                .fold(0., f64::max);
            let extent_off = (corners[2] - corners[0] - f64::from(fw))
                .abs()
                .max((corners[3] - corners[1] - f64::from(fh)).abs());
            if off > 1e-3 || extent_off > 1e-3 {
                lattice_failures.push(format!(
                    "{label}: corners {corners:?} are off the lattice by {off}"
                ));
            }
        }
    }
    let receipt = ctx.capabilities()["pixel_sprites"].clone();
    ctx.record("pixel_sprites", receipt.clone());
    Ok(vec![
        verdict(
            "the frame covers exactly its internal pixels with its texels in order",
            failures,
            format!(
                "{draws} camera and pivot positions, {fw}x{fh} = {} pixels each",
                fw * fh
            ),
        ),
        verdict(
            "the composed image keeps whole k-pixel blocks",
            block_failures,
            format!("{} composed images", SWEEP * SWEEP),
        ),
        verdict(
            "the frame stays exact as the pivot sweeps a texel, through the tie offsets",
            pivot_failures,
            format!(
                "{moved} pivot positions at {} distinct screen positions",
                origins.len()
            ),
        ),
        verdict(
            "the drawn rectangle's corners are on the lattice and its size is the frame's",
            lattice_failures,
            format!("{} pivot positions", SWEEP * SWEEP),
        ),
        Assertion::check(
            "the sweep covers more than one residual",
            residuals.len() > 20,
            format!("{} distinct residual receipts", residuals.len()),
        ),
        Assertion::check(
            "the receipt counts one snapped camera-plane cutout pixel sprite",
            receipt["sprites"] == 1
                && receipt["camera_plane"] == 1
                && receipt["cutout"] == 1
                && receipt["pixel_scale"] == "active"
                && receipt["snapped"] == 1,
            receipt.to_string(),
        ),
    ])
}

// ---- occlusion_pivot -----------------------------------------------------------------

const TILT: f64 = 0.6;
fn about_y(angle: f64) -> [f64; 4] {
    [0., (angle / 2.).sin(), 0., (angle / 2.).cos()]
}
/// A sprite at `z` and a green wall whose front face is the plane z = 0: with
/// `tilt` the sprite is turned about Y, so its fragments span depths on both sides of
/// the face; without it (`camera_plane`) the quad has one depth. `wall_z` places the
/// wall's front face (none when `None`).
fn occlusion_entities(z: f64, depth: &str, tilt: bool, wall_z: Option<f64>) -> Value {
    let mut fields = json!({"pixel_scale": true, "alpha": "cutout", "depth": depth});
    let rotation = if tilt {
        about_y(TILT)
    } else {
        fields["orientation"] = json!("camera_plane");
        [0., 0., 0., 1.]
    };
    let mut entities = vec![sprite(0, D, [0., 0., z], rotation, fields)];
    if let Some(front) = wall_z {
        entities.push(wall(1, [0., 0., front - 0.5], [3., 3., 1.], GREEN));
    }
    entities.push(pipeline(false, false));
    scene(entities)
}
fn occlusion_scene(z: f64, depth: &str, tilt: bool) -> Value {
    occlusion_entities(z, depth, tilt, None)
}
fn magenta_pixels(ctx: &mut Ctx, label: &str, scene: &Value) -> Result<usize, String> {
    ctx.set_scene(label, scene)?;
    let (_, internal) = draw(ctx)?;
    Ok(find(&internal, |c| close(c, MAGENTA)).1)
}
fn occlusion_pivot(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    ctx.import_texture("sprites", ATLAS)?;
    ctx.set_camera("face_on", &camera(0., 0.))?;
    let mut assertions = Vec::new();
    // A camera-plane quad has one depth: a wall behind it leaves all 16 x 24 texels, a
    // wall in front hides all of them.
    let alone = magenta_pixels(
        ctx,
        "plane:alone",
        &occlusion_entities(0., "pivot", false, None),
    )?;
    let behind = magenta_pixels(
        ctx,
        "plane:behind",
        &occlusion_entities(0., "pivot", false, Some(-0.5)),
    )?;
    let front = magenta_pixels(
        ctx,
        "plane:front",
        &occlusion_entities(0., "pivot", false, Some(0.5)),
    )?;
    assertions.push(Assertion::check(
        "a camera-plane sprite is wholly visible before a wall behind it and hidden by one in front",
        (alone, behind, front) == (384, 384, 0),
        format!("alone {alone}, wall behind {behind}, wall in front {front} (384 = 16 x 24)"),
    ));
    // A quad turned about Y spans depths on both sides of the wall's face at z = 0.
    // Its pivot is just in front (+0.05) or just behind (-0.05) that face.
    let mut table = serde_json::Map::new();
    let mut failures = Vec::new();
    for (side, z) in [("front", 0.05), ("behind", -0.05)] {
        let control = magenta_pixels(
            ctx,
            &format!("tilt:{side}:alone"),
            &occlusion_entities(z, "pivot", true, None),
        )?;
        let quad = magenta_pixels(
            ctx,
            &format!("tilt:{side}:quad"),
            &occlusion_entities(z, "quad", true, Some(0.)),
        )?;
        let pivot = magenta_pixels(
            ctx,
            &format!("tilt:{side}:pivot"),
            &occlusion_entities(z, "pivot", true, Some(0.)),
        )?;
        table.insert(
            side.into(),
            json!({"control": control, "quad": quad, "pivot": pivot}),
        );
        if control < 200 || quad == 0 || quad >= control {
            failures.push(format!(
                "{side}: quad depth shows {quad} of {control} pixels, not a partial sprite"
            ));
        }
        let want = if side == "front" { control } else { 0 };
        if pivot != want {
            failures.push(format!(
                "{side}: pivot depth shows {pivot} pixels, expected {want}"
            ));
        }
    }
    ctx.record("tilt_counts", Value::Object(table.clone()));
    assertions.push(verdict(
        "a tilted sprite is partly hidden with quad depth and wholly in front of or behind the wall with pivot depth",
        failures,
        Value::Object(table).to_string(),
    ));
    ctx.set_scene(
        "tilt:capture:quad",
        &occlusion_entities(0.05, "quad", true, Some(0.)),
    )?;
    draw(ctx)?;
    ctx.capture("quad")?;
    ctx.set_scene(
        "tilt:capture:pivot",
        &occlusion_entities(0.05, "pivot", true, Some(0.)),
    )?;
    draw(ctx)?;
    ctx.capture("pivot")?;
    Ok(assertions)
}

// ---- cutout_outline ------------------------------------------------------------------

fn outline_scene(ids: bool) -> Value {
    let mut fields = pixel_fields();
    fields["outline_ids"] = json!(ids);
    let (id_, mut value) = sprite(0, C, [0., 0., 0.], [0., 0., 0., 1.], fields);
    value["components"]["engine.material@1"] = json!({"color": [1, 1, 1], "roughness": 1,
        "metallic": 0, "shading": "unlit",
        "outline": {"color": OUTLINE.map(linear), "width": 1}});
    scene(vec![(id_, value), pipeline(false, true)])
}
fn cutout_outline(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    ctx.import_texture("sprites", ATLAS)?;
    ctx.set_camera("outline", &camera(0.3, 0.2))?;
    let atlas = atlas();
    let [fx, fy, fw, fh] = C;
    let mut frames = Vec::new();
    for (label, ids) in [("on", true), ("off", false)] {
        ctx.set_scene(label, &outline_scene(ids))?;
        let (_, internal) = draw(ctx)?;
        ctx.capture(label)?;
        frames.push(internal);
    }
    let (on, off) = (&frames[0], &frames[1]);
    // The opaque texels of the frame, found in the id-less image.
    let (inner, opaque) = find(off, |c| c != CLEAR);
    let Some([x0, y0, x1, y1]) = inner else {
        return Err("the cutout sprite is not drawn".into());
    };
    let alpha_texels = (1..fh - 1)
        .flat_map(|y| (1..fw - 1).map(move |x| (x, y)))
        .filter(|(x, y)| atlas.get_pixel(fx + x, fy + y).0[3] == 255)
        .count();
    let mut failures = Vec::new();
    if opaque != alpha_texels || (x1 - x0 + 1, y1 - y0 + 1) != (fw - 2, fh - 2) {
        failures.push(format!(
            "the opaque part is {opaque} pixels in {}x{}, the alpha mask has {alpha_texels} in {}x{}",
            x1 - x0 + 1,
            y1 - y0 + 1,
            fw - 2,
            fh - 2
        ));
    }
    // The CPU edge mask: the square-kernel dilation of the alpha mask, minus the mask.
    let mask = |x: i64, y: i64| {
        (x0 as i64..=x1 as i64).contains(&x) && (y0 as i64..=y1 as i64).contains(&y)
    };
    let mut expected = BTreeSet::new();
    for y in 0..on.height as i64 {
        for x in 0..on.width as i64 {
            let ring = !mask(x, y) && (-1..=1).any(|dy| (-1..=1).any(|dx| mask(x + dx, y + dy)));
            if ring {
                expected.insert((x as u32, y as u32));
            }
        }
    }
    let mut drawn = BTreeSet::new();
    for y in 0..on.height {
        for x in 0..on.width {
            if close(on.rgb(x, y), OUTLINE) {
                drawn.insert((x, y));
            }
        }
    }
    if drawn != expected {
        failures.push(format!(
            "the outline has {} pixels, the CPU edge mask of the alpha has {}",
            drawn.len(),
            expected.len()
        ));
    }
    let mut assertions = vec![verdict(
        "a cutout sprite's outline matches the edge mask of its alpha",
        failures,
        format!("{} outline pixels around {opaque} opaque ones", drawn.len()),
    )];
    let leaked = find(off, |c| close(c, OUTLINE)).1;
    let differing = (0..on.height)
        .flat_map(|y| (0..on.width).map(move |x| (x, y)))
        .filter(|p| on.rgb(p.0, p.1) != off.rgb(p.0, p.1) && !expected.contains(p))
        .count();
    assertions.push(Assertion::check(
        "outline_ids false draws no outline and changes nothing else",
        leaked == 0 && differing == 0,
        format!("{leaked} outline pixels, {differing} pixels differ outside the ring"),
    ));
    Ok(assertions)
}

// ---- pick_rect -----------------------------------------------------------------------

fn pick_scene() -> Value {
    scene(vec![
        sprite(0, D, PIVOT, [0., 0., 0., 1.], pixel_fields()),
        pipeline(true, false),
    ])
}
const PICK_BASE: [f64; 2] = [3., -2.];
const RESIDUALS: [f64; 3] = [-0.4, 0., 0.4];
fn pick_rect(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    ctx.import_texture("sprites", ATLAS)?;
    let target = id(0);
    let entities = ctx.entities();
    let (mut failures, mut probes) = (Vec::new(), 0);
    for rx in RESIDUALS {
        for ry in RESIDUALS {
            ctx.set_camera(
                &format!("pick{rx}_{ry}"),
                &camera(PICK_BASE[0] + rx, PICK_BASE[1] + ry),
            )?;
            // The sprite sits at the origin: the camera moves it across the surface.
            let (composed, _) = draw(ctx)?;
            let (bounds, count) = find(&composed, |c| close(c, MAGENTA));
            let Some([x0, y0, x1, y1]) = bounds else {
                failures.push(format!("({rx},{ry}): the sprite is not displayed"));
                continue;
            };
            let _ = count;
            let half = K / 2;
            // Texel centres: the centre, the four inner corner texels and the four
            // texels just outside the rectangle's edges.
            let (cx, cy) = ((x0 + x1) / 2, (y0 + y1) / 2);
            let inside = [
                (cx, cy),
                (x0 + half, y0 + half),
                (x1 - half, y0 + half),
                (x0 + half, y1 - half),
                (x1 - half, y1 - half),
            ];
            let outside = [
                (x0.saturating_sub(half + 1), cy),
                (x1 + half + 1, cy),
                (cx, y0.saturating_sub(half + 1)),
                (cx, y1 + half + 1),
            ];
            for (points, expect_hit) in [(&inside[..], true), (&outside[..], false)] {
                for &(x, y) in points {
                    probes += 1;
                    let (nx, ny) = (
                        (x as f32 + 0.5) / SURFACE[0] as f32,
                        (y as f32 + 0.5) / SURFACE[1] as f32,
                    );
                    let picked = ctx.renderer.pick(&entities, nx, ny);
                    if (picked == target) != expect_hit {
                        failures.push(format!(
                            "residual ({rx},{ry}) pixel ({x},{y}): picked '{picked}', hit expected {expect_hit}"
                        ));
                    }
                }
            }
        }
    }
    Ok(vec![verdict(
        "the drawn rectangle picks at its centre and four inner corner texels and not just outside",
        failures,
        format!("9 residuals, {probes} picks"),
    )])
}

// ---- default_unchanged ---------------------------------------------------------------

/// A blend sprite with no pixel field (`explicit` spells every default out).
fn default_scene(explicit: bool) -> Value {
    let fields = if explicit {
        json!({"orientation": "xy", "pixel_scale": false, "depth": "quad", "alpha": "blend",
            "outline_ids": true})
    } else {
        json!({})
    };
    scene(vec![
        sprite(0, D, PIVOT, [0., 0., 0., 1.], fields),
        pipeline(false, false),
    ])
}
fn default_unchanged(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    ctx.import_texture("sprites", ATLAS)?;
    ctx.set_camera("default", &camera(0.3, 0.7))?;
    let (_, plain) = draw(ctx)?;
    ctx.capture("")?;
    let receipt = ctx.capabilities()["pixel_sprites"].clone();
    ctx.set_scene("explicit", &default_scene(true))?;
    let (_, explicit) = draw(ctx)?;
    let (bounds, count) = find(&plain, |c| close(c, MAGENTA));
    // An unsnapped XY sprite at its authored size: 16 x 24 texels of 1/32 of a metre,
    // at an arbitrary sub-pixel position.
    let covered = bounds.map(|b| (b[2] - b[0] + 1, b[3] - b[1] + 1));
    Ok(vec![
        Assertion::check(
            "a sprite with every default spelled out draws the same pixels",
            plain.rgba == explicit.rgba,
            "default and explicit-default scenes".to_string(),
        ),
        Assertion::check(
            "default sprites are not pixel sprites",
            receipt["sprites"] == 0
                && receipt["snapped"] == 0
                && receipt["pixel_scale"] == "inactive",
            receipt.to_string(),
        ),
        Assertion::check(
            "the blend sprite still draws at its authored size",
            count > 300
                && covered.is_some_and(|(w, h)| (15..=17).contains(&w) && (23..=25).contains(&h)),
            format!("{count} magenta pixels in {covered:?}"),
        ),
    ])
}
