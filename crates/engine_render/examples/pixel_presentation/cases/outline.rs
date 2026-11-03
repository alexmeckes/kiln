//! Pixel-mode crease outlines, the outline strength multiplier and the `pixel.outlines`
//! parameters (docs/material-outlines.md, "Strength, crease and pixel parameters").
//! Scenes are emissive-only boxes (black base colour, no light, no ambient) at 64×64
//! internal (k = 4, `pixel_world_size` 1/32 m, `hdr: off`, tone `none`), so every
//! colour is exact and the expectation for each internal pixel comes from a CPU
//! reference of the edge tests over the captured prepass (`capture_outline_prepass`),
//! never from a stored hash. The browser check replays the scenes against the expected
//! images recorded here (`expected:*`, `mask:*`).
use crate::images::Image;
use crate::{Assertion, Case, Ctx};
use engine_render::OutlinePrepass;
use glam::{DQuat, EulerRot};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const MESH_GLB: &[u8] = include_bytes!("../../../../../test-assets/instances/cube.glb");
const TABLE: &[u8] = include_bytes!("../../../../../test-assets/instances/pile.instances");

const SURFACE: [u32; 2] = [256, 256];
const PIXEL_WORLD_SIZE: f64 = 0.03125;
/// The internal image is 64×64 plus one overscan pixel on every edge.
const TARGET: u32 = 66;

type Rgb = [u8; 3];

const BACKDROP: Rgb = [30, 34, 52];
const RED: Rgb = [200, 60, 40];
const GREEN: Rgb = [40, 200, 80];
const BLUE: Rgb = [60, 90, 200];
const YELLOW: Rgb = [240, 220, 40];
const WHITE: Rgb = [255, 255, 255];

fn linear(byte: u8) -> f64 {
    let c = f64::from(byte) / 255.;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}
fn encode(linear: f64) -> u8 {
    let c = linear.clamp(0., 1.);
    let srgb = if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1. / 2.4) - 0.055
    };
    (srgb * 255.).round() as u8
}
fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn entity(n: u32, components: Value) -> (String, Value) {
    (
        format!("e9000000-0000-4000-8000-{n:012}"),
        json!({"label": format!("Outline {n}"), "parent": null, "components": components}),
    )
}
fn transform(at: [f64; 3], rotation: [f64; 4], scale: [f64; 3]) -> Value {
    json!({"translation": at, "rotation": rotation, "scale": scale})
}
/// The world position of the centre of the internal pixel rectangle `[x, y, w, h]`.
fn centre(rect: [i32; 4]) -> [f64; 3] {
    [
        (f64::from(rect[0]) + f64::from(rect[2]) / 2. - 32.) / 32.,
        (32. - f64::from(rect[1]) - f64::from(rect[3]) / 2.) / 32.,
        0.,
    ]
}
/// An emissive-only material: exactly `colour`, with `outline` (when not null) on top.
fn emissive(colour: Rgb, outline: Value) -> Value {
    let mut material = json!({"color": [0, 0, 0], "roughness": 1, "metallic": 0,
        "emissive": colour.map(linear)});
    if !outline.is_null() {
        material["outline"] = outline;
    }
    material
}
/// A face-on box covering the internal pixel rectangle `[x, y, w, h]`.
fn pixel_box(n: u32, rect: [i32; 4], colour: Rgb, outline: Value) -> (String, Value) {
    entity(
        n,
        json!({
            "engine.transform3d@1": transform(centre(rect), [0, 0, 0, 1].map(f64::from),
                [f64::from(rect[2]) / 32., f64::from(rect[3]) / 32., 0.2]),
            "engine.shape@1": {"kind": "box", "color": [1, 1, 1]},
            "engine.material@1": emissive(colour, outline)
        }),
    )
}
/// The pipeline entity plus `entities`. `outlines` is the `pixel.outlines` block (null
/// omits it).
fn scene(entities: Vec<(String, Value)>, outlines: Value) -> Value {
    let mut all = serde_json::Map::new();
    for (id, value) in entities {
        all.insert(id, value);
    }
    let mut pixel = json!({"pixel_world_size": PIXEL_WORLD_SIZE, "min_internal": [64, 64],
        "max_internal": [64, 64], "fallback": "letterbox"});
    if !outlines.is_null() {
        pixel["outlines"] = outlines;
    }
    let (id, value) = entity(
        999,
        json!({
            "engine.transform3d@1": transform([0., 0., 0.], [0, 0, 0, 1].map(f64::from), [1., 1., 1.]),
            "engine.render_pipeline@1": {
                "hdr": "off",
                "post": {"tone_mapping": "none", "exposure": 1, "fxaa": false},
                "environment": {"light_direction": [0, 0, 1], "light_color": [0, 0, 0],
                    "ambient": [0, 0, 0], "fog_density": 0, "shadows": false, "exposure": 1,
                    "clear_color": BACKDROP.map(|v| f64::from(v) / 255.)},
                "views": [],
                "pixel": pixel
            }
        }),
    );
    all.insert(id, value);
    json!({"schema_version": 1, "id": "e9000000-0000-4000-8000-000000000000",
        "label": "Outline fixture", "entities": all})
}
fn outlines(kernel: &str, depth_threshold: f64, normal_threshold: f64) -> Value {
    json!({"enabled": true, "kernel": kernel, "depth_threshold": depth_threshold,
        "depth_slope": 0, "normal_threshold": normal_threshold})
}
fn case(name: &str, scene: Value, run: fn(&mut Ctx) -> Result<Vec<Assertion>, String>) -> Case {
    Case {
        name: format!("outline/{name}"),
        surface: SURFACE,
        scene,
        run,
    }
}

