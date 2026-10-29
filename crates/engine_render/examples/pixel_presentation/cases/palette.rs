//! Tone `none`, palette-exact output and LUT grading. Scenes are 48 emissive-only quads
//! (black base colour, no light, no ambient, no fog, no image lighting), so each draws
//! exactly its palette colour: 8×6 cells of 24×24 internal pixels at 768×576, k = 4, an
//! orthographic camera and a `pixel_world_size` of 1/32 m, so every edge sits on a texel
//! boundary. The fixture is `test-assets/pixel-art/palette/` (`make_palette.py`); `--palette
//! FILE.json` replaces `palette48.json` in `unlit48` and the counterfactual, while the LUT
//! cases keep the fixture palette their strips were generated from.
//!
//! The strip layout (an `N² × N` image, texel `x = b·N + r`, `y = g`, row 0 at the top)
//! and the Bayer matrix are written out again here, independently of the renderer.
use crate::images::{Image, bars_equal, blocks_uniform, colour_set};
use crate::{Assertion, Case, Ctx};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const PALETTE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../test-assets/pixel-art/palette/palette48.json"
));
const SNAP16: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../test-assets/pixel-art/palette/snap16.png"
));
const SNAP32: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../test-assets/pixel-art/palette/snap32.png"
));
const IDENTITY32: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../test-assets/pixel-art/palette/identity32.png"
));
const GRADE16: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../test-assets/pixel-art/palette/grade16.png"
));

