//! Transient browser presentation. Interpolate local TRS, then compose the full
//! hierarchy; decomposing a world matrix would destroy inherited shear. These
//! samples never enter an Engine snapshot, checkpoint, resource or system.
use engine_core::{Engine, RenderEntity, Skin, SpriteSkin2d, Transform};
use engine_features::{FollowCamera, FollowCameraView, follow_camera_view};
use engine_runtime::network::NetworkOwner;
use glam::{Mat4, Quat, Vec3};
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone)]
struct LocalPose {
    parent: Option<String>,
    transform: Transform,
}

#[derive(Clone)]
struct PoseFrame {
    tick: u64,
    epoch: u64,
    poses: BTreeMap<String, LocalPose>,
    joints: BTreeMap<String, Vec<String>>,
    sprite_skins: BTreeMap<String, SpriteSkin2d>,
    owners: BTreeMap<String, String>,
    camera_id: Option<String>,
    camera: Option<FollowCameraView>,
}

impl PoseFrame {
    fn capture(engine: &Engine) -> Self {
        let world = engine.world();
        let poses = world
            .ids()
            .into_iter()
            .map(|id| {
                let pose = LocalPose {
                    parent: world.parent(&id).map(str::to_owned),
                    transform: world.get::<Transform>(&id).cloned().unwrap_or_default(),
                };
                (id, pose)
            })
            .collect();
        let joints = world
            .query::<Skin>()
            .into_iter()
            .map(|id| {
                let values = world.get::<Skin>(&id).unwrap().joints.clone();
                (id, values)
            })
            .collect();
        let camera_id = world.query::<FollowCamera>().into_iter().find(|id| {
            world
                .get::<FollowCamera>(id)
                .is_some_and(|camera| camera.enabled)
        });
        Self {
            tick: engine.tick(),
            epoch: world.presentation_epoch(),
            poses,
            joints,
            sprite_skins: world
                .query::<SpriteSkin2d>()
                .into_iter()
                .map(|id| {
                    let skin = world.get::<SpriteSkin2d>(&id).unwrap().clone();
                    (id, skin)
                })
                .collect(),
            owners: world
                .query::<NetworkOwner>()
                .into_iter()
                .map(|id| {
                    let peer = world.get::<NetworkOwner>(&id).unwrap().peer.clone();
                    (id, peer)
                })
                .collect(),
            camera_id,
            camera: follow_camera_view(world).ok().flatten(),
        }
    }

    fn compatible(&self, other: &Self) -> bool {
        self.epoch == other.epoch
            && self.tick.checked_add(1) == Some(other.tick)
            && self.same_structure(other)
    }
    fn same_structure(&self, other: &Self) -> bool {
        self.poses.len() == other.poses.len()
            && self.poses.iter().all(|(id, pose)| {
                other
                    .poses
                    .get(id)
                    .is_some_and(|next| next.parent == pose.parent)
            })
            && self.joints == other.joints
            && self.sprite_skins == other.sprite_skins
            && self.owners == other.owners
            && self.camera_id == other.camera_id
    }
    fn remote_owned(&self, id: &str, local_peer: &str) -> bool {
        let mut cursor = Some(id);
        for _ in 0..=self.poses.len() {
            let Some(id) = cursor else {
                return false;
            };
            if let Some(peer) = self.owners.get(id) {
                return peer != local_peer;
            }
            cursor = self.poses.get(id).and_then(|pose| pose.parent.as_deref());
        }
        false
    }
}

#[derive(Default)]
pub(crate) struct PresentationHistory {
    enabled: bool,
    previous: Option<PoseFrame>,
    current: Option<PoseFrame>,
    captures: u64,
    snaps: u64,
    network: Option<NetworkPresentation>,
}

