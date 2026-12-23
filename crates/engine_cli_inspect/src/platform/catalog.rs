//! `catalog` and `bindings_template`: what the game declares and what a target still needs.
use super::{invalid, schema_kinds};
use crate::{CliError, export::platform, store::digest};
use engine_platform::{contract::contract_descriptor, manifest::PlatformManifest, wire::AdFormat};
use engine_platform_host::bindings::{
    BindingIssue, Bindings, PlacementBinding, PlatformUnits, ProductBinding, Severity, SheetRegime,
    Target,
};
use serde_json::{Value, json};
use std::path::Path;

const TARGETS: [Target; 4] = [Target::Android, Target::Ios, Target::Web, Target::Desktop];
const SERVICES: [&str; 8] = [
    "ads",
    "att",
    "consent",
    "purchases",
    "notifications",
    "analytics",
    "remote_config",
    "cloud",
];
/// The fake unit of the `internal` and `store` slots (test-unit convention): a live unit is the
/// developer's to supply, and this one serves nothing.
const FAKE_UNIT: &str = "ca-app-pub-0000000000000000/0000000000";
const REPLACE: &str = "REPLACE_ME";

/// The Provider matrix (`docs/platform-services.md`): Android and iOS serve everything but
/// `cloud` (Deferred) and, on Android, `att`; the browser serves `consent`, `analytics` and
/// `remote_config`; desktop serves `analytics` and `remote_config`. "Unsupported (mock flag)"
/// and "Deferred" are `unsupported`.
pub(super) fn supported(target: Target, service: &str) -> bool {
    match target {
        Target::Android => !matches!(service, "att" | "cloud"),
        Target::Ios => service != "cloud",
        Target::Web => matches!(service, "consent" | "analytics" | "remote_config"),
        Target::Desktop => matches!(service, "analytics" | "remote_config"),
    }
}

fn support() -> Value {
    TARGETS
        .iter()
        .map(|target| {
            let row: serde_json::Map<String, Value> = SERVICES
                .iter()
                .map(|service| {
                    let word = if supported(*target, service) {
                        "supported"
                    } else {
                        "unsupported"
                    };
                    ((*service).to_owned(), json!(word))
                })
                .collect();
            (target.name().to_owned(), Value::Object(row))
        })
        .collect::<serde_json::Map<_, _>>()
        .into()
}

fn issues(list: &[BindingIssue], severity: Severity) -> Vec<Value> {
    list.iter()
        .filter(|issue| issue.severity == severity)
        .map(|issue| json!({"path":issue.path,"message":issue.message}))
        .collect()
}

fn has(manifest: &Value, field: &str) -> bool {
    manifest[field]
        .as_array()
        .is_some_and(|rows| !rows.is_empty())
}

/// What a store build needs outside `platform.toml`.
fn packaging_requirements(manifest: &Value) -> Value {
    let ads = "the ads module's [modules.<id>] table in release.toml, not a platform.toml key";
    let mut android = vec![];
    if has(manifest, "placements") {
        android.push(json!({"key":"com.google.android.gms.ads.APPLICATION_ID","source":ads}));
    }
    if has(manifest, "notification_channels") {
        android.push(json!({"key":"POST_NOTIFICATIONS","source":"Android 13+ runtime permission; the manifest declares notification channels"}));
    }
    let mut ios = vec![
        json!({"key":"NSUserTrackingUsageDescription","source":"att.usage","placeholder":"${PLATFORM_ATT_USAGE}"}),
        json!({"key":"NSUserTrackingMarkdownUsageDescription","source":"att.markdown_usage","placeholder":"${PLATFORM_ATT_MARKDOWN_USAGE}"}),
    ];
    if has(manifest, "placements") {
        ios.push(json!({"key":"GADApplicationIdentifier","source":ads}));
    }
    json!({"android":android,"ios":ios,"web":[],"desktop":[]})
}

