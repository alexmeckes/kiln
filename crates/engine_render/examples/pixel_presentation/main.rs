//! Native goldens for pixel presentation (docs/pixel-presentation.md, "Verification").
//! No window, no game: a primitives-only fixture rendered by the offscreen renderer.
//!
//! `cargo run -p engine_render --features native --example pixel_presentation --locked
//! -- NEW_DIR [--case PREFIX] [--palette FILE.json] [--bench]`
//!
//! Each case in `cases/` renders scenes at a surface size and returns assertions.
//! `NEW_DIR/native.json` reports them, one PNG per capture sits beside it and
//! `fixture.json` carries the scenes, surfaces and expected values that
//! `scripts/check-pixel-presentation-browser.mjs` replays on WebGPU and WebGL2.
mod cases;
mod images;

use engine_core::{Engine, EngineBuilder};
use engine_model::Scene;
use engine_render::SceneRenderer;
use images::Image;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

/// The camera every case starts with. Pixel mode resizes an orthographic camera's
/// projection to the target, so only its direction and target matter.
pub fn base_camera() -> Value {
    json!({"projection":"orthographic","target":[0,0,0],"yaw":0,"pitch":0,"distance":30,
        "ortho_height":12.5,"fov_y":0.8,"near":0.05,"far":100})
}

pub struct Assertion {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}
impl Assertion {
    pub fn check(name: &str, passed: bool, detail: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            passed,
            detail: detail.into(),
        }
    }
    /// A helper's `Ok(detail)` passes and its `Err(detail)` fails.
    pub fn from(name: &str, result: Result<impl ToString, impl ToString>) -> Self {
        match result {
            Ok(detail) => Self::check(name, true, detail.to_string()),
            Err(detail) => Self::check(name, false, detail.to_string()),
        }
    }
    fn json(&self) -> Value {
        json!({"name": self.name, "passed": self.passed, "detail": self.detail})
    }
}

/// `name` is `<module>/<case>`; `--case` filters by prefix. `scene` is a complete
/// authored scene the browser check replays through `WasmSimulation`.
pub struct Case {
    pub name: String,
    pub surface: [u32; 2],
    pub scene: Value,
    pub run: fn(&mut Ctx) -> Result<Vec<Assertion>, String>,
}

pub struct Ctx {
    pub renderer: SceneRenderer,
    pub surface: [u32; 2],
    /// `--palette FILE.json`, for the cases that take a colour list.
    pub palette: Option<Value>,
    /// `--bench`: enables the timing cases, which never run by default.
    pub bench: bool,
    name: String,
    output: PathBuf,
    engine: Engine,
    data: Map<String, Value>,
    captures: Vec<Value>,
}

fn build_engine(scene: &Value) -> Result<Engine, String> {
    let scene: Scene = serde_json::from_value(scene.clone()).map_err(|e| e.to_string())?;
    let mut builder = EngineBuilder::new();
    builder.add_plugin(engine_features::FeaturesPlugin)?;
    builder.build(scene, 17)
}
impl Ctx {
    async fn new(case: &Case, output: &std::path::Path, options: &Options) -> Result<Self, String> {
        let mut renderer = SceneRenderer::create_native_offscreen(case.surface).await?;
        renderer.set_grid(false);
        renderer.set_gizmos(false);
        renderer.set_camera(&base_camera().to_string())?;
        Ok(Self {
            renderer,
            surface: case.surface,
            palette: options.palette.clone(),
            bench: options.bench,
            name: case.name.clone(),
            output: output.to_owned(),
            engine: build_engine(&case.scene)?,
            data: Map::new(),
            captures: Vec::new(),
        })
    }

    /// Replace the simulation with another scene. `label` names it in `fixture.json`,
    /// so the browser check can build the same one.
    pub fn set_scene(&mut self, label: &str, scene: &Value) -> Result<(), String> {
        self.engine = build_engine(scene)?;
        self.record(&format!("scene:{label}"), scene.clone());
        Ok(())
    }
    pub fn set_camera(&mut self, label: &str, camera: &Value) -> Result<(), String> {
        self.renderer.set_camera(&camera.to_string())?;
        self.record(&format!("camera:{label}"), camera.clone());
        Ok(())
    }
    /// Values the browser check reads back: expected receipts and scene variants.
    pub fn record(&mut self, key: &str, value: Value) {
        self.data.insert(key.into(), value);
    }
    /// Admit a texture asset (PNG bytes) under its sha256 id and return the id. `label`
    /// names the bytes in `fixture.json` (as hex), so the browser check admits the same asset.
    pub fn import_texture(&mut self, label: &str, bytes: &[u8]) -> Result<String, String> {
        let id = format!("{:x}", Sha256::digest(bytes));
        self.renderer.import_texture(&id, bytes)?;
        let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        self.record(&format!("texture:{label}"), json!({"id": id, "hex": hex}));
        Ok(id)
    }
    pub fn resize(&mut self, surface: [u32; 2]) -> Result<(), String> {
        self.renderer.resize(surface[0], surface[1])?;
        self.surface = surface;
        Ok(())
    }

