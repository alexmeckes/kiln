//! Integer fit, overscanned internal targets, the nearest ×k compose, letterbox and
//! sharp-bilinear fallbacks, and pixel views. Scenes are primitives only: boxes and
//! spheres with flat `engine.material@1` colours, an orthographic camera, `hdr: off`
//! and `fxaa: false`. The contract's table is shared data:
//! `test-assets/pixel-art/fit/fit-table.json`.
use crate::images::{Image, bars_equal, blocks_uniform, colour_set, max_delta, mix_rgb};
use crate::{Assertion, Case, Ctx};
use serde_json::{Value, json};

const TABLE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../test-assets/pixel-art/fit/fit-table.json"
));
const PIXEL_WORLD_SIZE: f64 = 0.0260417;
/// `[0.055, 0.043, 0.086]` as sRGB bytes.
const BACKDROP: [u8; 3] = [14, 11, 22];
const MIB: u64 = 1024 * 1024;
/// The `rect` views' normalized rectangle: x 270..540, y 0..240 at 540×960.
const RECT_VIEW: [f64; 4] = [0.5, 0.0, 0.5, 0.25];
/// A blend's rounding: the hardware encodes the linear mix to 8 bits.
const MIX_TOLERANCE: u8 = 2;
/// How far apart linear-light and encoded-space mixes must be somewhere in the view for
/// the case to tell them apart.
const MIX_DISCRIMINATION: u8 = 8;

fn table_row(surface: [u32; 2]) -> Value {
    let table: Value = serde_json::from_str(TABLE).expect("fit table is JSON");
    table["rows"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["surface"] == json!(surface)))
        .cloned()
        .unwrap_or_else(|| panic!("no fit table row for {surface:?}"))
}

/// The table's settings block with `edit` applied.
fn pixel_block(edit: Value) -> Value {
    let mut block =
        serde_json::from_str::<Value>(TABLE).expect("fit table is JSON")["settings"].clone();
    for (key, value) in edit.as_object().expect("overrides are an object") {
        block[key] = value.clone();
    }
    block
}

fn entity(
    index: u32,
    label: &str,
    kind: &str,
    at: [f64; 3],
    scale: [f64; 3],
    colour: [f64; 3],
) -> (String, Value) {
    // A turn about Y so box faces are not all parallel to the view plane.
    let rotation = if kind == "box" && index.is_multiple_of(2) {
        [0., 0.2182, 0., 0.9759]
    } else {
        [0., 0., 0., 1.]
    };
    (
        format!("e6000000-0000-4000-8000-{index:012}"),
        json!({"label": label, "parent": null, "components": {
            "engine.transform3d@1": {"translation": at, "rotation": rotation, "scale": scale},
            "engine.shape@1": {"kind": kind, "color": colour},
            "engine.material@1": {"color": colour, "roughness": 0.9, "metallic": 0}
        }}),
    )
}

