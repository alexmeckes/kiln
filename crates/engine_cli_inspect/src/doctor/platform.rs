//! The `platform` stage: the game's `engine.platform_manifest@1` against its `platform.toml`
//! for the doctor's target. Codes come from the shape of the issue path and the manifest,
//! never from message text (docs/project-doctor.md has the table).
use super::{DoctorRequest, report::Report};
use crate::{
    export::{ExportTarget, platform},
    store::digest,
};
use engine_platform_host::bindings::{
    BindingIssue, Bindings, MAX_ID_BYTES, PlatformUnits, Severity, Target, is_published_test_unit,
};
use serde_json::{Value, json};
use std::path::Path;

const STAGE: &str = "platform";
/// The five checks of `docs/platform-services.md` that no file or test of this repository can make.
const MANUAL_RELEASE_CHECKS: [&str; 5] = [
    "one Play purchase option with no discount offers per product",
    "no promoted App Store purchases",
    "Streamlined Purchasing on, with no win-back offers or contingent pricing",
    "AdMob linked to Firebase",
    "which ATT path the build uses",
];

fn target_of(target: ExportTarget) -> Target {
    match target {
        ExportTarget::Web => Target::Web,
        ExportTarget::Macos | ExportTarget::Windows | ExportTarget::Linux => Target::Desktop,
        ExportTarget::Android => Target::Android,
        ExportTarget::Ios => Target::Ios,
    }
}

pub fn check(root: &Path, request: &DoctorRequest, report: &mut Report) {
    if let Err(error) = check_inner(root, request, report) {
        report.error(STAGE, None, error);
        return;
    }
    report.passed_stage(STAGE);
}

fn check_inner(
    root: &Path,
    request: &DoctorRequest,
    report: &mut Report,
) -> Result<(), crate::CliError> {
    let catalog = engine_runtime::application_catalog().map_err(crate::runtime_error)?;
    let Some(manifest) = platform::manifest(&catalog) else {
        report.coverage.insert(STAGE.into(), "not_applicable");
        return Ok(());
    };
    let target = target_of(request.target);
    let loaded = platform::load(root)?;
    report.observations.insert(
        STAGE.into(),
        json!({
            "bindings": if loaded.is_some() { "present" } else { "absent" },
            "bindings_sha256": loaded.as_ref().map(|l| digest(&l.bytes)),
            "target": target.name(),
            "manual_release_checks": MANUAL_RELEASE_CHECKS,
        }),
    );
    let present = loaded.is_some();
    let bindings = loaded.map(|l| l.bindings).unwrap_or_default();
    let issues = platform::validate(&bindings, manifest, target)?;
    // An absent file follows the export: Android packages the defaults, so all of it applies.
    // Elsewhere nothing is packaged without the file, so only the manifest's own mapping and
    // names can be wrong.
    let applies = |code: &str| {
        present
            || target == Target::Android
            || matches!(
                code,
                "platform_unmapped_key" | "platform_reserved_analytics_name"
            )
    };
    for issue in &issues {
        let pointer = format!("/{}/{}", platform::SOURCE, issue.path.replace('.', "/"));
        let details = json!({"path":issue.path,"message":issue.message});
        match issue.severity {
            Severity::Error => {
                let code = error_code(issue, &bindings, manifest);
                if applies(code) {
                    report.finding(STAGE, None, code, &pointer, &issue.message, details);
                }
            }
            Severity::Warning => {
                let code = match issue.path.as_str() {
                    "att.markdown_usage" => "platform_att_markdown_missing",
                    "purchases_require_verification" => "platform_android_verification",
                    _ => "platform_fetch_interval_low",
                };
                if present || target == Target::Android {
                    report.warning(STAGE, code, &pointer, &issue.message, details);
                }
            }
        }
    }
    unsupported_services(manifest, target, report);
    Ok(())
}

