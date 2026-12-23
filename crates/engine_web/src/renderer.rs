//! Stable browser API adapter for the independently compiled presentation renderer.
//! Runtime observation stays here: engine_render receives only render data and can
//! never step a game, choose its factory, or read/write checkpoint authority.
use crate::{WasmSimulation, error};
use engine_render::SceneRenderer;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct ArenaRenderer {
    renderer: SceneRenderer,
    last_interpolation_alpha: f32,
    ui_view_owner: Option<(std::sync::Arc<()>, String)>,
    particle_extraction_scratch: engine_features::ParticleExtractionScratch,
    particle_scratch: Vec<engine_features::ParticleRenderInstance>,
    trail_scratch: Vec<engine_features::TrailRenderStrip>,
    particle_mesh_scratch: Vec<String>,
}

#[wasm_bindgen]
impl ArenaRenderer {
    pub async fn create(
        canvas: web_sys::HtmlCanvasElement,
        backend: &str,
    ) -> Result<ArenaRenderer, JsValue> {
        crate::initialize();
        Ok(Self {
            renderer: SceneRenderer::create(canvas, backend).await?,
            last_interpolation_alpha: 1.,
            ui_view_owner: None,
            particle_extraction_scratch: engine_features::ParticleExtractionScratch::default(),
            particle_scratch: Vec::new(),
            trail_scratch: Vec::new(),
            particle_mesh_scratch: Vec::new(),
        })
    }

    pub fn capabilities_json(&self) -> String {
        self.renderer.capabilities_json()
    }

    /// `{"status":"ready"}` or `{"status":"lost","reason":...}`; a lost renderer is
    /// dropped and recreated by the host.
    #[doc(hidden)]
    pub fn simulate_device_loss(&mut self) {
        self.renderer.simulate_device_loss();
    }

    pub fn render_status_json(&self) -> String {
        self.renderer.status_json()
    }

    /// Admit and draw only the server-selected render projection. No full
    /// Simulation or checkpoint is constructed on the private-view client.
    pub fn prepare_network_view(
        &mut self,
        view: &crate::network_view::WasmNetworkView,
    ) -> Result<js_sys::Promise, JsValue> {
        let entities = view.presentation_ref().map_err(error)?;
        self.renderer.prepare_scene_render_pipeline(entities)
    }
    pub fn missing_network_view_assets(
        &self,
        view: &crate::network_view::WasmNetworkView,
    ) -> Result<String, JsValue> {
        Ok(self
            .renderer
            .missing_assets(view.presentation_ref().map_err(error)?))
    }
    pub fn missing_network_view_textures(
        &self,
        view: &crate::network_view::WasmNetworkView,
    ) -> Result<String, JsValue> {
        Ok(self
            .renderer
            .missing_textures(view.presentation_ref().map_err(error)?, vec![]))
    }
    pub fn missing_network_view_programs(
        &self,
        view: &crate::network_view::WasmNetworkView,
    ) -> Result<String, JsValue> {
        Ok(self
            .renderer
            .missing_material_programs(view.presentation_ref().map_err(error)?))
    }
    pub fn network_view_asset_ids(
        &self,
        view: &crate::network_view::WasmNetworkView,
    ) -> Result<String, JsValue> {
        Ok(self
            .renderer
            .render_asset_ids(view.presentation_ref().map_err(error)?, vec![]))
    }
    pub fn streaming_network_view_meshes(
        &self,
        view: &crate::network_view::WasmNetworkView,
    ) -> Result<String, JsValue> {
        Ok(self
            .renderer
            .streaming_mesh_assets(view.presentation_ref().map_err(error)?))
    }
    pub fn validate_network_view_meshes(
        &self,
        view: &crate::network_view::WasmNetworkView,
    ) -> Result<(), JsValue> {
        self.renderer
            .validate_streaming_meshes(view.presentation_ref().map_err(error)?)
    }
    pub fn draw_network_view(
        &mut self,
        view: &crate::network_view::WasmNetworkView,
    ) -> Result<(), JsValue> {
        self.clear_ui_views()?;
        let frame = view.client.frame().map_err(error)?;
        let entities = view.presentation_ref().map_err(error)?;
        self.renderer.set_presentation_tick(frame.tick, 0.)?;
        self.renderer
            .set_presentation_time((frame.tick % 60_000_000) as f32 / 60.)?;
        self.renderer.draw_entities(entities, &[])?;
        self.last_interpolation_alpha = 1.;
        Ok(())
    }
    pub fn pick_network_view(
        &self,
        view: &crate::network_view::WasmNetworkView,
        nx: f32,
        ny: f32,
    ) -> Result<String, JsValue> {
        if !nx.is_finite() || !ny.is_finite() {
            return Err(error("Picking coordinates must be finite"));
        }
        Ok(self
            .renderer
            .pick(view.presentation_ref().map_err(error)?, nx, ny))
    }

