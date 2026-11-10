//! Touch routing (U1-U2, MH-05): `NativeUi` gets every touch first; the first touch it leaves
//! alone becomes the world pointer, with the same button-0, `pointer_world` and `pointer_ray`
//! observations as the desktop cursor (`window.rs` `refresh_pointer_world`).
use super::core::{Devices, UiViewport};
use crate::{
    Result,
    native_input::NativeInput,
    native_ui::{NativeUi, TouchPhase},
};
use engine_render::SceneRenderer;

/// The one finger that drives the world pointer.
#[derive(Default)]
pub(crate) struct WorldPointer {
    /// Held from an unconsumed `Started` to its `Ended`, or until a release.
    finger: Option<u64>,
    /// Safe-area points, as `route` receives them.
    point_pt: [f32; 2],
    /// The surface of the last `refresh`, to notice a change under a held finger.
    surface_px: [u32; 2],
}

impl WorldPointer {
    fn touch(
        &mut self,
        ui: &mut NativeUi,
        input: &mut NativeInput,
        id: u64,
        phase: TouchPhase,
        point_pt: [f32; 2],
    ) -> bool {
        let consumed = ui.touch(id, phase, point_pt);
        match phase {
            TouchPhase::Started if !consumed && !ui.modal_active() && self.finger.is_none() => {
                self.finger = Some(id);
                self.point_pt = point_pt;
                // Button 0 is in range, so this cannot fail.
                let _ = input.mouse_button(0, true);
            }
            TouchPhase::Moved if self.finger == Some(id) => self.point_pt = point_pt,
            TouchPhase::Ended | TouchPhase::Cancelled if self.finger == Some(id) => {
                self.finger = None;
                // Releasing and clearing observations are always in range.
                let _ = input.mouse_button(0, false);
                let _ = input.pointer_world(None);
                let _ = input.pointer_ray(None);
            }
            _ => {}
        }
        consumed
    }

    /// Hand the pointer back: button up, observations cleared, and the capture-reset message plus
    /// release barrier queued. The finger is forgotten until its `Ended`.
    fn release(&mut self, input: &mut NativeInput) {
        self.finger = None;
        input.reset();
    }

    fn refresh(
        &mut self,
        renderer: &SceneRenderer,
        ui: &NativeUi,
        input: &mut NativeInput,
        view: &UiViewport,
        paused: bool,
    ) -> Result<()> {
        let resized = self.surface_px != [0; 2] && self.surface_px != view.surface_px;
        self.surface_px = view.surface_px;
        if self.finger.is_some() && (ui.modal_active() || paused || resized) {
            self.release(input);
        }
        if self.finger.is_none() {
            return Ok(());
        }
        let n: [f32; 2] = std::array::from_fn(|axis| {
            let px =
                (f64::from(self.point_pt[axis]) + f64::from(view.origin_pt[axis])) * view.scale;
            (px / f64::from(view.surface_px[axis])) as f32
        });
        let available = n.iter().all(|v| (0. ..1.).contains(v));
        let point = if available && renderer.is_camera_2d() {
            renderer
                .screen_to_world_2d(n[0], n[1], 0.)
                .ok()
                .and_then(|json| serde_json::from_str::<Vec<f32>>(&json).ok())
                .filter(|point| {
                    point.len() >= 2
                        && point[..2]
                            .iter()
                            .all(|v| v.is_finite() && v.abs() <= 10000.)
                })
                .map(|point| [point[0], point[1]])
        } else {
            None
        };
        // A failed or nonplanar projection explicitly releases the old observation; the camera
        // can move every tick, so recompute even when the finger has not.
        input.pointer_world(point)?;
        let ray = if available {
            renderer.pointer_ray(n[0], n[1])?
        } else {
            None
        };
        input.pointer_ray(ray)?;
        Ok(())
    }
}

/// H7.1: runs before `ui.take_input` on every tick. `view` is the frame's safe area.
pub(crate) fn refresh(devices: &mut Devices, view: &UiViewport, paused: bool) -> Result<()> {
    let Devices {
        renderer,
        ui,
        input,
        world_pointer,
        ..
    } = devices;
    world_pointer.refresh(renderer, ui, input, view, paused)
}

/// U2: `NativeUi` gets the touch first. Returns whether it consumed it. `point_pt` is in layout
/// points from the safe-area origin.
pub(crate) fn route(devices: &mut Devices, id: u64, phase: TouchPhase, point_pt: [f32; 2]) -> bool {
    let Devices {
        ui,
        input,
        world_pointer,
        ..
    } = devices;
    world_pointer.touch(ui, input, id, phase, point_pt)
}

/// U4: an `Escape` press and release to `NativeUi`; true when it consumed either. Under an active
/// modal the press also queues the modal's `back_action` pulse for the next `take_input`.
pub(super) fn back(ui: &mut NativeUi) -> bool {
    let down = ui.key("Escape", true, false, false);
    let up = ui.key("Escape", false, false, false);
    down || up
}

