//! Immutable height pages, bounded residency and guarded whole-candidate admission.
//! No camera or device timing owns collision. Missing data keeps the old terrain.
use engine_core::{
    Component, EngineBuilder, EngineWorld, SystemDescriptor, TickContext, Transform,
};
use engine_model::{
    AssetKind, AssetPathSegment, AssetReferenceDeclaration, EntityDef, TerrainDefinition,
    TerrainLayer,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
pub const TERRAIN_STREAM: &str = "engine.terrain_stream@1";
pub const TERRAIN_STREAM_STATE: &str = "engine.terrain_stream_state@1";
pub const TERRAIN_CHUNK: &str = "engine.terrain_chunk@1";
pub const MAX_PAGE_BYTES: usize = 2 * 1024 * 1024;
const CACHE_BYTES: usize = 8 * 1024 * 1024;
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TerrainStream {
    pub samples: [u32; 2],
    pub size: [f32; 2],
    pub layers: Vec<TerrainLayer>,
    #[serde(default)]
    pub lod_distances: Vec<f32>,
    #[serde(default)]
    pub lod_transition: f32,
    pub pages: BTreeMap<String, String>,
    pub origin: [f32; 3],
    pub focus: Option<String>,
    pub initial_center: [i32; 2],
    pub load_radius: u32,
    pub keep_radius: u32,
    pub max_resident: u32,
    pub physics: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TerrainPage {
    pub format: String,
    pub version: u32,
    pub samples: [u32; 2],
    pub heights: Vec<f32>,
    #[serde(default)]
    pub weights: Vec<[f32; 4]>,
    #[serde(default)]
    pub holes: Vec<bool>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TerrainStreamState {
    pub source_hash: String,
    pub requested_center: [i32; 2],
    pub sampled_center: [i32; 2],
    pub previous: BTreeSet<[i32; 2]>,
    pub resident: BTreeSet<[i32; 2]>,
    pub ready: bool,
    pub pages: BTreeMap<String, String>,
    pub edits: BTreeMap<String, TerrainPage>,
}
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TerrainChunk {
    pub owner: String,
    pub coordinate: [i32; 2],
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TerrainPagePlan {
    pub owner: String,
    pub source_hash: String,
    pub center: [i32; 2],
    pub previous: BTreeSet<[i32; 2]>,
    pub resident: BTreeSet<[i32; 2]>,
    pub assets: BTreeSet<String>,
}
fn key(c: [i32; 2]) -> String {
    format!("{},{}", c[0], c[1])
}
fn coord(c: [i32; 2]) -> bool {
    c.iter().all(|v| (-32768..=32767).contains(v))
}
fn uuid(s: &str) -> bool {
    engine_model::is_canonical_uuid(s)
}
fn hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub fn terrain_chunk_id(owner: &str, c: [i32; 2]) -> Result<String, String> {
    if !uuid(owner) || !coord(c) {
        return Err("Invalid terrain chunk identity".into());
    }
    let h = Sha256::digest(format!("engine.terrain-chunk.v1:{owner}:{}", key(c)));
    let mut b: [u8; 16] = h[..16].try_into().unwrap();
    b[6] = (b[6] & 15) | 128;
    b[8] = (b[8] & 63) | 128;
    Ok(uuid::Uuid::from_bytes(b).to_string())
}
impl TerrainPage {
    pub fn from_source(t: &TerrainDefinition) -> Self {
        Self {
            format: "engine-terrain-page".into(),
            version: 1,
            samples: t.samples,
            heights: t.heights.clone(),
            weights: t.weights.clone(),
            holes: t.holes.clone(),
        }
    }
    pub fn resolve(&self, s: &TerrainStream) -> Result<TerrainDefinition, String> {
        if self.format != "engine-terrain-page" || self.version != 1 || self.samples != s.samples {
            return Err("Terrain page format/dimensions differ from manifest".into());
        }
        let t = TerrainDefinition {
            samples: self.samples,
            size: s.size,
            heights: self.heights.clone(),
            weights: self.weights.clone(),
            holes: self.holes.clone(),
            layers: s.layers.clone(),
            lod_distances: s.lod_distances.clone(),
            lod_transition: s.lod_transition,
        };
        t.validate()?;
        Ok(t)
    }
}
pub fn parse_terrain_page(bytes: &[u8]) -> Result<TerrainPage, String> {
    let v = engine_model::parse_unique_json(
        std::str::from_utf8(bytes).map_err(|e| e.to_string())?,
        MAX_PAGE_BYTES,
    )?;
    let p: TerrainPage = serde_json::from_value(v).map_err(|e| e.to_string())?;
    let t = TerrainDefinition {
        samples: p.samples,
        size: [1., 1.],
        heights: p.heights.clone(),
        weights: p.weights.clone(),
        holes: p.holes.clone(),
        layers: vec![
            TerrainLayer {
                color: [1.; 3],
                roughness: 1.,
                metallic: 0.,
                texture: None
            };
            4
        ],
        lod_distances: vec![],
        lod_transition: 0.,
    };
    if p.format != "engine-terrain-page" || p.version != 1 {
        return Err("Terrain page requires engine-terrain-page version1".into());
    }
    t.validate()?;
    Ok(p)
}
impl TerrainStream {
    pub fn validate(&self) -> Result<(), String> {
        if self.samples.iter().any(|n| !(3..=129).contains(n)) {
            return Err("Terrain stream samples outside3..129".into());
        }
        TerrainDefinition {
            samples: self.samples,
            size: self.size,
            heights: vec![0.; (self.samples[0] * self.samples[1]) as usize],
            layers: self.layers.clone(),
            weights: vec![],
            holes: vec![],
            lod_distances: self.lod_distances.clone(),
            lod_transition: self.lod_transition,
        }
        .validate()?;
        if self.pages.is_empty()
            || self.pages.len() > 128
            || !coord(self.initial_center)
            || self.focus.as_ref().is_some_and(|s| !uuid(s))
            || self.load_radius > 1
            || self.keep_radius < self.load_radius
            || self.keep_radius > 4
            || self.max_resident < (self.load_radius * 2 + 1).pow(2)
            || self.max_resident > 16
            || self.max_resident * self.samples[0] * self.samples[1] > 65536
            || self
                .origin
                .iter()
                .any(|v| !v.is_finite() || v.abs() > 99000.)
        {
            return Err("Invalid terrain manifest or residency bounds".into());
        }
        for (k, h) in &self.pages {
            let c = crate::chunk_coordinate(k)?;
            if !hash(h) {
                return Err("Terrain page requires SHA256".into());
            }
            for (i, c) in c.iter().enumerate() {
                let p = self.origin[i * 2] + *c as f32 * self.size[i];
                if p.abs() + self.size[i] * 0.5 > 100000. {
                    return Err("Terrain extent exceeds100000".into());
                }
            }
        }
        Ok(())
    }
    pub fn source_hash(&self) -> Result<String, String> {
        self.validate()?;
        engine_core::canonical_hash(self)
    }
}
fn select(
    s: &TerrainStream,
    c: [i32; 2],
    previous: &BTreeSet<[i32; 2]>,
) -> Result<BTreeSet<[i32; 2]>, String> {
    if !coord(c) || previous.len() > 16 || previous.iter().any(|c| !s.pages.contains_key(&key(*c)))
    {
        return Err("Invalid terrain selection".into());
    }
    let mut required = BTreeSet::new();
    let mut retained = vec![];
    for k in s.pages.keys() {
        let p = crate::chunk_coordinate(k)?;
        let d = p[0].abs_diff(c[0]).max(p[1].abs_diff(c[1]));
        if d <= s.load_radius {
            required.insert(p);
        } else if d <= s.keep_radius && previous.contains(&p) {
            retained.push((d, p));
        }
    }
    retained.sort();
    for (_, p) in retained {
        if required.len() < s.max_resident as usize {
            required.insert(p);
        }
    }
    Ok(required)
}
fn assets(s: &TerrainStream, r: &BTreeSet<[i32; 2]>) -> BTreeSet<String> {
    r.iter().map(|c| s.pages[&key(*c)].clone()).collect()
}
fn center(w: &EngineWorld, s: &TerrainStream, t: &TerrainStreamState) -> Result<[i32; 2], String> {
    let Some(f) = &s.focus else {
        return Ok(t.requested_center);
    };
    let p = w.world_transform(f)?.translation;
    let c = [
        libm::floorf((p[0] - s.origin[0]) / s.size[0] + 0.5),
        libm::floorf((p[2] - s.origin[2]) / s.size[1] + 0.5),
    ];
    if c.iter()
        .any(|v| !v.is_finite() || !(-32768. ..=32767.).contains(v))
    {
        return Err("Terrain focus outside coordinate domain".into());
    }
    Ok(c.map(|v| v as i32))
}
fn resolved(
    s: &TerrainStream,
    t: &TerrainStreamState,
    c: [i32; 2],
) -> Result<TerrainDefinition, String> {
    if let Some(p) = t.edits.get(&key(c)) {
        return p.resolve(s);
    }
    let hash = &s.pages[&key(c)];
    let bytes = t.pages.get(hash).ok_or("Missing terrain page")?;
    if format!("{:x}", Sha256::digest(bytes.as_bytes())) != *hash {
        return Err("Terrain page hash mismatch".into());
    }
    parse_terrain_page(bytes.as_bytes())?.resolve(s)
}
fn valid_state(t: &TerrainStreamState) -> Result<(), String> {
    valid_state_bytes(t).map(|_| ())
}
fn valid_state_bytes(t: &TerrainStreamState) -> Result<usize, String> {
    if t.resident.iter().chain(&t.previous).any(|c| !coord(*c))
        || !hash(&t.source_hash)
        || !coord(t.requested_center)
        || !coord(t.sampled_center)
        || t.previous.len() > 16
        || t.resident.len() > 16
        || t.pages.len() > 16
        || t.edits.len() > 128
        || t.pages.values().any(|b| b.len() > MAX_PAGE_BYTES)
    {
        return Err("Terrain state exceeds bounded cache/edit capacity".into());
    }
    let bytes = crate::json_byte_len(t)?;
    if bytes > CACHE_BYTES {
        return Err("Terrain state exceeds bounded cache/edit capacity".into());
    }
    Ok(bytes)
}
type ResolvedPages = Vec<([i32; 2], TerrainDefinition)>;

fn expected_with_resolved(
    s: &TerrainStream,
    t: &TerrainStreamState,
) -> Result<(usize, ResolvedPages), String> {
    let bytes = valid_state_bytes(t)?;
    let mut required_assets = BTreeSet::new();
    for c in t.resident.iter().chain(&t.previous) {
        let Some(page_hash) = s.pages.get(&key(*c)) else {
            return Err("Terrain saved source/residency mismatch".into());
        };
        if t.resident.contains(c) {
            required_assets.insert(page_hash.as_str());
        }
    }
    if t.source_hash != s.source_hash()?
        || (!t.ready && (!t.resident.is_empty() || !t.previous.is_empty() || !t.pages.is_empty()))
        || (t.ready && select(s, t.sampled_center, &t.previous)? != t.resident)
        || required_assets.len() != t.pages.len()
        || !t
            .pages
            .keys()
            .map(String::as_str)
            .eq(required_assets.iter().copied())
    {
        return Err("Terrain saved source/residency mismatch".into());
    }
    for (c, p) in &t.edits {
        crate::chunk_coordinate(c)?;
        if !s.pages.contains_key(c) {
            return Err("Terrain edit has no declared page".into());
        }
        p.resolve(s)?;
    }
    let mut resolved_pages = Vec::with_capacity(t.resident.len());
    for c in &t.resident {
        resolved_pages.push((*c, resolved(s, t, *c)?));
    }
    Ok((bytes, resolved_pages))
}
fn expected(s: &TerrainStream, t: &TerrainStreamState) -> Result<(), String> {
    expected_with_resolved(s, t).map(|_| ())
}
fn chunk_transform(s: &TerrainStream, c: [i32; 2]) -> Transform {
    Transform {
        translation: [
            s.origin[0] + c[0] as f32 * s.size[0],
            s.origin[1],
            s.origin[2] + c[1] as f32 * s.size[1],
        ],
        ..Default::default()
    }
}
fn entity_from_resolved(
    s: &TerrainStream,
    source: TerrainDefinition,
    owner: &str,
    c: [i32; 2],
) -> EntityDef {
    let transform = chunk_transform(s, c);
    let mut components = BTreeMap::from([
        ("engine.transform3d@1".into(), json!(transform)),
        (engine_model::TERRAIN.into(), json!(source)),
        (
            TERRAIN_CHUNK.into(),
            json!(TerrainChunk {
                owner: owner.into(),
                coordinate: c
            }),
        ),
    ]);
    if s.physics {
        components.insert("engine.rigid_body@1".into(),json!({"kind":"fixed","velocity":[0,0,0],"gravity_scale":1,"mass":1,"restitution":0.2f32,"friction":0.6f32}));
        components.insert(
            "engine.collider@1".into(),
            json!({"shape":"heightfield","sensor":false}),
        );
    }
    EntityDef {
        label: format!("Terrain {}", key(c)),
        parent: Some(owner.into()),
        components,
    }
}
pub(crate) fn initialize(w: &mut EngineWorld, _: &TickContext) -> Result<(), String> {
    if !w.has_component_type::<TerrainStream>() {
        return Ok(());
    }
    let uninitialized: Vec<String> = w
        .iter::<TerrainStream>()
        .filter(|(owner, _)| w.get::<TerrainStreamState>(owner).is_none())
        .map(|(owner, _)| owner.to_owned())
        .collect();
    for owner in uninitialized {
        let s = w.get::<TerrainStream>(&owner).unwrap();
        if s.physics && w.resource_json("engine.physics.settings@1").is_err() {
            return Err(
                "Physical terrain streaming requires PhysicsPlugin before FeaturesPlugin".into(),
            );
        }
        let t = TerrainStreamState {
            source_hash: s.source_hash()?,
            requested_center: s.initial_center,
            sampled_center: s.initial_center,
            previous: BTreeSet::new(),
            resident: BTreeSet::new(),
            ready: false,
            pages: BTreeMap::new(),
            edits: BTreeMap::new(),
        };
        w.insert(&owner, t)?;
    }
    Ok(())
}
pub(crate) fn validate_world(w: &EngineWorld) -> Result<(), String> {
    if !w.has_component_type::<TerrainStream>() && !w.has_component_type::<TerrainChunk>() {
        return Ok(());
    }
    let owners: Vec<&str> = w.iter::<TerrainStream>().map(|(id, _)| id).collect();
    // Without either owners or generated chunks there is no terrain projection
    // to compare. Avoid scanning unrelated entities on every fixed tick.
    if owners.is_empty() && w.iter::<TerrainChunk>().next().is_none() {
        return Ok(());
    }
    if owners.len() > 4 {
        return Err("At most four terrain manifests".into());
    }
    let mut children = BTreeSet::new();
    let mut total = 0;
    for owner in owners {
        let s = w.get::<TerrainStream>(owner).unwrap();
        let t = w
            .get::<TerrainStreamState>(owner)
            .ok_or("Terrain state missing")?;
        let (state_bytes, resolved_pages) = expected_with_resolved(s, t)?;
        let pose = w.world_transform(owner)?;
        if pose != Transform::default() {
            return Err("Terrain manifest requires composed identity transform; use origin".into());
        }
        total += state_bytes;
        let physics_expected = s.physics.then(|| {
            (
                engine_core::canonical_hash(&json!({"kind":"fixed","velocity":[0,0,0],"gravity_scale":1,"mass":1,"restitution":0.2f32,"friction":0.6f32})).ok(),
                engine_core::canonical_hash(&json!({"shape":"heightfield","sensor":false})).ok(),
            )
        });
        for (c, source) in resolved_pages {
            let id = terrain_chunk_id(owner, c)?;
            let Some(view) = w.entity_view(&id) else {
                return Err("Terrain chunk missing".into());
            };
            if view.parent() != Some(owner) {
                return Err(
                    "Terrain chunk source/projection changed outside guarded terrain edits".into(),
                );
            }
            let expected_transform = chunk_transform(s, c);
            let expected_chunk = TerrainChunk {
                owner: owner.into(),
                coordinate: c,
            };
            if view.get::<Transform>() != Some(&expected_transform)
                || view.get::<engine_core::Terrain>().map(|t| &t.0) != Some(&source)
                || view.get::<TerrainChunk>() != Some(&expected_chunk)
            {
                return Err(
                    "Terrain chunk source/projection changed outside guarded terrain edits".into(),
                );
            }
            if let Some((rb_hash, col_hash)) = &physics_expected {
                for (k, expected_hash) in [
                    ("engine.rigid_body@1", rb_hash),
                    ("engine.collider@1", col_hash),
                ] {
                    let actual = w.component_json(&id, k)?;
                    let actual_hash = actual
                        .as_ref()
                        .and_then(|value| engine_core::canonical_hash(value).ok());
                    if expected_hash != &actual_hash {
                        return Err(
                            "Terrain chunk source/projection changed outside guarded terrain edits"
                                .into(),
                        );
                    }
                }
            }
            children.insert(id);
        }
    }
    if total > CACHE_BYTES {
        return Err("Complete terrain source cache/edits exceed8MiB".into());
    }
    if w.has_component_type::<TerrainChunk>() {
        for id in w.ids() {
            if w.parent(&id)
                .is_some_and(|p| w.get::<TerrainChunk>(p).is_some())
            {
                return Err("Generated terrain cannot own game entities".into());
            }
        }
        for (id, _) in w.iter::<TerrainChunk>() {
            if !children.contains(id) {
                return Err("Orphan terrain chunk".into());
            }
        }
    }
    Ok(())
}
pub fn plans(w: &EngineWorld) -> Result<Vec<TerrainPagePlan>, String> {
    if !w.has_component_type::<TerrainStream>() {
        return Ok(Vec::new());
    }
    let mut plans = vec![];
    for (owner, s) in w.iter::<TerrainStream>() {
        let t = w
            .get::<TerrainStreamState>(owner)
            .ok_or("Terrain state missing")?;
        expected(s, t)?;
        let c = center(w, s, t)?;
        let r = select(s, c, &t.resident)?;
        if !t.ready || r != t.resident {
            plans.push(TerrainPagePlan {
                owner: owner.to_owned(),
                source_hash: t.source_hash.clone(),
                center: c,
                previous: t.resident.clone(),
                assets: assets(s, &r),
                resident: r,
            });
        }
    }
    Ok(plans)
}
pub(crate) fn deliver(
    w: &mut EngineWorld,
    plans: &[TerrainPagePlan],
    pages: &BTreeMap<String, String>,
) -> Result<(), String> {
    for p in plans {
        let s = w
            .get::<TerrainStream>(&p.owner)
            .ok_or("Terrain source missing")?
            .clone();
        let mut t = w
            .get::<TerrainStreamState>(&p.owner)
            .ok_or("Terrain state missing")?
            .clone();
        t.previous = p.previous.clone();
        t.resident = p.resident.clone();
        t.sampled_center = p.center;
        t.ready = true;
        t.pages = p
            .assets
            .iter()
            .map(|id| {
                pages
                    .get(id)
                    .map(|b| (id.clone(), b.clone()))
                    .ok_or("Missing terrain page delivery".to_string())
            })
            .collect::<Result<_, _>>()?;
        let (_, resolved_pages) = expected_with_resolved(&s, &t)?;
        let mut additions = BTreeMap::new();
        for (c, source) in resolved_pages {
            let id = terrain_chunk_id(&p.owner, c)?;
            if w.contains(&id)
                && w.get::<TerrainChunk>(&id)
                    .is_none_or(|m| m.owner != p.owner || m.coordinate != c)
            {
                return Err("Terrain UUID collision".into());
            }
            additions.insert(id, entity_from_resolved(&s, source, &p.owner, c));
        }
        for c in &p.previous {
            let id = terrain_chunk_id(&p.owner, *c)?;
            if w.contains(&id) {
                w.despawn(&id)?;
            }
        }
        w.insert(&p.owner, t)?;
        w.spawn_batch(additions)?;
    }
    Ok(())
}
pub fn request_center(w: &mut EngineWorld, owner: &str, c: [i32; 2]) -> Result<(), String> {
    if !coord(c)
        || w.get::<TerrainStream>(owner)
            .ok_or("Terrain source missing")?
            .focus
            .is_some()
    {
        return Err("Invalid manual terrain center or focus owns selection".into());
    }
    w.get_mut::<TerrainStreamState>(owner)
        .ok_or("Terrain state missing")?
        .requested_center = c;
    Ok(())
}
pub(crate) fn record_edit(
    w: &mut EngineWorld,
    id: &str,
    source: &TerrainDefinition,
) -> Result<(), String> {
    let Some(m) = w.get::<TerrainChunk>(id).cloned() else {
        return Ok(());
    };
    let s = w
        .get::<TerrainStream>(&m.owner)
        .ok_or("Terrain owner missing")?;
    let p = TerrainPage::from_source(source);
    if p.resolve(s)? != *source {
        return Err("Terrain page edit cannot change manifest material/dimensions".into());
    }
    let mut t = w
        .get::<TerrainStreamState>(&m.owner)
        .ok_or("Terrain state missing")?
        .clone();
    t.edits.insert(key(m.coordinate), p);
    expected(s, &t)?;
    let mut bytes = crate::json_byte_len(&t)?;
    for (owner, state) in w.iter::<TerrainStreamState>() {
        if owner != m.owner {
            bytes += crate::json_byte_len(state)?;
        }
    }
    if bytes > CACHE_BYTES {
        return Err("Complete terrain cache/edit budget exceeded".into());
    }
    w.insert(&m.owner, t)
}
pub(crate) fn register(b: &mut EngineBuilder) -> Result<(), String> {
    b.register_component::<TerrainStream>(TERRAIN_STREAM,json!({"requires":["engine.transform3d@1"],"entity_references":["/focus"],"description":"Immutable XZ terrain pages; 128 source pages,16 residents,65536 resident samples,8MiB cache+edits. Explicit focus or manual center. Identity owner; origin in world meters.","fields":{"pages":"canonical column,row to SHA256 terrain page","samples":"3..129 power-of-two cells","size":"XZ meters0.1..1000","layers":"1..4 terrain PBR layers","load_radius":"0..1","keep_radius":"load_radius..4","max_resident":"1..16","physics":"fixed heightfield bodies"}}),TerrainStream::validate)?;
    b.register_component_asset_references(
        TERRAIN_STREAM,
        vec![
            AssetReferenceDeclaration::new(
                AssetKind::TerrainPage,
                [
                    AssetPathSegment::field("pages"),
                    AssetPathSegment::object_values(128),
                ],
            ),
            AssetReferenceDeclaration::new(
                AssetKind::Texture,
                [
                    AssetPathSegment::field("layers"),
                    AssetPathSegment::array_items(4),
                    AssetPathSegment::optional_field("texture"),
                    AssetPathSegment::field("asset"),
                ],
            ),
        ],
    )?;
    b.register_component::<TerrainStreamState>(
        TERRAIN_STREAM_STATE,
        json!({"runtime":true}),
        valid_state,
    )?;
    b.register_component::<TerrainChunk>(
        TERRAIN_CHUNK,
        json!({"runtime":true,"entity_references":["/owner"]}),
        |m| {
            if uuid(&m.owner) && coord(m.coordinate) {
                Ok(())
            } else {
                Err("Invalid terrain chunk owner/coordinate".into())
            }
        },
    )?;
    b.model_registry_mut()
        .register_scene_validator("engine.terrain_stream.ownership@1", validate_scene)?;
    Ok(())
}
pub(crate) fn install(b: &mut EngineBuilder) -> Result<(), String> {
    let mut start =
        SystemDescriptor::new("features.terrain.initialize").before("features.initialize");
    let mut reconcile =
        SystemDescriptor::new("features.terrain.reconcile").before("features.reconcile");
    if b.resource_scope("engine.physics.state@1").is_some() {
        start = start.before("physics.initialize");
        reconcile = reconcile.before("physics.reconcile");
    }
    b.add_startup_system(start, initialize)?;
    b.add_reconcile_system(reconcile, |w, t| {
        initialize(w, t)?;
        validate_world(w)
    })?;
    Ok(())
}

fn validate_scene(scene: &engine_model::Scene) -> Vec<engine_model::Diagnostic> {
    let mut errors = vec![];
    let mut owners = 0;
    let mut generated = BTreeSet::new();
    let mut bytes = 0;
    for (owner, e) in &scene.entities {
        let Some(v) = e.components.get(TERRAIN_STREAM) else {
            continue;
        };
        owners += 1;
        let check = (|| -> Result<(), String> {
            let s: TerrainStream = serde::Deserialize::deserialize(v).map_err(|e| e.to_string())?;
            s.validate()?;
            let transform: Transform = serde_json::from_value(
                e.components
                    .get("engine.transform3d@1")
                    .ok_or("Terrain stream transform missing")?
                    .clone(),
            )
            .map_err(|e| e.to_string())?;
            if e.parent.is_some()
                || transform != Transform::default()
                || [
                    "engine.terrain@1",
                    "engine.rigid_body@1",
                    "engine.rigid_body2d@1",
                    "engine.mesh@1",
                    "engine.shape@1",
                ]
                .iter()
                .any(|k| e.components.contains_key(*k))
            {
                return Err(
                    "Terrain stream needs an unparented identity nonphysical owner; use origin"
                        .into(),
                );
            }
            if s.focus
                .as_ref()
                .is_some_and(|id| !scene.entities.contains_key(id))
            {
                return Err("Terrain focus missing".into());
            }
            if let Some(v) = e.components.get(TERRAIN_STREAM_STATE) {
                let t = TerrainStreamState::deserialize(v).map_err(|e| e.to_string())?;
                let (state_bytes, resolved_pages) = expected_with_resolved(&s, &t)?;
                bytes += state_bytes;
                for (c, source) in resolved_pages {
                    let id = terrain_chunk_id(owner, c)?;
                    let expected = entity_from_resolved(&s, source, owner, c);
                    let actual = scene.entities.get(&id).ok_or("Terrain chunk missing")?;
                    if actual.parent != expected.parent
                        || expected.components.iter().any(|(k, v)| {
                            engine_core::canonical_hash(v).ok()
                                != actual
                                    .components
                                    .get(k)
                                    .and_then(|v| engine_core::canonical_hash(v).ok())
                        })
                    {
                        return Err("Terrain chunk complete projection differs".into());
                    }
                    generated.insert(id);
                }
            }
            Ok(())
        })();
        if let Err(message) = check {
            errors.push(engine_model::Diagnostic::new(
                "terrain_stream",
                format!("/entities/{owner}"),
                message,
            ));
        }
    }
    for (id, e) in &scene.entities {
        if e.components.contains_key(TERRAIN_CHUNK) && !generated.contains(id)
            || e.parent.as_ref().is_some_and(|p| {
                scene
                    .entities
                    .get(p)
                    .is_some_and(|e| e.components.contains_key(TERRAIN_CHUNK))
            })
        {
            errors.push(engine_model::Diagnostic::new(
                "terrain_chunk_owner",
                format!("/entities/{id}"),
                "Orphan terrain chunk or game child of generated terrain",
            ));
        }
    }
    if owners > 4 || bytes > CACHE_BYTES {
        errors.push(engine_model::Diagnostic::new(
            "terrain_stream_capacity",
            "/entities",
            "At most4 terrain owners and8MiB total resident/edit state",
        ));
    }
    errors
}

/// Device-frame preflight avoids serializing or rehashing resident height data.
pub fn needs_pages(w: &EngineWorld) -> Result<bool, String> {
    if !w.has_component_type::<TerrainStream>() {
        return Ok(false);
    }
    for (owner, s) in w.iter::<TerrainStream>() {
        let t = w
            .get::<TerrainStreamState>(owner)
            .ok_or("Terrain state missing")?;
        if !t.ready || select(s, center(w, s, t)?, &t.resident)? != t.resident {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