    pub fn frame_count(&self) -> u32 {
        self.renderer.frame_count()
    }

    pub fn select(&mut self, id: &str) {
        self.renderer.select(id)
    }

    pub fn set_grid(&mut self, enabled: bool) {
        self.renderer.set_grid(enabled)
    }

    pub fn set_gizmos(&mut self, enabled: bool) {
        self.renderer.set_gizmos(enabled)
    }

    pub fn camera_json(&self) -> String {
        self.renderer.camera_json()
    }

    pub fn camera_revision(&self) -> u64 {
        self.renderer.camera_revision()
    }

    /// Device-only world target dimensions and placement within the full UI surface.
    pub fn viewport_mapping_json(&self) -> String {
        self.renderer.viewport_mapping_json()
    }

    /// Bounded world-to-canvas debug projection. Returned X/Y are normalized
    /// top-left coordinates; Z is clip depth. Null means behind or depth-clipped.
    /// This observes the render camera only and never reads or writes gameplay.
    pub fn project_world_points(&self, json: &str) -> Result<String, JsValue> {
        self.renderer.project_world_points(json)
    }

    pub fn set_camera(&mut self, json: &str) -> Result<(), JsValue> {
        self.renderer.set_camera(json)
    }

    pub fn set_projection(&mut self, projection: &str) -> Result<(), JsValue> {
        self.renderer.set_projection(projection)
    }

    pub fn orbit(&mut self, dx: f32, dy: f32) -> Result<(), JsValue> {
        self.renderer.orbit(dx, dy)
    }

    /// Flat XY camera; height is the visible world-space vertical span.
    pub fn set_camera_2d(
        &mut self,
        center_x: f32,
        center_y: f32,
        height: f32,
    ) -> Result<(), JsValue> {
        self.renderer.set_camera_2d(center_x, center_y, height)
    }

    /// Normalized canvas coordinates have top-left origin. Intersect the world XY plane at Z.
    pub fn screen_to_world_2d(&self, nx: f32, ny: f32, z: f32) -> Result<String, JsValue> {
        self.renderer.screen_to_world_2d(nx, ny, z)
    }

    pub fn pan(&mut self, dx: f32, dy: f32) -> Result<(), JsValue> {
        self.renderer.pan(dx, dy)
    }

    pub fn zoom(&mut self, delta: f32) -> Result<(), JsValue> {
        self.renderer.zoom(delta)
    }

    pub fn frame_bounds(&mut self, min_json: &str, max_json: &str) -> Result<(), JsValue> {
        self.renderer.frame_bounds(min_json, max_json)
    }

    pub fn pointer_ray(&self, nx: f32, ny: f32) -> Result<String, JsValue> {
        serde_json::to_string(&self.renderer.pointer_ray(nx, ny)?)
            .map_err(|error| JsValue::from_str(&error.to_string()))
    }

    pub fn ground_point(&self, nx: f32, ny: f32, plane_y: f32) -> Result<String, JsValue> {
        self.renderer.ground_point(nx, ny, plane_y)
    }

    pub fn set_environment(&mut self, json: &str) -> Result<(), JsValue> {
        self.renderer.set_environment(json)
    }