/// The primitives fixture: a wall, a ground slab, three boxes and two spheres seen
/// from the front, plus the render pipeline entity. Coordinates avoid multiples of
/// `pixel_world_size` so no edge sits on a texel boundary.
fn scene(pixel: Value, views: Value, extra: Vec<(String, Value)>) -> Value {
    let mut entities = serde_json::Map::new();
    let mut add = |(id, value): (String, Value)| {
        entities.insert(id, value);
    };
    add(entity(
        1,
        "Wall",
        "box",
        [0., 0., -6.],
        [40., 40., 1.],
        [0.12, 0.16, 0.30],
    ));
    add(entity(
        2,
        "Ground",
        "box",
        [0.13, -5.21, -2.],
        [9., 1.2, 4.],
        [0.25, 0.45, 0.20],
    ));
    add(entity(
        3,
        "Red box",
        "box",
        [-1.73, -3.07, 0.3],
        [1.6, 1.8, 1.5],
        [0.85, 0.25, 0.20],
    ));
    add(entity(
        4,
        "Yellow box",
        "box",
        [1.93, -3.41, 0.1],
        [1.3, 1.0, 1.3],
        [0.95, 0.80, 0.15],
    ));
    add(entity(
        5,
        "Cyan sphere",
        "sphere",
        [0.21, -0.93, 0.8],
        [2.1, 2.1, 2.1],
        [0.20, 0.65, 0.85],
    ));
    add(entity(
        6,
        "Violet sphere",
        "sphere",
        [-1.87, 2.13, 0.2],
        [1.4, 1.4, 1.4],
        [0.75, 0.35, 0.80],
    ));
    add(entity(
        7,
        "Orange box",
        "box",
        [1.61, 3.03, 0.5],
        [1.9, 1.1, 1.1],
        [0.90, 0.55, 0.20],
    ));
    for item in extra {
        add(item);
    }
    entities.insert(
        "e6000000-0000-4000-8000-000000000100".into(),
        json!({"label": "Render pipeline", "parent": null, "components": {
            "engine.transform3d@1": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
            "engine.render_pipeline@1": {
                "hdr": "off",
                "post": {"exposure": 1, "fxaa": false},
                "environment": {"light_direction": [-0.35, 0.55, 0.75], "light_color": [3.2, 3.0, 2.8],
                    "ambient": [0.45, 0.5, 0.6], "fog_density": 0, "shadows": false,
                    "clear_color": [0.02, 0.02, 0.04]},
                "pixel": pixel, "views": views
            }
        }}),
    );
    json!({"schema_version": 1, "id": "e6000000-0000-4000-8000-000000000000",
        "label": "Pixel presentation fit fixture", "entities": entities})
}
fn plain(edit: Value) -> Value {
    scene(pixel_block(edit), json!([]), vec![])
}
/// The plain scene with default HDR selection and bloom on.
fn hdr_bloom_scene() -> Value {
    let mut value = plain(json!({}));
    let pipeline = &mut value["entities"]["e6000000-0000-4000-8000-000000000100"]["components"]["engine.render_pipeline@1"];
    pipeline["hdr"] = json!("auto");
    pipeline["post"]["bloom"] =
        json!({"enabled": true, "strength": 0.3, "threshold": 0.6, "radius": 2});
    value
}

/// A mirror view (`placement` is its `pixel_rect` or `rect`): a red box covering the left half of a blue wall, its right edge on
/// the view's centre column. It sits at x = 100, outside the primary camera.
fn mirror_scene(placement: Value) -> Value {
    let wall = entity(
        20,
        "Mirror wall",
        "box",
        [100., 0., -3.],
        [20., 20., 1.],
        [0.10, 0.45, 0.95],
    );
    let mut subject = entity(
        21,
        "Mirror subject",
        "box",
        [98.5, 0., -1.],
        [3., 3., 1.],
        [0.90, 0.15, 0.20],
    );
    subject.1["components"]["engine.transform3d@1"]["rotation"] = json!([0, 0, 0, 1]);
    let mut view = json!({"id": "mirror", "size": [96, 96],
        "camera": {"projection": "orthographic", "target": [100, 0, 0], "yaw": 0, "pitch": 0,
            "distance": 10, "ortho_height": 2, "near": 0.05, "far": 100}});
    for (key, value) in placement.as_object().expect("placement is an object") {
        view[key] = value.clone();
    }
    let views = json!([view]);
    scene(pixel_block(json!({})), views, vec![wall, subject])
}

fn case(
    name: &str,
    surface: [u32; 2],
    scene: Value,
    run: fn(&mut Ctx) -> Result<Vec<Assertion>, String>,
) -> Case {
    Case {
        name: format!("fit/{name}"),
        surface,
        scene,
        run,
    }
}

