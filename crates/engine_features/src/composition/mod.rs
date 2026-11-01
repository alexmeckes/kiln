//! Default feature assembly, above the reusable domain mechanisms.
//! Keep registration, callback and schedule order stable. Public plugin marker
//! types remain at the crate root to preserve their existing Rust identities.
mod runtime;
mod schema;
mod types;
