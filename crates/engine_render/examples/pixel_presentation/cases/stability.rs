//! Pixel-presentation stability (docs/pixel-presentation.md, "Stability"): entity and
//! group snapping, stable authored shadows, the dither fade and lazily allocated shadow
//! maps. Every expectation derives from the scene or the camera, never from a stored
//! hash. The component-route deleted-root case is `render_extensions`; the
//! `mesh_lod` combination is an `engine_model` scene diagnostic.
use crate::images::{Image, shift_between};
use crate::{Assertion, Case, Ctx};
use glam::DVec3;
use serde_json::{Value, json};

/// Metres per internal pixel and the fit's scale, as in the snap cases.
const S: f64 = 0.0260417;
const K: i32 = 4;
const SURFACE: [u32; 2] = [1080, 1920];
/// Camera of the shadow sweep (a non-axis yaw and pitch, the snap cases' pan sweep).
const YAW: f64 = 0.62;
const PITCH: f64 = 0.65;
const FRAMES: usize = 26;
const PAN_STEP: f64 = 0.1;
/// Sweep start in texels; no frame sits on a rounding tie (see `snap.rs`).
const START: f64 = 0.05;
const START_UP: f64 = 0.3;
/// Cart ticks and the texels it moves per tick.
const TICKS: usize = 40;
const CART_STEP: f64 = 0.1;
const CART_START: f64 = -60.05;

fn id(index: usize) -> String {
    format!("e9000000-0000-4000-8000-{:012}", index + 1)
}
fn transform(at: [f64; 3], scale: [f64; 3]) -> Value {
    json!({"translation": at, "rotation": [0, 0, 0, 1], "scale": scale})
}
fn entity(index: usize, parent: Option<usize>, components: Value) -> (String, Value) {
    (
        id(index),
        json!({"label": format!("Stability {index}"), "parent": parent.map(id), "components": components}),
    )
}
fn unlit(colour: [f64; 3]) -> Value {
    json!({"color": colour, "roughness": 0.9, "metallic": 0, "shading": "unlit"})
}
/// A toon ramp of three bands: shadow, partial shadow, lit. View independent, so a
/// panning camera cannot change a pixel except by moving it.
fn toon(colour: [f64; 3]) -> Value {
    json!({"color": colour, "roughness": 1, "metallic": 0, "shading": "toon",
        "toon": {"thresholds": [0, 0.15, 0.45],
            "bands": [[0.03, 0.03, 0.08], [0.35, 0.3, 0.2], [0.9, 0.8, 0.5]],
            "light_scale": 1, "ambient_scale": 0}})
}
fn pixel_block() -> Value {
    json!({"pixel_world_size": S, "min_internal": [240, 480], "max_internal": [420, 760],
        "fallback": "letterbox", "backdrop": [0.055, 0.043, 0.086], "overscan": 1,
        "snap_camera": true, "subpixel_compensation": true})
}
/// `environment` carries the lighting fields; `extra` adds fields such as `shadow`.
fn pipeline(shadows: bool, extra: Value) -> (String, Value) {
    let mut environment = json!({"light_direction": [-0.5, 0.8, 0.35], "light_color": [1, 1, 1],
        "ambient": [0, 0, 0], "fog_density": 0, "shadows": shadows, "exposure": 1,
        "clear_color": [0, 0, 0]});
    for (key, value) in extra.as_object().expect("environment extras are an object") {
        environment[key] = value.clone();
    }
    entity(
        99,
        None,
        json!({"engine.transform3d@1": transform([0., 0., 0.], [1., 1., 1.]),
            "engine.render_pipeline@1": {"hdr": "off",
                "post": {"tone_mapping": "none", "exposure": 1, "fxaa": false},
                "environment": environment, "pixel": pixel_block(), "views": []}}),
    )
}
fn scene(entities: Vec<(String, Value)>) -> Value {
    let map: serde_json::Map<String, Value> = entities.into_iter().collect();
    json!({"schema_version": 1, "id": "e9000000-0000-4000-8000-000000000000",
        "label": "Pixel stability fixture", "entities": map})
}