#[derive(Serialize)]
pub(crate) struct InterpolationStatus {
    pub enabled: bool,
    pub previous_tick: Option<u64>,
    pub current_tick: Option<u64>,
    pub buffered_entities: usize,
    pub captures: u64,
    pub snaps: u64,
    pub network_buffered_frames: usize,
    pub network_cursor: Option<f64>,
}

impl PresentationHistory {
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool, engine: &Engine) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        self.snap(engine);
    }

    pub fn snap(&mut self, engine: &Engine) {
        self.previous = None;
        self.current = self.enabled.then(|| PoseFrame::capture(engine));
        self.snaps = self.snaps.saturating_add(1);
    }

    pub fn clear(&mut self) {
        self.previous = None;
        self.current = None;
        self.snaps = self.snaps.saturating_add(1);
    }

    pub fn observe(&mut self, engine: &Engine) {
        if !self.enabled {
            return;
        }
        let next = PoseFrame::capture(engine);
        self.captures = self.captures.saturating_add(1);
        self.previous = self.current.take().filter(|prior| prior.compatible(&next));
        if self.previous.is_none() {
            self.snaps = self.snaps.saturating_add(1);
        }
        self.current = Some(next);
    }

    pub fn status(&self) -> InterpolationStatus {
        InterpolationStatus {
            enabled: self.enabled,
            previous_tick: self.previous.as_ref().map(|frame| frame.tick),
            current_tick: self.current.as_ref().map(|frame| frame.tick),
            buffered_entities: self.current.as_ref().map_or(0, |frame| frame.poses.len()),
            captures: self.captures,
            snaps: self.snaps,
            network_buffered_frames: self.network.as_ref().map_or(0, |n| n.frames.len()),
            network_cursor: self.network.as_ref().map(|n| n.cursor),
        }
    }

    fn pair(&self, engine: &Engine, alpha: f32) -> Option<(&PoseFrame, &PoseFrame)> {
        let previous = self.previous.as_ref()?;
        let current = self.current.as_ref()?;
        (self.enabled
            && alpha < 1.
            && current.tick == engine.tick()
            && current.epoch == engine.world().presentation_epoch())
        .then_some((previous, current))
    }

    pub fn network_connect(&mut self, engine: &Engine, peer: String, epoch: u64) {
        let frame = PoseFrame::capture(engine);
        self.network = Some(NetworkPresentation {
            cursor: frame.tick as f64,
            frames: VecDeque::from([frame]),
            peer,
            epoch,
        });
    }
    pub fn network_observe(&mut self, engine: &Engine, epoch: u64) {
        if let Some(network) = &mut self.network {
            network.push(PoseFrame::capture(engine), epoch);
        }
    }
    pub fn network_disconnect(&mut self) {
        self.network = None;
    }
    pub fn network_elapsed(&mut self, elapsed_seconds: f32) -> Result<(), String> {
        if !elapsed_seconds.is_finite() || !(0. ..=0.25).contains(&elapsed_seconds) {
            return Err("Network render elapsed time requires finite 0..0.25 seconds".into());
        }
        if let Some(network) = &mut self.network {
            let latest = network.frames.back().unwrap().tick as f64;
            let target = latest - 3. + elapsed_seconds as f64 * 60.;
            network.cursor = network.cursor.max(target).min(latest);
        }
        Ok(())
    }
    pub fn entities(&self, engine: &Engine, alpha: f32) -> Result<Vec<RenderEntity>, String> {
        let mut entities = engine.presentation_ref().to_vec();
        if self.pair(engine, alpha).is_none() && self.network.is_none() {
            return Ok(entities);
        }
        let mut sampled = PoseFrame::capture(engine);
        if let Some((previous, current)) = self.pair(engine, alpha) {
            for (id, pose) in &mut sampled.poses {
                pose.transform = local_transform(
                    &previous.poses[id].transform,
                    &current.poses[id].transform,
                    alpha,
                );
            }
        }
        if let Some(network) = &self.network {
            network.sample(&mut sampled);
        }
        if self.pair(engine, alpha).is_none() && self.network.is_none() {
            return Ok(entities);
        }
        let matrices = interpolate_matrices(&sampled, &sampled, 0.)?;
        let current = &sampled;
        for entity in &mut entities {
            if let Some(matrix) = matrices.get(&entity.id) {
                entity.world_matrix = Some(matrix.to_cols_array_2d());
                // Inspection conveniences only. The exact composed matrix is the
                // authority for rendering, including nonuniform-scale shear.
                let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
                entity.translation = translation.to_array();
                entity.rotation = rotation.to_array();
                entity.scale = scale.to_array();
            }
            if let Some(skin) = &mut entity.sprite_skin {
                let source = current
                    .sprite_skins
                    .get(&entity.id)
                    .ok_or("Missing interpolated sprite skin")?;
                skin.bone_world = source
                    .bones
                    .iter()
                    .map(|bone| {
                        Ok(engine_core::sprite_planar_matrix(
                            *matrices
                                .get(&bone.entity)
                                .ok_or("Missing interpolated sprite bone")?,
                        )?
                        .to_cols_array_2d())
                    })
                    .collect::<Result<_, String>>()?;
            }
            if let Some(skin) = &mut entity.skin {
                let joints = current
                    .joints
                    .get(&entity.id)
                    .ok_or("Missing interpolated skin binding")?;
                skin.joint_world_matrices = joints
                    .iter()
                    .map(|id| {
                        matrices
                            .get(id)
                            .map(Mat4::to_cols_array_2d)
                            .ok_or_else(|| format!("Missing interpolated joint {id}"))
                    })
                    .collect::<Result<_, _>>()?;
            }
        }
        Ok(entities)
    }

    pub fn camera(&self, engine: &Engine, alpha: f32) -> Option<FollowCameraView> {
        let Some((previous, current)) = self.pair(engine, alpha) else {
            return follow_camera_view(engine.world()).ok().flatten();
        };
        match (&previous.camera, &current.camera) {
            (Some(a), Some(b)) if a.projection == b.projection => Some(FollowCameraView {
                target: Vec3::from_array(a.target)
                    .lerp(b.target.into(), alpha)
                    .to_array(),
                yaw: a.yaw + shortest_angle(b.yaw - a.yaw) * alpha,
                pitch: lerp(a.pitch, b.pitch, alpha),
                // Never interpolate beyond the latest admitted obstruction length.
                distance: lerp(a.distance, b.distance, alpha).min(b.distance),
                fov_y: lerp(a.fov_y, b.fov_y, alpha),
                projection: b.projection,
                ortho_height: lerp(a.ortho_height, b.ortho_height, alpha),
                near: b.near,
                far: b.far,
            }),
            (_, current) => current.clone(),
        }
    }
}