    pub fn import_glb(&mut self, asset_id: &str, bytes: &[u8]) -> Result<String, JsValue> {
        self.renderer.import_glb(asset_id, bytes)
    }
    pub fn import_instance_table(&mut self, id: &str, bytes: &[u8]) -> Result<String, JsValue> {
        self.renderer.import_instance_table(id, bytes)
    }
    pub fn missing_instance_tables(&self, simulation: &WasmSimulation) -> String {
        self.renderer
            .missing_instance_tables(simulation.simulation().engine().presentation_ref())
    }
    pub fn missing_network_view_instance_tables(
        &self,
        view: &crate::network_view::WasmNetworkView,
    ) -> Result<String, JsValue> {
        Ok(self
            .renderer
            .missing_instance_tables(view.presentation_ref().map_err(error)?))
    }
    pub fn has_render_asset(&self, kind: &str, id: &str) -> Result<bool, JsValue> {
        self.renderer.has_render_asset(kind, id)
    }
    pub fn prepare_render_pipeline_hint(&mut self, json: &str) -> Result<js_sys::Promise, JsValue> {
        self.renderer.prepare_render_pipeline_hint(json)
    }
    pub fn discard_render_pipeline_hints(&mut self) {
        self.renderer.discard_render_pipeline_hints();
    }
    pub fn render_pipeline_hint_ready(&self, json: &str) -> bool {
        self.renderer.render_pipeline_hint_ready(json)
    }

    /// Import one PNG/JPEG image in color and data representations. Replacement is atomic.
    pub fn import_texture(&mut self, asset_id: &str, bytes: &[u8]) -> Result<String, JsValue> {
        self.renderer.import_texture(asset_id, bytes)
    }

    /// Optional host-driven device transfer scheduling. Decoding is synchronous
    /// in Wasm; native hosts prepare the same payload on their decode worker.
    pub fn begin_texture_upload(&mut self, asset_id: &str, bytes: &[u8]) -> Result<(), JsValue> {
        let prepared = engine_render::PreparedTexture::decode(bytes).map_err(crate::error)?;
        self.renderer.begin_texture_upload(asset_id, prepared)
    }
    pub fn begin_mesh_upload(&mut self, asset_id: &str, bytes: &[u8]) -> Result<(), JsValue> {
        let prepared = engine_render::PreparedMesh::decode(bytes).map_err(crate::error)?;
        self.renderer.begin_mesh_upload(asset_id, prepared)
    }
    pub fn advance_upload(&mut self, byte_budget: usize) -> Result<String, JsValue> {
        let step = self.renderer.advance_upload(byte_budget)?;
        #[derive(serde::Serialize)]
        struct UploadStepReply<M> {
            bytes: usize,
            metadata: M,
        }
        serde_json::to_string(&UploadStepReply {
            bytes: step.bytes,
            metadata: step.metadata,
        })
        .map_err(error)
    }
    pub fn cancel_upload(&mut self) {
        self.renderer.cancel_upload();
    }

    /// Compile and stage an immutable authored fragment program. The returned
    /// Promise owns its GPU error scope; it never borrows this renderer across
    /// an await. A rejected candidate leaves the previous program available.
    pub fn import_material_program(
        &mut self,
        asset_id: &str,
        bytes: &[u8],
    ) -> Result<js_sys::Promise, JsValue> {
        self.renderer.import_material_program(asset_id, bytes)
    }

    pub fn missing_material_programs(&self, simulation: &WasmSimulation) -> String {
        self.renderer
            .missing_material_programs(simulation.simulation().engine().presentation_ref())
    }

    /// Configure a detached renderer preview. Authored scene declarations take
    /// precedence while present; this operation never changes a scene or tick.
    pub fn configure_render_pipeline(&mut self, json: &str) -> Result<js_sys::Promise, JsValue> {
        self.renderer.configure_render_pipeline(json)
    }