fn image(frame: engine_render::CapturedFrame) -> Image {
    Image {
        width: frame.width,
        height: frame.height,
        rgba: frame.rgba,
    }
}
/// Draw the scene in `ctx` and return the composed surface and the internal image.
fn draw(ctx: &mut Ctx) -> Result<(Image, Image), String> {
    ctx.prepare_and_draw()?;
    let composed = image(ctx.renderer.capture_rgba()?);
    let internal = image(ctx.renderer.capture_internal_rgba()?);
    Ok((composed, internal))
}
fn same_pixels(a: &Image, b: &Image) -> bool {
    (a.width, a.height, &a.rgba) == (b.width, b.height, &b.rgba)
}
fn shadow_receipt(ctx: &Ctx) -> Value {
    ctx.capabilities()["shadows"].clone()
}

fn case(name: &str, scene: Value, run: fn(&mut Ctx) -> Result<Vec<Assertion>, String>) -> Case {
    Case {
        name: format!("stability/{name}"),
        surface: SURFACE,
        scene,
        run,
    }
}
pub fn cases() -> Vec<Case> {
    vec![
        case("cart_whole_texels", cart_scene(0, true), cart_whole_texels),
        case(
            "shadows_follow_image",
            shadow_scene(0, true),
            shadows_follow_image,
        ),
        case("dither_coverage", quads_scene(&[]), dither_coverage),
        case("lazy_shadows", shadow_scene(0, false), lazy_shadows),
    ]
}

// ---- cart_whole_texels ---------------------------------------------------------------

/// A cart (a red box root with two child boxes as wheels) `tick` ticks into its drive.
/// The camera looks along -z with right = +x and up = +y, so lattice coordinates are x / S.
fn cart_scene(tick: usize, snap: bool) -> Value {
    let x = (CART_START + CART_STEP * tick as f64) * S;
    let snapped = |group: Option<usize>| {
        if !snap {
            return json!({});
        }
        json!({"engine.pixel_snap@1": group.map_or(json!({}), |g| json!({"group": id(g)}))})
    };
    let mut root = json!({"engine.transform3d@1": transform([x, 0.4, 0.], [1., 1., 1.]),
        "engine.shape@1": {"kind": "box", "color": [1, 0, 0]},
        "engine.material@1": unlit([1., 0., 0.])});
    let mut wheels = Vec::new();
    for (index, (offset, colour)) in [(0.8, [0., 1., 0.]), (-0.8, [0., 0., 1.])]
        .into_iter()
        .enumerate()
    {
        let mut wheel = json!({
            "engine.transform3d@1": transform([offset, -0.6, 0.], [0.4, 0.4, 0.4]),
            "engine.shape@1": {"kind": "box", "color": colour},
            "engine.material@1": unlit(colour)});
        wheel
            .as_object_mut()
            .unwrap()
            .extend(snapped(Some(0)).as_object().unwrap().clone());
        wheels.push(entity(index + 1, Some(0), wheel));
    }
    root.as_object_mut()
        .unwrap()
        .extend(snapped(None).as_object().unwrap().clone());
    let mut entities = vec![entity(0, None, root)];
    entities.extend(wheels);
    entities.push(pipeline(false, json!({})));
    scene(entities)
}

/// A wheel whose group root (`id(0)`) is not in the scene, as after the root's deletion
/// under the retain policy. `snap` keeps or drops its `engine.pixel_snap@1`.
fn orphan_scene(snap: bool) -> Value {
    let mut components = json!({
        "engine.transform3d@1": transform([0.8 + 0.3 * S, -0.2 + 0.4 * S, 0.], [0.4, 0.4, 0.4]),
        "engine.shape@1": {"kind": "box", "color": [0, 1, 0]},
        "engine.material@1": unlit([0., 1., 0.])});
    if snap {
        components["engine.pixel_snap@1"] = json!({"group": id(0)});
    }
    scene(vec![
        entity(1, None, components),
        pipeline(false, json!({})),
    ])
}

