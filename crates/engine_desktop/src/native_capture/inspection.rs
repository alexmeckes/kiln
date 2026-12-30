//! Offscreen probes render the completed sample first. Diagnostic passes can
//! change the renderer, never the game world, camera framing or input history.
use super::*;
use crate::native_ui::{NativeUiImages, UiInspection};
use engine_core::RenderEntity;

pub enum CaptureProbe {
    /// Includes an optional second readback with just this label's text omitted.
    Ui(Box<UiInspection>),
    /// Pixel contribution masks with normal depth and in isolation, respectively.
    World {
        contribution: Vec<u8>,
        isolated: Vec<u8>,
    },
}

pub struct InspectedFrame {
    pub capture: CaptureResult,
    pub probes: BTreeMap<String, CaptureProbe>,
}

pub(super) struct Targets<'a> {
    /// True requests the extra text contrast pass.
    pub ids: &'a BTreeMap<String, bool>,
    pub probes: &'a mut BTreeMap<String, CaptureProbe>,
}

impl NativeCapture {
    /// Inspect selected entities at a complete input boundary. An empty target
    /// set is an ordinary completed frame with a tick-driven presentation clock.
    pub fn capture_inspected(
        &mut self,
        engine: &Engine,
        provider: &impl CaptureAssetProvider,
        size: [u32; 2],
        ids: &BTreeMap<String, bool>,
    ) -> Result<InspectedFrame> {
        if ids.len() > 4 {
            return Err("At most four paint probes per frame".into());
        }
        let request = CaptureRequest {
            size,
            observe_entities: ids.keys().cloned().collect(),
            ..Default::default()
        };
        request.validate()?;
        let mut history = PresentationHistory::default();
        history.set_enabled(true, engine);
        let mut probes = BTreeMap::new();
        let capture = self.capture_inner(
            engine,
            provider,
            &request,
            &history,
            Some(Targets {
                ids,
                probes: &mut probes,
            }),
        )?;
        Ok(InspectedFrame { capture, probes })
    }
}

// Ignore one- or two-level rounding noise. The caller also restricts the
// comparison to the projected entity bounds to exclude remote shadows.
fn contribution(a: &CapturedFrame, b: &CapturedFrame) -> Vec<u8> {
    a.rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.rgba.as_chunks::<4>().0.iter())
        .map(|(x, y)| u8::from((0..3).any(|c| x[c].abs_diff(y[c]) > 2)))
        .collect()
}

impl Targets<'_> {
    pub(super) fn inspect(
        self,
        host: &mut NativeCapture,
        engine: &Engine,
        images: &NativeUiImages,
        entities: &mut Vec<RenderEntity>,
        original: &CapturedFrame,
        overlay: &[u8],
    ) -> Result<()> {
        let size = [original.width, original.height];
        let particles = engine_features::extract_particles(engine.world())?;
        let trails = engine_features::extract_trails(engine.world())?;
        let renderer = &mut host.renderer;
        let draw = |renderer: &mut SceneRenderer, rows: &[RenderEntity]| -> Result<CapturedFrame> {
            renderer.draw_entities_with_trails(rows, &particles, &trails)?;
            renderer.capture_rgba().map_err(|e| e.to_string())
        };
        for (id, &text) in self.ids {
            if let Some(mut ui) = host
                .ui
                .inspect_paint(engine.world(), images, size, id, text)?
            {
                if text {
                    renderer.set_ui_overlay(size[0], size[1], &ui.without_text)?;
                    ui.without_text = draw(renderer, entities)?.rgba;
                    renderer.set_ui_overlay(size[0], size[1], overlay)?;
                }
                self.probes
                    .insert(id.clone(), CaptureProbe::Ui(Box::new(ui)));
            } else if let Some(index) = entities.iter().position(|e| e.id == *id && e.active) {
                let entity = entities.remove(index);
                let visible = contribution(original, &draw(renderer, entities)?);
                // Keep the original camera. Remove the HUD and the other world
                // entities to estimate how many pixels could have been seen.
                renderer.set_ui_overlay(size[0], size[1], &vec![0; overlay.len()])?;
                let blank = draw(renderer, &[])?;
                let isolated =
                    contribution(&blank, &draw(renderer, std::slice::from_ref(&entity))?);
                entities.insert(index, entity);
                renderer.set_ui_overlay(size[0], size[1], overlay)?;
                self.probes.insert(
                    id.clone(),
                    CaptureProbe::World {
                        contribution: visible,
                        isolated,
                    },
                );
            }
        }
        Ok(())
    }
}