/// Purchases, ads and notifications have no provider on the browser or desktop hosts. Products
/// and placements the game cannot serve are errors. A notification channel only warns: a game
/// without reminders is complete there, and the capability says so at runtime.
fn unsupported_services(manifest: &Value, target: Target, report: &mut Report) {
    if !matches!(target, Target::Web | Target::Desktop) {
        return;
    }
    for (kind, label) in [
        ("products", "purchases"),
        ("placements", "ads"),
        ("notification_channels", "notifications"),
    ] {
        let keys: Vec<&str> = manifest[kind]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| row["key"].as_str())
            .collect();
        if keys.is_empty() {
            continue;
        }
        let code = "platform_service_unsupported";
        let pointer = format!("/extensions/engine.platform_manifest@1/{kind}");
        let message = format!("The {} target has no {label} provider", target.name());
        let details = json!({"kind":kind,"keys":keys,"target":target.name()});
        if kind == "notification_channels" {
            report.warning(STAGE, code, &pointer, &message, details);
        } else {
            report.finding(STAGE, None, code, &pointer, &message, details);
        }
    }
}

fn names<'a>(manifest: &'a Value, kind: &str) -> Vec<&'a str> {
    manifest[kind]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| row["name"].as_str().or_else(|| row["key"].as_str()))
        .collect()
}

fn units<'a>(bindings: &'a Bindings, key: &str, platform: &str) -> Option<&'a PlatformUnits> {
    let placement = bindings.placements.get(key)?;
    Some(if platform == "ios" {
        &placement.ios
    } else {
        &placement.android
    })
}

/// The code of one error issue.
fn error_code(issue: &BindingIssue, bindings: &Bindings, manifest: &Value) -> &'static str {
    const INVALID: &str = "platform_binding_invalid";
    const UNMAPPED: &str = "platform_unmapped_key";
    let path = issue.path.as_str();
    // The binding keys come first: `analytics.provider` is not an event named `provider`.
    if matches!(
        path,
        "analytics.provider" | "analytics.endpoint" | "analytics.consent_mode"
    ) {
        return INVALID;
    }
    if let Some(rest) = path.strip_prefix("analytics.") {
        let mut parts = rest.splitn(2, '.');
        let event = parts.next().unwrap_or_default();
        let param = parts.next();
        let declared = manifest["analytics"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| row["name"] == event);
        return match (declared, param) {
            (Some(_), None) => "platform_reserved_analytics_name",
            (Some(row), Some(param))
                if row["params"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|p| p["name"] == param) =>
            {
                "platform_reserved_analytics_name"
            }
            _ => INVALID,
        };
    }
    if let Some(name) = path.strip_prefix("user_properties.") {
        return if names(manifest, "user_properties").contains(&name) {
            "platform_reserved_analytics_name"
        } else {
            INVALID
        };
    }
    if let Some(rest) = path.strip_prefix("placements.") {
        // placements.<key>.<platform>.<slot>; the key is everything before the last two.
        let mut parts = rest.rsplitn(3, '.');
        if let (Some(slot), Some(platform), Some(key)) = (parts.next(), parts.next(), parts.next())
        {
            let value = units(bindings, key, platform).and_then(|u| match slot {
                "dev" => u.dev.as_deref(),
                "lab" => u.lab.as_deref(),
                "panel" => u.panel.as_deref(),
                "internal" => u.internal.as_deref(),
                "store" => u.store.as_deref(),
                _ => None,
            });
            return match value {
                None => UNMAPPED,
                Some(id) if id.is_empty() || id.len() > MAX_ID_BYTES => INVALID,
                Some(id) if matches!(slot, "dev" | "lab" | "panel") => {
                    if is_published_test_unit(id) {
                        INVALID
                    } else {
                        "platform_real_unit_on_test_channel"
                    }
                }
                Some(id) if is_published_test_unit(id) => "platform_test_unit_on_live_channel",
                Some(_) => INVALID,
            };
        }
        return INVALID;
    }
    if let Some(rest) = path.strip_prefix("products.") {
        if let Some((key, platform)) = rest.rsplit_once('.')
            && matches!(platform, "ios" | "android")
        {
            let id = bindings.products.get(key).and_then(|p| match platform {
                "ios" => p.ios.as_deref(),
                _ => p.android.as_deref(),
            });
            return if id.is_none() { UNMAPPED } else { INVALID };
        }
        return INVALID;
    }
    if let Some(key) = path.strip_prefix("urls.") {
        let declared = manifest["urls"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|u| u == key);
        return if declared && !bindings.urls.contains_key(key) {
            UNMAPPED
        } else {
            INVALID
        };
    }
    if path.starts_with("notifications.channels.") {
        return UNMAPPED;
    }
    INVALID
}