/// Bounding box `[x0, y0, x1, y1]` of the pixels of `colour`.
fn bounds_of(image: &Image, colour: [u8; 3]) -> Option<[i32; 4]> {
    let mut found: Option<[i32; 4]> = None;
    for y in 0..image.height {
        for x in 0..image.width {
            if image.rgb(x, y) == colour {
                let (x, y) = (x as i32, y as i32);
                found = Some(found.map_or([x, y, x, y], |b| {
                    [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)]
                }));
            }
        }
    }
    found
}
struct Drive {
    shifts: Vec<[i32; 2]>,
    /// Left edge of each wheel and the root's bounding boxes, per frame, relative to the root.
    offsets: Vec<[i32; 4]>,
    missing: bool,
}
fn drive(ctx: &mut Ctx, snap: bool) -> Result<Drive, String> {
    let tag = if snap { "snap" } else { "plain" };
    let mut result = Drive {
        shifts: Vec::new(),
        offsets: Vec::new(),
        missing: false,
    };
    let mut previous: Option<Image> = None;
    for tick in 0..=TICKS {
        ctx.set_scene(&format!("cart:{tag}:{tick:02}"), &cart_scene(tick, snap))?;
        let (_, internal) = draw(ctx)?;
        let boxes = [[255, 0, 0], [0, 255, 0], [0, 0, 255]].map(|c| bounds_of(&internal, c));
        match boxes {
            [Some(root), Some(green), Some(blue)] => result.offsets.push([
                green[0] - root[0],
                green[1] - root[1],
                blue[0] - root[0],
                blue[1] - root[1],
            ]),
            _ => result.missing = true,
        }
        if let Some(before) = &previous {
            result
                .shifts
                .push(shift_between(before, &internal).unwrap_or([i32::MAX, i32::MAX]));
        }
        if tick == 0 || tick == TICKS {
            ctx.capture(&format!(
                "{tag}-{}",
                if tick == 0 { "first" } else { "last" }
            ))?;
        }
        previous = Some(internal);
    }
    Ok(result)
}
fn cart_whole_texels(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    // The lattice coordinate of the root at each tick, in the f32 the scene carries.
    let lattice = |tick: usize| f64::from(((CART_START + CART_STEP * tick as f64) * S) as f32) / S;
    let expected: Vec<[i32; 2]> = (1..=TICKS)
        .map(|t| [lattice(t).round() as i32 - lattice(t - 1).round() as i32, 0])
        .collect();
    let snapped = drive(ctx, true)?;
    let plain = drive(ctx, false)?;
    ctx.record("cart", json!({"ticks": TICKS, "expected": expected}));
    // A member whose group root is gone draws unsnapped and is counted once.
    ctx.set_scene("orphan", &orphan_scene(true))?;
    let (orphan, _) = draw(ctx)?;
    let receipt = ctx.capabilities()["stability"].clone();
    ctx.set_scene("orphan-plain", &orphan_scene(false))?;
    let (plain_orphan, _) = draw(ctx)?;
    let constant = |offsets: &[[i32; 4]]| offsets.windows(2).all(|w| w[0] == w[1]);
    let whole = |shifts: &[[i32; 2]]| shifts.iter().all(|s| s[1] == 0 && (0..=1).contains(&s[0]));
    let moved: i32 = snapped.shifts.iter().map(|s| s[0]).sum();
    Ok(vec![
        Assertion::check(
            "each internal frame repeats or moves exactly one texel",
            snapped.shifts == expected && whole(&snapped.shifts),
            format!(
                "{moved} one-texel steps over {TICKS} ticks, shifts {:?}",
                snapped.shifts
            ),
        ),
        Assertion::check(
            "the cart and its wheels never separate",
            !snapped.missing && constant(&snapped.offsets),
            format!(
                "wheel offsets from the root {:?}",
                snapped.offsets.first().unwrap_or(&[0; 4])
            ),
        ),
        Assertion::check(
            "counterfactual: without pixel_snap the motion is not a whole shift",
            plain.missing || !whole(&plain.shifts) || !constant(&plain.offsets),
            format!(
                "unsnapped shifts {:?}",
                plain
                    .shifts
                    .iter()
                    .map(|s| if s[0] == i32::MAX {
                        "none".into()
                    } else {
                        format!("{s:?}")
                    })
                    .collect::<Vec<String>>()
            ),
        ),
        Assertion::check(
            "a member whose group root is missing draws unsnapped and is counted once",
            receipt["snap_groups_missing"] == 1
                && receipt["snap_entities"] == 0
                && receipt["pixel_snap"] == "active"
                && same_pixels(&orphan, &plain_orphan),
            receipt.to_string(),
        ),
    ])
}

// ---- shadows_follow_image ------------------------------------------------------------