/// One valid request per action.
fn examples() -> Value {
    json!({
        "catalog":{"action":"catalog"},
        "schema":{"action":"schema","kind":"outcome"},
        "inspect":{"action":"inspect","scene":"scenes/main.scene.json","checkpoint":{"format":1,"...":"a Checkpoint object"}},
        "validate_event":{"action":"validate_event","event":{"port":1,"type":"event","kind":"notifications.status","data":{"authorization":"authorized"}}},
        "bindings_template":{"action":"bindings_template"},
        "journal":{"action":"journal","journal":"{\"format\":\"engine.platform.journal@1\",...}","save":"<optional progress save JSON text>"},
        "simulate":{"action":"simulate","scene":"scenes/main.scene.json",
            "policy":{"ads":{"rewarded":{"fill":"always","outcome":"reward","latency_ticks":30}}},
            "ticks":600,"schedule":[{"at":10,"event":"press","action":"watch_ad"},{"at":80,"event":"progress_save"},{"at":81,"event":"kill"}]},
        "schema_kinds":schema_kinds(),
    })
}

pub(super) fn catalog(project_root: &Path, catalog: &Value) -> Result<Value, CliError> {
    let manifest = platform::manifest(catalog).expect("installed_catalog checked the manifest");
    let loaded = platform::load(project_root)?;
    let bindings = loaded
        .as_ref()
        .map(|loaded| loaded.bindings.clone())
        .unwrap_or_default();
    let mut per_target = serde_json::Map::new();
    for target in TARGETS {
        let found = platform::validate(&bindings, manifest, target)?;
        per_target.insert(
            target.name().into(),
            json!({"errors":issues(&found,Severity::Error),"warnings":issues(&found,Severity::Warning)}),
        );
    }
    let mut examples = examples();
    // The kind list is part of the answer, not an example request.
    let kinds = examples
        .as_object_mut()
        .and_then(|map| map.remove("schema_kinds"));
    Ok(json!({
        "contract":contract_descriptor(),
        "manifest":manifest,
        "bindings":{"present":loaded.is_some(),
            "sha256":loaded.as_ref().map(|loaded| digest(&loaded.bytes)),
            "per_target":per_target},
        "support":support(),
        "packaging_requirements":packaging_requirements(manifest),
        "schema_kinds":kinds,
        "examples":examples,
    }))
}

// ------------------------------------------------------------------ template

fn test_unit(format: AdFormat, ios: bool) -> &'static str {
    match (format, ios) {
        (AdFormat::Rewarded, false) => "ca-app-pub-3940256099942544/5224354917",
        (AdFormat::Rewarded, true) => "ca-app-pub-3940256099942544/1712485313",
        (AdFormat::Interstitial, false) => "ca-app-pub-3940256099942544/1033173712",
        (AdFormat::Interstitial, true) => "ca-app-pub-3940256099942544/4411468910",
        (AdFormat::AppOpen, false) => "ca-app-pub-3940256099942544/9257395921",
        (AdFormat::AppOpen, true) => "ca-app-pub-3940256099942544/5575463023",
    }
}

fn units(format: AdFormat, ios: bool) -> PlatformUnits {
    let test = Some(test_unit(format, ios).to_owned());
    let fake = Some(FAKE_UNIT.to_owned());
    PlatformUnits {
        dev: test.clone(),
        lab: test.clone(),
        panel: test,
        internal: fake.clone(),
        store: fake,
    }
}

