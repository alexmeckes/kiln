//! Re-export facade over [`engine_cli_inspect::context`].

pub use engine_cli_inspect::context::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn context_feedback_command_includes_scene_path_when_no_tests_declared() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("scenes")).unwrap();
        fs::write(
            dir.path().join("engine.toml"),
            "format_version = 1\nname = \"NoTests\"\nentry_scene = \"scenes/arena.scene.json\"\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("scenes/arena.scene.json"),
            r#"{"schema_version":1,"entities":{}}"#,
        )
        .unwrap();
        let ctx = build_project_context(dir.path()).unwrap();
        let fb = ctx["commands"]["feedback"].as_str().unwrap();
        assert!(
            fb.contains(r#""path":"scenes/arena.scene.json""#),
            "expected valid ScenarioRequest JSON with path when no tests exist: {fb}"
        );
        let json_start = fb
            .find("--request-json '")
            .expect("expected --request-json in fallback feedback command")
            + "--request-json '".len();
        let json_end = fb[json_start..]
            .find('\'')
            .expect("expected closing quote for --request-json")
            + json_start;
        let req: crate::scenario::ScenarioRequest = serde_json::from_str(&fb[json_start..json_end])
            .expect("fallback feedback --request-json must deserialize as ScenarioRequest");
        assert_eq!(req.path, "scenes/arena.scene.json");
        assert_eq!(req.ticks, 60);
        crate::scenario::validate_assertions(&req.assertions)
            .expect("fallback feedback --request-json must pass assertion validation");
    }
}