/// Camera right and up in f64, the renderer's construction.
fn basis() -> (DVec3, DVec3) {
    let back = DVec3::new(
        YAW.sin() * PITCH.cos(),
        PITCH.sin(),
        YAW.cos() * PITCH.cos(),
    );
    let right = (-back).cross(DVec3::Y).normalize();
    (right, right.cross(-back).normalize())
}
fn camera(a: f64, b: f64) -> Value {
    let (right, up) = basis();
    let target = right * (a * S) + up * (b * S);
    json!({"projection": "orthographic", "target": target.to_array(), "yaw": YAW, "pitch": PITCH,
        "distance": 30, "ortho_height": 12.5, "fov_y": 0.8, "near": 0.05, "far": 100})
}
/// The lattice coordinates the renderer sees, after the camera JSON narrows to f32.
fn lattice(camera: &Value) -> (f64, f64) {
    let (right, up) = basis();
    let target = DVec3::from_array(std::array::from_fn(|axis| {
        camera["target"][axis].as_f64().unwrap() as f32 as f64
    }));
    (target.dot(right) / S, target.dot(up) / S)
}

/// Toon ground and two casters whose shadows cross the view; a far box off the right
/// edge of the screen moves with `frame` (it changes the scene bounds a refit follows,
/// never a visible pixel). `authored` adds the fixed shadow box.
fn shadow_scene(frame: usize, authored: bool) -> Value {
    let (right, _) = basis();
    let marker = right * (60. + 0.1 * frame as f64);
    let extra = if authored {
        json!({"shadow": {"bounds": {"center": [0, 0, 0], "radius": 9}, "map_size": 1024, "snap": true}})
    } else {
        json!({})
    };
    let body = |index: usize, at: [f64; 3], scale: [f64; 3], colour: [f64; 3]| {
        entity(
            index,
            None,
            json!({"engine.transform3d@1": transform(at, scale),
                "engine.shape@1": {"kind": "box", "color": colour},
                "engine.material@1": toon(colour)}),
        )
    };
    scene(vec![
        body(0, [0., -0.1, 0.], [40., 0.2, 40.], [1., 1., 1.]),
        body(1, [0.5, 1.25, -0.5], [1.53, 2.47, 1.49], [1., 1., 1.]),
        body(2, [-2.1, 2.2, 1.], [1.07, 0.61, 1.23], [1., 1., 1.]),
        body(3, marker.to_array(), [1.5, 1.5, 1.5], [1., 1., 1.]),
        pipeline(true, extra),
    ])
}

