//! Read-only native GPU captures shared by feedback and packaged players.
//!
//! This module owns rendering and bounded render-asset admission only. Callers
//! retain complete runtime/session state guards, output paths and build provenance.
mod inspection;
use crate::{Result, native_ui::NativeUi};
use engine_core::{ComponentValuesStamp, Engine};
pub use engine_render::CapturedFrame;
use engine_render::{
    MAX_CAPTURE_PIXELS, MAX_CAPTURE_SIDE, PreparedMesh, PreparedTexture, SceneRenderer,
};
use engine_runtime::presentation::PresentationHistory;
pub use inspection::{CaptureProbe, InspectedFrame};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
};

/// Immutable content metadata. Bytes returned by the provider must match these
/// declarations; a caller must retain its original source guards until completion.
#[derive(Clone, Debug)]
pub struct CaptureAsset {
    pub asset_id: String,
    pub kind: String,
    pub bytes: u64,
}

pub trait CaptureAssetProvider {
    fn assets(&self) -> Result<Vec<CaptureAsset>>;
    fn read(&self, asset_id: &str) -> Result<Vec<u8>>;
}

#[derive(Clone, Debug)]
pub struct CaptureRequest {
    pub size: [u32; 2],
    pub alpha: f64,
    pub camera: Option<Value>,
    pub observe_entities: Vec<String>,
    /// UI device scale: the UI lays out in `size / ui_scale` points and paints `ui_scale` raster
    /// pixels per point. 1 is the plain one-pixel-per-point paint.
    pub ui_scale: f32,
}
impl Default for CaptureRequest {
    fn default() -> Self {
        Self {
            size: [800, 450],
            alpha: 1.,
            camera: None,
            observe_entities: vec![],
            ui_scale: 1.,
        }
    }
}
impl CaptureRequest {
    /// CPU-only validation: callers can reject the complete plan before devices
    /// are created or any simulation callback is invoked.
    pub fn validate(&self) -> Result<()> {
        validate_size(self.size)?;
        if !self.ui_scale.is_finite() || !(0.5..=8.).contains(&self.ui_scale) {
            return Err("Capture UI scale requires a finite number in 0.5..8".into());
        }
        if !self.alpha.is_finite() || !(0. ..=1.).contains(&self.alpha) {
            return Err("Capture alpha requires a finite number in 0..1".into());
        }
        if self.observe_entities.len() > 16
            || self.observe_entities.iter().any(|id| {
                uuid::Uuid::parse_str(id).map_or(true, |parsed| parsed.to_string() != *id)
            })
        {
            return Err("Capture observations allow at most 16 canonical entity UUIDs".into());
        }
        self.normalized_camera()?;
        Ok(())
    }
    fn normalized_camera(&self) -> Result<Option<Value>> {
        let Some(camera) = &self.camera else {
            return Ok(None);
        };
        let pipeline = engine_model::RenderPipeline::parse_value(json!({
            "views": [{
                "id": "capture",
                "size": [16, 16],
                "camera": camera,
                "rect": [0, 0, 1, 1]
            }]
        }))?;
        serde_json::to_value(&pipeline.views[0].camera)
            .map(Some)
            .map_err(|error| error.to_string())
    }
}
fn validate_size(size: [u32; 2]) -> Result<()> {
    if size
        .iter()
        .any(|side| *side == 0 || *side > MAX_CAPTURE_SIDE)
        || u64::from(size[0]) * u64::from(size[1]) > MAX_CAPTURE_PIXELS
    {
        return Err(
            "Offscreen capture dimensions require 1..2048 per side and at most 4,194,304 pixels"
                .into(),
        );
    }
    Ok(())
}

pub struct CaptureResult {
    pub frame: CapturedFrame,
    /// Rendering receipt only; the caller adds complete-state and source guards.
    pub receipt: Value,
}

