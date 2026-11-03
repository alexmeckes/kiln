//! The toon remainder folded into `engine.material@1.toon`: GLB part rows, the
//! `row_index` texture mode, glint and band dither (docs/toon-materials.md). Scenes are
//! flat, face-on boxes (or a quad) under one directional light along +z, so a face's
//! lighting intensity is exactly `light_scale` and its band, row and glint are known
//! without a renderer. Pixel mode at 64×64 internal (k = 4, `pixel_world_size` 1/32 m,
//! `hdr: off`, tone `none`) makes every ramp colour exact. The ramp atlas, the row-index
//! texture and the two-primitive GLB are `test-assets/pixel-art/toon/` (`make_toon.py`).
//!
//! The Bayer matrix and the dither definition are written out again here, in f64 and
//! independently of the renderer and its unit-test reference.
use crate::images::{Image, bars_equal, colour_set};
use crate::{Assertion, Case, Ctx};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

const RAMP_JSON: &str = include_str!("../../../../../test-assets/pixel-art/toon/ramp.json");
const RAMP_PNG: &[u8] = include_bytes!("../../../../../test-assets/pixel-art/toon/ramp.png");
const ROW_INDEX_PNG: &[u8] =
    include_bytes!("../../../../../test-assets/pixel-art/toon/rowindex.png");
const KIT_GLB: &[u8] = include_bytes!("../../../../../test-assets/pixel-art/toon/kit.glb");
/// `rowindex.png`'s red channel, row by row (a Latin square of 0..3).
const ROW_INDEX: [[usize; 4]; 4] = [[0, 1, 2, 3], [3, 2, 1, 0], [1, 3, 0, 2], [2, 0, 3, 1]];