pub fn cases() -> Vec<Case> {
    let base = plain(json!({}));
    vec![
        case("k4_1080x1920", [1080, 1920], base.clone(), k4_1080x1920),
        case("k2_540x960", [540, 960], base.clone(), k2_540x960),
        case("crop_1000x1800", [1000, 1800], base.clone(), crop_1000x1800),
        case(
            "clamped_1920x1080",
            [1920, 1080],
            base.clone(),
            clamped_1920x1080,
        ),
        case(
            "below_minimum_200x300",
            [200, 300],
            base.clone(),
            below_minimum_200x300,
        ),
        case(
            "sharp_clamped_1920x1080",
            [1920, 1080],
            plain(json!({"fallback": "sharp_bilinear"})),
            sharp_clamped_1920x1080,
        ),
        case(
            "sharp_odd_1921x1081",
            [1921, 1081],
            plain(json!({"fallback": "sharp_bilinear"})),
            sharp_odd_1921x1081,
        ),
        case(
            "pixel_view_1080x1920",
            [1080, 1920],
            mirror_scene(json!({"pixel_rect": [8, 8, 96, 96]})),
            pixel_view_1080x1920,
        ),
        case(
            "rect_view_540x960",
            [540, 960],
            mirror_scene(json!({"rect": RECT_VIEW})),
            rect_view_540x960,
        ),
        case(
            "rect_view_opacity_540x960",
            [540, 960],
            mirror_scene(json!({"rect": RECT_VIEW, "opacity": 0.5})),
            rect_view_opacity_540x960,
        ),
        case("overscan_0_1_4", [1080, 1920], base.clone(), overscan_0_1_4),
        case(
            "resize_k4_to_k2",
            [1080, 1920],
            base.clone(),
            resize_k4_to_k2,
        ),
        case(
            "hdr_bloom_1080x1920",
            [1080, 1920],
            hdr_bloom_scene(),
            hdr_bloom_1080x1920,
        ),
        case(
            "perspective_1080x1920",
            [1080, 1920],
            base,
            perspective_1080x1920,
        ),
    ]
}

/// What the fit must report. `scale` and `filter` are compared when present.
fn expected(k: u32, internal: [u32; 2], origin: [i32; 2], fit: &str) -> Value {
    json!({"k": k, "internal": internal, "origin": origin, "fit": fit, "overscan": 1})
}
fn from_table(surface: [u32; 2]) -> Value {
    let row = table_row(surface);
    let mut expect = expected(
        row["k"].as_u64().unwrap() as u32,
        [
            row["internal"][0].as_u64().unwrap() as u32,
            row["internal"][1].as_u64().unwrap() as u32,
        ],
        [
            row["origin"][0].as_i64().unwrap() as i32,
            row["origin"][1].as_i64().unwrap() as i32,
        ],
        row["fit"].as_str().unwrap(),
    );
    expect["filter"] = json!("nearest");
    expect
}

/// The receipt equals `expect` on every key `expect` names.
fn receipt_matches(ctx: &Ctx, expect: &Value) -> Assertion {
    let receipt = ctx.capabilities()["pixel"].clone();
    let wrong: Vec<String> = expect
        .as_object()
        .unwrap()
        .iter()
        .filter(|(key, want)| {
            if want.is_f64() {
                (receipt[key.as_str()].as_f64().unwrap_or(f64::NAN) - want.as_f64().unwrap()).abs()
                    > 1e-9
            } else {
                receipt[key.as_str()] != **want
            }
        })
        .map(|(key, want)| {
            format!(
                "{key}: expected {want}, receipt has {}",
                receipt[key.as_str()]
            )
        })
        .collect();
    Assertion::check(
        "receipt reports the fit",
        wrong.is_empty() && receipt["active"] == true,
        if wrong.is_empty() {
            receipt.to_string()
        } else {
            wrong.join("; ")
        },
    )
}
fn dimensions(ctx: &Ctx, image: &Image) -> Assertion {
    Assertion::check(
        "capture is the surface",
        [image.width, image.height] == ctx.surface,
        format!("{}x{}", image.width, image.height),
    )
}
fn real_picture(image: &Image) -> Assertion {
    let colours = colour_set(image).len();
    Assertion::check(
        "image shows the scene",
        colours >= 6,
        format!("{colours} colours"),
    )
}
/// Pixel mode allocates no full-surface composition target.
fn budget(ctx: &Ctx) -> Assertion {
    let bytes = ctx.capabilities()["pixel"]["target_bytes"]
        .as_u64()
        .unwrap_or(u64::MAX);
    let composition = u64::from(ctx.surface[0]) * u64::from(ctx.surface[1]) * 4;
    Assertion::check(
        "no full-surface composition target",
        bytes < composition.max(8 * MIB) && bytes < 8 * MIB,
        format!(
            "{bytes} bytes of targets, a {composition}-byte composition target would exceed them"
        ),
    )
}

