//! Pixel-mode camera snap, sub-pixel compensation and viewport mapping
//! (docs/pixel-presentation.md, "Snapped camera and sub-pixel compensation" and
//! "Viewport mapping"). Three flat unlit spheres seen by an orthographic camera at a
//! non-axis yaw and pitch; every expectation is derived from the camera, never from a
//! stored hash. The f64 reconstruction identity is a unit test in
//! `renderer_camera_snap.rs`.
use crate::images::{Image, blocks_uniform, shift_between};
use crate::{Assertion, Case, Ctx};
use glam::DVec3;
use serde_json::{Value, json};

/// Metres per internal pixel and the fit's scale for the 1080×1920 and 1920×1080 cases.
const S: f64 = 0.0260417;
const K: i32 = 4;
const YAW: f64 = 0.62;
const PITCH: f64 = 0.65;
/// `[0.055, 0.043, 0.086]` as sRGB bytes.
const BACKDROP: [u8; 3] = [14, 11, 22];
/// Frames of the pan sweep and the pan per frame in internal texels.
const FRAMES: usize = 26;
const PAN_STEP: f64 = 0.1;
/// Sweep start, in texels: chosen so no frame sits on a rounding tie (`K·a` ends in
/// .2/.6/.0/.4/.8), and so right and up cross their texel boundaries on different frames.
const START: f64 = 0.05;
const START_UP: f64 = 0.3;
/// Lattice coordinates the camera starts from for the pick cases.
const PICK_BASE: [f64; 2] = [3., -2.];
const RESIDUALS: [f64; 3] = [-0.4, 0., 0.4];

/// Sphere centre in the view plane (metres right, up), radius and colour. They never
/// overlap on screen, so every disc has a clean outline.
const SPHERES: [([f64; 2], f64, [f64; 3]); 3] = [
    ([-1.9, 2.8], 1.3, [0.85, 0.25, 0.20]),
    ([1.7, 0.4], 1.5, [0.20, 0.65, 0.85]),
    ([-0.6, -3.6], 1.4, [0.95, 0.80, 0.15]),
];

fn id(index: usize) -> String {
    format!("e7000000-0000-4000-8000-{:012}", index + 1)
}
/// Camera right and up in f64, the same construction as the renderer's.
fn basis() -> (DVec3, DVec3) {
    let back = DVec3::new(
        YAW.sin() * PITCH.cos(),
        PITCH.sin(),
        YAW.cos() * PITCH.cos(),
    );
    let right = (-back).cross(DVec3::Y).normalize();
    (right, right.cross(-back).normalize())
}
fn centre(index: usize) -> DVec3 {
    let (right, up) = basis();
    let ([x, y], ..) = SPHERES[index];
    right * x + up * y
}

fn pixel_block(compensate: bool) -> Value {
    json!({"pixel_world_size": S, "min_internal": [240, 480], "max_internal": [420, 760],
        "fallback": "letterbox", "backdrop": [0.055, 0.043, 0.086], "overscan": 1,
        "snap_camera": true, "subpixel_compensation": compensate})
}
fn scene(compensate: bool) -> Value {
    let mut entities = serde_json::Map::new();
    for (index, (_, radius, colour)) in SPHERES.iter().enumerate() {
        let at = centre(index);
        entities.insert(
            id(index),
            json!({"label": format!("Sphere {index}"), "parent": null, "components": {
                "engine.transform3d@1": {"translation": at.to_array(), "rotation": [0, 0, 0, 1],
                    "scale": [radius * 2., radius * 2., radius * 2.]},
                "engine.shape@1": {"kind": "sphere", "color": colour},
                "engine.material@1": {"color": colour, "roughness": 0.9, "metallic": 0, "shading": "unlit"}
            }}),
        );
    }
    entities.insert(
        "e7000000-0000-4000-8000-000000000100".into(),
        json!({"label": "Render pipeline", "parent": null, "components": {
            "engine.transform3d@1": {"translation": [0, 0, 0], "rotation": [0, 0, 0, 1], "scale": [1, 1, 1]},
            "engine.render_pipeline@1": {
                "hdr": "off", "post": {"exposure": 1, "fxaa": false},
                "environment": {"light_direction": [-0.35, 0.55, 0.75], "light_color": [3.2, 3.0, 2.8],
                    "ambient": [0.45, 0.5, 0.6], "fog_density": 0, "shadows": false,
                    "clear_color": [0, 0, 0]},
                "pixel": pixel_block(compensate), "views": []
            }
        }}),
    );
    json!({"schema_version": 1, "id": "e7000000-0000-4000-8000-000000000000",
        "label": "Pixel snap fixture", "entities": entities})
}

