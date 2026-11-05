//! Emit the settings consumed by the shipping browser host from project-owned bindings.
use crate::{CliError, project::confined_path, store::read_bounded};
use engine_platform_host::bindings::{Bindings, Severity, Target};
use serde_json::{Value, json};
use std::{fs, io::ErrorKind, path::Path};

pub(crate) fn payload(
    root: &Path,
    catalog: &Value,
    build: Option<&Value>,
) -> Result<Option<Vec<u8>>, CliError> {
    let Some(bindings) = validated(root, Some(catalog), build)? else {
        return Ok(None);
    };
    // Ship exports use the production build. Only include data the web host consumes.
    let web = json!({"profile":"release","channel":"store","analytics":bindings.analytics,
        "consent":bindings.consent,"ads_policy":bindings.ads_policy,"crash":bindings.crash});
    serde_json::to_vec_pretty(&web)
        .map(Some)
        .map_err(crate::serialization_error)
}

/// With no current factory, doctor can still diagnose malformed project settings.
/// Only a real catalog can establish that a game registered the plugin and mapped its keys.
pub(crate) fn validated(
    root: &Path,
    catalog: Option<&Value>,
    build: Option<&Value>,
) -> Result<Option<Bindings>, CliError> {
    const SOURCE: &str = "platform.toml";
    let bytes = match fs::symlink_metadata(root.join(SOURCE)) {
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(CliError::io(&root.join(SOURCE), e)),
        Ok(_) => Some(read_bounded(
            &confined_path(root, SOURCE, false)?,
            256 * 1024,
        )?),
    };
    if let Some(build) = build {
        crate::toolchain::verify_web_binding_input(root, build, bytes.as_deref())?;
    }
    let Some(bytes) = bytes else { return Ok(None) };
    let invalid = |message: String| {
        CliError::new("invalid_platform_bindings", message, json!({"path":SOURCE}))
    };
    let source = std::str::from_utf8(&bytes).map_err(|e| invalid(e.to_string()))?;
    let bindings: Bindings = toml::from_str(source).map_err(|e| invalid(e.message().to_owned()))?;
    let manifest = match catalog {
        None => Default::default(),
        Some(catalog) => {
            let extension = catalog
                .pointer("/extensions/engine.platform_manifest@1")
                .ok_or_else(|| {
                    invalid("The selected game must register engine.platform_manifest@1".to_owned())
                })?;
            serde_json::from_value(extension.clone()).map_err(|e| invalid(e.to_string()))?
        }
    };
    let issues: Vec<_> = bindings
        .validate(&manifest, Target::Web)
        .into_iter()
        .filter(|issue| issue.severity == Severity::Error)
        .collect();
    if !issues.is_empty() {
        return Err(CliError::new(
            "invalid_platform_bindings",
            "Invalid web platform bindings",
            json!({"path":SOURCE,"issues":issues}),
        ));
    }
    Ok(Some(bindings))
}