/// The bindings the manifest needs, and the key paths that still hold placeholder text.
/// Placements carry Google's published test units on `dev`, `lab` and `panel` and the fake
/// unit on `internal` and `store` (so they are not placeholders: a real unit is the
/// developer's choice, and the fake validates). Product ids, URLs, notification channel
/// names, the ATT usage string and the browser consent sheet text are placeholders.
fn bindings_for(manifest: &PlatformManifest) -> (Bindings, Vec<String>) {
    let mut bindings = Bindings::default();
    let mut placeholders = Vec::new();
    for product in &manifest.products {
        bindings.products.insert(
            product.key.clone(),
            ProductBinding {
                ios: Some(format!("{REPLACE}.{}.ios", product.key)),
                android: Some(format!("{REPLACE}.{}.android", product.key)),
                purchase_option_id: None,
            },
        );
        placeholders.push(format!("products.{}.ios", product.key));
        placeholders.push(format!("products.{}.android", product.key));
    }
    for placement in &manifest.placements {
        bindings.placements.insert(
            placement.key.clone(),
            PlacementBinding {
                ios: units(placement.format, true),
                android: units(placement.format, false),
            },
        );
    }
    for url in &manifest.urls {
        bindings.urls.insert(
            url.0.clone(),
            format!("https://example.com/{REPLACE}/{}", url.0),
        );
        placeholders.push(format!("urls.{}", url.0));
    }
    for channel in &manifest.notification_channels {
        bindings
            .notifications
            .channels
            .insert(channel.key.clone(), format!("{REPLACE} {}", channel.key));
        placeholders.push(format!("notifications.channels.{}", channel.key));
    }
    bindings.consent.sheet_regime = Some(SheetRegime::None);
    bindings.consent.sheet_text = Some(format!("{REPLACE}: the consent sheet text, localized."));
    bindings.att.usage = Some(format!("{REPLACE}: why the app asks to track."));
    placeholders.extend(["consent.sheet_text".into(), "att.usage".into()]);
    (bindings, placeholders)
}

pub(super) fn template(catalog: &Value) -> Result<Value, CliError> {
    let manifest = platform::manifest(catalog).expect("installed_catalog checked the manifest");
    let manifest: PlatformManifest = serde_json::from_value(manifest.clone())
        .map_err(|error| invalid("/", error.to_string()))?;
    let (bindings, placeholders) = bindings_for(&manifest);
    let toml = toml::to_string_pretty(&bindings)
        .map_err(|error| CliError::new("platform_template_failed", error.to_string(), json!({})))?;
    Ok(json!({"toml":toml,"placeholders":placeholders}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_platform::manifest::{Placement, Product, ProductKind};

    #[test]
    fn support_matrix_follows_the_provider_matrix() {
        for service in ["ads", "purchases", "notifications"] {
            assert!(supported(Target::Android, service) && supported(Target::Ios, service));
            assert!(!supported(Target::Web, service) && !supported(Target::Desktop, service));
        }
        assert!(!supported(Target::Android, "att") && supported(Target::Ios, "att"));
        assert!(supported(Target::Web, "consent") && !supported(Target::Desktop, "consent"));
        assert!(TARGETS.iter().all(|target| !supported(*target, "cloud")));
        assert_eq!(support()["web"]["ads"], "unsupported");
    }

    #[test]
    fn template_with_placements_only_validates_clean_on_android() {
        let manifest = PlatformManifest {
            placements: vec![Placement {
                key: "feast".into(),
                format: AdFormat::Rewarded,
            }],
            ..PlatformManifest::default()
        };
        let (bindings, placeholders) = bindings_for(&manifest);
        let toml = toml::to_string_pretty(&bindings).unwrap();
        let parsed = platform::parse(toml.as_bytes()).unwrap();
        assert_eq!(parsed, bindings);
        assert!(
            bindings
                .validate(&manifest, Target::Android)
                .iter()
                .all(|issue| issue.severity != Severity::Error)
        );
        for target in TARGETS {
            for issue in bindings.validate(&manifest, target) {
                if issue.severity == Severity::Error {
                    assert!(placeholders.contains(&issue.path), "{}", issue.path);
                }
            }
        }
        // Products make REPLACE_ME ids that still validate and are all listed.
        let manifest = PlatformManifest {
            products: vec![Product {
                key: "pack".into(),
                kind: ProductKind::Consumable,
                max_quantity: 1,
            }],
            ..manifest
        };
        let (_, placeholders) = bindings_for(&manifest);
        assert!(placeholders.contains(&"products.pack.android".to_owned()));
    }
}