pub struct NativeCapture {
    renderer: SceneRenderer,
    ui: NativeUi,
}
impl NativeCapture {
    /// Creates no window, surface, audio device or event loop.
    pub fn new(size: [u32; 2]) -> Result<Self> {
        Self::new_with_options(size, false)
    }
    /// Creates an offscreen capture renderer with explicit software-adapter mode.
    /// When `software` is false, hardware adapters are preferred with automatic
    /// fallback to a software adapter (`force_fallback_adapter: true`).
    pub fn new_with_options(size: [u32; 2], software: bool) -> Result<Self> {
        validate_size(size)?;
        let mut renderer = pollster::block_on(
            SceneRenderer::create_native_offscreen_with_options(size, software),
        )?;
        renderer.set_grid(false);
        renderer.set_gizmos(false);
        Ok(Self {
            renderer,
            ui: NativeUi::default(),
        })
    }
    pub fn adapter_kind(&self) -> &'static str {
        self.renderer.adapter_kind()
    }
    pub fn capabilities(&self) -> Result<Value> {
        serde_json::from_str(&self.renderer.capabilities_json()).map_err(|e| e.to_string())
    }
    /// Capture completed presentation at the current boundary. For fractional
    /// interpolation, callers supply their tick-observed history instead.
    pub fn capture(
        &mut self,
        engine: &Engine,
        provider: &impl CaptureAssetProvider,
        request: &CaptureRequest,
    ) -> Result<CaptureResult> {
        let mut history = PresentationHistory::default();
        history.set_enabled(true, engine);
        self.capture_with_history(engine, provider, request, &history)
    }
    pub fn capture_with_history(
        &mut self,
        engine: &Engine,
        provider: &impl CaptureAssetProvider,
        request: &CaptureRequest,
        history: &PresentationHistory,
    ) -> Result<CaptureResult> {
        self.capture_inner(engine, provider, request, history, None)
    }

    fn capture_inner(
        &mut self,
        engine: &Engine,
        provider: &impl CaptureAssetProvider,
        request: &CaptureRequest,
        history: &PresentationHistory,
        inspection: Option<inspection::Targets<'_>>,
    ) -> Result<CaptureResult> {
        request.validate()?;
        if engine_features::needs_chunk_pages(engine.world())? {
            return Err("Offscreen capture requires admitted terrain/tile pages".into());
        }
        let renderer = &mut self.renderer;
        let images = admit_assets(provider, renderer, engine)?;
        let [width, height] = request.size;
        renderer.resize(width, height)?;
        renderer.set_logical_size([width as f32, height as f32])?;
        let alpha = request.alpha as f32;
        let sample = history.sample(engine, alpha, true)?;
        let mut entities = sample.entities;
        renderer.frame_scene(&entities, history.camera(engine, alpha)?);
        if let Some(camera) = request.normalized_camera()? {
            renderer.set_camera(&serde_json::to_string(&camera).map_err(|e| e.to_string())?)?;
        }
        let projections = world_ui_projections(renderer, engine, sample.matrices.as_ref())?;
        let ui_scale = request.ui_scale;
        self.ui.set_device(Some(engine_features::UiLayoutDevice {
            surface: [width, height],
            scale: ui_scale,
            pixel_k: None,
            align: [0; 2],
        }));
        let frame = if inspection.is_some() {
            self.ui.render_frame(
                engine.world(),
                width,
                height,
                &images,
                &projections,
                engine.tick().saturating_mul(1000) / u64::from(engine_core::TICK_HZ),
            )?
        } else if ui_scale == 1. {
            self.ui.render_with_projected_images(
                engine.world(),
                width,
                height,
                &images,
                &projections,
            )?
        } else {
            self.ui.render_scaled(
                engine.world(),
                [width, height].map(|side| (side as f32 / ui_scale).ceil() as u32),
                ui_scale,
                &Default::default(),
                &images,
                &projections,
            )?
        };
        let observations: Vec<_> = request
            .observe_entities
            .iter()
            .map(|id| {
                let visual = entities
                    .iter()
                    .find(|entity| entity.id == *id)
                    .map(|entity| {
                        json!({
                            "translation": entity.translation,
                            "rotation": entity.rotation,
                            "scale": entity.scale,
                            "world_matrix": entity.world_matrix
                        })
                    });
                let element = frame.layout.elements.get(id).map(|element| {
                    json!({
                        "rect": element.rect,
                        "visible": element.visible,
                        "progress": element.progress
                    })
                });
                json!({"id": id, "visual": visual, "ui": element})
            })
            .collect();
        // A grid frame is expanded to the surface by its divisor, whatever the scale.
        let plain = ui_scale == 1. || frame.layout.grid.is_some();
        renderer.set_ui_views(
            frame
                .layout
                .view_surfaces(if plain { 1. } else { ui_scale })?,
        )?;
        renderer.set_ui_overlay_nearest(frame.bitmap_text);
        let overlay = if plain {
            let pixels = frame.surface_rgba([width, height])?;
            renderer.set_ui_overlay(width, height, &pixels)?;
            inspection
                .as_ref()
                .is_some_and(|targets| !targets.ids.is_empty())
                .then_some(pixels)
        } else {
            // The raster can be a pixel larger than the surface; the placement clips it.
            renderer.set_ui_overlay(frame.width, frame.height, &frame.rgba)?;
            renderer.set_ui_overlay_placement([0, 0], 1);
            None
        };
        let tick = engine.tick();
        renderer
            .set_presentation_tick(tick.saturating_sub(1), if tick == 0 { 0. } else { alpha })?;
        renderer.set_presentation_time((tick % 60_000_000) as f32 / engine_core::TICK_HZ as f32)?;
        if let Some(batches) = history.sprite_batches_shared(engine, alpha)? {
            renderer.set_sprite_batches_shared(batches)?;
        } else {
            renderer.clear_sprite_batches();
        }
        pollster::block_on(renderer.prepare_scene_render_pipeline(&entities)?)?;
        renderer.draw_entities_with_trails(
            &entities,
            &engine_features::extract_particles(engine.world())?,
            &engine_features::extract_trails(engine.world())?,
        )?;
        let frame = renderer.capture_rgba()?;
        let camera =
            serde_json::from_str::<Value>(&renderer.camera_json()).map_err(|e| e.to_string())?;
        let receipt = json!({"width":width,"height":height,"tick":tick,"alpha":alpha,"requested_alpha":request.alpha,"adapter_kind":renderer.adapter_kind(),"camera":camera,"pixel_sha256":frame.pixel_sha256(),"observations":observations,"ui":"shared_native_ui","window_created":false,"surface_created":false});
        if let (Some(targets), Some(overlay)) = (inspection, overlay) {
            targets.inspect(self, engine, &images, &mut entities, &frame, &overlay)?;
        }
        Ok(CaptureResult { frame, receipt })
    }
}

