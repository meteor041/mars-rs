use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{MarsError, MarsResult};

#[derive(Debug, Clone, Serialize)]
pub struct MarsResourceManifest {
    pub workspace_root: PathBuf,
    pub mars_root: PathBuf,
    pub pseudo_ops: PathBuf,
    pub syscall_properties: PathBuf,
    pub settings_properties: PathBuf,
    pub config_properties: PathBuf,
}

impl MarsResourceManifest {
    pub fn discover_from(workspace_root: impl AsRef<Path>) -> MarsResult<Self> {
        let workspace_root = workspace_root.as_ref().to_path_buf();
        let mars_root = find_mars_root(&workspace_root)
            .ok_or_else(|| MarsError::WorkspaceMissingMarsRoot {
                workspace_root: workspace_root.clone(),
            })?;

        let manifest = Self {
            workspace_root,
            pseudo_ops: mars_root.join("PseudoOps.txt"),
            syscall_properties: mars_root.join("Syscall.properties"),
            settings_properties: mars_root.join("Settings.properties"),
            config_properties: mars_root.join("Config.properties"),
            mars_root,
        };

        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> MarsResult<()> {
        for path in [
            &self.pseudo_ops,
            &self.syscall_properties,
            &self.settings_properties,
            &self.config_properties,
        ] {
            if !path.is_file() {
                return Err(MarsError::MissingResource { path: path.clone() });
            }
        }

        Ok(())
    }

    pub fn checks(&self) -> Vec<ResourceCheck> {
        vec![
            ResourceCheck::new("PseudoOps", self.pseudo_ops.clone()),
            ResourceCheck::new("Syscall.properties", self.syscall_properties.clone()),
            ResourceCheck::new("Settings.properties", self.settings_properties.clone()),
            ResourceCheck::new("Config.properties", self.config_properties.clone()),
        ]
    }
}

fn find_mars_root(workspace_root: &Path) -> Option<PathBuf> {
    let candidates = [
        workspace_root.join("MARS"),
        workspace_root.join("reference").join("MARS"),
    ];
    candidates.into_iter().find(|path| path.is_dir())
}

#[derive(Debug, Clone, Serialize)]
pub struct ResourceCheck {
    pub name: String,
    pub path: PathBuf,
    pub exists: bool,
}

impl ResourceCheck {
    pub fn new(name: impl Into<String>, path: PathBuf) -> Self {
        let exists = path.exists();
        Self {
            name: name.into(),
            path,
            exists,
        }
    }
}