const SURFACE: [u32; 2] = [256, 256];
const K: u32 = 4;
/// First internal row of the 16-pixel-tall bars (the 64×64 frame is centred on y = 0).
const TOP: u32 = 24;
const PIXEL_WORLD_SIZE: f64 = 0.03125;
/// Magenta is in no ramp, so a pixel no mesh covers shows.
const CLEAR: [u8; 3] = [255, 0, 255];
/// Ramp thresholds: with `light_scale` L and one face-on light, intensity is L.
const THRESHOLDS: [f64; 4] = [0., 0.2, 0.4, 0.6];
/// The 4×4 Bayer matrix, row by row.
const BAYER: [[u32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
/// A glint colour as sRGB bytes; the scene carries it in linear light.
const GLINT_SRGB: [u8; 3] = [255, 244, 192];

type Rgb = [u8; 3];

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn ramp() -> Vec<Vec<Rgb>> {
    let rows: Vec<Vec<String>> = serde_json::from_str(RAMP_JSON).expect("ramp.json is JSON");
    rows.iter()
        .map(|row| {
            row.iter()
                .map(|hex| {
                    let value = u32::from_str_radix(&hex[1..], 16).expect("#rrggbb");
                    [(value >> 16) as u8, (value >> 8) as u8, value as u8]
                })
                .collect()
        })
        .collect()
}
/// Admit the atlas and record its colours for the browser check.
fn load_ramp(ctx: &mut Ctx) -> Result<Vec<Vec<Rgb>>, String> {
    ctx.import_texture("ramp", RAMP_PNG)?;
    let ramp = ramp();
    ctx.record("ramp", json!(ramp));
    Ok(ramp)
}
fn linear(byte: u8) -> f64 {
    let c = f64::from(byte) / 255.;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn entity(n: u32, components: Value) -> (String, Value) {
    (
        format!("e8000000-0000-4000-8000-{n:012}"),
        json!({"label": format!("Toon {n}"), "parent": null, "components": components}),
    )
}
fn transform(at: [f64; 3], scale: [f64; 3]) -> Value {
    json!({"translation": at, "rotation": [0, 0, 0, 1], "scale": scale})
}
/// The pipeline entity plus `entities`. `light` is the direction toward the light.
fn scene(entities: Vec<(String, Value)>, light: [f64; 3], ambient: f64) -> Value {
    let mut all = serde_json::Map::new();
    for (id, value) in entities {
        all.insert(id, value);
    }
    let (id, value) = entity(
        999,
        json!({
            "engine.transform3d@1": transform([0., 0., 0.], [1., 1., 1.]),
            "engine.render_pipeline@1": {
                "hdr": "off",
                "post": {"tone_mapping": "none", "exposure": 1, "fxaa": false},
                "environment": {"light_direction": light, "light_color": [1, 1, 1],
                    "ambient": [ambient, ambient, ambient], "fog_density": 0,
                    "shadows": false, "exposure": 1, "clear_color": [1, 0, 1]},
                "views": [],
                "pixel": {"pixel_world_size": PIXEL_WORLD_SIZE, "min_internal": [64, 64],
                    "max_internal": [64, 64], "fallback": "letterbox"}
            }
        }),
    );
    all.insert(id, value);
    json!({"schema_version": 1, "id": "e8000000-0000-4000-8000-000000000000",
        "label": "Toon fixture", "entities": all})
}
/// `engine.material@1` with a toon ramp on the fixture atlas; `extra` overrides toon fields.
fn material(light_scale: f64, extra: Value) -> Value {
    let mut toon = json!({"thresholds": THRESHOLDS, "palette": sha(RAMP_PNG),
        "light_scale": light_scale, "ambient_scale": 0});
    for (key, value) in extra.as_object().expect("toon overrides are an object") {
        toon[key] = value.clone();
    }
    json!({"color": [1, 1, 1], "roughness": 1, "metallic": 0, "shading": "toon", "toon": toon})
}
/// A face-on box of `size` metres centred at `x`.
fn bar(n: u32, x: f64, size: [f64; 2], material: Value) -> (String, Value) {
    entity(
        n,
        json!({
            "engine.transform3d@1": transform([x, 0., 0.], [size[0], size[1], 0.2]),
            "engine.shape@1": {"kind": "box", "color": [1, 1, 1]},
            "engine.material@1": material
        }),
    )
}
const FRONT: [f64; 3] = [0., 0., 1.];

fn case(name: &str, scene: Value, run: fn(&mut Ctx) -> Result<Vec<Assertion>, String>) -> Case {
    Case {
        name: format!("toon/{name}"),
        surface: SURFACE,
        scene,
        run,
    }
}
pub fn cases() -> Vec<Case> {
    let kit = entity(
        1,
        json!({
            "engine.transform3d@1": transform([0., 0., 0.], [1., 1., 1.]),
            "engine.mesh@1": {"asset": sha(KIT_GLB)},
            "engine.material@1": material(0.5, json!({"parts": {"body": 1, "trim": 2}}))
        }),
    );
    vec![
        case("parts", scene(vec![kit], FRONT, 0.), parts),
        case(
            "sphere_ramp",
            scene(vec![sphere_entity()], [-0.5, 0.6, 0.62], 0.1),
            sphere_ramp,
        ),
        case(
            "row_index",
            scene(vec![quad_entity(json!({"row": 2}))], FRONT, 0.),
            row_index,
        ),
        case("glint", scene(glint_bars(), FRONT, 0.), glint),
        case("dither", scene(dither_bars(), FRONT, 0.), dither),
    ]
}

fn import_glb(ctx: &mut Ctx, label: &str, bytes: &[u8]) -> Result<(), String> {
    let id = sha(bytes);
    ctx.renderer.import_glb(&id, bytes)?;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    ctx.record(&format!("glb:{label}"), json!({"id": id, "hex": hex}));
    Ok(())
}
fn draw(ctx: &mut Ctx, label: &str, scene: &Value, capture: &str) -> Result<Image, String> {
    ctx.set_scene(label, scene)?;
    ctx.prepare_and_draw()?;
    ctx.capture(capture)
}
fn clear_mask(image: &Image) -> Vec<bool> {
    (0..image.height)
        .flat_map(|y| (0..image.width).map(move |x| (x, y)))
        .map(|(x, y)| image.rgb(x, y) == CLEAR)
        .collect()
}
/// The surface rectangle of the internal rectangle `[x, y, w, h]`.
fn surface_rect(rect: [u32; 4]) -> [u32; 4] {
    rect.map(|v| v * K)
}
fn exact(image: &Image, internal: [u32; 4], colour: Rgb) -> Result<(), String> {
    bars_equal(image, surface_rect(internal), colour)
}
/// Every pixel of the rectangle is within one code of `colour` (a linear value that
/// went through the sRGB8 target).
fn near(image: &Image, internal: [u32; 4], colour: Rgb) -> Result<(), String> {
    let rect = surface_rect(internal);
    for y in rect[1]..rect[1] + rect[3] {
        for x in rect[0]..rect[0] + rect[2] {
            let got = image.rgb(x, y);
            if got.iter().zip(colour).any(|(a, b)| a.abs_diff(b) > 1) {
                return Err(format!(
                    "pixel ({x}, {y}) is {got:?}, expected {colour:?} +-1"
                ));
            }
        }
    }
    Ok(())
}
fn colours_are(image: &Image, expected: &[Rgb]) -> Result<String, String> {
    let want: BTreeSet<Rgb> = expected.iter().copied().chain([CLEAR]).collect();
    let got = colour_set(image);
    if got == want {
        Ok(format!("{} colours", got.len()))
    } else {
        Err(format!("colour set {got:?}, expected {want:?}"))
    }
}
fn receipt(ctx: &Ctx, key: &str) -> Value {
    ctx.capabilities()["toon_shading"][key].clone()
}

/// A two-primitive GLB with materials `body` and `trim`: `parts` selects each primitive's
/// row, a `row_offset` swap changes colours only, an unmapped primitive uses `row`, and an
/// overrun clamps to the last row and is counted.
fn parts(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let ramp = load_ramp(ctx)?;
    import_glb(ctx, "kit", KIT_GLB)?;
    let (body, trim) = ([8, TOP, 16, 16], [40, TOP, 16, 16]);
    let kit = |toon: Value| {
        scene(
            vec![entity(
                1,
                json!({
                    "engine.transform3d@1": transform([0., 0., 0.], [1., 1., 1.]),
                    "engine.mesh@1": {"asset": sha(KIT_GLB)},
                    "engine.material@1": material(0.5, toon)
                }),
            )],
            FRONT,
            0.,
        )
    };
    let mut assertions = Vec::new();
    // Band 2 at intensity 0.5.
    let mapped = draw(
        ctx,
        "mapped",
        &kit(json!({"parts": {"body": 1, "trim": 2}})),
        "",
    )?;
    assertions.extend([
        Assertion::from(
            "body takes its part row",
            exact(&mapped, body, ramp[1][2]).map(|_| "row 1"),
        ),
        Assertion::from(
            "trim takes its part row",
            exact(&mapped, trim, ramp[2][2]).map(|_| "row 2"),
        ),
        Assertion::from(
            "nothing else is drawn",
            colours_are(&mapped, &[ramp[1][2], ramp[2][2]]),
        ),
    ]);
    let swapped = draw(
        ctx,
        "offset",
        &kit(json!({"parts": {"body": 1, "trim": 2}, "row_offset": 1})),
        "offset",
    )?;
    assertions.extend([
        Assertion::from("row_offset moves both parts one row", {
            exact(&swapped, body, ramp[2][2])
                .and_then(|_| exact(&swapped, trim, ramp[3][2]))
                .map(|_| "rows 2 and 3")
        }),
        Assertion::check(
            "a row swap changes colours only",
            clear_mask(&mapped) == clear_mask(&swapped) && mapped.rgba != swapped.rgba,
            "same silhouette, different colours",
        ),
    ]);
    let unmapped = draw(ctx, "unmapped", &kit(json!({})), "unmapped")?;
    assertions.push(Assertion::from(
        "primitives without a part use row",
        exact(&unmapped, body, ramp[0][2])
            .and_then(|_| exact(&unmapped, trim, ramp[0][2]))
            .map(|_| "row 0"),
    ));
    // body 1 + 2 = 3 fits the four rows; trim 3 + 2 = 5 clamps to 3.
    let clamped = draw(
        ctx,
        "clamped",
        &kit(json!({"parts": {"body": 1, "trim": 3}, "row_offset": 2})),
        "clamped",
    )?;
    assertions.extend([
        Assertion::from(
            "an overrunning row clamps to the last row",
            exact(&clamped, body, ramp[3][2])
                .and_then(|_| exact(&clamped, trim, ramp[3][2]))
                .map(|_| "rows 3 and 3"),
        ),
        Assertion::check(
            "the receipt counts the clamped part",
            receipt(ctx, "row_clamped") == json!(1),
            receipt(ctx, "row_clamped").to_string(),
        ),
    ]);
    Ok(assertions)
}

fn sphere_entity() -> (String, Value) {
    entity(
        1,
        json!({
            "engine.transform3d@1": transform([0., 0., 0.], [1.5, 1.5, 1.5]),
            "engine.shape@1": {"kind": "sphere", "color": [1, 1, 1]},
            "engine.material@1": material(1., json!({"ambient_scale": 1}))
        }),
    )
}
/// A lit sphere's pixel set is the ramp row's four colours (and the backdrop): no
/// shading step, texture filter or edge adds a fifth.
fn sphere_ramp(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let ramp = load_ramp(ctx)?;
    ctx.prepare_and_draw()?;
    let image = ctx.capture("")?;
    let covered = clear_mask(&image).iter().filter(|clear| !**clear).count();
    Ok(vec![
        Assertion::from(
            "the pixel set is the four ramp colours and the backdrop",
            colours_are(&image, &ramp[0]),
        ),
        Assertion::check(
            "the sphere covers a real area",
            covered > 40 * 40 * 3 * (K * K) as usize / 4,
            format!("{covered} surface pixels"),
        ),
    ])
}

/// A 16×16-pixel quad centred in the frame; texel (tx, ty) covers 4×4 internal pixels.
/// UV (0,0) is the top left, so texel row ty is image row ty.
fn quad_entity(toon: Value) -> (String, Value) {
    let corner = |x: f64, y: f64, u: f64, v: f64| json!({"position": [x, y, 0], "normal": [0, 0, 1], "uv": [u, v]});
    let mut material = material(0.5, json!({"texture_mode": "row_index"}));
    for (key, value) in toon.as_object().expect("overrides are an object") {
        material["toon"][key] = value.clone();
    }
    material["color_texture"] = json!(sha(ROW_INDEX_PNG));
    entity(
        1,
        json!({
            "engine.transform3d@1": transform([0., 0., 0.], [1., 1., 1.]),
            "engine.procedural_mesh@1": {
                "vertices": [
                    corner(-0.25, -0.25, 0., 1.), corner(0.25, -0.25, 1., 1.),
                    corner(0.25, 0.25, 1., 0.), corner(-0.25, 0.25, 0., 0.)
                ],
                "indices": [0, 1, 2, 0, 2, 3]
            },
            "engine.material@1": material
        }),
    )
}
/// `row_index` reproduces the texture's rows exactly, ignores `row` and the decoy
/// green/blue channels, and still adds `row_offset`.
fn row_index(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let ramp = load_ramp(ctx)?;
    ctx.import_texture("rowindex", ROW_INDEX_PNG)?;
    let texel = |tx: u32, ty: u32| [24 + 4 * tx, TOP + 4 * ty, 4, 4];
    let blocks = |image: &Image, offset: usize| -> Result<String, String> {
        for (ty, row) in ROW_INDEX.iter().enumerate() {
            for (tx, value) in row.iter().enumerate() {
                let colour = ramp[(value + offset).min(3)][2];
                exact(image, texel(tx as u32, ty as u32), colour)
                    .map_err(|e| format!("texel ({tx}, {ty}) row {value}+{offset}: {e}"))?;
            }
        }
        Ok("16 texels".into())
    };
    let mut assertions = Vec::new();
    let plain = draw(
        ctx,
        "plain",
        &scene(vec![quad_entity(json!({"row": 2}))], FRONT, 0.),
        "",
    )?;
    assertions.extend([
        Assertion::from(
            "every texel shows the row its red byte names",
            blocks(&plain, 0),
        ),
        Assertion::from(
            "the colour set is the 16 texels' colours",
            colours_are(
                &plain,
                &ROW_INDEX
                    .iter()
                    .flatten()
                    .map(|v| ramp[*v][2])
                    .collect::<Vec<_>>(),
            ),
        ),
    ]);
    let shifted = draw(
        ctx,
        "offset",
        &scene(vec![quad_entity(json!({"row_offset": 1}))], FRONT, 0.),
        "offset",
    )?;
    assertions.push(Assertion::from(
        "row_offset adds to the texel row and clamps at the last row",
        blocks(&shifted, 1),
    ));
    Ok(assertions)
}

/// Three face-on boxes: no glint below its threshold, glint above it, glint when the
/// threshold is lowered. The Blinn term is `light_scale · N·H^shininess` with N·H ≈ 1
/// here (the eye is 30 m away), so it is about `light_scale`.
fn glint_bars() -> Vec<(String, Value)> {
    let glint = |threshold: f64| {
        json!({"glint": {"threshold": threshold, "color": GLINT_SRGB.map(linear),
            "shininess": 8}})
    };
    vec![
        bar(1, -0.625, [0.5, 0.5], material(0.5, glint(0.75))),
        bar(2, 0., [0.5, 0.5], material(1., glint(0.75))),
        bar(3, 0.625, [0.5, 0.5], material(0.5, glint(0.45))),
    ]
}
fn glint(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let ramp = load_ramp(ctx)?;
    ctx.prepare_and_draw()?;
    let image = ctx.capture("")?;
    let rect = |n: u32| [4 + 20 * n, TOP, 16, 16];
    Ok(vec![
        Assertion::from(
            "below the threshold the ramp colour stays (band 2)",
            exact(&image, rect(0), ramp[0][2]).map(|_| "ramp row 0 band 2"),
        ),
        Assertion::from(
            "at or above the threshold the glint colour wins over band 3",
            near(&image, rect(1), GLINT_SRGB).map(|_| "glint"),
        ),
        Assertion::from(
            "lowering the threshold below the term makes band 2 glint",
            near(&image, rect(2), GLINT_SRGB).map(|_| "glint"),
        ),
    ])
}

/// Four 12×16-pixel boxes whose intensity sits a fixed distance from the 0.4 boundary
/// (band 1 to 2, band width 0.2). Dither slides that boundary by `(bayer - 0.5) · d · 0.2`
/// per pixel, where `bayer = (rank + 0.5) / 16` on the target pixel's `(x mod 4, y mod 4)`.
fn dither_bars() -> Vec<(String, Value)> {
    let boxes = [(0., 0.425), (1., 0.425), (1., 0.375), (0.5, 0.425)];
    boxes
        .iter()
        .enumerate()
        .map(|(n, (dither, intensity))| {
            bar(
                n as u32 + 1,
                -0.75 + 0.5 * n as f64,
                [0.375, 0.5],
                material(*intensity, json!({"dither": dither})),
            )
        })
        .collect()
}
/// An uneven ramp: the 0.4 boundary has a 0.3-wide band below and a 0.1-wide band above.
const UNEVEN: [f64; 4] = [0., 0.1, 0.4, 0.5];
/// Above every threshold of `UNEVEN`, midway between two Bayer steps of the top boundary.
const UNEVEN_INTENSITY: f64 = 0.51875;
fn uneven_bar() -> Vec<(String, Value)> {
    vec![bar(
        1,
        -0.75,
        [0.375, 0.5],
        material(UNEVEN_INTENSITY, json!({"dither": 1, "thresholds": UNEVEN})),
    )]
}
/// The band an f64 reference picks at an internal pixel. A boundary slides down by the
/// band below's width and up by the band above's (the top boundary uses the band below).
fn reference_band(thresholds: &[f64], intensity: f64, dither: f64, x: u32, y: u32) -> usize {
    let bayer = (f64::from(BAYER[(y % 4) as usize][(x % 4) as usize]) + 0.5) / 16.;
    let slide = (bayer - 0.5) * dither;
    let mut band = 0;
    for j in 1..thresholds.len() {
        let mut threshold = thresholds[j];
        if dither > 0. {
            let width = if slide > 0. && j + 1 < thresholds.len() {
                thresholds[j + 1] - thresholds[j]
            } else {
                thresholds[j] - thresholds[j - 1]
            };
            threshold += slide * width;
        }
        if intensity >= threshold {
            band = j;
        }
    }
    band
}
/// Compare the 12×16 box at internal column `x0` with the reference; the count of
/// pixels in each band, or the first wrong pixel.
fn dithered_box(
    image: &Image,
    ramp: &[Vec<Rgb>],
    overscan: u32,
    x0: u32,
    band_at: impl Fn(u32, u32) -> usize,
) -> Result<[usize; 4], String> {
    let mut counts = [0; 4];
    for y in TOP..TOP + 16 {
        for x in x0..x0 + 12 {
            let band = band_at(x + overscan, y + overscan);
            counts[band] += 1;
            // Every surface pixel of the internal pixel carries the colour.
            let want = ramp[0][band];
            for (sx, sy) in (0..K).flat_map(|a| (0..K).map(move |b| (a, b))) {
                let got = image.rgb(x * K + sx, y * K + sy);
                if got != want {
                    return Err(format!("pixel ({x}, {y}) is {got:?}, expected {want:?}"));
                }
            }
        }
    }
    Ok(counts)
}
fn dither(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let ramp = load_ramp(ctx)?;
    ctx.prepare_and_draw()?;
    let image = ctx.capture("")?;
    // The pattern is anchored to the render target, which the pixel block pads with
    // `overscan` pixels, so visible pixel (x, y) is target pixel (x + o, y + o).
    let overscan = ctx.capabilities()["pixel"]["overscan"]
        .as_u64()
        .ok_or("the pixel receipt has no overscan")? as u32;
    let boxes = [(0., 0.425), (1., 0.425), (1., 0.375), (0.5, 0.425)];
    let mut assertions = Vec::new();
    for (n, (d, intensity)) in boxes.iter().enumerate() {
        let result = dithered_box(&image, &ramp, overscan, 2 + 16 * n as u32, |x, y| {
            reference_band(&THRESHOLDS, *intensity, *d, x, y)
        });
        assertions.push(Assertion::from(
            &format!("dither {d} at intensity {intensity} matches the Bayer reference"),
            result.map(|counts| format!("{} of 192 pixels in band 2", counts[2])),
        ));
    }
    // dither 0 is the plain step; 1.0 at +0.025 is 10 of 16 cells, -0.025 is 6.
    let upper_cells = |intensity: f64, d: f64| {
        (0..16)
            .filter(|c| reference_band(&THRESHOLDS, intensity, d, c % 4, c / 4) == 2)
            .count()
    };
    assertions.push(Assertion::check(
        "the pattern's coverage follows the distance to the boundary",
        upper_cells(0.425, 0.) == 16
            && upper_cells(0.425, 1.) == 10
            && upper_cells(0.375, 1.) == 6
            && upper_cells(0.425, 0.5) == 12,
        format!(
            "{} {} {} {} cells",
            upper_cells(0.425, 0.),
            upper_cells(0.425, 1.),
            upper_cells(0.375, 1.),
            upper_cells(0.425, 0.5)
        ),
    ));
    // On the uneven ramp a fully lit surface (band 3) dithers only into band 2: the 0.4
    // boundary slides up by at most half of the 0.1 band above it, never past 0.5, so no
    // pixel reaches band 1 (sliding by the 0.3 band below would put ranks 14 and 15 there).
    let uneven = draw(ctx, "uneven", &scene(uneven_bar(), FRONT, 0.), "uneven")?;
    let result = dithered_box(&uneven, &ramp, overscan, 2, |x, y| {
        reference_band(&UNEVEN, UNEVEN_INTENSITY, 1., x, y)
    });
    assertions.push(Assertion::from(
        "an uneven ramp dithers a lit surface one band at most",
        result.and_then(|counts| {
            if counts == [0, 0, 60, 132] {
                Ok(format!("{counts:?} pixels per band"))
            } else {
                Err(format!(
                    "{counts:?} pixels per band, expected [0, 0, 60, 132]"
                ))
            }
        }),
    ));
    Ok(assertions)
}
