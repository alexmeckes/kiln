//! Placeholder-first asynchronous asset generation jobs and validated swap-op builder.
//!
//! During collaborative gameplay authoring, an actor or agent can place an entity
//! immediately with a lightweight placeholder while an async asset job generates
//! the final mesh, sprite, or audio asset. Once the job reaches `Ready` with a
//! verified content-addressed SHA-256 digest, `build_asset_swap_operation` constructs
//! a guarded `AuthoringOperation::ComponentSet` to hot-swap the asset reference.

use crate::CliError;
use crate::store::AuthoringOperation;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Lifecycle state of an asynchronous placeholder-to-generated asset job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingAssetStatus {
    Pending,
    Generating,
    Ready,
    Failed,
}

/// Metadata tracking an asynchronous asset generation job bound to one scene
/// component pointer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingAssetJob {
    pub job_id: String,
    pub actor_id: String,
    pub scene_path: String,
    pub entity_id: String,
    pub component: String,
    pub pointer: String,
    pub asset_kind: String,
    pub label: String,
    pub placeholder_description: String,
    pub status: PendingAssetStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub created_ms: u64,
    pub updated_ms: u64,
}

/// Returns `true` if `s` is exactly 64 lowercase hexadecimal ASCII characters.
pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Build a guarded `AuthoringOperation::ComponentSet` that swaps the placeholder
/// value at `(job.entity_id, job.component, job.pointer)` to `job.asset_sha256`.
///
/// Validates that `job.status == PendingAssetStatus::Ready`, that `job.asset_sha256`
/// is a valid 64-character lowercase hex SHA-256 digest, and that the target
/// identifiers and RFC 6901 pointer are well-formed.
pub fn build_asset_swap_operation(
    document_id: &str,
    job: &PendingAssetJob,
    current_expected_value: Value,
) -> Result<AuthoringOperation, CliError> {
    if document_id.trim().is_empty() {
        return Err(CliError::new(
            "invalid_document_id",
            "Document ID must be non-empty",
            json!({ "job_id": job.job_id }),
        ));
    }
    if job.status != PendingAssetStatus::Ready {
        return Err(CliError::new(
            "asset_job_not_ready",
            "Pending asset job must have status 'ready' before swapping into the scene",
            json!({
                "job_id": job.job_id,
                "status": job.status,
            }),
        ));
    }
    let Some(sha256) = job.asset_sha256.as_deref() else {
        return Err(CliError::new(
            "invalid_asset_sha256",
            "Ready asset job is missing asset_sha256",
            json!({ "job_id": job.job_id }),
        ));
    };
    if !is_valid_sha256_hex(sha256) {
        return Err(CliError::new(
            "invalid_asset_sha256",
            "Asset SHA-256 must be 64 lowercase hexadecimal characters",
            json!({
                "job_id": job.job_id,
                "asset_sha256": sha256,
            }),
        ));
    }
    if job.entity_id.trim().is_empty() || job.component.trim().is_empty() {
        return Err(CliError::new(
            "invalid_asset_job",
            "Asset job must specify a non-empty entity_id and component",
            json!({
                "job_id": job.job_id,
                "entity_id": job.entity_id,
                "component": job.component,
            }),
        ));
    }
    if !job.pointer.starts_with('/') {
        return Err(CliError::new(
            "invalid_pointer",
            "Asset job pointer must start with '/' (RFC 6901 component pointer)",
            json!({
                "job_id": job.job_id,
                "pointer": job.pointer,
            }),
        ));
    }

    Ok(AuthoringOperation::ComponentSet {
        document_id: document_id.to_owned(),
        entity_id: job.entity_id.clone(),
        component: job.component.clone(),
        pointer: job.pointer.clone(),
        expected: current_expected_value,
        value: Value::String(sha256.to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collab_rebase::{CommittedOpRecord, apply_with_rebase};
    use crate::store::{ApplyParams, ApplyRequest, SceneStore};
    use std::collections::BTreeMap;
    use std::fs;

    const DOC_ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const HERO_ID: &str = "11111111-1111-4111-8111-111111111111";
    const VALID_SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn ready_job() -> PendingAssetJob {
        PendingAssetJob {
            job_id: "job-dragon-mesh".into(),
            actor_id: "sam-agent".into(),
            scene_path: "scenes/main.scene.json".into(),
            entity_id: HERO_ID.into(),
            component: "engine.mesh@1".into(),
            pointer: "/asset".into(),
            asset_kind: "mesh".into(),
            label: "Dragon Mesh".into(),
            placeholder_description: "Low-poly red capsule stand-in".into(),
            status: PendingAssetStatus::Ready,
            asset_sha256: Some(VALID_SHA.into()),
            error: None,
            created_ms: 1_700_000_000_000,
            updated_ms: 1_700_000_012_000,
        }
    }

    #[test]
    fn is_valid_sha256_hex_enforces_exact_64_lowercase_hex() {
        assert!(is_valid_sha256_hex(VALID_SHA));
        assert!(is_valid_sha256_hex(&"0".repeat(64)));
        assert!(is_valid_sha256_hex(&"f".repeat(64)));

        // Wrong lengths
        assert!(!is_valid_sha256_hex(""));
        assert!(!is_valid_sha256_hex(&VALID_SHA[..63]));
        assert!(!is_valid_sha256_hex(&format!("{VALID_SHA}0")));

        // Uppercase rejected
        assert!(!is_valid_sha256_hex(&VALID_SHA.to_ascii_uppercase()));

        // Non-hex / path traversal rejected
        assert!(!is_valid_sha256_hex(&format!("g{}", &VALID_SHA[1..])));
        assert!(!is_valid_sha256_hex(&format!("../{}", &VALID_SHA[3..])));
        assert!(!is_valid_sha256_hex(&format!(" {}", &VALID_SHA[1..])));
    }

    #[test]
    fn build_asset_swap_operation_succeeds_for_ready_job() {
        let job = ready_job();
        let op =
            build_asset_swap_operation(DOC_ID, &job, json!("placeholder:red-capsule")).unwrap();
        match op {
            AuthoringOperation::ComponentSet {
                document_id,
                entity_id,
                component,
                pointer,
                expected,
                value,
            } => {
                assert_eq!(document_id, DOC_ID);
                assert_eq!(entity_id, HERO_ID);
                assert_eq!(component, "engine.mesh@1");
                assert_eq!(pointer, "/asset");
                assert_eq!(expected, json!("placeholder:red-capsule"));
                assert_eq!(value, json!(VALID_SHA));
            }
            other => panic!("expected ComponentSet, got {other:?}"),
        }
    }

    #[test]
    fn build_asset_swap_operation_rejects_non_ready_statuses() {
        for status in [
            PendingAssetStatus::Pending,
            PendingAssetStatus::Generating,
            PendingAssetStatus::Failed,
        ] {
            let mut job = ready_job();
            job.status = status;
            let err = build_asset_swap_operation(DOC_ID, &job, Value::Null).unwrap_err();
            assert_eq!(err.code, "asset_job_not_ready");
            assert_eq!(err.details["job_id"], job.job_id);
        }
    }

    #[test]
    fn build_asset_swap_operation_rejects_missing_or_invalid_sha256() {
        let mut missing = ready_job();
        missing.asset_sha256 = None;
        assert_eq!(
            build_asset_swap_operation(DOC_ID, &missing, Value::Null)
                .unwrap_err()
                .code,
            "invalid_asset_sha256"
        );

        for bad in [
            VALID_SHA.to_ascii_uppercase(),
            "abc123".into(),
            format!("../{}", &VALID_SHA[3..]),
        ] {
            let mut job = ready_job();
            job.asset_sha256 = Some(bad);
            assert_eq!(
                build_asset_swap_operation(DOC_ID, &job, Value::Null)
                    .unwrap_err()
                    .code,
                "invalid_asset_sha256"
            );
        }
    }

    #[test]
    fn build_asset_swap_operation_rejects_invalid_target_fields() {
        let job = ready_job();
        assert_eq!(
            build_asset_swap_operation("", &job, Value::Null)
                .unwrap_err()
                .code,
            "invalid_document_id"
        );

        let mut empty_entity = ready_job();
        empty_entity.entity_id = "  ".into();
        assert_eq!(
            build_asset_swap_operation(DOC_ID, &empty_entity, Value::Null)
                .unwrap_err()
                .code,
            "invalid_asset_job"
        );

        let mut empty_component = ready_job();
        empty_component.component.clear();
        assert_eq!(
            build_asset_swap_operation(DOC_ID, &empty_component, Value::Null)
                .unwrap_err()
                .code,
            "invalid_asset_job"
        );

        for bad_ptr in ["", "mesh"] {
            let mut bad_pointer = ready_job();
            bad_pointer.pointer = bad_ptr.into();
            assert_eq!(
                build_asset_swap_operation(DOC_ID, &bad_pointer, Value::Null)
                    .unwrap_err()
                    .code,
                "invalid_pointer"
            );
        }
    }

    #[test]
    fn pending_asset_job_json_roundtrip_omits_none_fields() {
        let mut job = ready_job();
        job.status = PendingAssetStatus::Generating;
        job.asset_sha256 = None;
        job.error = None;

        let serialized = serde_json::to_value(&job).unwrap();
        assert_eq!(serialized["status"], json!("generating"));
        assert!(serialized.get("asset_sha256").is_none());
        assert!(serialized.get("error").is_none());

        let decoded: PendingAssetJob = serde_json::from_value(serialized).unwrap();
        assert_eq!(decoded, job);
    }

    #[test]
    fn placeholder_asset_swap_rebases_cleanly_over_concurrent_transform_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("asset_swap.scene.json");
        let placeholder_sha = "f".repeat(64);
        let scene = json!({
            "schema_version": 1,
            "id": DOC_ID,
            "label": "Asset Swap Scene",
            "entities": {
                HERO_ID: {
                    "label": "Hero",
                    "parent": null,
                    "components": {
                        "engine.transform3d@1": {
                            "translation": [0.0, 0.0, 0.0],
                            "rotation": [0.0, 0.0, 0.0, 1.0],
                            "scale": [1.0, 1.0, 1.0]
                        },
                        "engine.mesh@1": {
                            "asset": placeholder_sha
                        }
                    }
                }
            }
        });
        fs::write(&path, serde_json::to_vec_pretty(&scene).unwrap()).unwrap();
        let mut store = SceneStore::open(&path).unwrap();
        let base_rev = store.read_scene_bytes().unwrap().document_revision;

        // While the asset job is generating, Alex moves Hero's transform.
        let move_op = AuthoringOperation::ComponentSet {
            document_id: DOC_ID.into(),
            entity_id: HERO_ID.into(),
            component: "engine.transform3d@1".into(),
            pointer: "/translation/0".into(),
            expected: json!(0.0),
            value: json!(12.0),
        };
        let alex_req = ApplyRequest {
            protocol_version: "1.0".into(),
            request_id: "req-alex-move".into(),
            method: "project.apply".into(),
            params: ApplyParams {
                documents: BTreeMap::from([(DOC_ID.into(), base_rev.clone())]),
                validation_catalog: None,
                operations: vec![move_op.clone()],
                dry_run: false,
            },
        };
        let alex_out = apply_with_rebase(&mut store, &alex_req, &[]).unwrap();
        let history = vec![CommittedOpRecord {
            seq: 1,
            actor_id: "alex".into(),
            before_revision: alex_out.receipt.before_revision,
            after_revision: alex_out.receipt.after_revision,
            operations: vec![move_op],
        }];

        // Asset finishes generating; Sam swaps the placeholder on the same entity
        // against a disjoint component using `base_rev`, and it auto-rebases!
        let job = ready_job();
        let swap_op = build_asset_swap_operation(DOC_ID, &job, json!(placeholder_sha)).unwrap();
        let swap_req = ApplyRequest {
            protocol_version: "1.0".into(),
            request_id: "req-sam-swap".into(),
            method: "project.apply".into(),
            params: ApplyParams {
                documents: BTreeMap::from([(DOC_ID.into(), base_rev)]),
                validation_catalog: None,
                operations: vec![swap_op],
                dry_run: false,
            },
        };

        let swap_out = apply_with_rebase(&mut store, &swap_req, &history).unwrap();
        assert!(swap_out.rebased);
        assert_eq!(swap_out.rebased_over_commits, 1);

        let final_scene = store.read_scene().unwrap().value;
        assert_eq!(
            final_scene["entities"][HERO_ID]["components"]["engine.transform3d@1"]["translation"]
                [0],
            json!(12.0)
        );
        assert_eq!(
            final_scene["entities"][HERO_ID]["components"]["engine.mesh@1"]["asset"],
            json!(VALID_SHA)
        );
    }
}