/// Draw the case's own scene and run the checks every nearest ×k case shares.
fn standard(ctx: &mut Ctx, expect: &Value) -> Result<(Vec<Assertion>, Image), String> {
    ctx.record("expect", expect.clone());
    ctx.prepare_and_draw()?;
    let image = ctx.capture("")?;
    let origin = [
        expect["origin"][0].as_i64().unwrap() as i32,
        expect["origin"][1].as_i64().unwrap() as i32,
    ];
    let k = expect["k"].as_u64().unwrap() as u32;
    let assertions = vec![
        dimensions(ctx, &image),
        receipt_matches(ctx, expect),
        Assertion::from(
            "every k×k block is uniform",
            blocks_uniform(&image, origin, k).map(|n| format!("{n} blocks")),
        ),
        real_picture(&image),
        budget(ctx),
    ];
    Ok((assertions, image))
}

fn k4_1080x1920(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let mut expect = from_table([1080, 1920]);
    expect["ortho_height"] = json!(480. * PIXEL_WORLD_SIZE);
    let (mut assertions, _) = standard(ctx, &expect)?;
    assertions.push(composition_passes(ctx, 1));
    Ok(assertions)
}
/// Pixel mode composes in the pass that writes the surface, plus one for pixel views
/// and one for `rect` views when the configuration has them.
fn composition_passes(ctx: &Ctx, expected: u64) -> Assertion {
    let passes = ctx.capabilities()["render_pipeline"]["composition_pass_count"].as_u64();
    Assertion::check(
        "pixel mode composes straight to the surface",
        passes == Some(expected),
        format!("{passes:?} composition passes, expected {expected}"),
    )
}
fn k2_540x960(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let expect = expected(2, [270, 480], [0, 0], "integer");
    standard(ctx, &expect).map(|(assertions, _)| assertions)
}
/// 1000×1800: k = 3, 334×600; the `ceil` rounding crops one pixel on each side.
fn crop_1000x1800(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let expect = expected(3, [334, 600], [-1, 0], "integer");
    let (mut assertions, image) = standard(ctx, &expect)?;
    // The first and last columns are the cropped halves of texels 0 and 333: texel 0
    // shows two of its three pixels (columns 0-1), texel 1 spans columns 2-4 and
    // texel 333 shows columns 998-999.
    let edge = |x: u32, y: u32| image.rgb(x, y);
    assertions.push(Assertion::check(
        "a cropped block shows two of its three pixels",
        (0..image.height).all(|y| {
            edge(0, y) == edge(1, y)
                && edge(2, y) == edge(3, y)
                && edge(3, y) == edge(4, y)
                && edge(998, y) == edge(999, y)
        }),
        "columns 0-1, 2-4 and 998-999 are single texels",
    ));
    Ok(assertions)
}