    /// Asset admission prepares the complete target set before a candidate can
    /// draw. Selecting an already prepared scene remains synchronous.
    pub fn prepare_scene_render_pipeline(
        &mut self,
        simulation: &WasmSimulation,
    ) -> Result<js_sys::Promise, JsValue> {
        self.renderer
            .validate_particle_mesh_assets(&engine_features::particle_mesh_ids(
                simulation.simulation().engine().world(),
            ))?;
        self.renderer
            .prepare_scene_render_pipeline(simulation.simulation().engine().presentation_ref())
    }

    pub fn render_pipeline_ready(&self, simulation: &WasmSimulation) -> bool {
        self.renderer
            .render_pipeline_ready(simulation.simulation().engine().presentation_ref())
    }

    pub fn retain_render_assets(&mut self, references_json: &str) -> Result<(), JsValue> {
        self.renderer.retain_render_assets(references_json)
    }

    pub fn remove_texture(&mut self, asset_id: &str) {
        self.renderer.remove_texture(asset_id)
    }

    pub fn remove_mesh(&mut self, asset_id: &str) {
        self.renderer.remove_mesh(asset_id)
    }

    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), JsValue> {
        self.renderer.resize(width, height)
    }

    /// Draw a detached, bounded authoring preview through the game quad path.
    /// A dedicated renderer/canvas keeps its camera and GPU cache independent.
    /// This method has no simulation reference and cannot advance effect clocks.
    pub fn draw_particles_preview_json(&mut self, json: &str) -> Result<(), JsValue> {
        self.renderer.draw_particles_preview_json(json)
    }

    /// Draw immutable, detached Rust trail presentation without a live runtime.
    pub fn draw_trails_preview_json(&mut self, json: &str) -> Result<(), JsValue> {
        self.renderer.draw_trails_preview_json(json)
    }

    pub fn frame_scene(&mut self, simulation: &WasmSimulation) {
        let engine = simulation.simulation().engine();
        self.renderer.frame_scene(
            engine.presentation_ref(),
            engine_features::follow_camera_view(engine.world())
                .ok()
                .flatten(),
        );
    }

    /// Follow the active authored camera. Hosts call this during play, leaving edit-camera control independent.
    pub fn set_scene_camera(&mut self, simulation: &WasmSimulation) -> bool {
        let engine = simulation.simulation().engine();
        self.renderer.set_scene_camera(
            engine.presentation_ref(),
            engine_features::follow_camera_view(engine.world())
                .ok()
                .flatten(),
        )
    }

    /// Sample camera and geometry from the same fixed-tick bracket.
    pub fn set_scene_camera_interpolated(
        &mut self,
        simulation: &WasmSimulation,
        alpha: f32,
    ) -> Result<bool, JsValue> {
        let alpha = crate::presentation::checked_alpha(alpha).map_err(error)?;
        let engine = simulation.simulation().engine();
        let camera = simulation
            .presentation
            .camera(engine, alpha)
            .map_err(error)?;
        if camera.is_some() {
            return Ok(self.renderer.set_scene_camera(&[], camera));
        }
        let current = engine.presentation_ref();
        if !current.iter().any(|e| e.active && e.camera2d.is_some()) {
            return Ok(self.renderer.set_scene_camera(current, None));
        }
        let entities = simulation
            .presentation
            .entities_cow(engine, alpha)
            .map_err(error)?;
        Ok(self.renderer.set_scene_camera(&entities, None))
    }

    pub fn frame_entity(&mut self, simulation: &WasmSimulation, id: &str) -> bool {
        let engine = simulation.simulation().engine();
        let entities = engine.presentation_ref();
        let Some(entity) = entities.iter().find(|e| e.id == id) else {
            return false;
        };
        let world = engine.world();
        let descendants: Vec<_> = entities
            .iter()
            .filter(|candidate| {
                let mut current = Some(candidate.id.as_str());
                while let Some(cursor) = current {
                    if cursor == id {
                        return true;
                    }
                    current = world.parent(cursor);
                }
                false
            })
            .cloned()
            .collect();
        self.renderer.frame_entity(entity, &descendants)
    }

    /// Tight world-space mesh bounds for the current deformed pose. Read-only; no ticking.
    pub fn entity_bounds_json(
        &self,
        simulation: &WasmSimulation,
        id: &str,
    ) -> Result<String, JsValue> {
        self.renderer
            .entity_bounds_json(simulation.simulation().engine().presentation_ref(), id)
    }

    /// Reference sets let the host retain old + candidate assets during admission,
    /// then release unreachable GPU/CPU caches after commit or cancellation.
    pub fn render_asset_ids(&self, simulation: &WasmSimulation) -> String {
        let engine = simulation.simulation().engine();
        let base = self
            .renderer
            .render_asset_ids(engine.presentation_ref(), effect_texture_ids(engine));
        let particle_meshes = engine_features::particle_mesh_ids(engine.world());
        if particle_meshes.is_empty() {
            return base;
        }
        let mut references: serde_json::Value =
            serde_json::from_str(&base).expect("renderer references");
        let meshes = references["meshes"].as_array_mut().unwrap();
        for id in particle_meshes {
            let id = serde_json::Value::String(id);
            if !meshes.contains(&id) {
                meshes.push(id);
            }
        }
        references.to_string()
    }

    /// Zero-allocation epoch key for steady-state `updateMeshStreaming` asset
    /// retention gating. Changes whenever the simulation steps, swaps scenes,
    /// or mutates presentation.
    pub fn render_assets_key(&self, simulation: &WasmSimulation) -> u64 {
        let engine = simulation.simulation().engine();
        let world = engine.world();
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for word in [
            engine.tick(),
            world.presentation_epoch(),
            world.presentation_reset_epoch(),
            std::sync::Arc::as_ptr(&simulation.page_owner) as usize as u64,
        ] {
            hash = (hash ^ word).wrapping_mul(0x1000_0000_01b3);
        }
        for byte in engine
            .scene_revision()
            .as_bytes()
            .iter()
            .chain(world.scene_id().as_bytes())
        {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x1000_0000_01b3);
        }
        hash
    }

    /// Zero-allocation check for whether any presented entity declares streaming
    /// mesh LOD levels.
    pub fn has_streaming_meshes(&self, simulation: &WasmSimulation) -> bool {
        simulation
            .simulation()
            .engine()
            .presentation_ref()
            .iter()
            .any(|entity| entity.mesh_lod.is_some())
    }

    pub fn missing_textures(&self, simulation: &WasmSimulation) -> String {
        let engine = simulation.simulation().engine();
        self.renderer
            .missing_textures(engine.presentation_ref(), effect_texture_ids(engine))
    }

    pub fn streaming_mesh_assets(&self, simulation: &WasmSimulation) -> String {
        self.renderer
            .streaming_mesh_assets(simulation.simulation().engine().presentation_ref())
    }
    pub fn validate_streaming_meshes(&self, simulation: &WasmSimulation) -> Result<(), JsValue> {
        self.renderer
            .validate_streaming_meshes(simulation.simulation().engine().presentation_ref())
    }
    pub fn missing_assets(&self, simulation: &WasmSimulation) -> String {
        let engine = simulation.simulation().engine();
        let base = self.renderer.missing_assets(engine.presentation_ref());
        let particle_meshes = engine_features::particle_mesh_ids(engine.world());
        if particle_meshes.is_empty() {
            return base;
        }
        let mut missing: std::collections::BTreeSet<String> =
            serde_json::from_str(&base).expect("renderer missing mesh references");
        let mut added = false;
        for id in particle_meshes {
            if !self.renderer.has_render_asset("mesh", &id).unwrap_or(false) {
                added |= missing.insert(id);
            }
        }
        if !added {
            return base;
        }
        serde_json::to_string(&missing).expect("mesh references")
    }

    /// Short-circuiting steady-state check covering missing meshes, textures,
    /// material programs, instance tables, effect assets, and render pipeline readiness
    /// without JSON serialization or collection allocations.
    pub fn has_missing_resources(&self, simulation: &WasmSimulation) -> bool {
        let engine = simulation.simulation().engine();
        if self
            .renderer
            .has_missing_resources(engine.presentation_ref())
        {
            return true;
        }
        let world = engine.world();
        if world.has_component_type::<engine_features::particles::ParticleEmitter>() {
            for (_, source) in world.iter::<engine_features::particles::ParticleEmitter>() {
                if source.mesh.as_deref().is_some_and(|asset| {
                    !self
                        .renderer
                        .has_render_asset("mesh", asset)
                        .unwrap_or(false)
                }) || source.texture.as_ref().is_some_and(|t| {
                    !self
                        .renderer
                        .has_render_asset("texture", &t.asset)
                        .unwrap_or(false)
                }) || source
                    .trail
                    .as_ref()
                    .and_then(|t| t.texture.as_deref())
                    .is_some_and(|asset| {
                        !self
                            .renderer
                            .has_render_asset("texture", asset)
                            .unwrap_or(false)
                    })
                {
                    return true;
                }
            }
        }
        if world.has_component_type::<engine_features::trails::TrailEmitter>() {
            for (_, source) in world.iter::<engine_features::trails::TrailEmitter>() {
                if source.texture.as_deref().is_some_and(|asset| {
                    !self
                        .renderer
                        .has_render_asset("texture", asset)
                        .unwrap_or(false)
                }) {
                    return true;
                }
            }
        }
        if let Some(batches) = engine.sprite_batches()
            && batches.batches.iter().any(|batch| {
                !self
                    .renderer
                    .has_render_asset("texture", &batch.texture)
                    .unwrap_or(false)
            })
        {
            return true;
        }
        false
    }

    /// Picking uses the alpha of the last successfully submitted frame.
    pub fn pick(&self, simulation: &WasmSimulation, nx: f32, ny: f32) -> String {
        if !nx.is_finite() || !ny.is_finite() {
            return String::new();
        }
        let Ok(entities) = simulation.presentation.entities_cow(
            simulation.simulation().engine(),
            self.last_interpolation_alpha,
        ) else {
            return String::new();
        };
        self.renderer.pick(&entities, nx, ny)
    }

    pub fn pick_view(
        &self,
        simulation: &WasmSimulation,
        view: &str,
        nx: f32,
        ny: f32,
    ) -> Result<String, JsValue> {
        let entities = simulation
            .presentation
            .entities_cow(
                simulation.simulation().engine(),
                self.last_interpolation_alpha,
            )
            .map_err(error)?;
        self.renderer.pick_view(&entities, view, nx, ny)
    }
    pub fn pick_ui_view(
        &self,
        simulation: &WasmSimulation,
        owner: &str,
        x: f32,
        y: f32,
    ) -> Result<String, JsValue> {
        if !self.owns_ui_views(simulation) {
            return Err(error("UI viewport geometry belongs to another runtime"));
        }
        let entities = simulation
            .presentation
            .entities_cow(
                simulation.simulation().engine(),
                self.last_interpolation_alpha,
            )
            .map_err(error)?;
        self.renderer.pick_ui_view(&entities, owner, [x, y])
    }
    /// Pass the host's already resolved report; no second layout or simulation tick.
    pub fn set_ui_views(
        &mut self,
        simulation: &WasmSimulation,
        report_json: &str,
        scale: f32,
        offset_x: f32,
        offset_y: f32,
    ) -> Result<(), JsValue> {
        if report_json.len() > 2 * 1024 * 1024 {
            return Err(error("UI view report exceeds 2 MiB"));
        }
        if !offset_x.is_finite()
            || !offset_y.is_finite()
            || offset_x.abs() > 262144.
            || offset_y.abs() > 262144.
        {
            return Err(error("Invalid UI surface offset"));
        }
        let report: engine_features::UiLayoutReport =
            serde_json::from_str(report_json).map_err(error)?;
        let mut surfaces = report.view_surfaces(scale).map_err(error)?;
        for surface in &mut surfaces {
            for rect in std::iter::once(&mut surface.rect)
                .chain(std::iter::once(&mut surface.clip))
                .chain(surface.masks.iter_mut().map(|m| &mut m.rect))
            {
                rect[0] += offset_x;
                rect[1] += offset_y;
            }
        }
        self.renderer.set_ui_views(surfaces)?;
        self.ui_view_owner = Some((
            simulation.page_owner.clone(),
            simulation
                .simulation()
                .engine()
                .world()
                .scene_id()
                .to_owned(),
        ));
        Ok(())
    }
    pub fn clear_ui_views(&mut self) -> Result<(), JsValue> {
        self.ui_view_owner = None;
        self.renderer.set_ui_views(Vec::new())
    }

    pub fn gizmo_hit(&self, simulation: &WasmSimulation, nx: f32, ny: f32) -> String {
        self.renderer
            .gizmo_hit(simulation.simulation().engine().presentation_ref(), nx, ny)
    }

    /// World-space axis translation from two normalized canvas points; caller owns scene transactions/snapping.
    pub fn axis_drag(
        &self,
        simulation: &WasmSimulation,
        axis: &str,
        start_x: f32,
        start_y: f32,
        end_x: f32,
        end_y: f32,
    ) -> Result<String, JsValue> {
        self.renderer.axis_drag(
            simulation.simulation().engine().presentation_ref(),
            axis,
            start_x,
            start_y,
            end_x,
            end_y,
        )
    }

    pub fn draw(&mut self, simulation: &WasmSimulation) -> Result<(), JsValue> {
        self.reconcile_ui_view_owner(simulation)?;
        let engine = simulation.simulation().engine();
        // A bounded, reproducible shader clock. Draw frequency and background
        // browser time never advance it; wrapping avoids unbounded f32 inputs.
        self.renderer.set_presentation_tick(engine.tick(), 0.)?;
        self.renderer
            .set_presentation_time((engine.tick() % 60_000_000) as f32 / 60.)?;
        self.validate_and_extract_effects(engine.world())?;
        self.stage_sprite_batches(simulation.sprite_batches_shared(1.).map_err(error)?)?;
        if simulation.active_visual_overrides().is_some() {
            let entities = simulation.visual_entities(1.).map_err(error)?;
            self.renderer.draw_entities_with_trails(
                &entities,
                &self.particle_scratch,
                &self.trail_scratch,
            )?;
        } else {
            self.renderer.draw_entities_with_trails(
                engine.presentation_ref(),
                &self.particle_scratch,
                &self.trail_scratch,
            )?;
        }
        self.last_interpolation_alpha = 1.;
        Ok(())
    }

    /// Sampling is a host concern; the GPU uses one coherent pose for all passes.
    pub fn draw_interpolated(
        &mut self,
        simulation: &WasmSimulation,
        alpha: f32,
    ) -> Result<(), JsValue> {
        self.reconcile_ui_view_owner(simulation)?;
        let alpha = crate::presentation::checked_alpha(alpha).map_err(error)?;
        let engine = simulation.simulation().engine();
        self.renderer.set_presentation_tick(
            engine.tick().saturating_sub(1),
            if engine.tick() == 0 { 0. } else { alpha },
        )?;
        self.renderer
            .set_presentation_time((engine.tick() % 60_000_000) as f32 / 60.)?;
        let entities = simulation.visual_entities(alpha).map_err(error)?;
        self.validate_and_extract_effects(engine.world())?;
        self.stage_sprite_batches_bracket(
            simulation
                .presentation
                .sprite_batches_bracket(engine, alpha)
                .map_err(error)?,
        )?;
        self.renderer.draw_entities_with_trails(
            &entities,
            &self.particle_scratch,
            &self.trail_scratch,
        )?;
        self.last_interpolation_alpha = alpha;
        Ok(())
    }
}

