//! Emit the settings consumed by the shipping browser host from project-owned bindings.
use super::platform;
use engine_cli_core::CliError;
use engine_platform_host::bindings::Target;
use serde_json::{Value, json};
use std::path::Path;

pub fn payload(
    root: &Path,
    catalog: &Value,
    build: Option<&Value>,
) -> Result<Option<Vec<u8>>, CliError> {
    let bytes = platform::read(root)?;
    if let Some(build) = build {
        engine_cli_toolchain::verify_web_binding_input(root, build, bytes.as_deref())?;
    }
    let Some(bytes) = bytes else { return Ok(None) };
    let bindings = platform::parse(&bytes)?;
    let manifest = platform::manifest(catalog).ok_or_else(|| {
        platform::invalid("The selected game must register engine.platform_manifest@1")
    })?;
    let issues = platform::errors(platform::validate(&bindings, manifest, Target::Web)?);
    if !issues.is_empty() {
        return Err(CliError::new(
            "invalid_platform_bindings",
            "Invalid web platform bindings",
            json!({"path":platform::SOURCE,"issues":issues}),
        ));
    }
    // Ship exports use the production build. Only include data the web host consumes.
    let web = json!({"profile":"release","channel":"store","analytics":bindings.analytics,
        "consent":bindings.consent,"ads_policy":bindings.ads_policy,"crash":bindings.crash});
    serde_json::to_vec_pretty(&web)
        .map(Some)
        .map_err(engine_cli_core::serialization_error)
}
