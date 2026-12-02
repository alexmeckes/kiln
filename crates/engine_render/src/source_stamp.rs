//! The project compiler supplies the digest of the observed renderer sources.
//! rustc tracks this value even when file modification times are preserved.
const _: Option<&str> = option_env!("ENGINE_RENDER_SOURCE_DIGEST");
