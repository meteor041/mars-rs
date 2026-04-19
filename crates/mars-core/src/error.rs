use std::io;
use std::path::PathBuf;

use miette::Diagnostic;
use thiserror::Error;

pub type MarsResult<T> = Result<T, MarsError>;

#[derive(Debug, Error, Diagnostic)]
pub enum MarsError {
    #[error("workspace root does not contain a MARS directory: {workspace_root}")]
    WorkspaceMissingMarsRoot { workspace_root: PathBuf },

    #[error("required MARS resource is missing: {path}")]
    MissingResource { path: PathBuf },

    #[error("failed to read resource {path}")]
    ReadResource {
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    #[error("failed to parse properties file {path}: {message}")]
    InvalidProperties { path: PathBuf, message: String },

    #[error("failed to parse pseudo-op file {path}: {message}")]
    InvalidPseudoOps { path: PathBuf, message: String },

    #[error("{feature} is not implemented yet")]
    NotImplemented { feature: &'static str },
}

