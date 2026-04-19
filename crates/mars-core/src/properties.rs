use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::error::{MarsError, MarsResult};

#[derive(Debug, Clone, Default, Serialize)]
pub struct PropertyFile {
    pub entries: BTreeMap<String, String>,
}

impl PropertyFile {
    pub fn load(path: impl AsRef<Path>) -> MarsResult<Self> {
        let path = path.as_ref().to_path_buf();
        let content = fs::read_to_string(&path).map_err(|source| MarsError::ReadResource {
            path: path.clone(),
            source,
        })?;

        Self::parse(&content, path)
    }

    pub fn parse(content: &str, path: PathBuf) -> MarsResult<Self> {
        let mut entries = BTreeMap::new();

        for logical_line in logical_lines(content) {
            let trimmed = logical_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
                continue;
            }

            let (key, value) = split_property(trimmed).ok_or_else(|| MarsError::InvalidProperties {
                path: path.clone(),
                message: format!("invalid property line: {trimmed}"),
            })?;

            entries.insert(key.to_string(), value.to_string());
        }

        Ok(Self { entries })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn logical_lines(content: &str) -> Vec<String> {
    let mut logical = Vec::new();
    let mut current = String::new();

    for raw_line in content.lines() {
        let mut line = raw_line.to_string();
        let continuation = has_unescaped_trailing_backslash(&line);
        if continuation {
            line.pop();
        }

        if current.is_empty() {
            current.push_str(line.trim_start());
        } else {
            current.push_str(line.trim_start());
        }

        if continuation {
            continue;
        }

        logical.push(current.clone());
        current.clear();
    }

    if !current.is_empty() {
        logical.push(current);
    }

    logical
}

fn has_unescaped_trailing_backslash(line: &str) -> bool {
    let mut slash_count = 0;
    for ch in line.chars().rev() {
        if ch == '\\' {
            slash_count += 1;
        } else {
            break;
        }
    }

    slash_count % 2 == 1
}

fn split_property(line: &str) -> Option<(&str, &str)> {
    for (idx, ch) in line.char_indices() {
        if matches!(ch, '=' | ':') || ch.is_whitespace() {
            let key = line[..idx].trim();
            let value = line[idx + 1..].trim();
            if key.is_empty() {
                return None;
            }
            return Some((key, value));
        }
    }

    if line.trim().is_empty() {
        None
    } else {
        Some((line.trim(), ""))
    }
}