/// One drawn frame: the internal display image (target-sized, sRGB bytes) and the
/// prepass with its CPU reference.
struct Frame {
    image: Image,
    prepass: OutlinePrepass,
}
impl Frame {
    fn rgb(&self, x: u32, y: u32) -> Rgb {
        self.image.rgb(x, y)
    }
    fn sources(&self) -> Vec<u32> {
        self.prepass.sources()
    }
}
/// The target-sized RGB bytes of an image as hex, for the browser check.
fn rgb_hex(image: &Image) -> String {
    hex(&image
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|texel| [texel[0], texel[1], texel[2]])
        .collect::<Vec<_>>())
}
fn draw(ctx: &mut Ctx, label: &str, scene: &Value) -> Result<Frame, String> {
    ctx.set_scene(label, scene)?;
    ctx.prepare_and_draw()?;
    ctx.capture(label)?;
    let internal = ctx.renderer.capture_internal_rgba()?;
    if internal.width != TARGET || internal.height != TARGET {
        return Err(format!(
            "internal image is {}x{}, expected {TARGET}x{TARGET}",
            internal.width, internal.height
        ));
    }
    Ok(Frame {
        image: Image {
            width: internal.width,
            height: internal.height,
            rgba: internal.rgba,
        },
        prepass: ctx.renderer.capture_outline_prepass()?,
    })
}
/// The frame of a scene with no outlined owner, which has no prepass to capture.
fn draw_plain(ctx: &mut Ctx, label: &str, scene: &Value) -> Result<Image, String> {
    ctx.set_scene(label, scene)?;
    ctx.prepare_and_draw()?;
    ctx.capture(label)?;
    let internal = ctx.renderer.capture_internal_rgba()?;
    Ok(Image {
        width: internal.width,
        height: internal.height,
        rgba: internal.rgba,
    })
}
fn index(x: u32, y: u32) -> usize {
    (y * TARGET + x) as usize
}
fn outline_receipt(ctx: &Ctx) -> Value {
    ctx.capabilities()["pixel"]["outlines"].clone()
}
fn extra_bytes(ctx: &Ctx) -> Value {
    ctx.capabilities()["outlines"]["extra_target_bytes_per_pixel"].clone()
}
/// Pixels where two images differ by more than `tolerance` codes on a channel.
fn differ(a: &Image, b: &Image, tolerance: u8) -> Vec<(u32, u32)> {
    (0..TARGET)
        .flat_map(|y| (0..TARGET).map(move |x| (x, y)))
        .filter(|(x, y)| {
            a.rgb(*x, *y)
                .iter()
                .zip(b.rgb(*x, *y))
                .any(|(p, q)| p.abs_diff(q) > tolerance)
        })
        .collect()
}
fn changed(a: &Image, b: &Image) -> Vec<(u32, u32)> {
    differ(a, b, 0)
}
fn mask_hex(mask: &[bool]) -> String {
    hex(&mask.iter().map(|m| u8::from(*m)).collect::<Vec<_>>())
}