    /// Admit the scene's render pipeline, draw it, and prove drawing left the
    /// simulation state untouched.
    pub fn prepare_and_draw(&mut self) -> Result<(), String> {
        let before = self.state_hash()?;
        let entities = self.engine.presentation_ref();
        pollster::block_on(self.renderer.prepare_scene_render_pipeline(entities)?)?;
        self.renderer.set_presentation_time(0.)?;
        self.renderer.draw_entities(entities, &[])?;
        if self.state_hash()? != before {
            return Err("Drawing mutated the simulation state".into());
        }
        Ok(())
    }
    /// Read the last frame back. `label` (empty for the case's main capture) names
    /// the PNG and the capture record.
    pub fn capture(&mut self, label: &str) -> Result<Image, String> {
        let frame = self.renderer.capture_rgba()?;
        let stem = self.name.replace('/', "-");
        let png = if label.is_empty() {
            format!("{stem}.png")
        } else {
            format!("{stem}-{label}.png")
        };
        std::fs::write(self.output.join(&png), frame.png_bytes()?).map_err(|e| e.to_string())?;
        self.captures.push(json!({
            "label": label, "png": png, "size": [frame.width, frame.height],
            "pixel_sha256": frame.pixel_sha256()
        }));
        Ok(Image {
            width: frame.width,
            height: frame.height,
            rgba: frame.rgba,
        })
    }
    /// Write `image` beside the captures as `<case>-<label>.png` (contact sheets).
    pub fn save_png(&self, label: &str, image: &Image) -> Result<(), String> {
        let path = self
            .output
            .join(format!("{}-{label}.png", self.name.replace('/', "-")));
        image::save_buffer(
            path,
            &image.rgba,
            image.width,
            image.height,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())
    }
    pub fn capabilities(&self) -> Value {
        serde_json::from_str(&self.renderer.capabilities_json()).expect("capabilities are JSON")
    }
    /// The simulation's presentation entities, for the renderer's picking queries.
    pub fn entities(&self) -> Vec<engine_core::RenderEntity> {
        self.engine.presentation()
    }
    /// The checksum of the simulation checkpoint.
    pub fn state_hash(&self) -> Result<String, String> {
        Ok(self.engine.checkpoint()?.checksum)
    }
}

struct Options {
    output: PathBuf,
    filter: Option<String>,
    palette: Option<Value>,
    bench: bool,
}
fn options() -> Result<Options, String> {
    let mut args = std::env::args().skip(1);
    let mut output = None;
    let (mut filter, mut palette, mut bench) = (None, None, false);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--case" => filter = Some(args.next().ok_or("--case needs a name prefix")?),
            "--palette" => {
                let path = args.next().ok_or("--palette needs a JSON file")?;
                let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
                palette = Some(serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?);
            }
            "--bench" => bench = true,
            other if other.starts_with("--") => return Err(format!("Unknown option {other}")),
            _ if output.is_none() => output = Some(PathBuf::from(arg)),
            _ => return Err("Pass one fresh output directory".into()),
        }
    }
    Ok(Options {
        output: output.ok_or("Pass a fresh output directory")?,
        filter,
        palette,
        bench,
    })
}

fn main() -> Result<(), String> {
    let options = options()?;
    if options.output.exists() {
        return Err("Output already exists".into());
    }
    let selected: Vec<Case> = cases::all()
        .into_iter()
        .filter(|case| {
            options
                .filter
                .as_ref()
                .is_none_or(|p| case.name.starts_with(p))
        })
        .collect();
    if selected.is_empty() {
        return Err("No case matches".into());
    }
    std::fs::create_dir_all(&options.output).map_err(|e| e.to_string())?;
    let (mut reports, mut fixtures) = (Vec::new(), Vec::new());
    let (mut capabilities, mut passed) = (Value::Null, true);
    for case in &selected {
        let mut ctx = pollster::block_on(Ctx::new(case, &options.output, &options))?;
        let outcome = (case.run)(&mut ctx);
        let assertions = match outcome {
            Ok(assertions) => assertions,
            Err(message) => vec![Assertion::check("case ran to completion", false, message)],
        };
        let case_passed = assertions.iter().all(|a| a.passed);
        passed &= case_passed;
        capabilities = ctx.capabilities();
        let first = ctx.captures.first().cloned().unwrap_or(Value::Null);
        println!(
            "{} {}",
            if case_passed { "PASS" } else { "FAIL" },
            case.name
        );
        for assertion in assertions.iter().filter(|a| !a.passed) {
            println!("  FAIL {}: {}", assertion.name, assertion.detail);
        }
        reports.push(json!({
            "name": case.name, "passed": case_passed,
            "pixel_sha256": first["pixel_sha256"], "png": first["png"],
            "captures": ctx.captures,
            "assertions": assertions.iter().map(Assertion::json).collect::<Vec<_>>(),
        }));
        fixtures.push(json!({
            "name": case.name, "surface": case.surface, "scene": case.scene,
            "data": ctx.data,
        }));
    }
    let write = |name: &str, value: &Value| {
        std::fs::write(
            options.output.join(name),
            serde_json::to_vec_pretty(value).expect("JSON serializes"),
        )
        .map_err(|e| e.to_string())
    };
    write(
        "native.json",
        &json!({"passed": passed, "cases": reports, "capabilities": capabilities}),
    )?;
    write(
        "fixture.json",
        &json!({"format": "pixel-presentation-fixture-v1", "camera": base_camera(),
            "palette": options.palette, "cases": fixtures}),
    )?;
    println!(
        "{}",
        json!({"passed": passed, "cases": selected.len(), "output": options.output})
    );
    if passed {
        Ok(())
    } else {
        Err("Pixel presentation assertions failed".into())
    }
}
