//! Re-export facade over [`engine_cli_inspect::scene_diff`] plus `Project`-scoped wrapper.

pub use engine_cli_inspect::scene_diff::*;

use crate::{CliError, project::Project};
use serde_json::Value;

/// Computes a structural diff between two project-confined scene paths.
pub fn diff_project_scenes(
    project: &Project,
    from: &str,
    to: &str,
    options: SceneDiffOptions,
) -> Result<Value, CliError> {
    diff_project_scenes_at_root(project.root(), from, to, options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Command};
    use clap::Parser;
    use serde_json::json;
    use std::fs;

    const E1: &str = "11111111-1111-4111-8111-111111111111";

    fn scene_value(entities: Value) -> Value {
        json!({
            "schema_version": 1,
            "id": "00000000-0000-4000-8000-000000000001",
            "label": "Test Scene",
            "entities": entities
        })
    }

    #[test]
    fn cli_scene_diff_parses_and_executes_against_scene_files() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.scene.json");
        let b = dir.path().join("b.scene.json");
        fs::write(
            &a,
            serde_json::to_vec_pretty(&scene_value(json!({
                E1: {"label": "hero", "parent": null, "components": {"engine.transform3d@1": {"translation": [0.0, 0.0, 0.0]}}}
            })))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            &b,
            serde_json::to_vec_pretty(&scene_value(json!({
                E1: {"label": "hero", "parent": null, "components": {"engine.transform3d@1": {"translation": [2.0, 0.0, 0.0]}}}
            })))
            .unwrap(),
        )
        .unwrap();

        let cli = Cli::try_parse_from([
            "engine",
            "scene-diff",
            "--from",
            a.to_str().unwrap(),
            "--to",
            b.to_str().unwrap(),
            "--max-changes",
            "16",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Command::SceneDiff {
                max_changes: 16,
                ..
            }
        ));
        let value = crate::execute(cli).unwrap();
        assert_eq!(value["summary"]["modified_entities"], 1);
        assert_eq!(value["summary"]["changed_components"], 1);
        assert_eq!(
            value["entities_modified"][0]["components_changed"][0]["changes"][0]["path"],
            "/translation/0"
        );
    }
}