const SURFACE: [u32; 2] = [768, 576];
const K: u32 = 4;
/// Internal pixels per cell side.
const CELL: u32 = 24;
const COLUMNS: usize = 8;
const ROWS: usize = 6;
/// A power of two, so a 24-pixel cell is exactly 0.75 m and every edge is representable.
const PIXEL_WORLD_SIZE: f64 = 0.03125;
const WORLD_CELL: f64 = 0.75;
/// Magenta is not in the palette, so a pixel no quad covers shows.
const CLEAR: [f64; 3] = [1., 0., 1.];
/// The 4×4 Bayer matrix, row by row.
const BAYER: [[u32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

type Rgb = [u8; 3];

fn parse_palette(list: &Value) -> Result<Vec<Rgb>, String> {
    let list = list.as_array().ok_or("the palette is a JSON list")?;
    if list.len() != COLUMNS * ROWS {
        return Err(format!("the palette needs 48 colours, got {}", list.len()));
    }
    list.iter()
        .map(|entry| {
            let hex = entry
                .as_str()
                .and_then(|text| text.strip_prefix('#'))
                .filter(|hex| hex.len() == 6)
                .ok_or_else(|| format!("{entry} is not a #rrggbb string"))?;
            let value = u32::from_str_radix(hex, 16).map_err(|e| format!("{entry}: {e}"))?;
            Ok([(value >> 16) as u8, (value >> 8) as u8, value as u8])
        })
        .collect()
}
fn fixture_palette() -> Vec<Rgb> {
    parse_palette(&serde_json::from_str(PALETTE).expect("palette48.json is JSON"))
        .expect("palette48.json is 48 #rrggbb colours")
}
/// `--palette` when given, else the fixture's.
fn palette_for(ctx: &Ctx) -> Result<Vec<Rgb>, String> {
    ctx.palette
        .as_ref()
        .map_or_else(|| Ok(fixture_palette()), parse_palette)
}

fn linear(byte: u8) -> f64 {
    let c = f64::from(byte) / 255.;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// `post` for a grade (or none) with tone mapping off and everything else neutral.
fn post(lut: Option<Value>, fxaa: bool) -> Value {
    let mut post = json!({"tone_mapping": "none", "exposure": 1, "fxaa": fxaa});
    if let Some(lut) = lut {
        post["lut"] = lut;
    }
    post
}

/// 48 emissive quads, one per palette colour, in 8 columns and 6 rows. With `pixel` the
/// scene is pixel mode at 192×144 internal; without it the camera
/// (`control_camera`) frames the same 6×4.5 m.
fn scene(palette: &[Rgb], hdr: &str, pixel: bool, post: Value) -> Value {
    let mut entities = serde_json::Map::new();
    for (index, colour) in palette.iter().enumerate() {
        let (column, row) = ((index % COLUMNS) as f64, (index / COLUMNS) as f64);
        let at = [
            -(COLUMNS as f64) * WORLD_CELL / 2. + WORLD_CELL * (column + 0.5),
            ROWS as f64 * WORLD_CELL / 2. - WORLD_CELL * (row + 0.5),
            0.,
        ];
        entities.insert(
            format!("e7000000-0000-4000-8000-{:012}", index + 1),
            json!({"label": format!("Cell {index}"), "parent": null, "components": {
                "engine.transform3d@1": {"translation": at, "rotation": [0, 0, 0, 1],
                    "scale": [WORLD_CELL, WORLD_CELL, 0.2]},
                "engine.shape@1": {"kind": "box", "color": [0, 0, 0]},
                "engine.material@1": {"color": [0, 0, 0], "roughness": 1, "metallic": 0,
                    "emissive": colour.map(linear)}
            }}),
        );
    }
    let mut pipeline = json!({
        "hdr": hdr,
        "post": post,
        "environment": {"light_direction": [0, 0, 1], "light_color": [0, 0, 0],
            "ambient": [0, 0, 0], "fog_density": 0, "shadows": false, "exposure": 1,
            "clear_color": CLEAR},
        "views": []
    });
    if pixel {
        pipeline["pixel"] = json!({"pixel_world_size": PIXEL_WORLD_SIZE,
            "min_internal": [192, 144], "max_internal": [192, 144], "fallback": "letterbox"});
    }
    entities.insert(
        "e7000000-0000-4000-8000-000000000100".into(),
        json!({"label": "Render pipeline", "parent": null, "components": {
            "engine.transform3d@1": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
            "engine.render_pipeline@1": pipeline
        }}),
    );
    json!({"schema_version": 1, "id": "e7000000-0000-4000-8000-000000000000",
        "label": "Palette fixture", "entities": entities})
}
/// The camera that frames the 6×4.5 m grid at 192×144 without pixel mode.
fn control_camera() -> Value {
    let mut camera = crate::base_camera();
    camera["ortho_height"] = json!(f64::from(CELL) * ROWS as f64 * PIXEL_WORLD_SIZE);
    camera
}

fn lut(texture: &str, size: u32, filter: &str) -> Value {
    json!({"texture": texture, "size": size, "filter": filter})
}
fn crossfade(a: &str, b: &str, blend: f64, mode: &str) -> Value {
    json!({"texture": a, "size": 16, "filter": "nearest", "blend_to": b, "blend": blend,
        "blend_mode": mode})
}

/// The four strips, admitted under their sha256 ids.
struct Strips {
    snap16: String,
    snap32: String,
    identity32: String,
    grade16: String,
}
impl Strips {
    fn import(ctx: &mut Ctx) -> Result<Self, String> {
        Ok(Self {
            snap16: ctx.import_texture("snap16", SNAP16)?,
            snap32: ctx.import_texture("snap32", SNAP32)?,
            identity32: ctx.import_texture("identity32", IDENTITY32)?,
            grade16: ctx.import_texture("grade16", GRADE16)?,
        })
    }
}

/// A strip decoded for the reference lookup.
struct Cube {
    image: image::RgbImage,
    size: u32,
}
impl Cube {
    fn new(png: &[u8], size: u32) -> Result<Self, String> {
        let image = image::load_from_memory(png)
            .map_err(|e| e.to_string())?
            .to_rgb8();
        if image.dimensions() != (size * size, size) {
            return Err(format!(
                "strip is {:?}, not {size}²×{size}",
                image.dimensions()
            ));
        }
        Ok(Self { image, size })
    }
    /// `nearest`: index `round(v/255 · (N − 1))`, ties up.
    fn nearest(&self, colour: Rgb) -> Rgb {
        let [r, g, b] = colour.map(|v| (u32::from(v) * (self.size - 1) * 2 + 255) / 510);
        self.image.get_pixel(b * self.size + r, g).0
    }
}

fn case(
    name: &str,
    surface: [u32; 2],
    scene: Value,
    run: fn(&mut Ctx) -> Result<Vec<Assertion>, String>,
) -> Case {
    Case {
        name: format!("palette/{name}"),
        surface,
        scene,
        run,
    }
}
pub fn cases() -> Vec<Case> {
    let palette = fixture_palette();
    let plain = scene(&palette, "off", true, post(None, false));
    vec![
        case("unlit48", SURFACE, plain.clone(), unlit48),
        case(
            "unlit48_linear_target_control",
            [CELL * COLUMNS as u32, CELL * ROWS as u32],
            scene(&palette, "off", false, post(None, false)),
            unlit48_linear_target_control,
        ),
        case("identity_lut", SURFACE, plain.clone(), identity_lut),
        case("dither_crossfade", SURFACE, plain, dither_crossfade),
    ]
}

/// The surface rectangle of cell `index` at `scale` surface pixels per internal pixel.
fn cell_rect(index: usize, scale: u32) -> [u32; 4] {
    let side = CELL * scale;
    [
        (index % COLUMNS) as u32 * side,
        (index / COLUMNS) as u32 * side,
        side,
        side,
    ]
}
/// Every cell is exactly its palette colour.
fn cells_exact(image: &Image, palette: &[Rgb], scale: u32) -> Result<String, String> {
    for (index, colour) in palette.iter().enumerate() {
        bars_equal(image, cell_rect(index, scale), *colour)
            .map_err(|e| format!("cell {index} {colour:?}: {e}"))?;
    }
    Ok(format!("{} cells", palette.len()))
}
/// Every colour in the image is one of `allowed`.
fn only_colours(image: &Image, allowed: &BTreeSet<Rgb>) -> Result<String, String> {
    let colours = colour_set(image);
    let strangers: Vec<_> = colours.difference(allowed).take(3).collect();
    if strangers.is_empty() {
        Ok(format!("{} colours", colours.len()))
    } else {
        Err(format!(
            "colours outside the palette, such as {strangers:?}"
        ))
    }
}
fn dimensions(ctx: &Ctx, image: &Image) -> Assertion {
    Assertion::check(
        "capture is the surface",
        [image.width, image.height] == ctx.surface,
        format!("{}x{}", image.width, image.height),
    )
}
/// The `tone` receipt equals `expect` on every key `expect` names.
fn tone_receipt(ctx: &Ctx, name: &str, expect: &Value) -> Assertion {
    let receipt = ctx.capabilities()["tone"].clone();
    let wrong: Vec<String> = expect
        .as_object()
        .expect("expectations are an object")
        .iter()
        .filter(|(key, want)| receipt[key.as_str()] != **want)
        .map(|(key, want)| {
            format!(
                "{key}: expected {want}, receipt has {}",
                receipt[key.as_str()]
            )
        })
        .collect();
    Assertion::check(
        name,
        wrong.is_empty(),
        if wrong.is_empty() {
            receipt.to_string()
        } else {
            wrong.join("; ")
        },
    )
}
fn same_bytes(a: &Image, b: &Image) -> Result<String, String> {
    if (a.width, a.height) != (b.width, b.height) {
        return Err("the images differ in size".into());
    }
    let differing = a
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.rgba.as_chunks::<4>().0)
        .filter(|(p, q)| p != q)
        .count();
    if differing == 0 {
        Ok(format!("{}x{} identical", a.width, a.height))
    } else {
        Err(format!("{differing} pixels differ"))
    }
}

/// 48 unlit sRGB colours are byte-exact: every 96×96 block equals its palette byte, the
/// colour set is the palette (plus the backdrop), and the receipt says so; again with
/// `hdr: auto`, where the float scene is exact after encoding.
fn unlit48(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let palette = palette_for(ctx)?;
    ctx.record("palette", json!(palette));
    let mut allowed: BTreeSet<Rgb> = palette.iter().copied().collect();
    allowed.insert([0, 0, 0]); // the pixel block's default backdrop
    let mut assertions = Vec::new();
    for (label, hdr) in [("", "off"), ("hdr_auto", "auto")] {
        ctx.set_scene(
            if label.is_empty() { "unlit48" } else { label },
            &scene(&palette, hdr, true, post(None, false)),
        )?;
        ctx.prepare_and_draw()?;
        let image = ctx.capture(label)?;
        let float =
            hdr == "auto" && ctx.capabilities()["render_pipeline"]["hdr_supported"] == json!(true);
        let suffix = if label.is_empty() {
            String::new()
        } else {
            format!(" ({hdr})")
        };
        let named = |text: &str| format!("{text}{suffix}");
        assertions.extend([
            dimensions(ctx, &image),
            Assertion::from(
                &named("every 96×96 cell equals its palette byte"),
                cells_exact(&image, &palette, K),
            ),
            Assertion::from(
                &named("the colour set is the palette and the backdrop"),
                only_colours(&image, &allowed),
            ),
            Assertion::from(
                &named("every k×k block is uniform"),
                blocks_uniform(&image, [0, 0], K).map(|n| format!("{n} blocks")),
            ),
            tone_receipt(
                ctx,
                &named("the receipt reports palette_exact"),
                &json!({"tone_mapping": "none", "palette_exact": true, "lut": null,
                    "accumulation": if float { "rgba16float" } else { "rgba8unorm_srgb" }}),
            ),
        ]);
    }
    Ok(assertions)
}

/// The counterfactual: the same colours without the pixel block at 192×144 and
/// `hdr: off` land on the 8-bit linear target, which merges adjacent dark codes. The
/// case proves the exactness test can fail, and reports how far off the target is.
fn unlit48_linear_target_control(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let palette = palette_for(ctx)?;
    ctx.record("palette", json!(palette));
    ctx.set_camera("control", &control_camera())?;
    ctx.set_scene("control", &scene(&palette, "off", false, post(None, false)))?;
    ctx.prepare_and_draw()?;
    let image = ctx.capture("")?;
    let (mut differing, mut dark, mut dark_differing) = (0usize, 0usize, 0usize);
    for (index, colour) in palette.iter().enumerate() {
        let rect = cell_rect(index, 1);
        let mut cell = 0;
        for y in rect[1]..rect[1] + rect[3] {
            for x in rect[0]..rect[0] + rect[2] {
                cell += usize::from(image.rgb(x, y) != *colour);
            }
        }
        differing += cell;
        if colour.iter().all(|v| *v <= 0x30) {
            dark += 1;
            dark_differing += usize::from(cell > 0);
        }
    }
    let total = (image.width * image.height) as usize;
    Ok(vec![
        dimensions(ctx, &image),
        Assertion::check(
            "the 8-bit linear target is not exact for the dark colours (counterfactual)",
            differing > 0 && dark_differing == dark,
            format!(
                "{differing} of {total} pixels differ from the palette; {dark_differing} of {dark} dark cells differ"
            ),
        ),
        tone_receipt(
            ctx,
            "the receipt does not claim exactness",
            &json!({"tone_mapping": "none", "palette_exact": false, "accumulation": "rgba8unorm"}),
        ),
    ])
}

/// An identity strip changes nothing, and neither does a snap strip on its own palette:
/// the unlit scene, PX-6a's 1080×1920 fit scene and the non-pixel composition path (also
/// with FXAA) render the same bytes with and without the grade.
fn identity_lut(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let palette = fixture_palette();
    let strips = Strips::import(ctx)?;
    let mut assertions = Vec::new();
    let draw = |ctx: &mut Ctx, label: &str, scene: &Value| -> Result<Image, String> {
        ctx.set_scene(label, scene)?;
        ctx.prepare_and_draw()?;
        ctx.capture(label)
    };
    let plain = draw(
        ctx,
        "plain",
        &scene(&palette, "off", true, post(None, false)),
    )?;
    for (label, grade) in [
        ("identity32_linear", lut(&strips.identity32, 32, "linear")),
        ("snap16_nearest", lut(&strips.snap16, 16, "nearest")),
        ("snap32_nearest", lut(&strips.snap32, 32, "nearest")),
    ] {
        let graded = draw(
            ctx,
            label,
            &scene(&palette, "off", true, post(Some(grade), false)),
        )?;
        assertions.push(Assertion::from(
            &format!("{label} is byte-identical to no LUT on unlit48"),
            same_bytes(&plain, &graded),
        ));
        // A linear grade interpolates, so the receipt cannot promise the palette; a
        // nearest dither grade only selects.
        let linear = label.ends_with("linear");
        assertions.push(tone_receipt(
            ctx,
            &format!("{label}: the receipt reports palette_exact {}", !linear),
            &json!({"palette_exact": !linear,
                "lut": {"size": if label.contains("32") { 32 } else { 16 },
                    "filter": if linear { "linear" } else { "nearest" },
                    "blend_mode": "dither", "blend_q": 0.0}}),
        ));
    }

    // PX-6a's fit scene: ACES, hdr off, lit primitives.
    ctx.resize([1080, 1920])?;
    let fit = super::all()
        .into_iter()
        .find(|case| case.name == "fit/k4_1080x1920")
        .ok_or("the fit/k4_1080x1920 case is not registered")?
        .scene;
    let mut graded_fit = fit.clone();
    graded_fit["entities"]["e6000000-0000-4000-8000-000000000100"]["components"]["engine.render_pipeline@1"]
        ["post"]["lut"] = lut(&strips.identity32, 32, "linear");
    let plain_fit = draw(ctx, "fit", &fit)?;
    let graded_fit = draw(ctx, "fit_identity32_linear", &graded_fit)?;
    assertions.push(Assertion::from(
        "identity32_linear is byte-identical to no LUT on the 1080×1920 fit scene",
        same_bytes(&plain_fit, &graded_fit),
    ));

    // Without pixel mode the grade runs on the view's display target before composition.
    ctx.resize([CELL * COLUMNS as u32, CELL * ROWS as u32])?;
    ctx.set_camera("control", &control_camera())?;
    let identity = lut(&strips.identity32, 32, "linear");
    for (fxaa, name) in [(false, "the non-pixel composition path"), (true, "FXAA")] {
        let suffix = if fxaa { "_fxaa" } else { "" };
        let plain = draw(
            ctx,
            &format!("control{suffix}"),
            &scene(&palette, "off", false, post(None, fxaa)),
        )?;
        let graded = draw(
            ctx,
            &format!("control{suffix}_lut"),
            &scene(&palette, "off", false, post(Some(identity.clone()), fxaa)),
        )?;
        assertions.push(Assertion::from(
            &format!("identity32_linear is byte-identical to no LUT on {name}"),
            same_bytes(&plain, &graded),
        ));
    }
    Ok(assertions)
}

/// The expected colour of internal pixel `(x, y)`: LUT B when the Bayer value is below
/// `steps`, else LUT A.
fn crossfade_colour(palette: &[Rgb], graded: &[Rgb], steps: u32, [x, y]: [u32; 2]) -> Rgb {
    let index = (y / CELL) as usize * COLUMNS + (x / CELL) as usize;
    if BAYER[(y % 4) as usize][(x % 4) as usize] < steps {
        graded[index]
    } else {
        palette[index]
    }
}

/// A = snap16 and B = grade16: at blend 0, 0.5 and 1 every internal pixel is the colour
/// the Bayer pattern predicts (so the palette is preserved and B's share over each cell
/// is exactly 0, 8/16 and 16/16), editing the blend allocates and compiles nothing, and
/// `mix` at 0.5 interpolates and says it is not palette-exact.
fn dither_crossfade(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let palette = fixture_palette();
    let strips = Strips::import(ctx)?;
    let snap = Cube::new(SNAP16, 16)?;
    let grade = Cube::new(GRADE16, 16)?;
    let snapped: Vec<Rgb> = palette.iter().map(|c| snap.nearest(*c)).collect();
    let graded: Vec<Rgb> = palette.iter().map(|c| grade.nearest(*c)).collect();
    ctx.record("palette", json!(palette));
    ctx.record("graded", json!(graded));
    let mut assertions = vec![Assertion::check(
        "snap16 keeps the palette and grade16 maps each colour to another",
        snapped == palette && graded.iter().zip(&palette).all(|(g, c)| g != c),
        "the fixture strips behave as generated",
    )];
    let allowed: BTreeSet<Rgb> = palette.iter().copied().collect();
    let counters = |ctx: &Ctx| {
        let targets = ctx.capabilities()["render_targets"].clone();
        (
            targets["target_allocations"].clone(),
            targets["pipeline_prepares"].clone(),
        )
    };
    let mut first = None;
    for (label, blend, mode) in [
        ("blend_0", 0., "dither"),
        ("blend_half", 0.5, "dither"),
        ("blend_1", 1., "dither"),
        ("mix_half", 0.5, "mix"),
    ] {
        let grade = crossfade(&strips.snap16, &strips.grade16, blend, mode);
        ctx.set_scene(
            label,
            &scene(&palette, "off", true, post(Some(grade), false)),
        )?;
        ctx.prepare_and_draw()?;
        let image = ctx.capture(label)?;
        let steps = (blend * 16.0_f64).round() as u32;
        let internal = |x: u32, y: u32| image.rgb(x * K, y * K);
        if mode == "dither" {
            let mut wrong = None;
            let mut second = vec![0usize; palette.len()];
            for y in 0..CELL * ROWS as u32 {
                for x in 0..CELL * COLUMNS as u32 {
                    let index = (y / CELL) as usize * COLUMNS + (x / CELL) as usize;
                    let got = internal(x, y);
                    second[index] += usize::from(got == graded[index]);
                    if got != crossfade_colour(&palette, &graded, steps, [x, y]) && wrong.is_none()
                    {
                        wrong = Some(format!("internal pixel ({x}, {y}) is {got:?}"));
                    }
                }
            }
            let share = (CELL * CELL * steps / 16) as usize;
            assertions.extend([
                Assertion::check(
                    &format!("{label}: every pixel is the colour the Bayer pattern predicts"),
                    wrong.is_none(),
                    wrong.unwrap_or_else(|| format!("blend {blend}, {steps}/16")),
                ),
                Assertion::from(
                    &format!("{label}: every pixel is a palette colour"),
                    only_colours(&image, &allowed),
                ),
                Assertion::check(
                    &format!("{label}: B covers exactly {steps}/16 of every cell"),
                    second.iter().all(|count| *count == share),
                    format!("{share} of {} internal pixels per cell", CELL * CELL),
                ),
                Assertion::from(
                    &format!("{label}: every k×k block is uniform"),
                    blocks_uniform(&image, [0, 0], K).map(|n| format!("{n} blocks")),
                ),
                tone_receipt(
                    ctx,
                    &format!("{label}: the receipt stays palette_exact"),
                    &json!({"palette_exact": true, "tone_mapping": "none",
                        "lut": {"size": 16, "filter": "nearest", "blend_mode": "dither",
                            "blend_q": f64::from(steps) / 16.}}),
                ),
            ]);
        } else {
            // Mixing encoded values: each cell is the mean of its two colours.
            let mut off = 0u8;
            for (index, colour) in palette.iter().enumerate() {
                let rect = cell_rect(index, K);
                let got = image.rgb(rect[0] + 1, rect[1] + 1);
                for channel in 0..3 {
                    let mean = (u16::from(colour[channel]) + u16::from(graded[index][channel]))
                        as f64
                        / 2.;
                    off = off.max((f64::from(got[channel]) - mean).abs().ceil() as u8);
                }
            }
            let strangers = colour_set(&image).difference(&allowed).count();
            assertions.extend([
                Assertion::check(
                    "mix_half: each cell is the mean of A and B within a byte",
                    off <= 1,
                    format!("largest deviation {off}"),
                ),
                Assertion::check(
                    "mix_half: mixing leaves the palette",
                    strangers > 0,
                    format!("{strangers} colours outside the palette"),
                ),
                tone_receipt(
                    ctx,
                    "mix_half: the receipt reports palette_exact false",
                    &json!({"palette_exact": false,
                        "lut": {"size": 16, "filter": "nearest", "blend_mode": "mix", "blend_q": 0.5}}),
                ),
            ]);
        }
        let now = counters(ctx);
        let before = first.get_or_insert_with(|| now.clone()).clone();
        assertions.push(Assertion::check(
            &format!("{label}: editing the blend allocates no targets and compiles no pipeline"),
            now == before && before.1.as_u64() > Some(0),
            format!("target_allocations {} pipeline_prepares {}", now.0, now.1),
        ));
    }
    Ok(assertions)
}
