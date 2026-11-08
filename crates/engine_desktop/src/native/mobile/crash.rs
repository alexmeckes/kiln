//! Crash reporting hooks (REL-9). Stubs: the panic hook and the breadcrumb ring are not installed yet.

/// Prepare's `crash.install()` (A7): the panic hook that writes `last-fault.json`.
pub(crate) fn install() {}
/// A breadcrumb for crash reports (D2).
#[allow(dead_code)] // REL-9
pub(crate) fn breadcrumb(_text: &str) {}
