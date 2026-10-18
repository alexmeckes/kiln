use super::*;
#[test]
fn rejects_incompatible_options() {
    for value in [
        json!({"target":"web","backend":"native"}),
        json!({"target":"web","ios_platform":"device"}),
        json!({"target":"android","backend":"webgl"}),
    ] {
        assert!(
            serde_json::from_value::<DoctorRequest>(value)
                .unwrap()
                .validate()
                .is_err()
        );
    }
}

#[test]
fn omitted_or_blocked_evidence_never_passes() {
    let mut report = Report::new(&DoctorRequest::default());
    report.error(
        "scenes",
        None,
        CliError::new("invalid", "invalid", json!({"diagnostics":[]})),
    );
    assert_eq!(
        report.finish(std::path::Path::new("/fixture")).unwrap()["passed"],
        false
    );
    let mut report = Report::new(&DoctorRequest::default());
    report.finding("scenes", None, "invalid", "", &"é".repeat(1025), json!({}));
    let result = report.finish(std::path::Path::new("/fixture")).unwrap();
    assert_eq!(result["truncated"], true);
    assert_eq!(result["passed"], false);
    assert_eq!(
        result["findings"][0]["message"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        1024
    );
    let mut report = Report::new(&DoctorRequest::default());
    report.finding(
        "scenes",
        None,
        "invalid",
        "",
        "invalid",
        json!({"actual":"x".repeat(5000)}),
    );
    let result = report.finish(std::path::Path::new("/fixture")).unwrap();
    assert_eq!(result["truncated"], true);
    assert!(result["findings"][0]["details"]["omitted"].is_string());
    let mut report = Report::new(&DoctorRequest::default());
    for _ in 0..=report::MAX_FINDINGS {
        report.finding("scenes", None, "invalid", "", "invalid", json!({}));
    }
    let result = report.finish(std::path::Path::new("/fixture")).unwrap();
    assert_eq!(
        result["findings"].as_array().unwrap().len(),
        report::MAX_FINDINGS
    );
    assert_eq!(result["truncated"], true);
    assert_eq!(result["passed"], false);
    let mut report = Report::new(&DoctorRequest::default());
    report
        .observations
        .insert("suite".into(), json!("x".repeat(2 * 1024 * 1024)));
    let result = report.finish(std::path::Path::new("/fixture")).unwrap();
    assert_eq!(result["truncated"], true);
    assert_eq!(result["passed"], false);
    assert!(serde_json::to_vec(&result).unwrap().len() <= 1024 * 1024);
}

#[test]
fn report_preserves_ios_platform_selection() {
    for platform in ["simulator", "device"] {
        let request =
            serde_json::from_value(json!({"target":"ios","ios_platform":platform})).unwrap();
        let report = Report::new(&request)
            .finish(std::path::Path::new("/fixture"))
            .unwrap();
        assert_eq!(report["ios_platform"], platform);
        assert_eq!(report["backend"], "native");
    }
}