fn bars(image: &Image, left: [u32; 4], right: [u32; 4]) -> Vec<Assertion> {
    vec![
        Assertion::from(
            "left bar is exactly the backdrop",
            bars_equal(image, left, BACKDROP).map(|()| format!("{left:?}")),
        ),
        Assertion::from(
            "right bar is exactly the backdrop",
            bars_equal(image, right, BACKDROP).map(|()| format!("{right:?}")),
        ),
    ]
}
/// 1920×1080 is the clamped row: 420×540 at k = 2, 540-pixel bars on both sides.
fn clamped_1920x1080(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let expect = from_table([1920, 1080]);
    let (mut assertions, image) = standard(ctx, &expect)?;
    assertions.extend(bars(&image, [0, 0, 540, 1080], [1380, 0, 540, 1080]));
    let inside = colour_set(&Image {
        width: 840,
        height: 1080,
        rgba: crop(&image, [540, 0, 840, 1080]),
    });
    assertions.push(Assertion::check(
        "the image inside the bars never uses the backdrop colour",
        !inside.contains(&BACKDROP) && inside.len() >= 6,
        format!("{} colours", inside.len()),
    ));
    Ok(assertions)
}
fn crop(image: &Image, rect: [u32; 4]) -> Vec<u8> {
    let mut rgba = Vec::new();
    for y in rect[1]..rect[1] + rect[3] {
        let start = (y as usize * image.width as usize + rect[0] as usize) * 4;
        rgba.extend_from_slice(&image.rgba[start..start + rect[2] as usize * 4]);
    }
    rgba
}

/// 200×300 is below `min_internal`: 240×480 shown at 0.625 and letterboxed, whatever
/// `fallback` says.
fn below_minimum_200x300(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let mut expect = expected(1, [240, 480], [25, 0], "below_minimum");
    expect["filter"] = json!("sharp_bilinear");
    expect["scale"] = json!([0.625, 0.625]);
    ctx.record("expect", expect.clone());
    ctx.prepare_and_draw()?;
    let image = ctx.capture("")?;
    let mut assertions = vec![
        dimensions(ctx, &image),
        receipt_matches(ctx, &expect),
        budget(ctx),
    ];
    assertions.extend(bars(&image, [0, 0, 25, 300], [175, 0, 25, 300]));
    let inside = colour_set(&Image {
        width: 150,
        height: 300,
        rgba: crop(&image, [25, 0, 150, 300]),
    });
    assertions.push(Assertion::check(
        "the scaled-down image fills the letterbox",
        !inside.contains(&BACKDROP) && inside.len() >= 6,
        format!("{} colours", inside.len()),
    ));
    Ok(assertions)
}

/// `fallback: sharp_bilinear` on the clamped surface scales by min(1920/420, 1080/540)
/// = 2, the integer scale, where the filter must reproduce the nearest image exactly.
fn sharp_clamped_1920x1080(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let mut expect = from_table([1920, 1080]);
    expect["filter"] = json!("sharp_bilinear");
    expect["scale"] = json!([2., 2.]);
    ctx.record("expect", expect.clone());
    ctx.prepare_and_draw()?;
    let sharp = ctx.capture("")?;
    let mut assertions = vec![dimensions(ctx, &sharp), receipt_matches(ctx, &expect)];
    assertions.extend(bars(&sharp, [0, 0, 540, 1080], [1380, 0, 540, 1080]));
    let letterbox = plain(json!({}));
    ctx.set_scene("letterbox", &letterbox)?;
    ctx.prepare_and_draw()?;
    let nearest = ctx.capture("letterbox")?;
    assertions.push(Assertion::check(
        "at an integer scale the filter reproduces the nearest image byte for byte",
        sharp.rgba == nearest.rgba,
        "sharp-bilinear equals letterbox",
    ));
    Ok(assertions)
}

