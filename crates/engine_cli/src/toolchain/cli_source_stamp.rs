//! Marker file kept at its stable path so SDK build coordinators discover
//! `engine_cli`'s `option_env!("ENGINE_CLI_SOURCE_DIGEST")` tracking here.

// Keep this module path and env name stable: older coordinators discover the CLI reader here.
const _: Option<&str> = option_env!("ENGINE_CLI_SOURCE_DIGEST");
