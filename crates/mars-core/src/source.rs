use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{MarsError, MarsResult};

#[derive(Debug, Clone, Serialize)]
pub struct SourceProgram {
    pub path: PathBuf,
    pub lines: Vec<SourceLine>,
}

impl SourceProgram {
    pub fn read(path: impl AsRef<Path>) -> MarsResult<Self> {
        let path = path.as_ref().to_path_buf();
        let content = fs::read_to_string(&path).map_err(|source| MarsError::ReadResource {
            path: path.clone(),
            source,
        })?;

        let lines = content
            .lines()
            .enumerate()
            .map(|(index, text)| SourceLine {
                file: path.clone(),
                line_number: index as u32 + 1,
                text: if index == 0 {
                    text.trim_start_matches('\u{feff}').to_string()
                } else {
                    text.to_string()
                },
            })
            .collect();

        Ok(Self { path, lines })
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceLine {
    pub file: PathBuf,
    pub line_number: u32,
    pub text: String,
}
