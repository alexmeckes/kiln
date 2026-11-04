//! `platform.toml` model: resolution, serde strictness and validation against the manifest.
mod support;
use engine_platform::manifest::{AnalyticsEvent, PropertyDecl, PropertyType};
use engine_platform::wire::Platform;
use engine_platform_host::bindings::*;
use serde_json::json;
use support::{fixture_bindings, fixture_manifest};

fn issues(bindings: &Bindings, target: Target) -> Vec<String> {
    bindings
        .validate(&fixture_manifest(false), target)
        .into_iter()
        .filter(|i| i.severity == Severity::Error)
        .map(|i| i.path)
        .collect()
}

#[test]
fn bindings_resolve_validate_and_reject_unknown_keys() {
    let mut bindings = fixture_bindings();
    bindings.att.usage = Some("Used to show relevant ads.".into());
    // Resolution by platform, profile and channel.
    assert_eq!(
        bindings
            .resolve_product("coin_pack", Platform::Ios)
            .as_deref(),
        Some("com.fixture.coin_pack")
    );
    assert_eq!(
        bindings
            .product_for_store("coin_pack", Platform::Android)
            .as_deref(),
        Some("coin_pack")
    );
    assert_eq!(bindings.resolve_product("coin_pack", Platform::Web), None);
    let dev = bindings.resolve_unit("feast", Platform::Ios, Profile::Dev, Channel::Store);
    assert!(is_published_test_unit(&dev.unwrap()));
    let live = bindings.resolve_unit("feast", Platform::Ios, Profile::Release, Channel::Store);
    assert!(!is_test_unit(&live.unwrap()));
    assert_eq!(
        bindings
            .resolve_unit("feast", Platform::Mock, Profile::Dev, Channel::Lab)
            .as_deref(),
        Some("mock/feast")
    );
    assert_eq!(
        bindings.minimum_fetch_interval_s(Profile::Dev, Channel::Lab),
        43_200
    );
    // A fully mapped fixture has no errors for either store.
    assert!(
        issues(&bindings, Target::Ios).is_empty(),
        "{:?}",
        issues(&bindings, Target::Ios)
    );
    assert!(issues(&bindings, Target::Android).is_empty());

    // The doctor's findings.
    let mut broken = bindings.clone();
    broken.placements.get_mut("feast").unwrap().ios.lab =
        Some("ca-app-pub-1111111111111111/9".into());
    broken.placements.get_mut("feast").unwrap().ios.store =
        Some("ca-app-pub-3940256099942544/6300978111".into());
    broken.placements.get_mut("bonus").unwrap().android.internal = None;
    broken.products.get_mut("vip").unwrap().ios = None;
    broken.urls.remove("privacy_policy");
    broken.test_device_ids.store = vec!["d".into(); 33];
    let found = issues(&broken, Target::Ios);
    for expected in [
        "placements.feast.ios.lab",
        "placements.feast.ios.store",
        "products.vip.ios",
        "urls.privacy_policy",
        "test_device_ids.store",
    ] {
        assert!(
            found.contains(&expected.to_owned()),
            "{expected} in {found:?}"
        );
    }
    assert!(
        issues(&broken, Target::Android).contains(&"placements.bonus.android.internal".to_owned())
    );
    // Reserved Firebase names and the missing ATT string.
    let mut manifest = fixture_manifest(false);
    manifest.analytics.push(AnalyticsEvent {
        name: "session_start".into(),
        params: vec![],
    });
    manifest.user_properties.push(PropertyDecl {
        name: "user_id".into(),
        ty: PropertyType::Text { max: 8 },
    });
    let reserved: Vec<_> = fixture_bindings()
        .validate(&manifest, Target::Ios)
        .into_iter()
        .map(|i| i.path)
        .collect();
    for expected in [
        "analytics.session_start",
        "user_properties.user_id",
        "att.usage",
    ] {
        assert!(
            reserved.contains(&expected.to_owned()),
            "{expected} in {reserved:?}"
        );
    }
    assert!(is_reserved_firebase_event("google_whatever") && is_reserved_firebase_property("ga_x"));
    // The warnings the doctor reports without failing.
    let warnings: Vec<_> = bindings
        .validate(&fixture_manifest(false), Target::Ios)
        .into_iter()
        .filter(|i| i.severity == Severity::Warning)
        .map(|i| i.path)
        .collect();
    assert!(warnings.contains(&"att.markdown_usage".to_owned()));

    // The model is strict JSON: an unknown key is refused.
    let model = serde_json::to_value(&bindings).unwrap();
    assert_eq!(
        serde_json::from_value::<Bindings>(model.clone()).unwrap(),
        bindings
    );
    let mut extra = model;
    extra["surprise"] = json!(1);
    assert!(serde_json::from_value::<Bindings>(extra).is_err());
    assert!(
        serde_json::from_value::<Bindings>(json!({"consent": {"sheet_regime": "mars"}})).is_err()
    );
}
