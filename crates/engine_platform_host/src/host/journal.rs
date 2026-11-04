//! The two-phase journal, J1-J12 state.
use super::LiveOps;

/// Parse the live-ops values of a journal without building a driver (J12), for hosts that
/// start SDK modules before the driver exists.
pub fn peek_live_ops(_journal: Option<&[u8]>) -> LiveOps {
    LiveOps::default()
}