/// L4, attach, resize, viewport change, pause change: drop every live touch, the UI capture and
/// the world pointer, and queue the capture reset.
pub(crate) fn cancel_all(devices: &mut Devices) {
    devices.ui.cancel_input();
    devices.world_pointer.release(&mut devices.input);
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_core::{Engine, EngineBuilder, InputState};
    use engine_features::{FeaturesPlugin, UiFocusScope};
    use serde_json::json;

    const HOLD: &str = "d6000000-0000-4000-8000-000000000001";
    const PLAYER: &str = "d6000000-0000-4000-8000-000000000002";
    const MODAL: &str = "d6000000-0000-4000-8000-000000000003";

    /// A phone-sized surface: 390 x 844 pt at scale 2, safe area starting 47 pt down.
    fn view(surface_px: [u32; 2]) -> UiViewport {
        UiViewport {
            surface_px,
            scale: 2.,
            safe_px: [0.; 4],
            origin_pt: [0, 47],
            size_pt: [390, 797],
        }
    }

    struct Rig {
        engine: Engine,
        renderer: SceneRenderer,
        ui: NativeUi,
        input: NativeInput,
        pointer: WorldPointer,
        view: UiViewport,
    }

    impl Rig {
        fn new() -> Self {
            let mut builder = EngineBuilder::new();
            builder.add_plugin(FeaturesPlugin).unwrap();
            for action in ["left", "tap", "move_x", "move_z", "back"] {
                builder.register_action(action, action, -1., 1.).unwrap();
            }
            let scene = serde_json::from_value(json!({"schema_version":1,
                "id":"d6000000-0000-4000-8000-000000000099","label":"Touch fixture","entities":{
                HOLD:{"label":"Left","parent":null,"components":{
                    "engine.ui@1":{"kind":"button","rect":[0,0,100,100]},
                    "engine.ui_control@1":{"kind":"hold","action":"left"}}},
                PLAYER:{"label":"Player","parent":null,"components":{
                    "engine.input_map@1":{"bindings":[
                        {"kind":"mouse_button","button":0,"action":"tap","value":1},
                        {"kind":"pointer_plane_axis","axis":"x","normal":[0,1,0],"offset":0,"action":"move_x","min":0,"max":10000},
                        {"kind":"pointer_plane_axis","axis":"z","normal":[0,1,0],"offset":0,"action":"move_z","min":0,"max":10000}]}}},
                MODAL:{"label":"Modal","parent":null,"components":{
                    "engine.ui@1":{"text":"Modal","rect":[10,10,80,40]},
                    "engine.ui_focus_scope@1":{"active":false,"modal":true,"back_action":"back"}}}
            }}))
            .unwrap();
            let view = view([780, 1688]);
            let renderer =
                pollster::block_on(SceneRenderer::create_native_offscreen(view.surface_px))
                    .unwrap();
            let mut rig = Self {
                engine: builder.build(scene, 1).unwrap(),
                renderer,
                ui: NativeUi::new(),
                input: NativeInput::default(),
                pointer: WorldPointer::default(),
                view,
            };
            rig.layout();
            rig
        }

        fn layout(&mut self) {
            self.ui
                .render(
                    self.engine.world(),
                    self.view.size_pt[0],
                    self.view.size_pt[1],
                )
                .unwrap();
        }

        fn set_modal(&mut self, active: bool) {
            self.engine = self
                .engine
                .edited_candidate(|world| {
                    world.get_mut::<UiFocusScope>(MODAL).unwrap().active = active;
                    Ok(())
                })
                .unwrap();
            self.layout();
        }

        fn touch(&mut self, id: u64, phase: TouchPhase, point_pt: [f32; 2]) -> bool {
            self.pointer
                .touch(&mut self.ui, &mut self.input, id, phase, point_pt)
        }

        fn refresh(&mut self, paused: bool) {
            self.pointer
                .refresh(
                    &self.renderer,
                    &self.ui,
                    &mut self.input,
                    &self.view,
                    paused,
                )
                .unwrap();
        }

        /// One tick's input, as H7.1 builds it.
        fn sample(&mut self, paused: bool) -> InputState {
            self.refresh(paused);
            let ui = self.ui.take_input(self.engine.world()).unwrap();
            self.input.set_modal_captured(self.ui.modal_active());
            self.input
                .sample(self.engine.world(), ui, self.ui.input_captured())
                .unwrap()
        }
    }

    fn action(input: &InputState, name: &str) -> f32 {
        input.actions.get(name).copied().unwrap_or(0.)
    }
    /// The button and the ray both reached the sample.
    fn world_pointer_down(input: &InputState) -> bool {
        action(input, "tap") == 1.
            && (action(input, "move_x") != 0. || action(input, "move_z") != 0.)
    }
    fn world_pointer_up(input: &InputState) -> bool {
        action(input, "tap") == 0. && action(input, "move_x") == 0. && action(input, "move_z") == 0.
    }

    const WORLD_PT: [f32; 2] = [250., 400.];

    #[test]
    fn back_under_a_modal_pulses_its_action_and_otherwise_is_not_consumed() {
        let mut rig = Rig::new();
        assert!(!back(&mut rig.ui));
        assert_eq!(action(&rig.sample(false), "back"), 0.);
        rig.set_modal(true);
        assert!(back(&mut rig.ui));
        assert_eq!(action(&rig.sample(false), "back"), 1.);
        assert_eq!(action(&rig.sample(false), "back"), 0.);
    }

    #[test]
    fn unconsumed_touch_drives_world_pointer() {
        let mut rig = Rig::new();
        assert!(!rig.touch(1, TouchPhase::Started, WORLD_PT));
        let held = rig.sample(false);
        assert!(world_pointer_down(&held), "{:?}", held.actions);
        // The ray follows the finger every tick.
        rig.touch(1, TouchPhase::Moved, [WORLD_PT[0] + 20., WORLD_PT[1]]);
        let moved = rig.sample(false);
        assert!(world_pointer_down(&moved));
        assert_ne!(action(&held, "move_x"), action(&moved, "move_x"));
        rig.touch(1, TouchPhase::Ended, WORLD_PT);
        assert!(world_pointer_up(&rig.sample(false)));
    }

    #[test]
    fn consumed_or_modal_touch_never_reaches_world() {
        let mut rig = Rig::new();
        assert!(rig.touch(1, TouchPhase::Started, [20., 20.]));
        let on_button = rig.sample(false);
        assert_eq!(action(&on_button, "left"), 1.);
        assert!(world_pointer_up(&on_button));
        rig.touch(1, TouchPhase::Ended, [20., 20.]);
        rig.set_modal(true);
        rig.touch(2, TouchPhase::Started, WORLD_PT);
        assert!(rig.pointer.finger.is_none());
        assert!(world_pointer_up(&rig.sample(false)));
    }

    #[test]
    fn only_first_world_finger_counts() {
        let mut rig = Rig::new();
        rig.touch(1, TouchPhase::Started, WORLD_PT);
        let first = rig.sample(false);
        rig.touch(2, TouchPhase::Started, [100., 600.]);
        rig.touch(2, TouchPhase::Moved, [120., 620.]);
        assert_eq!(rig.pointer.finger, Some(1));
        assert_eq!(rig.pointer.point_pt, WORLD_PT);
        assert_eq!(
            action(&rig.sample(false), "move_x"),
            action(&first, "move_x")
        );
        // Finger 2 only counts if it starts after finger 1 has gone.
        rig.touch(1, TouchPhase::Ended, WORLD_PT);
        rig.touch(2, TouchPhase::Moved, [130., 630.]);
        assert!(rig.pointer.finger.is_none());
        assert!(world_pointer_up(&rig.sample(false)));
        rig.touch(2, TouchPhase::Ended, [130., 630.]);
    }

    #[test]
    fn pointer_releases_on_modal_pause_viewport_and_lifecycle() {
        let mut rig = Rig::new();
        let press = |rig: &mut Rig| {
            rig.touch(1, TouchPhase::Started, WORLD_PT);
            assert!(world_pointer_down(&rig.sample(false)));
        };
        // Modal scope opens under the finger.
        press(&mut rig);
        rig.set_modal(true);
        assert!(world_pointer_up(&rig.sample(false)));
        assert!(rig.pointer.finger.is_none());
        // The forgotten finger stays out of the world until a new touch starts.
        rig.touch(1, TouchPhase::Moved, [260., 410.]);
        rig.touch(1, TouchPhase::Ended, [260., 410.]);
        rig.set_modal(false);
        rig.sample(false); // the host sees the modal close (it clears device state once)
        // Pause.
        press(&mut rig);
        assert!(world_pointer_up(&rig.sample(true)));
        rig.touch(1, TouchPhase::Ended, WORLD_PT);
        // Surface (viewport) change.
        press(&mut rig);
        rig.view = view([800, 1700]);
        assert!(world_pointer_up(&rig.sample(false)));
        rig.touch(1, TouchPhase::Ended, WORLD_PT);
        // Lifecycle, attach and resize all cancel through `release`, which `cancel_all` calls.
        press(&mut rig);
        rig.ui.cancel_input();
        rig.pointer.release(&mut rig.input);
        assert!(world_pointer_up(&rig.sample(false)));
        // A new touch after any release drives the pointer again.
        rig.touch(1, TouchPhase::Ended, WORLD_PT);
        press(&mut rig);
    }
}