struct Sweep {
    internal: Vec<[i32; 2]>,
    composed: Vec<[i32; 2]>,
    expected_internal: Vec<[i32; 2]>,
    expected_composed: Vec<[i32; 2]>,
}
fn sweep(ctx: &mut Ctx, authored: bool) -> Result<Sweep, String> {
    let tag = if authored { "authored" } else { "refit" };
    let mut result = Sweep {
        internal: vec![],
        composed: vec![],
        expected_internal: vec![],
        expected_composed: vec![],
    };
    let mut previous: Option<(Image, Image, (f64, f64))> = None;
    for frame in 0..FRAMES {
        let view = camera(
            START + PAN_STEP * frame as f64,
            START_UP + PAN_STEP * frame as f64,
        );
        ctx.set_scene(
            &format!("shadow:{tag}:{frame:02}"),
            &shadow_scene(frame, authored),
        )?;
        ctx.set_camera(&format!("sweep{frame:02}"), &view)?;
        let (composed, internal) = draw(ctx)?;
        let (a, b) = lattice(&view);
        if let Some((before_internal, before_composed, (before_a, before_b))) = &previous {
            // The camera moves right and up, so the picture moves left and down.
            let texels = |now: f64, then: f64| now.round() as i32 - then.round() as i32;
            let pixels = |now: f64, then: f64| {
                (f64::from(K) * now).round() as i32 - (f64::from(K) * then).round() as i32
            };
            result
                .expected_internal
                .push([-texels(a, *before_a), texels(b, *before_b)]);
            result
                .expected_composed
                .push([-pixels(a, *before_a), pixels(b, *before_b)]);
            result
                .internal
                .push(shift_between(before_internal, &internal).unwrap_or([i32::MAX, i32::MAX]));
            result
                .composed
                .push(shift_between(before_composed, &composed).unwrap_or([i32::MAX, i32::MAX]));
        }
        if [0, FRAMES - 1].contains(&frame) {
            ctx.capture(&format!(
                "{tag}-{}",
                if frame == 0 { "first" } else { "last" }
            ))?;
        }
        previous = Some((internal, composed, (a, b)));
    }
    Ok(result)
}
fn shadows_follow_image(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let authored = sweep(ctx, true)?;
    let authored_receipt = shadow_receipt(ctx);
    let refit = sweep(ctx, false)?;
    let refit_receipt = shadow_receipt(ctx);
    ctx.record(
        "sweep",
        json!({"expected_internal": authored.expected_internal,
            "expected_composed": authored.expected_composed, "frames": FRAMES}),
    );
    let steps: i32 = authored.expected_internal.iter().map(|s| -s[0]).sum();
    let refit_exact =
        refit.internal == refit.expected_internal && refit.composed == refit.expected_composed;
    let mut assertions = vec![
        Assertion::check(
            "authored shadows: the internal image repeats or moves exactly one texel",
            authored.internal == authored.expected_internal
                && authored
                    .internal
                    .iter()
                    .all(|s| s[0].abs() <= 1 && s[1].abs() <= 1),
            format!("{steps} one-texel steps, shifts {:?}", authored.internal),
        ),
        Assertion::check(
            "authored shadows: the composed image moves round(k·δ) surface pixels",
            authored.composed == authored.expected_composed,
            format!("{:?}", authored.composed),
        ),
        Assertion::check(
            "authored shadows: the receipt reports the box and a 1024 map",
            authored_receipt["mode"] == "authored"
                && authored_receipt["map_size"] == 1024
                && authored_receipt["directional_allocated"] == true
                && authored_receipt["shadow_bytes"] == 1024 * 1024 * 4,
            authored_receipt.to_string(),
        ),
        Assertion::check(
            "refit receipt reports the refit",
            refit_receipt["mode"] == "refit",
            refit_receipt.to_string(),
        ),
    ];
    // The counterfactual: without the block a moving off-screen box re-fits the light
    // box every frame, so the shadow edge pixels stop shifting whole.
    assertions.push(Assertion::check(
        if refit_exact {
            "counterfactual skipped: the refit sweep also shifts exactly"
        } else {
            "counterfactual: without the block the refit sweep is not a whole shift"
        },
        true,
        if refit_exact {
            format!("the refit sweep passed too: {:?}", refit.internal)
        } else {
            let bad = refit
                .internal
                .iter()
                .zip(&refit.expected_internal)
                .filter(|(a, b)| a != b)
                .count();
            format!(
                "{bad} of {} frames break the whole-shift pattern",
                refit.internal.len()
            )
        },
    ));
    Ok(assertions)
}

// ---- dither_coverage -----------------------------------------------------------------

