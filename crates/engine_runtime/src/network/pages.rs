//! Host-side page admission is distinct from peer presentation readiness. A
//! prepared destination cannot be observed or acknowledged before its complete
//! immutable page set has been admitted against the original state/epoch.
use super::*;
use world::Authority;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NetworkPagePlan {
    /// None targets active authority; Some targets this exact prepared travel epoch.
    pub prepared_epoch: Option<u32>,
    pub pages: engine_features::ChunkPagePlan,
}
impl NetworkServer {
    pub fn page_plan(&self) -> Result<Option<NetworkPagePlan>, String> {
        self.healthy()?;
        let (simulation, prepared_epoch) = match &self.simulation {
            Authority::World(w) if !self.world_active() => {
                let Some(candidate) = w.network_prepared() else {
                    return Ok(None);
                };
                (candidate, Some(w.status().epoch))
            }
            _ => (&*self.simulation, None),
        };
        if !engine_features::needs_chunk_pages(simulation.engine().world())? {
            return Ok(None);
        }
        Ok(Some(NetworkPagePlan {
            prepared_epoch,
            pages: engine_features::chunk_page_plan(simulation.engine())?,
        }))
    }
    pub fn admit_pages(
        &mut self,
        plan: &NetworkPagePlan,
        pages: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        if self.page_plan()?.as_ref() != Some(plan) {
            return Err("Network page observation is stale".into());
        }
        match &mut self.simulation {
            Authority::Scene(s) => {
                let candidate = s.chunk_page_candidate(&plan.pages, pages)?;
                **s = candidate;
            }
            Authority::World(w) => {
                w.network_admit_pages(plan.prepared_epoch, &plan.pages, pages)?
            }
        }
        // Page delivery changes authoritative state at zero delta, not time or
        // ownership. A previously acknowledged world view must be reviewed again.
        for p in self.peers.values_mut() {
            p.replication_base = None;
            if plan.prepared_epoch.is_some() {
                p.world_ready = None;
            }
        }
        Ok(())
    }
}