/// Authored texture declarations include dormant emitters and staged sprite batches.
/// Admission and cache retention must not depend on whether an effect happens to be drawing now.
fn effect_texture_ids(engine: &engine_core::Engine) -> Vec<String> {
    let world = engine.world();
    let mut ids = engine_features::particle_texture_ids(world);
    ids.extend(engine_features::trail_texture_ids(world));
    if let Some(batches) = engine.sprite_batches() {
        ids.extend(batches.batches.iter().map(|batch| batch.texture.clone()));
    }
    ids.sort();
    ids.dedup();
    ids
}

impl ArenaRenderer {
    fn stage_sprite_batches(
        &mut self,
        batches: Option<std::sync::Arc<engine_model::SpriteBatches2d>>,
    ) -> Result<(), JsValue> {
        match batches {
            Some(batches) => self.renderer.set_sprite_batches_shared(batches),
            None => {
                self.renderer.clear_sprite_batches();
                Ok(())
            }
        }
    }
    fn stage_sprite_batches_bracket(
        &mut self,
        bracket: Option<engine_runtime::presentation::SpriteBatchesBracket>,
    ) -> Result<(), JsValue> {
        match bracket {
            Some(engine_runtime::presentation::SpriteBatchesBracket::Shared(batches)) => {
                self.renderer.set_sprite_batches_shared(batches)
            }
            Some(engine_runtime::presentation::SpriteBatchesBracket::Interpolate {
                previous,
                current,
                alpha,
            }) => self
                .renderer
                .set_interpolated_sprite_batches_shared(previous, current, alpha),
            None => {
                self.renderer.clear_sprite_batches();
                Ok(())
            }
        }
    }
    fn validate_and_extract_effects(
        &mut self,
        world: &engine_core::EngineWorld,
    ) -> Result<(), JsValue> {
        self.particle_mesh_scratch.clear();
        let has_emitters =
            world.has_component_type::<engine_features::particles::ParticleEmitter>();
        let mut has_trails = false;
        if has_emitters {
            for (_, source) in world.iter::<engine_features::particles::ParticleEmitter>() {
                if let Some(mesh) = &source.mesh
                    && !self
                        .particle_mesh_scratch
                        .iter()
                        .any(|existing| existing == mesh)
                {
                    self.particle_mesh_scratch.push(mesh.clone());
                }
                if source.trail.is_some() {
                    has_trails = true;
                }
            }
            if !self.particle_mesh_scratch.is_empty() {
                self.particle_mesh_scratch.sort();
                self.renderer
                    .validate_particle_mesh_assets(&self.particle_mesh_scratch)?;
            }
        }
        let has_particle_state =
            world.has_component_type::<engine_features::particles::ParticleState>();
        if has_emitters
            && has_particle_state
            && world
                .iter::<engine_features::particles::ParticleState>()
                .any(|(_, state)| !state.particles.is_empty())
        {
            engine_features::extract_particles_with_scratch(
                world,
                &mut self.particle_extraction_scratch,
                &mut self.particle_scratch,
            )
            .map_err(error)?;
        } else {
            self.particle_scratch.clear();
        }
        if !has_trails {
            has_trails = world.has_component_type::<engine_features::trails::TrailEmitter>()
                || world.has_component_type::<engine_features::trails::TrailState>()
                || (has_particle_state
                    && world
                        .iter::<engine_features::particles::ParticleState>()
                        .any(|(_, state)| state.trails.is_some()));
        }
        if has_trails {
            engine_features::extract_trails_into(world, &mut self.trail_scratch).map_err(error)?;
        } else {
            self.trail_scratch.clear();
        }
        Ok(())
    }
    fn owns_ui_views(&self, simulation: &WasmSimulation) -> bool {
        self.ui_view_owner.as_ref().is_some_and(|(owner, scene)| {
            std::sync::Arc::ptr_eq(owner, &simulation.page_owner)
                && scene == simulation.simulation().engine().world().scene_id()
        })
    }
    fn reconcile_ui_view_owner(&mut self, simulation: &WasmSimulation) -> Result<(), JsValue> {
        // Retain only the unique device ownership token, never the runtime.
        // A raw runtime address could be reused after free by a new candidate.
        if self.ui_view_owner.is_some() && !self.owns_ui_views(simulation) {
            self.clear_ui_views()?;
        }
        Ok(())
    }
}