/// A flat unlit quad (a thin box facing the camera) at depth `z`, optionally faded.
struct Quad {
    z: f64,
    colour: [f64; 3],
    fade: Option<f64>,
}
fn quads_scene(quads: &[Quad]) -> Value {
    let mut entities: Vec<_> = quads
        .iter()
        .enumerate()
        .map(|(index, quad)| {
            let mut components = json!({
                "engine.transform3d@1": transform([0., 0., quad.z], [20., 20., 0.1]),
                "engine.shape@1": {"kind": "box", "color": quad.colour},
                "engine.material@1": unlit(quad.colour)});
            if let Some(fade) = quad.fade {
                components["engine.dither_fade@1"] = json!({"fade": fade});
            }
            entity(index, None, components)
        })
        .collect();
    entities.push(pipeline(false, json!({})));
    scene(entities)
}
/// The visible image region whose sides are multiples of the 4×4 Bayer tile; every
/// such window holds each pattern cell equally often.
const REGION: [u32; 2] = [264, 480];
/// How many pixels of the region are nearer red, blue or the black clear colour.
fn counts(image: &Image) -> [u32; 3] {
    let mut counts = [0; 3];
    for y in 0..REGION[1] {
        for x in 0..REGION[0] {
            let [r, _, b] = image.rgb(x, y);
            counts[if r > 128 {
                0
            } else if b > 128 {
                1
            } else {
                2
            }] += 1;
        }
    }
    counts
}
fn dither_coverage(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let total = REGION[0] * REGION[1];
    let mut assertions = Vec::new();
    // One quad at fade 0, 0.5, 1 and -1: coverage 100%, 50%, 0% and nothing drawn.
    let mut singles = Vec::new();
    for (fade, expected) in [(0., total), (0.5, total / 2), (1., 0), (-1., 0)] {
        let label = format!("fade{fade}");
        ctx.set_scene(
            &label,
            &quads_scene(&[Quad {
                z: 0.,
                colour: [1., 0., 0.],
                fade: Some(fade),
            }]),
        )?;
        let (_, internal) = draw(ctx)?;
        // 270x480 visible plus the one-texel overscan on each side.
        if (internal.width, internal.height) != (272, 482) {
            return Err(format!(
                "internal image is {}x{}, not 272x482",
                internal.width, internal.height
            ));
        }
        let covered = counts(&internal)[0];
        singles.push(json!([fade, expected]));
        assertions.push(Assertion::check(
            &format!("fade {fade} covers {}% of the quad", expected * 100 / total),
            covered == expected,
            format!("{covered} of {total} pixels"),
        ));
        if fade == -1. {
            ctx.capture("fade-minus-one")?;
            let skipped = ctx.capabilities()["stability"]["dither_fade_skipped"].clone();
            assertions.push(Assertion::check(
                "fade -1 draws nothing and the receipt counts the skip",
                skipped == 1,
                format!("dither_fade_skipped {skipped}"),
            ));
        }
    }
    // A at 0.25 behind and B at -0.75 in front cover every pixel exactly once.
    ctx.set_scene(
        "pair",
        &quads_scene(&[
            Quad {
                z: 0.,
                colour: [1., 0., 0.],
                fade: Some(0.25),
            },
            Quad {
                z: 0.5,
                colour: [0., 0., 1.],
                fade: Some(-0.75),
            },
        ]),
    )?;
    let (_, internal) = draw(ctx)?;
    ctx.capture("pair")?;
    let [red, blue, clear] = counts(&internal);
    ctx.record(
        "coverage",
        json!({"region": REGION, "singles": singles, "pair": [red, blue, clear]}),
    );
    assertions.push(Assertion::check(
        "A at 0.25 and B at -0.75 cover every overlap pixel exactly once",
        (red, blue, clear) == (total * 3 / 4, total / 4, 0),
        format!("A-only {red}, B {blue}, neither {clear} of {total}"),
    ));
    assertions.push(pair_in_shadow(ctx)?);
    Ok(assertions)
}

/// The shadow cast by the pair equals the one cast by an opaque quad: two unlit boxes
/// of identical geometry at fades 0.25 and -0.75 against one opaque box over a
/// shadow-receiving toon ground, from the shadow sweep's camera.
fn pair_in_shadow(ctx: &mut Ctx) -> Result<Assertion, String> {
    let caster = |index: usize, fade: Option<f64>| {
        let mut components = json!({
            "engine.transform3d@1": transform([0.5, 1.25, -0.5], [1.53, 2.47, 1.49]),
            "engine.shape@1": {"kind": "box", "color": [1, 0, 1]},
            "engine.material@1": unlit([1., 0., 1.])});
        if let Some(fade) = fade {
            components["engine.dither_fade@1"] = json!({"fade": fade});
        }
        entity(index, None, components)
    };
    let ground = entity(
        0,
        None,
        json!({"engine.transform3d@1": transform([0., -0.1, 0.], [40., 0.2, 40.]),
            "engine.shape@1": {"kind": "box", "color": [1, 1, 1]},
            "engine.material@1": toon([1., 1., 1.])}),
    );
    let variant = |casters: Vec<(String, Value)>| {
        let mut entities = vec![ground.clone()];
        entities.extend(casters);
        entities.push(pipeline(true, json!({})));
        scene(entities)
    };
    ctx.set_camera("shadow-pair", &camera(START, START_UP))?;
    let mut images = Vec::new();
    for (label, casters) in [
        ("opaque", vec![caster(1, None)]),
        (
            "halves",
            vec![caster(1, Some(0.25)), caster(2, Some(-0.75))],
        ),
        ("half-only", vec![caster(1, Some(0.25))]),
    ] {
        ctx.set_scene(&format!("shadow-{label}"), &variant(casters))?;
        let (_, internal) = draw(ctx)?;
        ctx.capture(&format!("shadow-{label}"))?;
        images.push(internal);
    }
    let (equal, differs) = (
        same_pixels(&images[0], &images[1]),
        !same_pixels(&images[0], &images[2]),
    );
    Ok(Assertion::check(
        "the shadow cast by the A/B pair equals the opaque quad's, and A alone differs",
        equal && differs,
        format!("pair equals opaque: {equal}; A alone differs: {differs}"),
    ))
}

