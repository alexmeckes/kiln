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
        })
    }

    pub fn capabilities_json(&self) -> String {
        self.renderer.capabilities_json()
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

    pub fn ground_point(&self, nx: f32, ny: f32, plane_y: f32) -> Result<String, JsValue> {
        self.renderer.ground_point(nx, ny, plane_y)
    }

    pub fn set_environment(&mut self, json: &str) -> Result<(), JsValue> {
        self.renderer.set_environment(json)
    }

    pub fn import_glb(&mut self, asset_id: &str, bytes: &[u8]) -> Result<String, JsValue> {
        self.renderer.import_glb(asset_id, bytes)
    }

    /// Import one PNG/JPEG image in color and data representations. Replacement is atomic.
    pub fn import_texture(&mut self, asset_id: &str, bytes: &[u8]) -> Result<String, JsValue> {
        self.renderer.import_texture(asset_id, bytes)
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
        let camera = simulation.presentation.camera(engine, alpha);
        if camera.is_some() {
            return Ok(self.renderer.set_scene_camera(&[], camera));
        }
        let entities = simulation
            .presentation
            .entities(engine, alpha)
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
        self.renderer.render_asset_ids(
            engine.presentation_ref(),
            effect_texture_ids(engine.world()),
        )
    }

    pub fn missing_textures(&self, simulation: &WasmSimulation) -> String {
        let engine = simulation.simulation().engine();
        self.renderer.missing_textures(
            engine.presentation_ref(),
            effect_texture_ids(engine.world()),
        )
    }

    pub fn missing_assets(&self, simulation: &WasmSimulation) -> String {
        self.renderer
            .missing_assets(simulation.simulation().engine().presentation_ref())
    }

    /// Picking uses the alpha of the last successfully submitted frame.
    pub fn pick(&self, simulation: &WasmSimulation, nx: f32, ny: f32) -> String {
        if !nx.is_finite() || !ny.is_finite() {
            return String::new();
        }
        let Ok(entities) = simulation.presentation.entities(
            simulation.simulation().engine(),
            self.last_interpolation_alpha,
        ) else {
            return String::new();
        };
        self.renderer.pick(&entities, nx, ny)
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
        let engine = simulation.simulation().engine();
        // A bounded, reproducible shader clock. Draw frequency and background
        // browser time never advance it; wrapping avoids unbounded f32 inputs.
        self.renderer
            .set_presentation_time((engine.tick() % 60_000_000) as f32 / 60.)?;
        let particles = engine_features::extract_particles(engine.world()).map_err(error)?;
        let trails = engine_features::extract_trails(engine.world()).map_err(error)?;
        self.renderer
            .draw_entities_with_trails(engine.presentation_ref(), &particles, &trails)?;
        self.last_interpolation_alpha = 1.;
        Ok(())
    }

    /// Sampling is a host concern; the GPU uses one coherent pose for all passes.
    pub fn draw_interpolated(
        &mut self,
        simulation: &WasmSimulation,
        alpha: f32,
    ) -> Result<(), JsValue> {
        let alpha = crate::presentation::checked_alpha(alpha).map_err(error)?;
        let engine = simulation.simulation().engine();
        self.renderer
            .set_presentation_time((engine.tick() % 60_000_000) as f32 / 60.)?;
        let entities = simulation
            .presentation
            .entities(engine, alpha)
            .map_err(error)?;
        let particles = engine_features::extract_particles(engine.world()).map_err(error)?;
        let trails = engine_features::extract_trails(engine.world()).map_err(error)?;
        self.renderer
            .draw_entities_with_trails(&entities, &particles, &trails)?;
        self.last_interpolation_alpha = alpha;
        Ok(())
    }
}

/// Authored texture declarations include dormant emitters. Admission and cache
/// retention must not depend on whether an effect happens to be drawing now.
fn effect_texture_ids(world: &engine_core::EngineWorld) -> Vec<String> {
    let mut ids = engine_features::particle_texture_ids(world);
    ids.extend(engine_features::trail_texture_ids(world));
    ids.sort();
    ids.dedup();
    ids
}