pub fn cases() -> Vec<Case> {
    vec![
        case(
            "silhouette_strength",
            silhouette_scene(None),
            silhouette_strength,
        ),
        case("crease", crease_scene(1., None), crease),
        case("instances", instances_scene("instance"), instances),
        case("off", off_scene(Value::Null, 1.), off),
    ]
}

// ---------------------------------------------------------------------------------
// silhouette_strength

/// What each box of the strength fixture carries: `a`, `b` and `d` a strength (or none),
/// `flat` the coexisting flat-colour outline on box C.
#[derive(Clone, Copy)]
struct Styles {
    a: Option<f64>,
    b: Option<f64>,
    d: Option<f64>,
    flat: bool,
}
const STYLED: Styles = Styles {
    a: Some(0.5),
    b: Some(0.),
    d: Some(0.25),
    flat: true,
};
fn strength_outline(strength: Option<f64>) -> Value {
    strength.map_or(Value::Null, |s| json!({"strength": s, "width": 1}))
}
/// Boxes A, B and D carry strengths, C a flat colour; E is a plain neighbour that D's
/// edge crosses. Boxes are 12×12 internal pixels, D touches E's right edge, all at the
/// same depth.
fn silhouette_boxes(styles: Styles) -> Vec<(String, Value)> {
    let flat = if styles.flat {
        json!({"color": YELLOW.map(linear), "width": 1})
    } else {
        Value::Null
    };
    vec![
        pixel_box(1, [8, 8, 12, 12], RED, strength_outline(styles.a)),
        pixel_box(2, [28, 8, 12, 12], GREEN, strength_outline(styles.b)),
        pixel_box(3, [48, 8, 12, 12], YELLOW, flat),
        pixel_box(4, [8, 32, 24, 24], BLUE, Value::Null),
        pixel_box(5, [32, 40, 12, 12], RED, strength_outline(styles.d)),
    ]
}
fn silhouette_scene(parameters: Option<Value>) -> Value {
    scene(silhouette_boxes(STYLED), parameters.unwrap_or(Value::Null))
}
fn silhouette_variant(styles: Styles, parameters: &Value) -> Value {
    scene(silhouette_boxes(styles), parameters.clone())
}