// ---- lazy_shadows --------------------------------------------------------------------

fn lazy_shadows(ctx: &mut Ctx) -> Result<Vec<Assertion>, String> {
    let mut assertions = Vec::new();
    let unallocated = |receipt: &Value| {
        receipt["directional_allocated"] == false
            && receipt["local_atlas_allocated"] == false
            && receipt["shadow_bytes"] == 0
    };
    let fresh = shadow_receipt(ctx);
    assertions.push(Assertion::check(
        "the renderer before any draw allocates no shadow map",
        unallocated(&fresh),
        fresh.to_string(),
    ));

    // shadows: false with a caster in the scene.
    let mut off = shadow_scene(0, false);
    off["entities"][id(99).as_str()]["components"]["engine.render_pipeline@1"]["environment"]["shadows"] =
        json!(false);
    ctx.set_scene("shadows-off", &off)?;
    ctx.set_camera("lazy", &camera(START, START_UP))?;
    ctx.prepare_and_draw()?;
    let receipt = shadow_receipt(ctx);
    assertions.push(Assertion::check(
        "a scene with shadows: false reports both maps unallocated and zero bytes",
        unallocated(&receipt),
        receipt.to_string(),
    ));

    // The refit scene allocates today's 2048 map on the first frame that casts.
    ctx.set_scene("refit", &shadow_scene(0, false))?;
    ctx.prepare_and_draw()?;
    ctx.capture("refit")?;
    let refit = shadow_receipt(ctx);
    let size = refit["map_size"].as_u64().unwrap_or(0);
    assertions.push(Assertion::check(
        "the first frame with a caster allocates the directional map only",
        refit["directional_allocated"] == true
            && refit["local_atlas_allocated"] == false
            && size >= 512
            && refit["shadow_bytes"] == size * size * 4
            && refit["mode"] == "refit",
        refit.to_string(),
    ));

    // The authored 1024 box replaces it with a 4 MiB map.
    ctx.set_scene("authored", &shadow_scene(0, true))?;
    ctx.prepare_and_draw()?;
    let authored = shadow_receipt(ctx);
    assertions.push(Assertion::check(
        "an authored map_size 1024 allocates a 4 MiB directional map",
        authored["mode"] == "authored"
            && authored["map_size"] == 1024
            && authored["shadow_bytes"] == 1024 * 1024 * 4,
        authored.to_string(),
    ));

    // A shadowed local light allocates the atlas.
    let mut local = shadow_scene(0, true);
    local["entities"][id(50).as_str()] = json!({"label": "Lamp", "parent": null, "components": {
        "engine.transform3d@1": transform([0., 4., 0.], [1., 1., 1.]),
        "engine.light@1": {"kind": "point", "color": [1, 1, 1], "intensity": 5, "range": 12,
            "cast_shadows": true}}});
    ctx.set_scene("local", &local)?;
    ctx.prepare_and_draw()?;
    let with_atlas = shadow_receipt(ctx);
    let atlas = with_atlas["local_atlas_size"].as_u64().unwrap_or(0);
    let counters = ctx.capabilities()["render_targets"]["allocation_bytes"]
        .as_u64()
        .unwrap_or(0);
    assertions.push(Assertion::check(
        "a local-light plan with faces allocates the atlas, and allocation_bytes includes the maps",
        with_atlas["local_atlas_allocated"] == true
            && with_atlas["shadow_bytes"].as_u64() == Some(1024 * 1024 * 4 + atlas * atlas * 4)
            && counters >= with_atlas["shadow_bytes"].as_u64().unwrap_or(u64::MAX),
        format!("{with_atlas}, allocation_bytes {counters}"),
    ));
    ctx.record(
        "lazy",
        json!({"fresh": fresh, "off": receipt, "refit": refit, "authored": authored,
            "local": with_atlas}),
    );
    Ok(assertions)
}
