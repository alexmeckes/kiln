//! Explicit server-selected replication views. Never send a full checkpoint and
//! try to hide it in the browser: hidden components/resources must not cross the
//! transport boundary at all. These views are observations, not restorable saves.
use super::*;
use engine_core::{RenderEntity, Transform};
use serde_json::Value;

pub const NETWORK_VISIBILITY: &str = "engine.network_visibility@1";
pub const MAX_VIEW_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_VIEW_ENTITIES: usize = 512;
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ViewAudience {
    Public,
    Owner,
    #[default]
    Server,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NetworkVisibility {
    #[serde(default)]
    pub audience: ViewAudience,
    #[serde(default)]
    pub presentation: bool,
    /// Publish only generated terrain/tile child presentation through this owner.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub streamed_children: bool,
    #[serde(default)]
    pub always_relevant: bool,
    #[serde(default = "default_groups")]
    pub groups: u32,
}
fn default_groups() -> u32 {
    1
}
fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
impl Default for NetworkVisibility {
    fn default() -> Self {
        Self {
            audience: ViewAudience::Server,
            presentation: false,
            streamed_children: false,
            always_relevant: false,
            groups: 1,
        }
    }
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ViewFields {
    #[serde(default)]
    pub public: Vec<String>,
    #[serde(default)]
    pub owner: Vec<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ViewResource {
    #[serde(default)]
    pub public: Vec<String>,
    /// JSON pointer to an object whose keys are admitted peer names. Only the
    /// current peer's child is eligible for the separate peer field projection.
    #[serde(default)]
    pub peer_map: Option<String>,
    #[serde(default)]
    pub peer_fields: Vec<String>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ReplicationViewPolicy {
    pub components: BTreeMap<String, ViewFields>,
    pub resources: BTreeMap<String, ViewResource>,
    /// Reviewed immutable public content. Authenticated view asset requests can
    /// read only this allowlist, never arbitrary private project assets.
    #[serde(default)]
    pub public_assets: BTreeSet<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PeerInterest {
    /// Server-selected owned anchor; the client cannot move its interest volume.
    pub anchor: String,
    pub radius: f32,
    pub groups: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ViewIdentity {
    pub protocol: u32,
    pub application: Option<String>,
    pub catalog: String,
    pub policy: String,
}
impl ViewIdentity {
    pub fn validate(&self) -> Result<(), String> {
        if self.protocol != PROTOCOL
            || !valid_hash(&self.catalog)
            || !valid_hash(&self.policy)
            || self.application.as_ref().is_some_and(|v| v.len() > 4096)
        {
            return Err("Invalid view identity".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ViewEntity {
    /// Each value is addressed by its explicit original component JSON pointer.
    /// No parent UUID, entity label or unselected component is implicit.
    pub fields: BTreeMap<String, BTreeMap<String, Value>>,
    pub presentation: Option<RenderEntity>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ViewResourceValue {
    pub public: BTreeMap<String, Value>,
    pub peer: BTreeMap<String, Value>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ViewFrame {
    pub session: String,
    pub identity: ViewIdentity,
    pub peer: String,
    pub generation: u64,
    pub revision: u64,
    pub ownership_epoch: u64,
    pub tick: u64,
    pub received_sequence: u64,
    pub applied_sequence: u64,
    pub late_inputs: u64,
    pub entities: BTreeMap<String, ViewEntity>,
    pub resources: BTreeMap<String, ViewResourceValue>,
    pub assets: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world: Option<NetworkWorldObservation>,
    pub checksum: String,
}
fn valid_pointer(path: &str) -> bool {
    if path.len() > 256
        || (!path.is_empty() && !path.starts_with('/'))
        || path.chars().any(char::is_control)
    {
        return false;
    }
    let mut chars = path.chars();
    while let Some(ch) = chars.next() {
        if ch == '~' && !matches!(chars.next(), Some('0' | '1')) {
            return false;
        }
    }
    path.split('/').count() <= 32
}
fn validate_paths(paths: &[String]) -> Result<(), String> {
    if paths.len() > 32
        || paths.iter().any(|p| !valid_pointer(p))
        || paths.iter().collect::<BTreeSet<_>>().len() != paths.len()
    {
        return Err("View fields require <=32 distinct bounded JSON pointers".into());
    }
    Ok(())
}
fn project(value: &Value, paths: &[String]) -> BTreeMap<String, Value> {
    paths
        .iter()
        .filter_map(|p| value.pointer(p).map(|v| (p.clone(), v.clone())))
        .collect()
}
pub(super) fn owner<'a>(world: &'a EngineWorld, id: &'a str) -> Option<&'a str> {
    let mut cursor = Some(id);
    while let Some(id) = cursor {
        if let Some(owner) = world.get::<NetworkOwner>(id) {
            return Some(&owner.peer);
        }
        cursor = world.parent(id);
    }
    None
}
impl ReplicationViewPolicy {
    pub fn validate(&self, simulation: &Simulation) -> Result<(), String> {
        if self.components.len() > 64
            || self.resources.len() > 64
            || self.public_assets.len() > 4096
            || crate::encoded_json_len(self)? > 256 * 1024
        {
            return Err("Replication view policy capacity exceeded".into());
        }
        let catalog = simulation.catalog();
        for (name, rule) in &self.components {
            if catalog["components"].get(name).is_none() {
                return Err(format!("Unknown view component {name}"));
            }
            validate_paths(&rule.public)?;
            validate_paths(&rule.owner)?;
        }
        for (name, rule) in &self.resources {
            if catalog["resources"].get(name).is_none() {
                return Err(format!("Unknown view resource {name}"));
            }
            validate_paths(&rule.public)?;
            validate_paths(&rule.peer_fields)?;
            if rule.peer_map.as_ref().is_some_and(|p| !valid_pointer(p))
                || (!rule.peer_fields.is_empty() && rule.peer_map.is_none())
            {
                return Err("Peer resource fields require a bounded peer-map pointer".into());
            }
        }
        if self.public_assets.iter().any(|id| {
            id.len() != 64
                || !id
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        }) {
            return Err("Public view assets require lowercase SHA256 identifiers".into());
        }
        Ok(())
    }
}
impl ViewFrame {
    pub fn digest(&self) -> Result<String, String> {
        engine_core::canonical_hash(&(
            &self.session,
            &self.identity,
            &self.peer,
            self.generation,
            self.revision,
            self.ownership_epoch,
            self.tick,
            self.received_sequence,
            self.applied_sequence,
            self.late_inputs,
            &self.entities,
            &self.resources,
            &self.assets,
            &self.world,
        ))
    }
    pub fn validate(&self) -> Result<(), String> {
        self.identity.validate()?;
        if !valid_session(&self.session)
            || !valid_peer(&self.peer)
            || self.identity.protocol != PROTOCOL
            || self.generation == 0
            || self.revision == 0
            || [
                self.generation,
                self.revision,
                self.ownership_epoch,
                self.tick,
                self.received_sequence,
                self.applied_sequence,
                self.late_inputs,
            ]
            .iter()
            .any(|v| *v > engine_core::MAX_TICK)
            || self.applied_sequence > self.received_sequence
            || self.entities.len() > MAX_VIEW_ENTITIES
            || self.resources.len() > 64
            || self.assets.len() > 4096
            || self.assets.iter().any(|v| !valid_hash(v))
            || crate::encoded_json_len(self)? > MAX_VIEW_BYTES
            || self.digest()? != self.checksum
        {
            return Err("Invalid or oversized replication view".into());
        }
        for (id, entity) in &self.entities {
            if entity.fields.len() > 64 || entity.presentation.as_ref().is_some_and(|r| r.id != *id)
            {
                return Err("Invalid view entity".into());
            }
            if let Some(render) = &entity.presentation {
                if let Some(mesh) = &render.mesh_id
                    && !self.assets.contains(mesh)
                {
                    return Err(
                        "Presented mesh is absent from the reviewed public asset allowlist".into(),
                    );
                }
                if let Some(lod) = &render.mesh_lod {
                    lod.validate()?;
                    let last = lod.levels.last().unwrap();
                    if render.mesh_id.as_ref() != Some(&last.asset)
                        || render.mesh_node != last.node_index
                        || render.skin.is_some()
                        || render.morph_weights.is_some()
                        || lod
                            .levels
                            .iter()
                            .any(|level| !self.assets.contains(&level.asset))
                    {
                        return Err("View mesh detail requires static geometry, matching fallback and every reviewed public level".into());
                    }
                }
            }
            for fields in entity.fields.values() {
                if fields.len() > 64 || fields.keys().any(|p| !valid_pointer(p)) {
                    return Err("Invalid view field table".into());
                }
            }
        }
        for resource in self.resources.values() {
            for fields in [&resource.public, &resource.peer] {
                if fields.len() > 32 || fields.keys().any(|p| !valid_pointer(p)) {
                    return Err("Invalid view resource field table".into());
                }
            }
        }
        Ok(())
    }
    pub fn presentation(&self) -> Vec<RenderEntity> {
        self.entities
            .values()
            .filter_map(|entity| entity.presentation.clone())
            .collect()
    }
}
impl NetworkServer {
    /// Choose the privacy mode before admitting any connection. Switching a live
    /// full-checkpoint session cannot recall state already disclosed to clients.
    pub fn configure_view(&mut self, policy: ReplicationViewPolicy) -> Result<(), String> {
        if self.peers.values().any(|p| p.generation != 0) {
            return Err("Configure replication views before any join".into());
        }
        policy.validate(&self.simulation)?;
        let hash = engine_core::canonical_hash(&policy)?;
        self.view_policy = Some(policy);
        self.view_policy_hash = Some(hash);
        Ok(())
    }
    pub fn view_policy(&self) -> Option<&ReplicationViewPolicy> {
        self.view_policy.as_ref()
    }
    pub fn view_identity(&self) -> Result<ViewIdentity, String> {
        let policy = self
            .view_policy
            .as_ref()
            .ok_or("Server has no replication view policy")?;
        let policy_hash = match &self.view_policy_hash {
            Some(hash) => hash.clone(),
            None => engine_core::canonical_hash(policy)?,
        };
        Ok(ViewIdentity {
            protocol: PROTOCOL,
            application: self.identity.application.clone(),
            catalog: self.identity.catalog.clone(),
            policy: policy_hash,
        })
    }
    pub fn set_peer_interest(&mut self, peer: &str, interest: PeerInterest) -> Result<(), String> {
        if !self.peers.contains_key(peer)
            || !interest.radius.is_finite()
            || !(0. ..=1_000_000.).contains(&interest.radius)
            || interest.groups == 0
            || owner(self.simulation.engine().world(), &interest.anchor) != Some(peer)
            || self
                .simulation
                .engine()
                .world()
                .get::<Transform>(&interest.anchor)
                .is_none()
        {
            return Err(
                "Interest requires an owned transform anchor, groups and finite radius0..1000000"
                    .into(),
            );
        }
        self.interests.insert(peer.to_owned(), interest);
        Ok(())
    }
    pub fn connect_view(
        &mut self,
        peer: &str,
        ticket: &str,
        identity: &ViewIdentity,
    ) -> Result<ViewFrame, String> {
        if identity != &self.view_identity()? {
            return Err("Replication view identity mismatch".into());
        }
        self.healthy()?;
        self.ticket(peer, ticket)?;
        let old = self.peers[peer].clone();
        self.admit_connection(peer, ticket)?;
        match self.view_frame(peer) {
            Ok(frame) => Ok(frame),
            Err(error) => {
                self.peers.insert(peer.to_owned(), old);
                Err(error)
            }
        }
    }
    pub fn poll_view(
        &mut self,
        peer: &str,
        ticket: &str,
        generation: u64,
    ) -> Result<ViewFrame, String> {
        self.admitted(peer, ticket, generation)?;
        self.peers.get_mut(peer).unwrap().last_seen = self.transport_tick;
        self.view_frame(peer)
    }
    pub fn authorize_view_asset(
        &self,
        peer: &str,
        ticket: &str,
        generation: u64,
        asset: &str,
    ) -> Result<(), String> {
        self.admitted(peer, ticket, generation)?;
        if !self
            .view_policy
            .as_ref()
            .is_some_and(|p| p.public_assets.contains(asset))
        {
            return Err("Asset is not in the reviewed public view allowlist".into());
        }
        Ok(())
    }
    fn view_frame(&mut self, peer: &str) -> Result<ViewFrame, String> {
        let frame = self.projected_frame(peer, &self.simulation)?;
        self.peers.get_mut(peer).unwrap().view_revision = frame.revision;
        Ok(frame)
    }
    pub(super) fn projected_frame(
        &self,
        peer: &str,
        simulation: &Simulation,
    ) -> Result<ViewFrame, String> {
        let policy = self
            .view_policy
            .as_ref()
            .ok_or("Server has no replication view policy")?;
        let p = self.peers.get(peer).ok_or("Unknown peer")?;
        let world = simulation.engine().world();
        let interest = self.interests.get(peer);
        let center = interest.and_then(|i| {
            (owner(world, &i.anchor) == Some(peer))
                .then(|| world.world_transform(&i.anchor).ok().map(|t| t.translation))
                .flatten()
        });
        let mut rendered: Option<std::collections::HashMap<String, RenderEntity>> = None;
        let mut entities = BTreeMap::new();
        let has_visibility = world.has_component_type::<NetworkVisibility>();
        let mut candidates: Vec<(&str, &str, &NetworkVisibility, bool)> = Vec::new();
        if has_visibility {
            for (id, visibility) in world.iter::<NetworkVisibility>() {
                candidates.push((id, id, visibility, false));
            }
            if world.has_component_type::<engine_features::terrain::stream::TerrainChunk>() {
                for (id, chunk) in world.iter::<engine_features::terrain::stream::TerrainChunk>() {
                    if world.get::<NetworkVisibility>(id).is_none()
                        && let Some(visibility) = world.get::<NetworkVisibility>(&chunk.owner)
                        && visibility.streamed_children
                    {
                        candidates.push((id, chunk.owner.as_str(), visibility, true));
                    }
                }
            }
            if world.has_component_type::<engine_features::LevelChunk>() {
                let has_terrain =
                    world.has_component_type::<engine_features::terrain::stream::TerrainChunk>();
                for (id, chunk) in world.iter::<engine_features::LevelChunk>() {
                    if world.get::<NetworkVisibility>(id).is_none()
                        && (!has_terrain
                            || world
                                .get::<engine_features::terrain::stream::TerrainChunk>(id)
                                .is_none())
                        && let Some(visibility) = world.get::<NetworkVisibility>(&chunk.owner)
                        && visibility.streamed_children
                    {
                        candidates.push((id, chunk.owner.as_str(), visibility, true));
                    }
                }
            }
        }
        for (id, visibility_owner, visibility, inherited) in candidates {
            let own = owner(world, visibility_owner) == Some(peer);
            if visibility.audience == ViewAudience::Server
                || (visibility.audience == ViewAudience::Owner && !own)
            {
                continue;
            }
            if let Some(interest) = interest
                && interest.groups & visibility.groups == 0
            {
                continue;
            }
            let near = interest.zip(center).is_some_and(|(i, center)| {
                world.world_transform(id).is_ok_and(|t| {
                    let d = t
                        .translation
                        .iter()
                        .zip(center)
                        .map(|(a, b)| {
                            let d = *a as f64 - b as f64;
                            d * d
                        })
                        .sum::<f64>();
                    d <= (i.radius as f64 * i.radius as f64)
                })
            });
            if !own && !visibility.always_relevant && !near {
                continue;
            }
            let mut fields = BTreeMap::new();
            if !inherited {
                for (component, rule) in &policy.components {
                    if let Some(value) = world.component_json(id, component)? {
                        let mut values = project(&value, &rule.public);
                        if own {
                            values.extend(project(&value, &rule.owner));
                        }
                        if !values.is_empty() {
                            fields.insert(component.clone(), values);
                        }
                    }
                }
            }
            let presentation = if visibility.presentation {
                let map = rendered.get_or_insert_with(|| {
                    simulation
                        .presentation()
                        .into_iter()
                        .map(|r| (r.id.clone(), r))
                        .collect()
                });
                map.remove(id).map(|mut r| {
                    r.label.clear();
                    r.role = "object".into();
                    r
                })
            } else {
                None
            };
            entities.insert(
                id.to_owned(),
                ViewEntity {
                    fields,
                    presentation,
                },
            );
            if entities.len() > MAX_VIEW_ENTITIES {
                return Err("Replication view exceeds512 relevant entities".into());
            }
        }
        let mut resources = BTreeMap::new();
        for (name, rule) in &policy.resources {
            let value = world.resource_json(name)?;
            let private = if let Some(pointer) = &rule.peer_map {
                let table = value
                    .pointer(pointer)
                    .and_then(Value::as_object)
                    .ok_or("View peer-map must resolve to an object")?;
                table
                    .get(peer)
                    .map(|v| project(v, &rule.peer_fields))
                    .unwrap_or_default()
            } else {
                BTreeMap::new()
            };
            resources.insert(
                name.clone(),
                ViewResourceValue {
                    public: project(&value, &rule.public),
                    peer: private,
                },
            );
        }
        let mut frame = ViewFrame {
            session: self.session.clone(),
            identity: self.view_identity()?,
            peer: peer.into(),
            generation: p.generation,
            revision: p
                .view_revision
                .checked_add(1)
                .filter(|v| *v <= engine_core::MAX_TICK)
                .ok_or("View revision exhausted")?,
            ownership_epoch: self.ownership_epoch,
            tick: world.tick(),
            received_sequence: p.received,
            applied_sequence: p.applied,
            late_inputs: p.late,
            entities,
            resources,
            assets: policy.public_assets.clone(),
            world: self.world_observation(),
            checksum: String::new(),
        };
        frame.checksum = frame.digest()?;
        frame.validate()?;
        Ok(frame)
    }
}