/// 1921×1081 leaves 541 internal rows and a scale of 1081/541: blocks are no longer
/// uniform, the image stays centred and the bars stay exactly the backdrop.
fn sharp_odd_1921x1081(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let mut expect = expected(2, [420, 541], [540, 0], "clamped");
    expect["filter"] = json!("sharp_bilinear");
    expect["scale"] = json!([1081. / 541., 1081. / 541.]);
    ctx.record("expect", expect.clone());
    ctx.prepare_and_draw()?;
    let image = ctx.capture("")?;
    let mut assertions = vec![
        dimensions(ctx, &image),
        receipt_matches(ctx, &expect),
        budget(ctx),
    ];
    // The image spans x in [540.9, 1380.1): pixels 540 and 1380 centre outside it.
    assertions.extend(bars(&image, [0, 0, 541, 1081], [1380, 0, 541, 1081]));
    let inside = colour_set(&Image {
        width: 838,
        height: 1081,
        rgba: crop(&image, [542, 0, 838, 1081]),
    });
    assertions.push(Assertion::check(
        "the image fills the span between the bars",
        !inside.contains(&BACKDROP) && inside.len() >= 6,
        format!("{} colours", inside.len()),
    ));
    Ok(assertions)
}

/// The mirror's red box (R well above B) and blue wall (B well above R). The
/// primary scene around it is neither: its wall is a slate with B - R about 60.
fn view_red(c: [u8; 3]) -> bool {
    i32::from(c[0]) > i32::from(c[2]) + 40
}
fn view_blue(c: [u8; 3]) -> bool {
    i32::from(c[2]) > i32::from(c[0]) + 100
}
/// Every pixel of `rect` satisfies `test`.
fn region_is(image: &Image, rect: [u32; 4], test: fn([u8; 3]) -> bool) -> Result<String, String> {
    for y in rect[1]..rect[1] + rect[3] {
        for x in rect[0]..rect[0] + rect[2] {
            if !test(image.rgb(x, y)) {
                return Err(format!("pixel ({x}, {y}) is {:?}", image.rgb(x, y)));
            }
        }
    }
    Ok(format!("{rect:?}"))
}

/// A 96×96 view at `pixel_rect` [8, 8, 96, 96] is composited into the internal image:
/// its red half and blue half fill exact cells of the primary's k×k grid, so at
/// k = 4 the view covers surface pixels [32, 416) with the colour change at x = 224.
/// (Surfaces carry a view-dependent specular gradient, so the halves are told apart
/// by hue, not by one exact colour.)
fn pixel_view_1080x1920(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let expect = expected(4, [270, 480], [0, 0], "integer");
    let (mut assertions, image) = standard(ctx, &expect)?;
    assertions.push(Assertion::from(
        "red half fills its exact cells",
        region_is(&image, [32, 32, 192, 384], view_red),
    ));
    assertions.push(Assertion::from(
        "blue half fills its exact cells",
        region_is(&image, [224, 32, 192, 384], view_blue),
    ));
    assertions.push(composition_passes(ctx, 2));
    assertions.push(outside_untouched(ctx, &image, [32, 32, 384, 384])?);
    Ok(assertions)
}

/// The same pipeline drawn without the mirror view.
fn bare_frame(ctx: &mut Ctx) -> Result<Image, String> {
    ctx.set_scene("without_view", &plain(json!({})))?;
    ctx.prepare_and_draw()?;
    ctx.capture("without_view")
}
/// Every pixel outside `rect` matches the render without the view: the view changes
/// only its own cells.
fn outside_equal(image: &Image, bare: &Image, rect: [u32; 4]) -> Assertion {
    let inside = |x: u32, y: u32| {
        (rect[0]..rect[0] + rect[2]).contains(&x) && (rect[1]..rect[1] + rect[3]).contains(&y)
    };
    let differing = (0..image.height)
        .flat_map(|y| (0..image.width).map(move |x| (x, y)))
        .find(|&(x, y)| !inside(x, y) && image.rgb(x, y) != bare.rgb(x, y));
    Assertion::check(
        "pixels outside the view equal the render without it",
        differing.is_none(),
        differing.map_or_else(
            || format!("outside {rect:?}"),
            |(x, y)| format!("pixel ({x}, {y}) differs"),
        ),
    )
}
/// Draw the pipeline without the mirror view and require every pixel outside `rect`
/// to match `image`.
fn outside_untouched(ctx: &mut Ctx, image: &Image, rect: [u32; 4]) -> Result<Assertion, String> {
    let bare = bare_frame(ctx)?;
    Ok(outside_equal(image, &bare, rect))
}