/// An orthographic (or perspective) camera whose target sits at lattice coordinates
/// `(a, b)`: `a·s` along camera right plus `b·s` along camera up.
fn camera(a: f64, b: f64, projection: &str) -> Value {
    let (right, up) = basis();
    let target = right * (a * S) + up * (b * S);
    json!({"projection": projection, "target": target.to_array(), "yaw": YAW, "pitch": PITCH,
        "distance": if projection == "perspective" { 14 } else { 30 },
        "ortho_height": 12.5, "fov_y": 0.8, "near": 0.05, "far": 100})
}
/// The lattice coordinates the renderer sees, after the camera JSON narrows to f32.
fn lattice(camera: &Value) -> (f64, f64) {
    let (right, up) = basis();
    let target = DVec3::from_array(std::array::from_fn(|axis| {
        camera["target"][axis].as_f64().unwrap() as f32 as f64
    }));
    (target.dot(right) / S, target.dot(up) / S)
}

/// The spheres the browser check rebuilds its discs from.
fn record_spheres(ctx: &mut Ctx) {
    ctx.record(
        "spheres",
        json!({"ids": (0..SPHERES.len()).map(id).collect::<Vec<_>>(),
            "centres": (0..SPHERES.len()).map(|i| centre(i).to_array()).collect::<Vec<_>>(),
            "backdrop": BACKDROP}),
    );
}
fn image(frame: engine_render::CapturedFrame) -> Image {
    Image {
        width: frame.width,
        height: frame.height,
        rgba: frame.rgba,
    }
}
fn draw(ctx: &mut Ctx) -> Result<Image, String> {
    ctx.prepare_and_draw()?;
    Ok(image(ctx.renderer.capture_rgba()?))
}
fn mapping(ctx: &Ctx) -> Value {
    serde_json::from_str(&ctx.renderer.viewport_mapping_json()).expect("mapping is JSON")
}