pub(crate) fn world_ui_projections(
    renderer: &SceneRenderer,
    engine: &Engine,
    matrices: Option<&engine_runtime::presentation::PresentationMatrices>,
) -> Result<engine_features::UiWorldProjections> {
    let points = engine_features::ui_world_anchor_points(engine.world(), matrices)?;
    let present: Vec<_> = points
        .iter()
        .filter_map(|(id, point)| point.map(|point| (id, point)))
        .collect();
    let mut projections: engine_features::UiWorldProjections =
        points.keys().map(|id| (id.clone(), None)).collect();
    if !present.is_empty() {
        let input: Vec<[f64; 3]> = present
            .iter()
            .map(|(_, point)| {
                [
                    f64::from(point[0]),
                    f64::from(point[1]),
                    f64::from(point[2]),
                ]
            })
            .collect();
        let projected = renderer.project_world_points_slice(&input)?;
        for ((id, _), point) in present.into_iter().zip(projected) {
            projections.insert(id.clone(), point.map(|p| [p[0], p[1]]));
        }
    }
    Ok(projections)
}

pub(crate) fn asset_ref_component_names(engine: &Engine) -> Vec<String> {
    let registry = engine.model_registry();
    let catalog = registry.catalog();
    let Some(components) = catalog
        .get("components")
        .and_then(serde_json::Value::as_object)
    else {
        return Vec::new();
    };
    components
        .keys()
        .filter(|name| registry.component_has_asset_references(name))
        .cloned()
        .collect()
}