/// A `rect` view keeps today's behaviour in pixel mode: it is drawn over the composed
/// surface at the normalized rectangle (here x 270..540, y 0..240), filtered, not
/// snapped to the pixel grid.
fn rect_view_540x960(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let expect = expected(2, [270, 480], [0, 0], "integer");
    ctx.record("expect", expect.clone());
    ctx.prepare_and_draw()?;
    let image = ctx.capture("")?;
    let mut assertions = vec![
        dimensions(ctx, &image),
        receipt_matches(ctx, &expect),
        Assertion::from(
            "the view's red half fills the left of its rectangle",
            region_is(&image, [274, 4, 124, 232], view_red),
        ),
        Assertion::from(
            "the view's blue half fills the right of its rectangle",
            region_is(&image, [412, 4, 124, 232], view_blue),
        ),
    ];
    assertions.push(outside_untouched(ctx, &image, [270, 0, 270, 240])?);
    Ok(assertions)
}

/// A translucent `rect` view blends in linear light, as it does with pixel mode off,
/// whatever the surface's format: its pixels are the linear-light mix of the frame
/// without the view and the frame with the view at full opacity. (A surface that is not
/// sRGB, such as a WebGPU canvas, must blend through its sRGB view; blending the
/// encoded bytes lands tens of levels away on this fixture.)
fn rect_view_opacity_540x960(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let expect = expected(2, [270, 480], [0, 0], "integer");
    ctx.record("expect", expect.clone());
    ctx.prepare_and_draw()?;
    let half = ctx.capture("")?;
    ctx.set_scene(
        "opaque",
        &mirror_scene(json!({"rect": RECT_VIEW, "opacity": 1})),
    )?;
    ctx.prepare_and_draw()?;
    let full = ctx.capture("opaque")?;
    let bare = bare_frame(ctx)?;
    let view = [270u32, 0, 270, 240];
    let (mut worst, mut apart) = (0, 0);
    for y in view[1]..view[1] + view[3] {
        for x in view[0]..view[0] + view[2] {
            let linear = mix_rgb(bare.rgb(x, y), full.rgb(x, y), true);
            let encoded = mix_rgb(bare.rgb(x, y), full.rgb(x, y), false);
            worst = worst.max(max_delta(half.rgb(x, y), linear));
            apart = apart.max(max_delta(linear, encoded));
        }
    }
    Ok(vec![
        dimensions(ctx, &half),
        receipt_matches(ctx, &expect),
        Assertion::check(
            "the translucent view is the linear-light mix of the frames without it and at full opacity",
            worst <= MIX_TOLERANCE,
            format!("largest channel difference {worst}, tolerance {MIX_TOLERANCE}"),
        ),
        Assertion::check(
            "the fixture tells a linear-light mix from an encoded-space mix",
            apart >= MIX_DISCRIMINATION,
            format!("the two mixes differ by up to {apart} levels"),
        ),
        outside_equal(&half, &bare, view),
    ])
}

/// Overscan renders extra rows and columns around the visible image and must not
/// change what is visible.
fn overscan_0_1_4(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let mut assertions = Vec::new();
    let mut images = Vec::new();
    let mut bytes = Vec::new();
    for overscan in [0u32, 1, 4] {
        let label = format!("overscan{overscan}");
        let scene = plain(json!({"overscan": overscan, "subpixel_compensation": overscan > 0}));
        ctx.set_scene(&label, &scene)?;
        ctx.prepare_and_draw()?;
        let image = ctx.capture(&label)?;
        let receipt = ctx.capabilities()["pixel"].clone();
        assertions.push(Assertion::check(
            &format!("overscan {overscan}: receipt"),
            receipt["overscan"] == overscan
                && receipt["k"] == 4
                && receipt["internal"] == json!([270, 480])
                && receipt["origin"] == json!([0, 0]),
            receipt.to_string(),
        ));
        assertions.push(Assertion::from(
            &format!("overscan {overscan}: every 4×4 block is uniform"),
            blocks_uniform(&image, [0, 0], 4).map(|n| format!("{n} blocks")),
        ));
        bytes.push(receipt["target_bytes"].as_u64().unwrap_or(0));
        images.push(image);
    }
    assertions.push(Assertion::check(
        "the visible image does not depend on the overscan",
        images[0].rgba == images[1].rgba && images[1].rgba == images[2].rgba,
        "overscan 0, 1 and 4 are byte-identical",
    ));
    assertions.push(Assertion::check(
        "targets grow with the overscan",
        bytes[0] < bytes[1] && bytes[1] < bytes[2],
        format!("{bytes:?}"),
    ));
    Ok(assertions)
}