/// One sphere as displayed: its colour and the surface pixel of its projected centre.
struct Disc {
    id: String,
    colour: [u8; 3],
    centre: [i32; 2],
    projected: [f64; 2],
}
fn discs(ctx: &Ctx, image: &Image) -> Result<Vec<Disc>, String> {
    let points: Vec<[f64; 3]> = (0..SPHERES.len()).map(|i| centre(i).to_array()).collect();
    let projected: Vec<Option<[f64; 3]>> = serde_json::from_str(
        &ctx.renderer
            .project_world_points(&json!(points).to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut result = Vec::new();
    for (index, point) in projected.into_iter().enumerate() {
        let point = point.ok_or("a sphere centre does not project")?;
        let centre = [
            (point[0] * f64::from(ctx.surface[0])).floor() as i32,
            (point[1] * f64::from(ctx.surface[1])).floor() as i32,
        ];
        let inside = (0..image.width as i32).contains(&centre[0])
            && (0..image.height as i32).contains(&centre[1]);
        if !inside {
            return Err(format!(
                "sphere {index} projects outside the surface: {centre:?}"
            ));
        }
        result.push(Disc {
            id: id(index),
            colour: image.rgb(centre[0] as u32, centre[1] as u32),
            centre,
            projected: [point[0], point[1]],
        });
    }
    let unique: std::collections::BTreeSet<_> = result.iter().map(|d| d.colour).collect();
    if unique.len() != result.len() || unique.contains(&BACKDROP) {
        return Err(format!(
            "the sphere centres do not show three distinct sphere colours: {:?}",
            result.iter().map(|d| d.colour).collect::<Vec<_>>()
        ));
    }
    Ok(result)
}

/// The entity displayed at a surface pixel: the disc of that colour, or none.
fn displayed(image: &Image, discs: &[Disc], pixel: [i32; 2]) -> String {
    if !(0..image.width as i32).contains(&pixel[0]) || !(0..image.height as i32).contains(&pixel[1])
    {
        return "(outside)".into();
    }
    let colour = image.rgb(pixel[0] as u32, pixel[1] as u32);
    discs
        .iter()
        .find(|d| d.colour == colour)
        .map(|d| d.id.clone())
        .unwrap_or_default()
}
/// Pick at the centre of a surface pixel.
fn pick(ctx: &Ctx, entities: &[engine_core::RenderEntity], pixel: [i32; 2]) -> String {
    ctx.renderer.pick(
        entities,
        (pixel[0] as f32 + 0.5) / ctx.surface[0] as f32,
        (pixel[1] as f32 + 0.5) / ctx.surface[1] as f32,
    )
}
/// The last pixel of `colour` walking from `from` along `step`.
fn edge(image: &Image, from: [i32; 2], step: [i32; 2], colour: [u8; 3]) -> [i32; 2] {
    let mut at = from;
    loop {
        let next = [at[0] + step[0], at[1] + step[1]];
        if !(0..image.width as i32).contains(&next[0])
            || !(0..image.height as i32).contains(&next[1])
            || image.rgb(next[0] as u32, next[1] as u32) != colour
        {
            return at;
        }
        at = next;
    }
}

/// Probe each disc one texel inside and one texel outside its displayed left, right and
/// top edges. Inside must pick the disc; outside must pick what is displayed there (the
/// neighbour, or nothing). Returns `(failures, results)`; a result is
/// `[disc, edge, picked inside, picked outside]`.
fn probe_picks(ctx: &Ctx, image: &Image, discs: &[Disc], margin: i32) -> (Vec<String>, Vec<Value>) {
    let entities = ctx.entities();
    let (mut failures, mut results) = (Vec::new(), Vec::new());
    for (index, disc) in discs.iter().enumerate() {
        for (name, step) in [("left", [-1, 0]), ("right", [1, 0]), ("top", [0, -1])] {
            let boundary = edge(image, disc.centre, step, disc.colour);
            let inside = [
                boundary[0] - step[0] * margin,
                boundary[1] - step[1] * margin,
            ];
            let outside = [
                boundary[0] + step[0] * margin + step[0],
                boundary[1] + step[1] * margin + step[1],
            ];
            let (hit_in, hit_out) = (pick(ctx, &entities, inside), pick(ctx, &entities, outside));
            let want_out = displayed(image, discs, outside);
            if hit_in != disc.id {
                failures.push(format!(
                    "disc {index} {name}: inside {inside:?} picked '{hit_in}'"
                ));
            }
            if want_out != "(outside)" && hit_out != want_out {
                failures.push(format!(
                    "disc {index} {name}: outside {outside:?} picked '{hit_out}', displayed '{want_out}'"
                ));
            }
            results.push(json!([index, name, hit_in, hit_out]));
        }
    }
    (failures, results)
}
fn verdict(name: &str, failures: Vec<String>, ok: String) -> Assertion {
    Assertion::check(
        name,
        failures.is_empty(),
        if failures.is_empty() {
            ok
        } else {
            failures.join("; ")
        },
    )
}
fn receipt(ctx: &Ctx) -> Value {
    ctx.capabilities()["pixel"].clone()
}
fn residual(receipt: &Value) -> [f64; 2] {
    [
        receipt["residual"][0].as_f64().unwrap_or(f64::NAN),
        receipt["residual"][1].as_f64().unwrap_or(f64::NAN),
    ]
}
fn state_unchanged(ctx: &Ctx, before: &str, what: &str) -> Assertion {
    let after = ctx.state_hash();
    Assertion::check(
        "simulation state unchanged",
        after.as_deref() == Ok(before),
        format!("{what}: {before} -> {after:?}"),
    )
}

fn case(
    name: &str,
    surface: [u32; 2],
    compensate: bool,
    run: fn(&mut Ctx) -> Result<Vec<Assertion>, String>,
) -> Case {
    Case {
        name: format!("snap/{name}"),
        surface,
        scene: scene(compensate),
        run,
    }
}
pub fn cases() -> Vec<Case> {
    vec![
        case("pan_sweep", [1080, 1920], true, pan_sweep),
        case("pick_residuals", [1080, 1920], true, pick_residuals),
        case("bars_pick", [1920, 1080], true, bars_pick),
        case("perspective", [1080, 1920], true, perspective),
        case("state_unchanged", [1080, 1920], true, state_unchanged_case),
    ]
}

struct Sweep {
    /// Measured shifts of each internal frame from the previous, `[0, 0]` for the first.
    internal: Vec<[i32; 2]>,
    composed: Vec<[i32; 2]>,
    expected_internal: Vec<[i32; 2]>,
    expected_composed: Vec<[i32; 2]>,
    residual_error: f64,
    snapped: bool,
    blocks: Result<usize, String>,
}
/// Pan right and up by 0.1 texel per frame through the scene already in `ctx`.
fn run_sweep(ctx: &mut Ctx, compensate: bool) -> Result<Sweep, String> {
    let mut sweep = Sweep {
        internal: vec![],
        composed: vec![],
        expected_internal: vec![],
        expected_composed: vec![],
        residual_error: 0.,
        snapped: true,
        blocks: Ok(0),
    };
    let mut previous: Option<(Image, Image, (f64, f64))> = None;
    for frame in 0..FRAMES {
        let value = camera(
            START + PAN_STEP * frame as f64,
            START_UP + PAN_STEP * frame as f64,
            "orthographic",
        );
        ctx.set_camera(&format!("sweep{frame:02}"), &value)?;
        let composed = draw(ctx)?;
        let internal = image(ctx.renderer.capture_internal_rgba()?);
        let (a, b) = lattice(&value);
        let receipt = receipt(ctx);
        sweep.snapped &= receipt["snap"] == "snapped";
        let residual = residual(&receipt);
        sweep.residual_error = sweep
            .residual_error
            .max((residual[0] - (a - a.round())).abs())
            .max((residual[1] - (b - b.round())).abs());
        if !compensate {
            sweep.blocks = sweep.blocks.and_then(|count| {
                blocks_uniform(&composed, [0, 0], K as u32).map(|blocks| count.max(blocks))
            });
        }
        if let Some((before_internal, before_composed, (before_a, before_b))) = &previous {
            // The camera moves right and up, so the picture moves left and down.
            let step = |now: f64, then: f64| {
                let texels = now.round() as i32 - then.round() as i32;
                let pixels = if compensate {
                    (f64::from(K) * now).round() as i32 - (f64::from(K) * then).round() as i32
                } else {
                    K * texels
                };
                (texels, pixels)
            };
            let ((tx, px), (ty, py)) = (step(a, *before_a), step(b, *before_b));
            sweep.expected_internal.push([-tx, ty]);
            sweep.expected_composed.push([-px, py]);
            sweep
                .internal
                .push(shift_between(before_internal, &internal).unwrap_or([i32::MAX, i32::MAX]));
            sweep
                .composed
                .push(shift_between(before_composed, &composed).unwrap_or([i32::MAX, i32::MAX]));
        } else {
            sweep.expected_internal.push([0, 0]);
            sweep.expected_composed.push([0, 0]);
            sweep.internal.push([0, 0]);
            sweep.composed.push([0, 0]);
        }
        if [0, FRAMES / 2, FRAMES - 1].contains(&frame) {
            let label = ["first", "middle", "last"][[0, FRAMES / 2, FRAMES - 1]
                .iter()
                .position(|f| *f == frame)
                .unwrap()];
            ctx.capture(&format!(
                "{}{label}",
                if compensate { "" } else { "nocomp-" }
            ))?;
        }
        previous = Some((internal, composed, (a, b)));
    }
    Ok(sweep)
}

/// 26 frames panning right and up 0.1 texel at a time. The internal image repeats or moves one
/// texel; the composed image moves `round(k·δ)` surface pixels (compensated) or whole
/// internal pixels (not).
fn pan_sweep(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let mut assertions = Vec::new();
    for compensate in [true, false] {
        if !compensate {
            ctx.set_scene("nocomp", &scene(false))?;
        }
        let before = ctx.state_hash()?;
        let tag = if compensate {
            "compensated"
        } else {
            "uncompensated"
        };
        let sweep = run_sweep(ctx, compensate)?;
        let steps: i32 = sweep.expected_internal.iter().map(|s| -s[0]).sum();
        let total: i32 = sweep.expected_composed.iter().map(|s| -s[0]).sum();
        ctx.record(
            &format!("sweep:{tag}"),
            json!({"internal": sweep.internal, "composed": sweep.composed,
                "expected_internal": sweep.expected_internal, "expected_composed": sweep.expected_composed}),
        );
        assertions.push(Assertion::check(
            &format!("{tag}: the internal image repeats or moves exactly one texel"),
            sweep.internal == sweep.expected_internal
                && sweep
                    .internal
                    .iter()
                    .all(|s| s[0].abs() <= 1 && s[1].abs() <= 1),
            format!("{} one-texel steps, shifts {:?}", steps, sweep.internal),
        ));
        assertions.push(Assertion::check(
            &format!(
                "{tag}: the composed image moves {}",
                if compensate {
                    "round(k·δ) surface pixels"
                } else {
                    "whole internal pixels"
                }
            ),
            sweep.composed == sweep.expected_composed,
            format!("{total} px in total, shifts {:?}", sweep.composed),
        ));
        assertions.push(Assertion::check(
            &format!("{tag}: the receipt reports the snap and its residual"),
            sweep.snapped && sweep.residual_error < 1e-5,
            format!("largest residual error {:e}", sweep.residual_error),
        ));
        if !compensate {
            assertions.push(Assertion::from(
                "uncompensated: every 4×4 block stays uniform",
                sweep.blocks.map(|blocks| format!("{blocks} blocks")),
            ));
        }
        assertions.push(state_unchanged(
            ctx,
            &before,
            &format!("{tag}: 26 draws and captures"),
        ));
    }
    Ok(assertions)
}

/// Nine residuals, three discs: inside the displayed edge picks the disc, just outside
/// picks the neighbour or nothing, and a ray through a projected centre returns to it.
fn pick_residuals(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    record_spheres(ctx);
    let before = ctx.state_hash()?;
    let (mut failures, mut rays, mut table) = (Vec::new(), Vec::new(), Vec::new());
    let mut receipts = Vec::new();
    for rx in RESIDUALS {
        for ry in RESIDUALS {
            let value = camera(PICK_BASE[0] + rx, PICK_BASE[1] + ry, "orthographic");
            let label = format!("r{rx:+}{ry:+}");
            ctx.set_camera(&label, &value)?;
            let image = draw(ctx)?;
            ctx.capture(&label)?;
            let receipt = receipt(ctx);
            let got = residual(&receipt);
            let (a, b) = lattice(&value);
            if receipt["snap"] != "snapped"
                || (got[0] - (a - a.round())).abs() > 1e-5
                || (got[1] - (b - b.round())).abs() > 1e-5
                || (mapping(ctx)["pixel"]["residual"][0].as_f64().unwrap_or(9.) - got[0]).abs()
                    > 1e-12
            {
                failures.push(format!("residual ({rx}, {ry}): receipt {receipt}"));
            }
            let discs = discs(ctx, &image)?;
            let (bad, results) = probe_picks(ctx, &image, &discs, K);
            failures.extend(
                bad.into_iter()
                    .map(|f| format!("residual ({rx}, {ry}) {f}")),
            );
            table.push(json!({"label": label, "residual": [rx, ry], "picks": results}));
            for (index, disc) in discs.iter().enumerate() {
                let ray = ctx
                    .renderer
                    .pointer_ray(disc.projected[0] as f32, disc.projected[1] as f32)?
                    .ok_or("a displayed sphere centre has no pointer ray")?;
                let origin = DVec3::from_array(ray.origin.map(f64::from));
                let direction = DVec3::from_array(ray.direction.map(f64::from));
                let miss = (centre(index) - origin).cross(direction).length();
                rays.push(miss);
                if miss > 2e-3 {
                    failures.push(format!(
                        "residual ({rx}, {ry}) disc {index}: the ray misses the centre by {miss}"
                    ));
                }
            }
            receipts.push(got);
        }
    }
    let current = mapping(ctx);
    ctx.record("mapping", current);
    ctx.record("pick_table", json!(table));
    ctx.record("pick_residuals", json!(receipts));
    Ok(vec![
        verdict(
            "picks hit what is displayed at nine residuals",
            failures,
            format!(
                "9 residuals × 3 discs × 3 edges × inside and outside; largest ray miss {:e}",
                rays.iter().cloned().fold(0., f64::max)
            ),
        ),
        state_unchanged(ctx, &before, "9 draws, captures and 162 picks"),
    ])
}

/// 1920×1080 clamps to 420×540 at k = 2: a tap in a 540-pixel bar addresses nothing.
fn bars_pick(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    record_spheres(ctx);
    let before = ctx.state_hash()?;
    let value = camera(PICK_BASE[0] + 0.3, PICK_BASE[1] - 0.2, "orthographic");
    ctx.set_camera("bars", &value)?;
    let image = draw(ctx)?;
    ctx.capture("")?;
    let entities = ctx.entities();
    let mapping = mapping(ctx);
    ctx.record("mapping", mapping.clone());
    let mut failures = Vec::new();
    let mut bars = 0;
    for x in [0, 100, 539, 1380, 1500, 1919] {
        for y in [0, 300, 540, 1079] {
            bars += 1;
            let (nx, ny) = ((x as f32 + 0.5) / 1920., (y as f32 + 0.5) / 1080.);
            let picked = ctx.renderer.pick(&entities, nx, ny);
            let ray = ctx.renderer.pointer_ray(nx, ny)?;
            let ground = ctx.renderer.ground_point(nx, ny, 0.)?;
            if image.rgb(x as u32, y as u32) != BACKDROP {
                failures.push(format!("({x}, {y}) is not a backdrop pixel"));
            }
            if !picked.is_empty() || ray.is_some() || ground != "null" {
                failures.push(format!(
                    "({x}, {y}): pick '{picked}', ray {ray:?}, ground {ground}"
                ));
            }
        }
    }
    let discs = discs(ctx, &image)?;
    let (bad, results) = probe_picks(ctx, &image, &discs, 2);
    failures.extend(bad);
    for (index, disc) in discs.iter().enumerate() {
        let ray = ctx
            .renderer
            .pointer_ray(disc.projected[0] as f32, disc.projected[1] as f32)?;
        if ray.is_none() || pick(ctx, &entities, disc.centre) != disc.id {
            failures.push(format!("disc {index}: no ray or no pick at its centre"));
        }
    }
    let pixel = &mapping["pixel"];
    let fits = mapping["surface"] == json!([1920, 1080])
        && pixel["k"] == 2
        && pixel["internal"] == json!([420, 540])
        && pixel["origin"] == json!([540, 0])
        && pixel["fit"] == "clamped"
        && mapping["viewport"] == json!([540, 0, 840, 1080]);
    ctx.record("bars_picks", json!(results));
    Ok(vec![
        verdict(
            "a tap in a bar hits nothing; the image still picks",
            failures,
            format!("{bars} bar taps, {} edge probes", results.len() * 2),
        ),
        Assertion::check(
            "viewport mapping reports the clamped fit",
            fits,
            mapping.to_string(),
        ),
        state_unchanged(ctx, &before, "draw, captures and picks"),
    ])
}

/// A perspective camera renders at the internal size, is not snapped, and picks what is
/// displayed through the same target-frame mapping.
fn perspective(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    record_spheres(ctx);
    let before = ctx.state_hash()?;
    ctx.set_camera("perspective", &camera(0.3, 0.2, "perspective"))?;
    let image = draw(ctx)?;
    ctx.capture("")?;
    let internal = image_internal(ctx)?;
    let receipt = receipt(ctx);
    let discs = discs(ctx, &image)?;
    let (failures, results) = probe_picks(ctx, &image, &discs, K);
    ctx.record("perspective_picks", json!(results));
    Ok(vec![
        Assertion::check(
            "the receipt reports a perspective camera as unsnapped",
            receipt["snap"] == "unsupported_perspective" && residual(&receipt) == [0., 0.],
            receipt.to_string(),
        ),
        Assertion::check(
            "the camera renders at the internal size",
            internal == [272, 482] && receipt["internal"] == json!([270, 480]),
            format!("{internal:?}"),
        ),
        Assertion::from(
            "every 4×4 block is uniform",
            blocks_uniform(&image, [0, 0], K as u32).map(|blocks| format!("{blocks} blocks")),
        ),
        verdict(
            "picks hit what is displayed",
            failures,
            format!("{} edge probes", results.len() * 2),
        ),
        state_unchanged(ctx, &before, "draw, captures and picks"),
    ])
}
fn image_internal(ctx: &Ctx) -> Result<[u32; 2], String> {
    let frame = ctx.renderer.capture_internal_rgba()?;
    Ok([frame.width, frame.height])
}

/// Drawing, both captures and every query leave the checkpoint digest alone.
fn state_unchanged_case(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let (mut failures, mut digests) = (Vec::new(), Vec::new());
    for (frame, (a, projection)) in [
        (0.3, "orthographic"),
        (0.6, "orthographic"),
        (0.3, "perspective"),
    ]
    .into_iter()
    .enumerate()
    {
        ctx.set_camera(&format!("state{frame}"), &camera(a, 0.2, projection))?;
        let before = ctx.state_hash()?;
        ctx.prepare_and_draw()?;
        let mut steps = vec![("draw", ctx.state_hash()?)];
        ctx.renderer.capture_rgba()?;
        steps.push(("capture", ctx.state_hash()?));
        ctx.renderer.capture_internal_rgba()?;
        steps.push(("internal capture", ctx.state_hash()?));
        let entities = ctx.entities();
        for (x, y) in [(0.3_f32, 0.3_f32), (0.5, 0.5), (0.9, 0.1)] {
            ctx.renderer.pick(&entities, x, y);
            ctx.renderer.pointer_ray(x, y)?;
            ctx.renderer.ground_point(x, y, 0.)?;
        }
        ctx.renderer.project_world_points("[[0,0,0]]")?;
        let _ = (mapping(ctx), ctx.capabilities());
        steps.push(("queries", ctx.state_hash()?));
        digests.push(before.clone());
        for (name, digest) in steps {
            if digest != before {
                failures.push(format!("frame {frame} {name}: {before} -> {digest}"));
            }
        }
    }
    Ok(vec![verdict(
        "the checkpoint digest is identical around every draw, capture and pick",
        failures,
        format!("3 frames, digest {}", digests[0]),
    )])
}