/// Declared references of one world, kept per entity so that a later scan of the
/// same world encodes only written entities.
#[derive(Default)]
pub(crate) struct DeclaredAssets {
    /// `(world_instance_id, world_swap_epoch, asset_ref_epoch)` of the last complete scan.
    world: Option<(u64, u64, u64)>,
    entities: HashMap<ComponentValuesStamp, Box<[String]>>,
    pub(crate) ids: BTreeSet<String>,
    #[cfg(test)]
    pub(crate) encoded_entities: u64,
}

pub(crate) fn declared_assets_for_components(
    engine: &Engine,
    components: &[String],
    cache: &mut DeclaredAssets,
) -> Result<BTreeSet<String>> {
    if components.is_empty() {
        return Ok(BTreeSet::new());
    }
    let world = engine.world();
    let key = (
        world.world_instance_id(),
        world.world_swap_epoch(),
        world.asset_ref_epoch(),
    );
    if cache.world == Some(key) {
        return Ok(cache.ids.clone());
    }
    // Taken first: an error leaves the cache empty and the next call is a full scan.
    let last = cache.world.take();
    let mut previous = std::mem::take(&mut cache.entities);
    if last.is_none_or(|(instance, swap, _)| (instance, swap) != (key.0, key.1)) {
        previous.clear();
    }
    let mut kept = HashMap::with_capacity(previous.len());
    let mut scanned: Vec<(Option<ComponentValuesStamp>, Box<[String]>)> = Vec::new();
    let registry = engine.model_registry();
    let mut entity = engine_model::EntityDef {
        label: String::new(),
        parent: None,
        components: BTreeMap::new(),
    };
    world.visit_changed_entity_components_json(
        components,
        |stamp| {
            previous
                .remove(&stamp)
                .map(|ids| kept.insert(stamp, ids))
                .is_some()
        },
        |_entity_id, stamp, encoded| {
            #[cfg(test)]
            {
                cache.encoded_entities += 1;
            }
            std::mem::swap(&mut entity.components, encoded);
            let result = registry
                .entity_asset_references(&entity)
                .map_err(|e| format!("{e:?}"));
            std::mem::swap(&mut entity.components, encoded);
            let ids = result?
                .into_iter()
                .filter(|r| !matches!(r.kind.as_str(), "terrain_page" | "tile_chunk"))
                .map(|r| r.asset_id)
                .collect();
            scanned.push((stamp, ids));
            Ok(())
        },
    )?;
    let mut ids = BTreeSet::new();
    for id in kept
        .values()
        .chain(scanned.iter().map(|(_, ids)| ids))
        .flatten()
    {
        if !ids.contains(id) {
            ids.insert(id.clone());
        }
    }
    kept.extend(
        scanned
            .into_iter()
            .filter_map(|(stamp, ids)| Some((stamp?, ids))),
    );
    cache.entities = kept;
    cache.ids.clone_from(&ids);
    cache.world = Some(key);
    Ok(ids)
}

pub(crate) fn declared_assets(engine: &Engine) -> Result<BTreeSet<String>> {
    let components = asset_ref_component_names(engine);
    declared_assets_for_components(engine, &components, &mut DeclaredAssets::default())
}

fn validate_asset_index(assets: &[CaptureAsset]) -> Result<()> {
    if assets.len() > 4096 {
        return Err("Native asset index exceeds 4096 entries".into());
    }
    let mut ids = BTreeSet::new();
    for asset in assets {
        if !ids.insert(&asset.asset_id) {
            return Err("Duplicate offscreen resource ID".into());
        }
        if !matches!(
            asset.kind.as_str(),
            "mesh"
                | "texture"
                | "material_program"
                | "audio"
                | "terrain_page"
                | "tile_chunk"
                | "instance_table"
                | "rig_clips"
        ) {
            return Err(format!("Unsupported offscreen asset kind: {}", asset.kind));
        }
    }
    Ok(())
}