/// Per pixel, the colour the CPU reference expects: the baseline (`strength 1` draws no
/// silhouette) with every selected strength source multiplying linear light.
fn expected_strength(base: &Frame, styled: &Frame) -> (Image, u32, u32) {
    let sources = styled.sources();
    let mut image = Image {
        width: TARGET,
        height: TARGET,
        rgba: base.image.rgba.clone(),
    };
    let (mut edges, mut worst) = (0, 0u32);
    for y in 0..TARGET {
        for x in 0..TARGET {
            let id = sources[index(x, y)];
            if id == 0 {
                continue;
            }
            let at = (index(x, y)) * 4;
            match styled.prepass.strength(id) {
                Some(strength) => {
                    let got = styled.rgb(x, y);
                    for (channel, dst) in base.rgb(x, y).into_iter().enumerate() {
                        let want = encode(linear(dst) * f64::from(strength));
                        worst = worst.max(u32::from(want.abs_diff(got[channel])));
                        image.rgba[at + channel] = want;
                    }
                    edges += 1;
                }
                None => {
                    for (channel, value) in YELLOW.iter().enumerate() {
                        image.rgba[at + channel] = *value;
                    }
                }
            }
        }
    }
    (image, edges, worst)
}
fn ring(frame: &Frame, owner: u32) -> usize {
    frame
        .sources()
        .iter()
        .filter(|id| **id >> 16 == owner)
        .count()
}
fn silhouette_strength(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let mut assertions = Vec::new();
    // Owners follow the sorted entity ids of the outlined boxes: A, B, C, D.
    let (owner_a, owner_b, owner_d) = (1, 2, 4);
    for (mode, parameters) in [
        ("legacy", Value::Null),
        ("pixel", outlines("cross", 0.05, 0.6)),
    ] {
        let flat_only = draw(
            ctx,
            &format!("{mode}-flat-only"),
            &silhouette_variant(
                Styles {
                    a: None,
                    b: None,
                    d: None,
                    flat: true,
                },
                &parameters,
            ),
        )?;
        let unit = draw(
            ctx,
            &format!("{mode}-unit"),
            &silhouette_variant(
                Styles {
                    a: Some(1.),
                    b: Some(1.),
                    d: Some(1.),
                    flat: true,
                },
                &parameters,
            ),
        )?;
        let styled = draw(
            ctx,
            &format!("{mode}-styled"),
            &silhouette_variant(STYLED, &parameters),
        )?;
        let (expected, edges, worst) = expected_strength(&unit, &styled);
        ctx.record(&format!("expected:{mode}"), json!(rgb_hex(&expected)));
        assertions.push(Assertion::check(
            &format!("{mode}: a strength of 1 draws no silhouette"),
            unit.image.rgba == flat_only.image.rgba,
            "box styles with strength 1 render the same bytes as no style",
        ));
        let (a, b, d) = (
            ring(&styled, owner_a),
            ring(&styled, owner_b),
            ring(&styled, owner_d),
        );
        let (want_a, want_d) = if mode == "legacy" { (52, 52) } else { (48, 36) };
        assertions.push(Assertion::check(
            &format!("{mode}: edge pixels around each strength box"),
            (a, b, d) == (want_a, want_a, want_d),
            format!("A {a}, B {b}, D {d}; expected {want_a}, {want_a}, {want_d}"),
        ));
        assertions.push(Assertion::check(
            &format!("{mode}: edge pixels equal dst x strength"),
            worst <= 1 && edges > 0,
            format!("{edges} edge pixels, largest error {worst} code(s) against encode(decode(dst) * strength)"),
        ));
        let mismatch = differ(&styled.image, &expected, 1).into_iter().next();
        assertions.push(Assertion::check(
            &format!("{mode}: every pixel matches the reference"),
            mismatch.is_none(),
            mismatch.map_or("all 66x66 pixels".into(), |(x, y)| {
                format!(
                    "pixel ({x}, {y}) is {:?}, expected {:?}",
                    styled.rgb(x, y),
                    expected.rgb(x, y)
                )
            }),
        ));
        let black_ring = styled
            .sources()
            .iter()
            .enumerate()
            .filter(|(_, id)| **id >> 16 == owner_b)
            .all(|(at, _)| styled.rgb(at as u32 % TARGET, at as u32 / TARGET) == [0, 0, 0]);
        assertions.push(Assertion::check(
            &format!("{mode}: strength 0 draws exact black"),
            black_ring,
            "box B's ring is (0, 0, 0)",
        ));
        let on_neighbour = (0..TARGET)
            .flat_map(|y| (0..TARGET).map(move |x| (x, y)))
            .filter(|(x, y)| {
                styled.sources()[index(*x, *y)] >> 16 == owner_d && unit.rgb(*x, *y) == BLUE
            })
            .count();
        assertions.push(Assertion::check(
            &format!("{mode}: the neighbour's pixels are the destination"),
            if mode == "legacy" { on_neighbour > 0 } else { on_neighbour == 0 },
            format!(
                "{on_neighbour} edge pixels of D lie on E; coplanar surfaces draw {} under pixel.outlines.depth_threshold",
                if mode == "legacy" { "an edge in the legacy test" } else { "no edge" }
            ),
        ));
        assertions.push(Assertion::check(
            &format!("{mode}: the receipt reports the outline state"),
            outline_receipt(ctx)
                == json!({"enabled": mode == "pixel", "prepass": "mrt", "kernel": "cross", "crease": false}),
            outline_receipt(ctx).to_string(),
        ));
    }
    Ok(assertions)
}