pub(crate) fn checked_alpha(alpha: f32) -> Result<f32, String> {
    if alpha.is_finite() && (0. ..=1.).contains(&alpha) {
        Ok(alpha)
    } else {
        Err("Render interpolation alpha must be finite and within0..1".into())
    }
}

fn lerp(a: f32, b: f32, alpha: f32) -> f32 {
    a + (b - a) * alpha
}
fn shortest_angle(angle: f32) -> f32 {
    (angle + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}
fn local_transform(a: &Transform, b: &Transform, alpha: f32) -> Transform {
    if alpha == 0. {
        return a.clone();
    }
    let from = Quat::from_array(a.rotation);
    let mut to = Quat::from_array(b.rotation);
    if from.dot(to) < 0. {
        to = -to;
    }
    Transform {
        translation: Vec3::from_array(a.translation)
            .lerp(b.translation.into(), alpha)
            .to_array(),
        rotation: (from * (1. - alpha) + to * alpha).normalize().to_array(),
        scale: Vec3::from_array(a.scale)
            .lerp(b.scale.into(), alpha)
            .to_array(),
    }
}
fn local_matrix(a: &Transform, b: &Transform, alpha: f32) -> Mat4 {
    let t = local_transform(a, b, alpha);
    Mat4::from_scale_rotation_translation(
        t.scale.into(),
        Quat::from_array(t.rotation),
        t.translation.into(),
    )
}

/// Transient authoritative pose history, never a simulation resource or save.
/// Hold at the latest known sample on underrun; never extrapolate remote motion.
struct NetworkPresentation {
    frames: VecDeque<PoseFrame>,
    peer: String,
    epoch: u64,
    cursor: f64,
}
impl NetworkPresentation {
    fn push(&mut self, frame: PoseFrame, epoch: u64) {
        if let Some(last) = self.frames.back() {
            if epoch == self.epoch && frame.tick <= last.tick {
                return;
            }
            if epoch != self.epoch
                || !last.same_structure(&frame)
                || frame.tick.saturating_sub(last.tick) > 15
            {
                self.frames.clear();
                self.cursor = frame.tick as f64;
            }
        }
        self.epoch = epoch;
        self.frames.push_back(frame);
        while self.frames.len() > 16 {
            self.frames.pop_front();
        }
        self.cursor = self.cursor.max(self.frames.front().unwrap().tick as f64);
    }
    fn sample(&self, live: &mut PoseFrame) {
        let Some(current) = self.frames.back() else {
            return;
        };
        if !current.same_structure(live) {
            return;
        }
        let a = self
            .frames
            .iter()
            .rev()
            .find(|f| f.tick as f64 <= self.cursor)
            .unwrap_or(&self.frames[0]);
        let b = self
            .frames
            .iter()
            .find(|f| f.tick as f64 >= self.cursor)
            .unwrap_or(current);
        let alpha = if a.tick == b.tick {
            0.
        } else {
            ((self.cursor - a.tick as f64) / (b.tick - a.tick) as f64).clamp(0., 1.) as f32
        };
        let selected: Vec<_> = live
            .poses
            .keys()
            .filter(|id| live.remote_owned(id, &self.peer))
            .cloned()
            .collect();
        for id in selected {
            live.poses.get_mut(&id).unwrap().transform =
                local_transform(&a.poses[&id].transform, &b.poses[&id].transform, alpha);
        }
    }
}

fn interpolate_matrices(
    previous: &PoseFrame,
    current: &PoseFrame,
    alpha: f32,
) -> Result<BTreeMap<String, Mat4>, String> {
    let mut result = BTreeMap::new();
    for id in current.poses.keys() {
        if result.contains_key(id) {
            continue;
        }
        let mut chain = Vec::new();
        let mut cursor = Some(id.as_str());
        while let Some(id) = cursor {
            if result.contains_key(id) {
                break;
            }
            let pose = current
                .poses
                .get(id)
                .ok_or("Missing interpolation parent")?;
            chain.push(id);
            if chain.len() > current.poses.len() {
                return Err("Cyclic interpolation hierarchy".into());
            }
            cursor = pose.parent.as_deref();
        }
        while let Some(id) = chain.pop() {
            let current_pose = &current.poses[id];
            let prior = previous
                .poses
                .get(id)
                .ok_or("Missing previous interpolation pose")?;
            let local = local_matrix(&prior.transform, &current_pose.transform, alpha);
            let parent = current_pose
                .parent
                .as_ref()
                .map_or(Mat4::IDENTITY, |id| result[id]);
            result.insert(id.to_owned(), parent * local);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(tick: u64, entries: &[(&str, Option<&str>, Transform)]) -> PoseFrame {
        PoseFrame {
            tick,
            epoch: 0,
            poses: entries
                .iter()
                .map(|(id, parent, transform)| {
                    (
                        id.to_string(),
                        LocalPose {
                            parent: parent.map(str::to_owned),
                            transform: transform.clone(),
                        },
                    )
                })
                .collect(),
            joints: BTreeMap::new(),
            sprite_skins: BTreeMap::new(),
            owners: BTreeMap::new(),
            camera_id: None,
            camera: None,
        }
    }
    #[test]
    fn remote_buffer_brackets_gaps_preserves_local_prediction_and_composes_children() {
        let make = |tick: u64, x: f32| {
            let mut f = frame(
                tick,
                &[
                    (
                        "local",
                        None,
                        Transform {
                            translation: [100., 0., 0.],
                            ..Default::default()
                        },
                    ),
                    (
                        "remote",
                        None,
                        Transform {
                            translation: [x, 0., 0.],
                            scale: [2., 1., 1.],
                            ..Default::default()
                        },
                    ),
                    (
                        "joint",
                        Some("remote"),
                        Transform {
                            translation: [1., 0., 0.],
                            ..Default::default()
                        },
                    ),
                ],
            );
            f.owners = BTreeMap::from([
                ("local".into(), "alice".into()),
                ("remote".into(), "bob".into()),
            ]);
            f
        };
        let mut n = NetworkPresentation {
            frames: VecDeque::from([make(0, 0.)]),
            cursor: 0.,
            epoch: 0,
            peer: "alice".into(),
        };
        n.push(make(6, 6.), 0);
        n.cursor = 3.;
        let mut live = make(8, 99.);
        n.sample(&mut live);
        assert_eq!(live.poses["remote"].transform.translation[0], 3.);
        assert_eq!(live.poses["local"].transform.translation[0], 100.);
        assert_eq!(
            interpolate_matrices(&live, &live, 0.).unwrap()["joint"]
                .w_axis
                .x,
            5.
        );
        n.cursor = 20.;
        n.sample(&mut live);
        assert_eq!(live.poses["remote"].transform.translation[0], 6.);
        n.push(make(7, 100.), 1); // Explicit authority presentation discontinuity.
        assert_eq!(n.frames.len(), 1);
        n.sample(&mut live);
        assert_eq!(live.poses["remote"].transform.translation[0], 100.);
        for tick in 8..40 {
            n.push(make(tick, tick as f32), 1);
        }
        assert_eq!(n.frames.len(), 16);
        let count = n.frames.len();
        n.push(make(30, 30.), 1);
        assert_eq!(n.frames.len(), count);
        let mut transferred = make(40, 40.);
        transferred.owners.insert("remote".into(), "alice".into());
        n.push(transferred, 1);
        assert_eq!(n.frames.len(), 1);
    }
    #[test]
    fn network_render_clock_never_rewinds_or_changes_simulation() {
        let make = |tick| frame(tick, &[("r", None, Transform::default())]);
        let mut h = PresentationHistory {
            network: Some(NetworkPresentation {
                frames: VecDeque::from([make(1), make(7)]),
                peer: "alice".into(),
                epoch: 0,
                cursor: 1.,
            }),
            ..Default::default()
        };
        h.network_elapsed(0.).unwrap();
        assert_eq!(h.network.as_ref().unwrap().cursor, 4.);
        h.network_elapsed(0.025).unwrap();
        let advanced = h.network.as_ref().unwrap().cursor;
        assert!(advanced > 5.4 && advanced < 5.6);
        h.network_elapsed(0.).unwrap();
        assert_eq!(h.network.as_ref().unwrap().cursor, advanced);
        h.network_elapsed(0.25).unwrap();
        assert_eq!(h.network.as_ref().unwrap().cursor, 7.);
        assert!(h.network_elapsed(f32::NAN).is_err());
        assert!(h.network_elapsed(-0.1).is_err());
        h.network_disconnect();
        assert!(h.network.is_none());
    }
    #[test]
    fn midpoint_recomposes_sheared_hierarchy_and_shortest_rotation() {
        let parent = Transform {
            scale: [2., 1., 1.],
            ..Transform::default()
        };
        let a = Transform::default();
        let b = Transform {
            translation: [2., 0., 0.],
            rotation: Quat::from_rotation_z(1.).to_array(),
            ..Transform::default()
        };
        let previous = frame(
            0,
            &[("p", None, parent.clone()), ("c", Some("p"), a.clone())],
        );
        let current = frame(
            1,
            &[("p", None, parent.clone()), ("c", Some("p"), b.clone())],
        );
        let actual = interpolate_matrices(&previous, &current, 0.5).unwrap()["c"];
        let expected = Mat4::from_scale([2., 1., 1.].into()) * local_matrix(&a, &b, 0.5);
        assert_eq!(actual, expected);
        assert_eq!(actual.w_axis.x, 2.);
        let opposite = Transform {
            rotation: [0., 0., 0., -1.],
            ..a.clone()
        };
        assert_eq!(local_matrix(&a, &opposite, 0.5), Mat4::IDENTITY);
    }
    #[test]
    fn epochs_topology_and_skipped_ticks_are_discontinuities() {
        let a = frame(4, &[("a", None, Transform::default())]);
        let mut b = frame(5, &[("a", None, Transform::default())]);
        assert!(a.compatible(&b));
        b.epoch = 1;
        assert!(!a.compatible(&b));
        b.epoch = 0;
        b.tick = 6;
        assert!(!a.compatible(&b));
        b.tick = 5;
        b.poses.get_mut("a").unwrap().parent = Some("other".into());
        assert!(!a.compatible(&b));
        assert!(checked_alpha(f32::NAN).is_err());
        assert!(checked_alpha(-0.1).is_err());
        assert!(checked_alpha(1.).is_ok());
    }
    #[test]
    fn camera_yaw_crosses_wrap_on_short_arc() {
        let a = std::f32::consts::PI - 0.1;
        let b = -std::f32::consts::PI + 0.1;
        assert!((shortest_angle(b - a) - 0.2).abs() < 0.000001);
    }
    #[test]
    fn skin_hierarchy_replay_restore_and_teleport_share_one_pose() {
        use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor};
        use engine_model::{EntityDef, Scene};
        const ROOT: &str = "11000000-0000-4000-8000-000000000001";
        const MESH: &str = "11000000-0000-4000-8000-000000000002";
        const JOINT: &str = "11000000-0000-4000-8000-000000000003";
        fn move_pose(world: &mut EngineWorld, _: &engine_core::TickContext) -> Result<(), String> {
            world.get_mut::<Transform>(ROOT).unwrap().translation[0] += 2.;
            world.get_mut::<Transform>(JOINT).unwrap().rotation =
                Quat::from_rotation_z((world.tick() + 1) as f32 * 0.4).to_array();
            if world.tick() == 1 {
                world.get_mut::<Transform>(ROOT).unwrap().translation[0] += 100.;
                world.mark_presentation_discontinuity();
            }
            Ok(())
        }
        let entity = |label: &str, parent: Option<&str>, transform: Transform| EntityDef {
            label: label.into(),
            parent: parent.map(str::to_owned),
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                serde_json::to_value(transform).unwrap(),
            )]),
        };
        let mut mesh = entity("mesh", Some(ROOT), Transform::default());
        mesh.components.insert(
            "engine.mesh@1".into(),
            serde_json::json!({"asset":"0".repeat(64),"node_index":0}),
        );
        mesh.components.insert(
            "engine.skin@1".into(),
            serde_json::json!({"skin_index":0,"joints":[JOINT]}),
        );
        let scene = Scene {
            schema_version: 1,
            id: "11000000-0000-4000-8000-000000000004".into(),
            label: "Interpolated skin".into(),
            entities: BTreeMap::from([
                (
                    ROOT.into(),
                    entity(
                        "root",
                        None,
                        Transform {
                            scale: [2., 1., 1.],
                            ..Transform::default()
                        },
                    ),
                ),
                (MESH.into(), mesh),
                (
                    JOINT.into(),
                    entity("joint", Some(ROOT), Transform::default()),
                ),
            ]),
        };
        let mut builder = EngineBuilder::new();
        builder
            .add_system(SystemDescriptor::new("move_pose"), move_pose)
            .unwrap();
        let mut engine = builder.clone().build(scene.clone(), 1).unwrap();
        let mut exact = builder.build(scene, 1).unwrap();
        let mut history = PresentationHistory::default();
        history.set_enabled(true, &engine);
        engine.step(InputState::default()).unwrap();
        exact.step(InputState::default()).unwrap();
        history.observe(&engine);
        let before = serde_json::to_value(engine.snapshot().unwrap()).unwrap();
        let checkpoint = engine.checkpoint().unwrap();
        let halfway = history.entities(&engine, 0.5).unwrap();
        let mesh = halfway.iter().find(|entity| entity.id == MESH).unwrap();
        let joint = halfway.iter().find(|entity| entity.id == JOINT).unwrap();
        assert_eq!(mesh.translation[0], 1.);
        assert_eq!(
            mesh.skin.as_ref().unwrap().joint_world_matrices[0],
            joint.world_matrix.unwrap()
        );
        for alpha in [0., 0.25, 0.5, 1.] {
            history.entities(&engine, alpha).unwrap();
            history.camera(&engine, alpha);
        }
        assert_eq!(
            before,
            serde_json::to_value(engine.snapshot().unwrap()).unwrap()
        );
        assert_eq!(
            before,
            serde_json::to_value(exact.snapshot().unwrap()).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&checkpoint).unwrap(),
            serde_json::to_value(engine.checkpoint().unwrap()).unwrap()
        );
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        assert!(
            history.previous.is_none(),
            "Explicit game teleport snaps the entire rig"
        );
        assert_eq!(
            history.entities(&engine, 0.).unwrap(),
            engine.presentation()
        );
        engine.restore(checkpoint).unwrap();
        assert_eq!(
            history.entities(&engine, 0.5).unwrap(),
            engine.presentation(),
            "Restore epoch rejects stale history even before a host reset"
        );
    }
    #[test]
    fn same_uuid_replacement_snaps_instead_of_blending_removed_entity() {
        use engine_core::{EngineBuilder, EngineWorld, InputState, SystemDescriptor, TickContext};
        use engine_model::{EntityDef, Scene};
        const ACTOR: &str = "22000000-0000-4000-8000-000000000001";
        fn entity(x: f32) -> EntityDef {
            EntityDef {
                label: "Actor".into(),
                parent: None,
                components: BTreeMap::from([(
                    "engine.transform3d@1".into(),
                    serde_json::to_value(Transform {
                        translation: [x, 0., 0.],
                        ..Transform::default()
                    })
                    .unwrap(),
                )]),
            }
        }
        fn replace(world: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
            if world.tick() == 0 {
                world.get_mut::<Transform>(ACTOR).unwrap().translation[0] = 2.;
            } else {
                world.despawn(ACTOR)?;
                world.spawn(ACTOR, entity(40.))?;
            }
            Ok(())
        }
        let scene = Scene {
            schema_version: 1,
            id: "22000000-0000-4000-8000-000000000002".into(),
            label: "Replacement discontinuity".into(),
            entities: BTreeMap::from([(ACTOR.into(), entity(0.))]),
        };
        let mut builder = EngineBuilder::new();
        builder
            .add_system(SystemDescriptor::new("replace_actor"), replace)
            .unwrap();
        let mut engine = builder.build(scene, 1).unwrap();
        let mut history = PresentationHistory::default();
        history.set_enabled(true, &engine);
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        assert_eq!(
            history.entities(&engine, 0.5).unwrap()[0].translation[0],
            1.
        );
        engine.step(InputState::default()).unwrap();
        history.observe(&engine);
        assert!(
            history.previous.is_none(),
            "Same UUID is not proof of entity continuity"
        );
        let before = serde_json::to_value(engine.snapshot().unwrap()).unwrap();
        for alpha in [0., 0.5, 1.] {
            assert_eq!(
                history.entities(&engine, alpha).unwrap(),
                engine.presentation()
            );
        }
        assert_eq!(
            before,
            serde_json::to_value(engine.snapshot().unwrap()).unwrap()
        );
    }

    #[test]
    fn weighted_sprite_palette_uses_interpolated_bones_and_snaps_rebinding() {
        use engine_core::{
            EngineBuilder, InputState, SPRITE_SKIN2D, Sprite, SpriteVertex2d, SystemDescriptor,
            prepare_sprite_skin2d,
        };
        use engine_model::{EntityDef, Scene};
        let owner = "77000000-0000-4000-8000-000000000001";
        let bone = "77000000-0000-4000-8000-000000000002";
        let entity = || EntityDef {
            label: "Planar interpolation".into(),
            parent: None,
            components: BTreeMap::from([(
                "engine.transform3d@1".into(),
                serde_json::json!(Transform::default()),
            )]),
        };
        let mut s = Scene {
            schema_version: 1,
            id: "77000000-0000-4000-8000-000000000000".into(),
            label: "Planar".into(),
            entities: BTreeMap::from([(owner.into(), entity()), (bone.into(), entity())]),
        };
        s.entities.get_mut(owner).unwrap().components.insert(
            "engine.sprite@1".into(),
            serde_json::json!(Sprite {
                texture: "a".repeat(64),
                ..Default::default()
            }),
        );
        let v = |p| SpriteVertex2d {
            position: p,
            uv: [0.5; 2],
            joints: [0; 4],
            weights: [1., 0., 0., 0.],
        };
        let skin = prepare_sprite_skin2d(
            &s,
            owner,
            vec![bone.into()],
            vec![v([0., 0.]), v([1., 0.]), v([0., 1.])],
            vec![[0, 1, 2]],
        )
        .unwrap();
        s.entities
            .get_mut(owner)
            .unwrap()
            .components
            .insert(SPRITE_SKIN2D.into(), serde_json::json!(skin));
        let mut b = EngineBuilder::new();
        b.add_system(SystemDescriptor::new("rotate"), move |w, _| {
            w.get_mut::<Transform>("77000000-0000-4000-8000-000000000002")
                .unwrap()
                .rotation = Quat::from_rotation_z(1.).to_array();
            Ok(())
        })
        .unwrap();
        let mut e = b.build(s, 1).unwrap();
        let mut h = PresentationHistory::default();
        h.set_enabled(true, &e);
        e.step(InputState::default()).unwrap();
        h.observe(&e);
        let before = e.checkpoint().unwrap();
        let p = h.entities(&e, 0.5).unwrap();
        let sprite = p.iter().find(|p| p.id == owner).unwrap();
        let bone = p.iter().find(|p| p.id == bone).unwrap();
        assert_eq!(
            sprite.sprite_skin.as_ref().unwrap().bone_world[0],
            engine_core::sprite_planar_matrix(Mat4::from_cols_array_2d(
                &bone.world_matrix.unwrap()
            ))
            .unwrap()
            .to_cols_array_2d()
        );
        let vertices =
            engine_core::deform_sprite_skin(sprite.sprite_skin.as_ref().unwrap(), Mat4::IDENTITY)
                .unwrap();
        let expected = (Quat::from_rotation_z(0.5) * Vec3::X).truncate();
        assert!((glam::Vec2::from_array(vertices[1]) - expected).length() < 1e-6);
        assert_eq!(e.checkpoint().unwrap(), before);
        let mut changed = h.current.as_ref().unwrap().clone();
        changed.tick += 1;
        changed.sprite_skins.get_mut(owner).unwrap().vertices[0].uv = [0.; 2];
        assert!(!h.current.as_ref().unwrap().compatible(&changed));
    }
}