/// Resizing the surface refits the prepared internal image: 1080×1920 (k = 4) to
/// 540×960 (k = 2) keeps 270×480 internal pixels.
fn resize_k4_to_k2(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let first = expected(4, [270, 480], [0, 0], "integer");
    let (mut assertions, before) = standard(ctx, &first)?;
    let allocations = ctx.capabilities()["render_targets"]["target_allocations"].as_u64();
    ctx.resize([540, 960])?;
    ctx.prepare_and_draw()?;
    let after = ctx.capture("resized")?;
    let second = expected(2, [270, 480], [0, 0], "integer");
    ctx.record("expect_resized", second.clone());
    assertions.push(dimensions(ctx, &after));
    assertions.push(receipt_matches(ctx, &second));
    assertions.push(Assertion::from(
        "resized: every 2×2 block is uniform",
        blocks_uniform(&after, [0, 0], 2).map(|n| format!("{n} blocks")),
    ));
    // The same 270×480 internal image at two scales: the small frame is the large
    // one with every 4×4 block reduced to 2×2.
    let same_picture = (0..480u32)
        .all(|y| (0..270u32).all(|x| before.rgb(x * 4, y * 4) == after.rgb(x * 2, y * 2)));
    assertions.push(Assertion::check(
        "the internal image is unchanged by the resize",
        same_picture,
        "texel colours match at both scales",
    ));
    let grew = ctx.capabilities()["render_targets"]["target_allocations"].as_u64() > allocations;
    assertions.push(Assertion::check(
        "a resize reallocates the prepared targets",
        grew,
        format!("{allocations:?}"),
    ));
    Ok(assertions)
}

/// A perspective camera renders at the internal size and composes with nearest
/// filtering; it is not resized to the pixel grid.
fn perspective_1080x1920(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let camera = json!({"projection": "perspective", "target": [0, 0, 0], "yaw": 0.3, "pitch": 0.2,
        "distance": 16, "ortho_height": 12.5, "fov_y": 0.9, "near": 0.05, "far": 100});
    ctx.set_camera("perspective", &camera)?;
    let mut expect = expected(4, [270, 480], [0, 0], "integer");
    expect["ortho_height"] = Value::Null;
    standard(ctx, &expect).map(|(assertions, _)| assertions)
}

/// With the default HDR selection and bloom on, the primary view accumulates in
/// RGBA16F where the adapter allows it and bloom runs at the internal size; compose
/// is unchanged. Bloom is active exactly when HDR is.
fn hdr_bloom_1080x1920(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let expect = expected(4, [270, 480], [0, 0], "integer");
    let (mut assertions, _) = standard(ctx, &expect)?;
    let pipeline = ctx.capabilities()["render_pipeline"].clone();
    assertions.push(Assertion::check(
        "bloom is active exactly when HDR is",
        pipeline["bloom_active"] == pipeline["hdr_active"]
            && pipeline["post"]["bloom"]["enabled"] == true,
        format!(
            "hdr_active {}, bloom_active {}",
            pipeline["hdr_active"], pipeline["bloom_active"]
        ),
    ));
    Ok(assertions)
}
