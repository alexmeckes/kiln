//! Backwards-compatible re-export facade over [`engine_cli_authoring::authoring`] plus
//! `AuthoringHost` implementation for `Project`.

pub use engine_cli_authoring::authoring::*;

use crate::{CliError, project::Project};
use engine_model::Scene;
use serde_json::Value;
use std::any::Any;
use std::path::{Path, PathBuf};

impl AuthoringHost for Project {
    fn root(&self) -> &Path {
        Project::root(self)
    }

    fn scene_path(&self, relative: &str) -> Result<PathBuf, CliError> {
        Project::scene_path(self, relative)
    }

    fn observation_guard(&self) -> Result<Box<dyn Any>, CliError> {
        Ok(Box::new(Project::observation_guard(self)?))
    }

    fn authored_guard(&self) -> Result<Box<dyn Any>, CliError> {
        Ok(Box::new(Project::authored_guard(self)?))
    }

    fn dispatch_read_only(&self, operation: &str, args: Value) -> Option<Result<Value, CliError>> {
        crate::toolchain::dispatch_read_only(self.root(), operation, args)
    }

    fn dispatch(&self, operation: &str, args: Value) -> Option<Result<Value, CliError>> {
        crate::toolchain::dispatch(self.root(), operation, args)
    }

    fn asset_bytes(&self, asset_id: &str) -> Result<Vec<u8>, CliError> {
        Project::asset_bytes(self, asset_id)
    }

    fn validate_assets(&self, scene: &Scene) -> Result<(), CliError> {
        Project::validate_assets(self, scene)
    }

    fn validate_assets_with(
        &self,
        scene: &Scene,
        read: &dyn Fn(&str) -> Result<Vec<u8>, CliError>,
    ) -> Result<(), CliError> {
        Project::validate_assets_with(self, scene, read)
    }
}

impl Project {
    pub(crate) fn observe_authoring_scene(
        &self,
        scene: &str,
    ) -> Result<AuthoringObservation, CliError> {
        <Self as AuthoringHost>::observe_authoring_scene(self, scene)
    }

    pub(crate) fn observe_authoring_document(
        &self,
        scene: &str,
    ) -> Result<(AuthoringObservation, Value), CliError> {
        <Self as AuthoringHost>::observe_authoring_document(self, scene)
    }
}
