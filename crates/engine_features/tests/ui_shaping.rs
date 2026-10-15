#[path = "../examples/support/ui_shaping.rs"]
mod fixture;
use engine_features::*;
use serde_json::json;
#[test]
fn native_shaping_layout_and_save_fixture() {
    let report = fixture::conformance().unwrap();
    assert_eq!(report["measurements"].as_array().unwrap().len(), 9);
}
#[test]
fn fonts_fail_closed_on_hash_license_and_missing_reference() {
    let mut font = prepare_ui_font(fixture::ARABIC, "OFL fixture").unwrap();
    font.sha256 = "0".repeat(64);
    assert!(decode_font(&font).is_err());
    assert!(prepare_ui_font(fixture::ARABIC, "").is_err());
    assert!(prepare_ui_font(b"not a font", "license").is_err());
    let mut scene = fixture::scene();
    scene.entities.remove(fixture::FONT);
    assert!(fixture::builder().build(scene, 1).is_err());
}
#[test]
fn shaping_retains_combining_clusters_ligatures_and_visual_rtl_order() {
    let font = prepare_ui_font(ui_font_bytes(false), "OFL").unwrap();
    let text = UiText {
        shaping: Some(UiShaping {
            font: fixture::FONT.into(),
            direction: UiTextDirection::Auto,
        }),
        ..Default::default()
    };
    let report = measure_shaped_text(
        &text,
        "ffi e\u{301}",
        24.,
        [1.; 4],
        320.,
        ui_font_bytes(false),
        &font.sha256,
    )
    .unwrap();
    let glyphs = &report.shaped.unwrap().glyphs;
    assert!(glyphs.len() < 6, "ligature and combining composition");
    assert!(
        !glyphs
            .iter()
            .any(|g| g.cluster == 1 || g.cluster == 2 || g.cluster == 5)
    );
    let font = prepare_ui_font(fixture::HEBREW, "OFL").unwrap();
    let report = measure_shaped_text(
        &text,
        "שלום",
        24.,
        [1.; 4],
        320.,
        fixture::HEBREW,
        &font.sha256,
    )
    .unwrap();
    let glyphs = report.shaped.unwrap().glyphs;
    assert!(glyphs.windows(2).all(|g| g[0].cluster > g[1].cluster));
    assert!(glyphs[0].position[0] > 200., "Auto RTL start aligns right");
}
#[test]
fn plural_categories_are_explicit_and_fallback_uses_resolved_language() {
    let catalog:UiLocale=serde_json::from_value(json!({"initial":"ar","fallbacks":["en"],"dictionaries":{"ar":{"n":{"count":"n","forms":{"zero":"zero","one":"one","two":"two","few":"few","many":"many","other":"other"}}},"en":{"fallback":{"count":"n","forms":{"one":"one","other":"other"}}}}})).unwrap();
    for (n, category) in [
        (0, "zero"),
        (1, "one"),
        (2, "two"),
        (3, "few"),
        (11, "many"),
        (100, "other"),
    ] {
        let label: UiLocalized = serde_json::from_value(
            json!({"catalog":fixture::LOCALE,"key":"n","arguments":{"n":n.to_string()}}),
        )
        .unwrap();
        let report = resolve_localized_text(&catalog, "ar", &label).unwrap();
        assert_eq!(report.plural_category.as_deref(), Some(category));
        assert_eq!(report.text, category);
    }
    let mut label: UiLocalized = serde_json::from_value(
        json!({"catalog":fixture::LOCALE,"key":"fallback","arguments":{"n":"3"}}),
    )
    .unwrap();
    let report = resolve_localized_text(&catalog, "ar", &label).unwrap();
    assert!(report.used_fallback);
    assert_eq!(report.text, "other");
    for invalid in ["03", "-1", "1.0", "9007199254740992"] {
        label.arguments.insert("n".into(), invalid.into());
        assert!(resolve_localized_text(&catalog, "ar", &label).is_err());
    }
}
