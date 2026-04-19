use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{MarsError, MarsResult};

#[derive(Debug, Clone, Default, Serialize)]
pub struct PseudoOpTable {
    pub entries: Vec<PseudoOpSpec>,
}

impl PseudoOpTable {
    pub fn load(path: impl AsRef<Path>) -> MarsResult<Self> {
        let path = path.as_ref().to_path_buf();
        let content = fs::read_to_string(&path).map_err(|source| MarsError::ReadResource {
            path: path.clone(),
            source,
        })?;

        Self::parse(&content, path)
    }

    pub fn parse(content: &str, path: PathBuf) -> MarsResult<Self> {
        let mut entries = Vec::new();

        for (line_number, raw_line) in content.lines().enumerate() {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }

            let columns: Vec<_> = raw_line
                .split('\t')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .collect();

            if columns.len() < 2 {
                return Err(MarsError::InvalidPseudoOps {
                    path: path.clone(),
                    message: format!("line {} does not contain a template", line_number + 1),
                });
            }

            let syntax = columns[0].to_string();
            let operator = syntax
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_string();

            let mut templates = Vec::new();
            let mut description = None;
            for item in columns.iter().skip(1) {
                if let Some(text) = item.strip_prefix('#') {
                    description = Some(text.trim().to_string());
                    break;
                }
                templates.push((*item).to_string());
            }

            entries.push(PseudoOpSpec {
                line_number: line_number + 1,
                operator,
                syntax,
                templates,
                description,
            });
        }

        Ok(Self { entries })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn entries_for_operator<'a>(&'a self, operator: &'a str) -> impl Iterator<Item = &'a PseudoOpSpec> + 'a {
        self.entries
            .iter()
            .filter(move |entry| entry.operator.eq_ignore_ascii_case(operator))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PseudoOpSpec {
    pub line_number: usize,
    pub operator: String,
    pub syntax: String,
    pub templates: Vec<String>,
    pub description: Option<String>,
}