// ---------------------------------------------------------------------------------
// crease

/// A strip with a plateau: flat, a 45 degree ramp up, the plateau, a ramp down and flat
/// again. Profile `(x, height)` in internal pixels about the strip's centre; `y` spans
/// 20 pixels. The folds at `x = +-14` are convex, those at `+-28` concave.
const PROFILE: [(f64, f64); 6] = [
    (-30., 0.),
    (-28., 0.),
    (-14., 14.),
    (14., 14.),
    (28., 0.),
    (30., 0.),
];
fn strip_mesh() -> Value {
    let (mut vertices, mut indices) = (Vec::new(), Vec::new());
    for pair in PROFILE.windows(2) {
        let ((x0, z0), (x1, z1)) = (pair[0], pair[1]);
        let slope = (z1 - z0) / (x1 - x0);
        let length = (1. + slope * slope).sqrt();
        let normal = [-slope / length, 0., 1. / length];
        let base = vertices.len() as u32;
        for (x, z, y) in [(x0, z0, -10.), (x1, z1, -10.), (x1, z1, 10.), (x0, z0, 10.)] {
            vertices.push(
                json!({"position": [x / 32., y / 32., z / 32.], "normal": normal,
                "uv": [0, 0]}),
            );
        }
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    json!({"vertices": vertices, "indices": indices})
}
/// Strip (centre 32, 16), a rotated box (centre 16, 44) and a sphere (centre 48, 44).
/// Each carries `crease`; all keep the default flat black silhouette.
fn crease_scene(crease: f64, parameters: Option<Value>) -> Value {
    let outline = json!({"crease": crease});
    let rotation = DQuat::from_euler(EulerRot::YXZ, 0.6, 0.5, 0.).to_array();
    let entities = vec![
        entity(
            1,
            json!({
                "engine.transform3d@1": transform(centre([0, 6, 64, 20]), [0, 0, 0, 1].map(f64::from), [1., 1., 1.]),
                "engine.procedural_mesh@1": strip_mesh(),
                "engine.material@1": emissive(BLUE, outline.clone())
            }),
        ),
        entity(
            2,
            json!({
                "engine.transform3d@1": transform(centre([10, 38, 12, 12]), rotation, [0.34, 0.34, 0.34]),
                "engine.shape@1": {"kind": "box", "color": [1, 1, 1]},
                "engine.material@1": emissive(RED, outline.clone())
            }),
        ),
        entity(
            3,
            json!({
                "engine.transform3d@1": transform(centre([42, 38, 12, 12]), [0, 0, 0, 1].map(f64::from), [0.5, 0.5, 0.5]),
                "engine.shape@1": {"kind": "sphere", "color": [1, 1, 1]},
                "engine.material@1": emissive(GREEN, outline)
            }),
        ),
    ];
    scene(
        entities,
        parameters.unwrap_or_else(|| outlines("cross", 0.6, 0.2)),
    )
}
fn crease(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let mut assertions = Vec::new();
    let flat = draw(ctx, "flat", &crease_scene(0., None))?;
    let bytes_without = extra_bytes(ctx);
    let creased = draw(ctx, "creased", &crease_scene(1., None))?;
    let bytes_with = extra_bytes(ctx);
    let mask = creased.prepass.crease();
    ctx.record("mask:creased", json!(mask_hex(&mask)));
    let differing = changed(&flat.image, &creased.image);
    let want: Vec<_> = (0..TARGET)
        .flat_map(|y| (0..TARGET).map(move |x| (x, y)))
        .filter(|(x, y)| mask[index(*x, *y)])
        .collect();
    assertions.push(Assertion::check(
        "crease pixels equal the CPU mask",
        differing == want && !want.is_empty(),
        format!(
            "{} pixels differ from the flat render, {} in the mask",
            differing.len(),
            want.len()
        ),
    ));
    assertions.push(Assertion::check(
        "crease pixels add the full linear level",
        want.iter().all(|(x, y)| creased.rgb(*x, *y) == WHITE),
        "crease 1 adds linear 1.0, which saturates to (255, 255, 255)",
    ));
    // The strip's rows 6..26 (target rows 7..27); its folds at x = +-14 are internal
    // columns 18 and 46, the pixels either side of each being target columns 18/19 and 46/47.
    let strip_rows = 8..26;
    let in_strip = |columns: &[u32]| -> bool {
        strip_rows
            .clone()
            .all(|y| columns.iter().all(|x| mask[index(*x, y)]))
    };
    assertions.push(Assertion::check(
        "a convex fold marks both of its pixels in every row",
        in_strip(&[18, 19, 46, 47]),
        "plateau edges at x = +-14 px",
    ));
    let concave_clear = strip_rows.clone().all(|y| {
        [3, 4, 5, 6, 59, 60, 61, 62]
            .iter()
            .all(|x| !mask[index(*x, y)])
    });
    assertions.push(Assertion::check(
        "a concave fold of the same angle is skipped",
        concave_clear,
        "no mark at the ramp feet x = +-28 px",
    ));
    let sphere = (34..56).flat_map(|y| (36..60).map(move |x| (x, y)));
    let sphere_marked = sphere.filter(|(x, y)| mask[index(*x, *y)]).count();
    assertions.push(Assertion::check(
        "a smooth sphere has no crease",
        sphere_marked == 0,
        format!("{sphere_marked} marked pixels in its rectangle"),
    ));
    let box_marked = (30..58)
        .flat_map(|y| (4..32).map(move |x| (x, y)))
        .filter(|(x, y)| mask[index(*x, *y)])
        .count();
    assertions.push(Assertion::check(
        "a rotated box marks its edges",
        box_marked > 8,
        format!("{box_marked} marked pixels in its rectangle"),
    ));
    // A higher normal threshold drops the 45 degree plateau folds and keeps 90 degree edges.
    let strict = draw(
        ctx,
        "strict",
        &crease_scene(1., Some(outlines("cross", 0.6, 0.5))),
    )?;
    let strict_mask = strict.prepass.crease();
    ctx.record("mask:strict", json!(mask_hex(&strict_mask)));
    let strict_changed = changed(&flat.image, &strict.image);
    let strict_want: Vec<_> = (0..TARGET)
        .flat_map(|y| (0..TARGET).map(move |x| (x, y)))
        .filter(|(x, y)| strict_mask[index(*x, *y)])
        .collect();
    assertions.push(Assertion::check(
        "normal_threshold feeds the pass",
        strict_changed == strict_want
            && !strict_want.is_empty()
            && strict_want.len() < want.len()
            && strip_rows.clone().all(|y| (0..TARGET).all(|x| !strict_mask[index(x, y)])),
        format!(
            "threshold 0.5 marks {} pixels (0.2 marked {}); the strip, whose folds are 0.29, has none",
            strict_want.len(),
            want.len()
        ),
    ));
    // The square kernel reaches diagonal neighbours.
    let square_flat = draw(
        ctx,
        "square-flat",
        &crease_scene(0., Some(outlines("square", 0.6, 0.2))),
    )?;
    let square = draw(
        ctx,
        "square",
        &crease_scene(1., Some(outlines("square", 0.6, 0.2))),
    )?;
    let square_mask = square.prepass.crease();
    ctx.record("mask:square", json!(mask_hex(&square_mask)));
    let square_changed = changed(&square_flat.image, &square.image);
    assertions.push(Assertion::check(
        "the square kernel matches its CPU mask",
        square_changed.len() == square_mask.iter().filter(|m| **m).count()
            && square_changed
                .iter()
                .all(|(x, y)| square_mask[index(*x, *y)])
            && square_changed.len() > want.len(),
        format!(
            "{} pixels (the cross kernel marks {})",
            square_changed.len(),
            want.len()
        ),
    ));
    assertions.push(Assertion::check(
        "the receipt reports crease state and the normal target",
        outline_receipt(ctx)
            == json!({"enabled": true, "prepass": "mrt", "kernel": "square", "crease": true})
            && bytes_without == json!(4)
            && bytes_with == json!(8),
        format!(
            "{}; extra bytes per pixel {bytes_without} without, {bytes_with} with crease",
            outline_receipt(ctx)
        ),
    ));
    Ok(assertions)
}

// ---------------------------------------------------------------------------------
// instances

const OUTLINE_COLOUR: Rgb = [20, 10, 60];
const PILE: Rgb = [230, 170, 40];
fn instances_scene(mode: &str) -> Value {
    let mut outline = json!({"color": OUTLINE_COLOUR.map(linear), "width": 1});
    if mode == "plain" {
        outline = Value::Null;
    }
    let mut set = json!({"mesh": sha(MESH_GLB), "mesh_node": 0, "table": sha(TABLE),
        "visible": [0, 1300], "shadows": "none", "outline_ids": mode});
    if mode == "plain" {
        set["outline_ids"] = json!("instance");
    }
    scene(
        vec![entity(
            1,
            json!({
                "engine.transform3d@1": transform([0., 0., 0.], [0, 0, 0, 1].map(f64::from), [1., 1., 1.]),
                "engine.instance_set@1": set,
                "engine.material@1": emissive(PILE, outline)
            }),
        )],
        outlines("square", 0.04, 0.6),
    )
}
fn instances(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let id = sha(MESH_GLB);
    ctx.renderer.import_glb(&id, MESH_GLB)?;
    ctx.record("glb:cube", json!({"id": id, "hex": hex(MESH_GLB)}));
    let table = sha(TABLE);
    ctx.renderer.import_instance_table(&table, TABLE)?;
    ctx.record("table:pile", json!({"id": table, "hex": hex(TABLE)}));
    // A tilted view makes the depth layers of the pile overlap on screen.
    let mut camera = crate::base_camera();
    camera["yaw"] = json!(0.5);
    camera["pitch"] = json!(0.3);
    ctx.set_camera("tilt", &camera)?;
    let plain = draw_plain(ctx, "plain", &instances_scene("plain"))?;
    let per_instance = draw(ctx, "instance", &instances_scene("instance"))?;
    let per_entity = draw(ctx, "entity", &instances_scene("entity"))?;
    let mut assertions = Vec::new();
    for (name, frame) in [("instance", &per_instance), ("entity", &per_entity)] {
        let sources = frame.sources();
        let mut expected = plain.rgba.clone();
        for (at, source) in sources.iter().enumerate() {
            if *source != 0 {
                expected[at * 4..at * 4 + 3].copy_from_slice(&OUTLINE_COLOUR);
            }
        }
        let wrong = (0..TARGET * TARGET).find(|at| {
            frame.image.rgba[*at as usize * 4..*at as usize * 4 + 3]
                != expected[*at as usize * 4..*at as usize * 4 + 3]
        });
        assertions.push(Assertion::check(
            &format!("{name}: outlines equal the CPU reference"),
            wrong.is_none() && sources.iter().any(|s| *s != 0),
            wrong.map_or(
                "every pixel is the pile, the backdrop or the outline colour".into(),
                |at| format!("pixel {at} differs"),
            ),
        ));
        ctx.record(
            &format!("expected:{name}"),
            json!(rgb_hex(&Image {
                width: TARGET,
                height: TARGET,
                rgba: expected
            })),
        );
    }
    let serials = |frame: &Frame| -> std::collections::BTreeSet<u32> {
        frame
            .prepass
            .ids
            .iter()
            .filter(|id| *id >> 16 != 0)
            .map(|id| id & 0xffff)
            .collect()
    };
    let (instance_serials, entity_serials) = (serials(&per_instance), serials(&per_entity));
    assertions.push(Assertion::check(
        "outline_ids instance gives each visible coin its own identity",
        instance_serials.len() > 100 && instance_serials.iter().all(|s| *s < 1300),
        format!(
            "{} distinct instance indices of 1300",
            instance_serials.len()
        ),
    ));
    assertions.push(Assertion::check(
        "outline_ids entity merges them",
        entity_serials == [0].into(),
        format!("{entity_serials:?}"),
    ));
    // An interior edge is an outline pixel that lies on the pile itself.
    let interior = |frame: &Frame| {
        frame
            .sources()
            .iter()
            .zip(&frame.prepass.ids)
            .filter(|(source, id)| **source != 0 && **id >> 16 != 0)
            .count()
    };
    let (between, merged) = (interior(&per_instance), interior(&per_entity));
    assertions.push(Assertion::check(
        "individual coins are outlined where they overlap",
        between > 0 && merged == 0,
        format!("{between} outline pixels on the pile with instance ids, {merged} with entity ids"),
    ));
    Ok(assertions)
}

// ---------------------------------------------------------------------------------
// off

/// The box fixture with a flat outline and a crease on box A, a strength on box B.
fn off_scene(parameters: Value, crease: f64) -> Value {
    scene(
        vec![
            pixel_box(
                1,
                [8, 8, 20, 20],
                RED,
                json!({"color": YELLOW.map(linear), "width": 2, "crease": crease}),
            ),
            pixel_box(
                2,
                [36, 36, 16, 16],
                GREEN,
                json!({"color": BLUE.map(linear)}),
            ),
        ],
        parameters,
    )
}
/// Without `pixel.outlines.enabled` nothing of the new pass exists: the parameters are
/// inert, a crease draws nothing and allocates no normal target, and the silhouettes
/// are the unchanged flat dilation.
fn off(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let omitted = draw(ctx, "omitted", &off_scene(Value::Null, 1.))?;
    let omitted_receipt = outline_receipt(ctx);
    let omitted_bytes = extra_bytes(ctx);
    let inert = draw(
        ctx,
        "disabled",
        &off_scene(
            json!({"enabled": false, "kernel": "square", "depth_threshold": 99, "depth_slope": 1,
                "normal_threshold": 0}),
            1.,
        ),
    )?;
    let no_crease = draw(ctx, "no-crease", &off_scene(Value::Null, 0.))?;
    let sources = omitted.sources();
    // The legacy test: square dilation of width 2 around box A, 1 around box B, drawn
    // as the flat colour.
    let ring = |frame: &Frame, colour: Rgb| {
        sources
            .iter()
            .enumerate()
            .filter(|(_, source)| **source != 0)
            .all(|(at, source)| {
                let want = if source >> 16 == 1 { YELLOW } else { colour };
                frame.rgb(at as u32 % TARGET, at as u32 / TARGET) == want
            })
    };
    let edge_count = sources.iter().filter(|s| **s != 0).count();
    Ok(vec![
        Assertion::check(
            "disabled pixel.outlines parameters are inert",
            omitted.image.rgba == inert.image.rgba,
            "omitted and disabled render the same bytes",
        ),
        Assertion::check(
            "a crease without pixel.outlines draws nothing",
            omitted.image.rgba == no_crease.image.rgba,
            "crease 1 renders the same bytes as crease 0",
        ),
        Assertion::check(
            "silhouettes are the flat dilation",
            ring(&omitted, BLUE) && edge_count == (24 * 24 - 20 * 20) + (18 * 18 - 16 * 16),
            format!("{edge_count} flat edge pixels"),
        ),
        Assertion::check(
            "no normal target is allocated",
            omitted_bytes == json!(4)
                && omitted_receipt
                    == json!({"enabled": false, "prepass": "mrt", "kernel": "cross", "crease": false}),
            format!("{omitted_receipt}; extra bytes per pixel {omitted_bytes}"),
        ),
    ])
}
