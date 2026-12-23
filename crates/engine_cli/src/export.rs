//! Backwards-compatible re-export facade over [`engine_cli_export`] plus
//! `ExportHost` implementation and `Project::export_with_options`.

pub use engine_cli_export::*;

use crate::{CliError, project::Project};
use serde_json::Value;
use std::path::{Path, PathBuf};

impl ExportHost for Project {
    fn root(&self) -> &Path {
        Project::root(self)
    }

    fn dispatch(&self, operation: &str, args: Value) -> Option<Result<Value, CliError>> {
        crate::toolchain::dispatch(self.root(), operation, args)
    }

    fn production_build(&self) -> Result<Value, CliError> {
        crate::toolchain::production_build(self.root())
    }

    fn effective_scripted_web_dir(&self, web: &Path) -> PathBuf {
        crate::project::effective_scripted_web_dir(self.root(), web)
    }

    fn export_web_shell(
        &self,
        relative: &str,
        web: &Path,
        output: &Path,
        shell: WebShell,
    ) -> Result<Value, CliError> {
        Project::export_web_shell(self, relative, web, output, shell)
    }

    fn export_web_payload(
        &self,
        relative: &str,
        web: &Path,
        output: &Path,
    ) -> Result<Value, CliError> {
        Project::export_web_payload(self, relative, web, output)
    }

    fn export_bundled_native_content(
        &self,
        relative: &str,
        output: &Path,
    ) -> Result<Value, CliError> {
        Project::export_bundled_native_content(self, relative, output)
    }

    fn export_independent_native_only(
        &self,
        relative: &str,
        output: &Path,
        target: ExportTarget,
        config: engine_desktop::DesktopConfig,
        steam_appid: Option<u32>,
    ) -> Result<Value, CliError> {
        use crate::toolchain::{BuildProfile, native_play};
        let profile = BuildProfile::Release;
        let sdk = crate::toolchain::manifest(self.root())?.1.engine_path;
        let (build, selection) = native_play::native_play_build(self.root(), profile)?;
        let expected = build.expected();
        let root = self.root().to_path_buf();
        package_desktop_with_steam(
            self,
            output,
            target,
            config,
            steam_appid,
            |_, player| {
                // The build guard keeps the worker artifact in place until it has staged.
                let _selection = selection;
                native_play::stage_content(
                    &root,
                    &build,
                    relative,
                    player,
                    native_play::ContentPurpose::Export,
                )
            },
            |project| {
                crate::toolchain::build_native_player(
                    project.root(),
                    &sdk,
                    profile,
                    Some(&expected),
                )
            },
        )
    }
}

impl Project {
    pub fn export_with_options(
        &self,
        relative: &str,
        web: &Path,
        output: &Path,
        options: ExportOptions,
    ) -> Result<Value, CliError> {
        engine_cli_export::export_with_options(self, relative, web, output, options)
    }
}