fn admit_assets(
    provider: &impl CaptureAssetProvider,
    renderer: &mut SceneRenderer,
    engine: &Engine,
) -> Result<crate::native_ui::NativeUiImages> {
    let assets = provider.assets()?;
    validate_asset_index(&assets)?;
    // Live project captures bypass package admission, so retain its exact typed
    // reference check here as well. Runtime resource strings are not asset declarations.
    for entity in engine.world().scene()?.entities.values() {
        for reference in engine
            .model_registry()
            .entity_asset_references(entity)
            .map_err(|error| format!("{error:?}"))?
        {
            if !matches!(reference.kind.as_str(), "terrain_page" | "tile_chunk")
                && !assets.iter().any(|asset| {
                    asset.asset_id == reference.asset_id && asset.kind == reference.kind.as_str()
                })
            {
                return Err(format!(
                    "Offscreen declared resource has no matching admitted kind: {} ({})",
                    reference.asset_id,
                    reference.kind.as_str()
                ));
            }
        }
    }
    let read = |asset: &CaptureAsset| -> Result<Vec<u8>> {
        if asset.bytes > 64 * 1024 * 1024 {
            return Err("Offscreen source exceeds 64 MiB".into());
        }
        let bytes = provider.read(&asset.asset_id)?;
        if bytes.len() as u64 != asset.bytes {
            return Err("Offscreen asset byte count does not match its immutable index".into());
        }
        Ok(bytes)
    };
    let mut ids = declared_assets(engine)?;
    if let Some(batches) = engine.sprite_batches() {
        ids.extend(batches.batches.iter().map(|batch| batch.texture.clone()));
    }
    for asset in &assets {
        if ids.contains(&asset.asset_id) && asset.kind == "material_program" {
            let source = read(asset)?;
            let program = engine_assets::MaterialProgram::parse(&source)
                .map_err(|error| format!("{error:?}"))?;
            for texture in program.texture_dependencies() {
                if !assets
                    .iter()
                    .any(|asset| asset.asset_id == texture && asset.kind == "texture")
                {
                    return Err(format!(
                        "Offscreen material texture is missing from the admitted source: {texture}"
                    ));
                }
                ids.insert(texture);
            }
        }
    }
    if ids
        .iter()
        .any(|id| !assets.iter().any(|asset| asset.asset_id == *id))
    {
        return Err("Offscreen declared resource is missing from the admitted source".into());
    }
    let mut render_refs = engine_render::RenderAssetRefs::default();
    for asset in &assets {
        if !ids.contains(&asset.asset_id) {
            continue;
        }
        match asset.kind.as_str() {
            "mesh" => {
                render_refs.meshes.insert(asset.asset_id.clone());
            }
            "texture" => {
                render_refs.textures.insert(asset.asset_id.clone());
            }
            "material_program" => {
                render_refs.programs.insert(asset.asset_id.clone());
            }
            "instance_table" => {
                render_refs.instance_tables.insert(asset.asset_id.clone());
            }
            _ => {}
        }
    }
    renderer.retain_render_asset_refs(&render_refs)?;
    let ui_ids = engine_features::ui_texture_ids(engine.world());
    let mut images = BTreeMap::new();
    let mut encoded = 0u64;
    let mut ui_bytes = 0usize;
    for kind in ["texture", "mesh", "material_program", "instance_table"] {
        for asset in assets
            .iter()
            .filter(|asset| asset.kind == kind && ids.contains(&asset.asset_id))
        {
            encoded = encoded
                .checked_add(asset.bytes)
                .ok_or("Offscreen source byte overflow")?;
            // Block-compressed images are as large encoded as on the GPU, so this follows
            // the renderer's texture budget. Sources are read and released one at a time.
            if encoded > 128 * 1024 * 1024 {
                return Err("Offscreen active encoded resources exceed 128 MiB".into());
            }
            if kind != "texture" && renderer.has_render_asset(kind, &asset.asset_id)? {
                continue;
            }
            if kind == "texture"
                && !ui_ids.contains(&asset.asset_id)
                && renderer.has_render_asset(kind, &asset.asset_id)?
            {
                continue;
            }
            let bytes = read(asset)?;
            match kind {
                "texture" => {
                    let texture = PreparedTexture::decode_base_only(&bytes)?;
                    if ui_ids.contains(&asset.asset_id) {
                        let (width, height, rgba) = texture.rgba();
                        ui_bytes = ui_bytes
                            .checked_add(rgba.len())
                            .ok_or("Offscreen UI byte overflow")?;
                        if ui_bytes > 64 * 1024 * 1024 {
                            return Err("Offscreen UI image residency exceeds 64 MiB".into());
                        }
                        images.insert(
                            asset.asset_id.clone(),
                            Arc::new(crate::native_ui::NativeUiImage {
                                width,
                                height,
                                rgba: rgba.to_vec(),
                            }),
                        );
                    }
                    renderer.import_prepared_texture(&asset.asset_id, texture)?;
                }
                "mesh" => {
                    renderer
                        .import_prepared_mesh(&asset.asset_id, PreparedMesh::decode(&bytes)?)?;
                }
                "instance_table" => {
                    renderer.import_instance_table(&asset.asset_id, &bytes)?;
                }
                "material_program" => {
                    pollster::block_on(renderer.import_material_program(&asset.asset_id, &bytes)?)?;
                }
                _ => unreachable!(),
            }
        }
    }
    Ok(images)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immutable_asset_index_rejects_duplicates_unknown_kinds_and_capacity() {
        let asset = CaptureAsset {
            asset_id: "content".into(),
            kind: "texture".into(),
            bytes: 4,
        };
        validate_asset_index(std::slice::from_ref(&asset)).unwrap();
        assert!(
            validate_asset_index(&[asset.clone(), asset.clone()])
                .unwrap_err()
                .contains("Duplicate")
        );
        assert!(
            validate_asset_index(&[CaptureAsset {
                kind: "unknown".into(),
                ..asset.clone()
            }])
            .unwrap_err()
            .contains("Unsupported")
        );
        assert!(
            validate_asset_index(&vec![asset; 4097])
                .unwrap_err()
                .contains("4096")
        );
    }

    #[test]
    fn request_bounds_and_camera_validation_need_no_devices() {
        assert!(CaptureRequest::default().validate().is_ok());
        for size in [[0, 1], [1, 0], [2049, 1], [1, 2049], [u32::MAX, u32::MAX]] {
            assert!(
                CaptureRequest {
                    size,
                    ..Default::default()
                }
                .validate()
                .is_err()
            );
        }
        for alpha in [f64::NAN, f64::INFINITY, -0.01, 1.000000001] {
            assert!(
                CaptureRequest {
                    alpha,
                    ..Default::default()
                }
                .validate()
                .is_err()
            );
        }
        let partial = CaptureRequest {
            camera: Some(json!({"projection":"orthographic"})),
            ..Default::default()
        };
        partial.validate().unwrap();
        let camera = partial.normalized_camera().unwrap().unwrap();
        assert!(camera["fov_y"].as_f64().unwrap() > 0.);
        assert!(camera["near"].as_f64().unwrap() > 0.);
        assert!(camera["far"].as_f64().unwrap() > 0.);
        assert!(
            CaptureRequest {
                camera: Some(json!({"projection":"invalid"})),
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        for observe_entities in [
            vec!["not-an-id".into()],
            vec!["cb000000-0000-4000-8000-000000000001".into(); 17],
        ] {
            assert!(
                CaptureRequest {
                    observe_entities,
                    ..Default::default()
                }
                .validate()
                .is_err()
            );
        }
    }

    #[test]
    fn native_capture_renders_interpolated_sprite_batches_end_to_end() {
        use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
        use engine_model::{Scene, SpriteBatch2d, SpriteBlend, SpriteInstance2d};
        use sha2::{Digest, Sha256};

        fn green_texture() -> (String, Vec<u8>) {
            let png = CapturedFrame {
                width: 2,
                height: 2,
                rgba: vec![
                    0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255,
                ],
            }
            .png_bytes()
            .expect("green png");
            let id = format!("{:x}", Sha256::digest(&png));
            (id, png)
        }
        fn move_batch_sprite(
            world: &mut EngineWorld,
            ctx: &TickContext,
        ) -> std::result::Result<(), String> {
            let (tex_id, _) = green_texture();
            let x = if ctx.tick == 0 { -1.0 } else { 1.0 };
            let batches = world.sprite_batches_mut().expect("batches enabled");
            batches.batches.clear();
            batches.batches.push(SpriteBatch2d {
                texture: tex_id,
                filter: "nearest".into(),
                layer: 0,
                blend: SpriteBlend::Alpha,
                instances: vec![SpriteInstance2d {
                    id: 1,
                    position: [x, 0.0, 0.0],
                    size: [0.8, 0.8],
                    anchor: [0.5, 0.5],
                    ..Default::default()
                }],
            });
            Ok(())
        }
        let (tex_id, green_png) = green_texture();

        struct MemoryProvider {
            asset_id: String,
            bytes: Vec<u8>,
        }
        impl CaptureAssetProvider for MemoryProvider {
            fn assets(&self) -> Result<Vec<CaptureAsset>> {
                Ok(vec![CaptureAsset {
                    asset_id: self.asset_id.clone(),
                    kind: "texture".into(),
                    bytes: self.bytes.len() as u64,
                }])
            }
            fn read(&self, asset_id: &str) -> Result<Vec<u8>> {
                if asset_id == self.asset_id {
                    Ok(self.bytes.clone())
                } else {
                    Err(format!("Unknown asset {asset_id}"))
                }
            }
        }

        let mut builder = EngineBuilder::new();
        builder.enable_sprite_batches().expect("enable batches");
        builder
            .add_system(
                SystemDescriptor::new("move_batch_sprite"),
                move_batch_sprite,
            )
            .expect("add system");

        let scene = Scene {
            schema_version: 1,
            id: "cb000000-0000-4000-8000-000000000099".into(),
            label: "NativeCapture interpolated SpriteBatches2d".into(),
            entities: BTreeMap::new(),
        };
        let mut engine = builder.build(scene, 1).expect("build engine");
        let mut history = PresentationHistory::default();
        history.set_enabled(true, &engine);

        engine.step(InputState::default()).expect("tick 1");
        history.observe(&engine);
        engine.step(InputState::default()).expect("tick 2");
        history.observe(&engine);

        let provider = MemoryProvider {
            asset_id: tex_id,
            bytes: green_png,
        };
        let mut capture = NativeCapture::new([128, 128]).expect("native capture");
        let camera = json!({
            "projection": "2d",
            "target": [0.0, 0.0, 0.0],
            "yaw": 0.0,
            "pitch": 0.0,
            "distance": 10.0,
            "ortho_height": 4.0
        });
        let pixel = |frame: &CapturedFrame, x: u32, y: u32| -> [u8; 4] {
            let idx = ((y * frame.width + x) * 4) as usize;
            [
                frame.rgba[idx],
                frame.rgba[idx + 1],
                frame.rgba[idx + 2],
                frame.rgba[idx + 3],
            ]
        };

        // Alpha = 0.5 renders the sprite at the midpoint x = 0.0 (screen center x = 64).
        let mid = capture
            .capture_with_history(
                &engine,
                &provider,
                &CaptureRequest {
                    size: [128, 128],
                    alpha: 0.5,
                    camera: Some(camera.clone()),
                    ..Default::default()
                },
                &history,
            )
            .expect("capture alpha=0.5");
        let mid_left = pixel(&mid.frame, 32, 64);
        let mid_center = pixel(&mid.frame, 64, 64);
        let mid_right = pixel(&mid.frame, 96, 64);
        assert!(
            mid_center[1] > 180 && mid_center[0] < 60 && mid_center[2] < 60,
            "expected green interpolated sprite at center: {mid_center:?}"
        );
        assert!(mid_left[1] < 80, "left should be background: {mid_left:?}");
        assert!(
            mid_right[1] < 80,
            "right should be background: {mid_right:?}"
        );

        // Alpha = 1.0 renders the sprite at tick 2's x = +1.0 (screen x = 96).
        let end = capture
            .capture_with_history(
                &engine,
                &provider,
                &CaptureRequest {
                    size: [128, 128],
                    alpha: 1.0,
                    camera: Some(camera),
                    ..Default::default()
                },
                &history,
            )
            .expect("capture alpha=1.0");
        let end_center = pixel(&end.frame, 64, 64);
        let end_right = pixel(&end.frame, 96, 64);
        assert!(
            end_right[1] > 180 && end_right[0] < 60 && end_right[2] < 60,
            "expected green sprite at x=+1.0: {end_right:?}"
        );
        assert!(
            end_center[1] < 80,
            "center should be background at alpha=1.0: {end_center:?}"
        );
    }
}
