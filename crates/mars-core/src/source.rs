use std::collections::BTreeSet;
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

    pub fn read_entry(path: impl AsRef<Path>) -> MarsResult<Self> {
        let path = path.as_ref().to_path_buf();
        let root = Self::read(&path)?;
        let Some(siblings) = project_member_paths(&path) else {
            return Ok(root);
        };

        let mut lines = root.lines.clone();
        let mut shared_prelude = Vec::new();
        let mut seen_prelude = BTreeSet::new();
        let mut member_bodies = Vec::new();

        for sibling in siblings {
            let member = Self::read(&sibling)?;
            let (preamble, body) = split_project_member(&member.lines);
            for line in preamble {
                let key = line.text.trim().to_string();
                if key.is_empty() || seen_prelude.insert(key) {
                    shared_prelude.push(line.clone());
                }
            }
            if member_uses_shared_inst_error(preamble) {
                let local_inst_error = format!(
                    "__project_{}_inst_error",
                    sanitize_identifier_fragment(
                        member
                            .path
                            .file_stem()
                            .and_then(|stem| stem.to_str())
                            .unwrap_or("member"),
                    )
                );
                member_bodies.push(SourceLine {
                    file: member.path.clone(),
                    line_number: 0,
                    text: format!("{local_inst_error}:"),
                });
                member_bodies.push(SourceLine {
                    file: member.path.clone(),
                    line_number: 0,
                    text: "j inst_error".to_string(),
                });
                member_bodies.push(SourceLine {
                    file: member.path.clone(),
                    line_number: 0,
                    text: "nop".to_string(),
                });
                member_bodies.push(SourceLine {
                    file: member.path.clone(),
                    line_number: 0,
                    text: format!("#define inst_error {local_inst_error}"),
                });
            }
            member_bodies.extend(body.iter().cloned());
        }

        lines.extend(shared_prelude);
        lines.extend(member_bodies);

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

fn project_member_paths(path: &Path) -> Option<Vec<PathBuf>> {
    if !is_project_entry(path) {
        return None;
    }

    let parent = path.parent()?;
    let mut members = fs::read_dir(parent)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|candidate| candidate != path && is_assembly_source(candidate))
        .collect::<Vec<_>>();
    if members.is_empty() {
        return None;
    }

    members.sort_by_cached_key(|candidate| {
        candidate
            .file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    });
    Some(members)
}

fn is_project_entry(path: &Path) -> bool {
    let Some(stem) = path.file_stem() else {
        return false;
    };
    let stem = stem.to_string_lossy().to_ascii_lowercase();
    matches!(stem.as_str(), "start" | "main") && is_assembly_source(path)
}

fn is_assembly_source(path: &Path) -> bool {
    path.extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .is_some_and(|ext| matches!(ext.as_str(), "s" | "asm"))
}

fn split_project_member(lines: &[SourceLine]) -> (&[SourceLine], &[SourceLine]) {
    let mut split = 0_usize;
    while let Some(line) = lines.get(split) {
        let trimmed = line.text.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            split += 1;
            continue;
        }
        break;
    }

    lines.split_at(split)
}

fn member_uses_shared_inst_error(preamble: &[SourceLine]) -> bool {
    preamble.iter().any(|line| {
        let trimmed = line.text.trim();
        trimmed.contains("inst_test.h") || trimmed.contains("head.h")
    })
}

fn sanitize_identifier_fragment(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::SourceProgram;

    fn temp_test_dir(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join("mars_rust_source_tests").join(name);
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn reads_project_entry_with_shared_sibling_prelude_once() {
        let root = temp_test_dir("project-entry");
        let start = root.join("start.S");
        let worker = root.join("n1_worker.S");
        let helper = root.join("n2_helper.S");

        fs::write(&start, "jal worker\nnop\n").unwrap();
        fs::write(&worker, "#include \"common.h\"\nworker:\n nop\n").unwrap();
        fs::write(&helper, "#include \"common.h\"\nhelper:\n nop\n").unwrap();

        let program = SourceProgram::read_entry(&start).unwrap();
        let texts = program
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>();

        assert_eq!(
            texts,
            vec![
                "jal worker",
                "nop",
                "#include \"common.h\"",
                "worker:",
                " nop",
                "helper:",
                " nop",
            ]
        );
    }

    #[test]
    fn reads_regular_source_without_siblings() {
        let root = temp_test_dir("single-entry");
        let worker = root.join("worker.S");
        let helper = root.join("helper.S");

        fs::write(&worker, "jal helper\nnop\n").unwrap();
        fs::write(&helper, "helper:\n nop\n").unwrap();

        let program = SourceProgram::read_entry(&worker).unwrap();
        let texts = program
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>();

        assert_eq!(texts, vec!["jal helper", "nop"]);
    }

    #[test]
    fn injects_member_local_inst_error_jump_blocks() {
        let root = temp_test_dir("project-inst-error");
        let start = root.join("start.S");
        let worker = root.join("n1_worker.S");
        let helper = root.join("n2_helper.S");

        fs::write(&start, "jal worker\nnop\n").unwrap();
        fs::write(&worker, "#include <inst_test.h>\nworker:\n nop\n").unwrap();
        fs::write(&helper, "#include <inst_test.h>\nhelper:\n nop\n").unwrap();

        let program = SourceProgram::read_entry(&start).unwrap();
        let texts = program
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>();

        assert!(texts.contains(&"#include <inst_test.h>"));
        assert!(texts.contains(&"__project_n1_worker_inst_error:"));
        assert!(texts.contains(&"#define inst_error __project_n1_worker_inst_error"));
        assert!(texts.contains(&"__project_n2_helper_inst_error:"));
        assert!(texts.contains(&"#define inst_error __project_n2_helper_inst_error"));
    }
}
