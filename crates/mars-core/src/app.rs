use std::path::{Path, PathBuf};

use mars_protocol::{
    AssembleRequest, AssembleResponse, DebugStartRequest, DebugStartResponse, RunRequest,
    RunResponse,
};
use serde::Serialize;

use crate::assembler::Assembler;
use crate::error::{MarsError, MarsResult};
use crate::properties::PropertyFile;
use crate::pseudo_ops::PseudoOpTable;
use crate::resources::{MarsResourceManifest, ResourceCheck};

#[derive(Debug, Clone)]
pub struct MarsApp {
    resources: MarsResourceManifest,
}

impl MarsApp {
    pub fn discover_from(workspace_root: impl AsRef<Path>) -> MarsResult<Self> {
        let resources = MarsResourceManifest::discover_from(workspace_root)?;
        Ok(Self { resources })
    }

    pub fn workspace_root(&self) -> &Path {
        &self.resources.workspace_root
    }

    pub fn resource_manifest(&self) -> &MarsResourceManifest {
        &self.resources
    }

    pub fn doctor_report(&self) -> MarsResult<DoctorReport> {
        let pseudo_ops = PseudoOpTable::load(&self.resources.pseudo_ops)?;
        let syscall_properties = PropertyFile::load(&self.resources.syscall_properties)?;
        let settings_properties = PropertyFile::load(&self.resources.settings_properties)?;
        let config_properties = PropertyFile::load(&self.resources.config_properties)?;

        Ok(DoctorReport {
            workspace_root: self.resources.workspace_root.clone(),
            mars_root: self.resources.mars_root.clone(),
            resources: self.resources.checks(),
            pseudo_op_entries: pseudo_ops.len(),
            syscall_entries: syscall_properties.len(),
            settings_entries: settings_properties.len(),
            config_entries: config_properties.len(),
        })
    }

    pub fn assemble(&self, request: AssembleRequest) -> MarsResult<AssembleResponse> {
        let input = resolve_input_path(&self.resources.workspace_root, request.input);
        let pseudo_ops = PseudoOpTable::load(&self.resources.pseudo_ops)?;
        let report = Assembler::with_pseudo_ops(pseudo_ops).assemble_path(input)?;

        Ok(AssembleResponse {
            source_lines: report.source_lines,
            token_lines: report.token_lines,
            token_count: report.token_count,
            parsed_statements: report.parsed_statement_count(),
            binary_statements: report.binary_statement_count(),
            diagnostics: report.diagnostics,
            statements: report.statements,
            encoded_statements: report.encoded_statements,
        })
    }

    pub fn run(&self, _request: RunRequest) -> MarsResult<RunResponse> {
        Err(MarsError::NotImplemented { feature: "run" })
    }

    pub fn debug_start(&self, _request: DebugStartRequest) -> MarsResult<DebugStartResponse> {
        Err(MarsError::NotImplemented {
            feature: "debug start",
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub workspace_root: PathBuf,
    pub mars_root: PathBuf,
    pub resources: Vec<ResourceCheck>,
    pub pseudo_op_entries: usize,
    pub syscall_entries: usize,
    pub settings_entries: usize,
    pub config_entries: usize,
}

fn resolve_input_path(workspace_root: &Path, input: PathBuf) -> PathBuf {
    if input.is_absolute() {
        input
    } else {
        workspace_root.join(input)
    }
}
