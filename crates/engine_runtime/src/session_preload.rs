//! Read-only hints for host byte prefetch. These never construct candidates,
//! execute startup, change epochs or participate in checkpoint identity.
use super::*;
use engine_model::AssetKind;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct PreloadAsset {
    pub kind: AssetKind,
    pub id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct WorldPreloadPlan {
    pub world_revision: String,
    pub active_scene: String,
    pub scenes: BTreeSet<String>,
    pub assets: BTreeSet<PreloadAsset>,
    /// Authored configurations only. Game startup may select a different one;
    /// final candidate admission remains authoritative.
    #[serde(default)]
    pub render_pipelines: Vec<engine_model::RenderPipeline>,
}

impl WorldSession {
    /// One-hop travel destinations and unloaded layers eligible in the active
    /// base, plus initially loaded layers of those destinations. Hints cover
    /// declared authored render assets only; ordinary admission remains complete.
    pub fn preload_plan(&self) -> Result<WorldPreloadPlan, SessionError> {
        let mut scenes: BTreeSet<String> = self
            .definition
            .transitions
            .values()
            .filter(|edge| edge.from == self.active_scene)
            .map(|edge| edge.to.clone())
            .collect();
        for (id, layer) in &self.layers.source.layers {
            if (layer.active_in.contains(&self.active_scene) && !self.loaded_layers().contains(id))
                || (layer.initially_loaded && !layer.active_in.is_disjoint(&scenes))
            {
                scenes.insert(id.clone());
            }
        }
        let mut assets = BTreeSet::new();
        let mut pipelines = BTreeMap::new();
        for id in &scenes {
            for entity in self.bundle.scenes[id].entities.values() {
                if let Some(value) = entity.components.get("engine.render_pipeline@1") {
                    let config =
                        engine_model::RenderPipeline::parse_value(value.clone()).map_err(|e| {
                            SessionError::new("preload_pipeline", e, json!({"scene":id}))
                        })?;
                    pipelines.insert(
                        canonical_hash(&config)
                            .map_err(|e| SessionError::new("preload_pipeline", e, json!({})))?,
                        config,
                    );
                    if pipelines.len() > 64 {
                        return Err(SessionError::new(
                            "preload_capacity",
                            "Preload plan exceeds 64 render configurations",
                            json!({}),
                        ));
                    }
                }
                let references = self
                    .builder
                    .model_registry()
                    .entity_asset_references(entity)
                    .map_err(|error| {
                        SessionError::new(
                            "preload_references",
                            format!("{error:?}"),
                            json!({"scene":id}),
                        )
                    })?;
                for reference in references {
                    // Only the browser render preloader's supported kinds belong
                    // here. Source pages use guarded residency admission; sending
                    // a terrain/tile manifest rejects the entire browser plan and
                    // would defeat paging even if the host fetched every page.
                    if !matches!(
                        reference.kind,
                        AssetKind::Mesh
                            | AssetKind::Texture
                            | AssetKind::MaterialProgram
                            | AssetKind::InstanceTable
                    ) {
                        continue;
                    }
                    assets.insert(PreloadAsset {
                        kind: reference.kind,
                        id: reference.asset_id,
                    });
                    if assets.len() > 4096 {
                        return Err(SessionError::new(
                            "preload_capacity",
                            "Preload plan exceeds 4096 render assets",
                            json!({}),
                        ));
                    }
                }
            }
        }
        Ok(WorldPreloadPlan {
            world_revision: self.revision.clone(),
            active_scene: self.active_scene.clone(),
            scenes,
            assets,
            render_pipelines: pipelines.into_values().collect(),
        })
    }
}
