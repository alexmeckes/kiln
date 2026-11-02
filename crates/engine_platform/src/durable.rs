//! STUB, handed to PS-3: the durable section `engine.platform@1` version 1.
//!
//! PS-2a calls [`register`] from `install` and offers [`durable_view`]; PS-3 registers the
//! `DurableSection` (capture, validate, migrations, seed) and the progress-contract build
//! check. Stub bodies are total and never panic.
//!
//! Function list: [`register`], [`durable_view`].
use crate::manifest::PlatformManifest;
use crate::state::PlatformState;
use crate::wire::TxState;
use engine_core::{EngineBuilder, EngineWorld};
use std::collections::BTreeMap;

/// Register the durable section. A no-op until PS-3.
pub fn register(_builder: &mut EngineBuilder, _manifest: &PlatformManifest) -> Result<(), String> {
    Ok(())
}

/// What the host's commit barrier needs from the same capture as a progress save:
/// instance marks, the finish queue, and ledger ids with their states.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DurableView {
    pub marks: BTreeMap<String, u64>,
    pub finish_queue: Vec<String>,
    pub transactions: BTreeMap<String, TxState>,
}
/// The durable view of a world's platform state; `None` without the plugin.
pub fn durable_view(world: &EngineWorld) -> Option<DurableView> {
    let state = world.resource::<PlatformState>()?;
    Some(DurableView {
        marks: state
            .ledger
            .hwm
            .iter()
            .map(|(instance, mark)| (instance.clone(), mark.seq))
            .collect(),
        finish_queue: state.ledger.finish_queue.clone(),
        transactions: state
            .ledger
            .transactions
            .iter()
            .map(|(id, record)| (id.clone(), record.state))
            .collect(),
    })
}
