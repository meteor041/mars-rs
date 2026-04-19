use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticSummary {
    pub severity: DiagnosticSeverity,
    pub message: String,
    pub file: Option<PathBuf>,
    pub line: Option<u32>,
    pub column: Option<u32>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Note,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssembleRequest {
    pub input: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssembleResponse {
    pub source_lines: usize,
    pub token_lines: usize,
    pub token_count: usize,
    pub parsed_statements: usize,
    pub binary_statements: usize,
    pub diagnostics: Vec<DiagnosticSummary>,
    pub statements: Vec<StatementSummary>,
    pub encoded_statements: Vec<EncodedStatementSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRequest {
    pub input: PathBuf,
    pub max_steps: Option<u64>,
    pub breakpoints: Vec<BreakpointTarget>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunResponse {
    pub stop_reason: StopReason,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub snapshot: Option<ExecutionSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugStartRequest {
    pub input: PathBuf,
    pub breakpoints: Vec<BreakpointTarget>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugStartResponse {
    pub session_id: String,
    pub snapshot: Option<ExecutionSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BreakpointTarget {
    Address(u32),
    Source { file: PathBuf, line: u32 },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum StopReason {
    NotStarted,
    Finished,
    Breakpoint,
    MaxSteps,
    Exception,
    Paused,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionSnapshot {
    pub pc: Option<u32>,
    pub registers: BTreeMap<String, i64>,
    pub memory_windows: Vec<MemoryWindow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryWindow {
    pub start: u32,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatementSummary {
    pub file: PathBuf,
    pub line: u32,
    pub token_count: usize,
    pub kind: StatementKind,
    pub label: Option<String>,
    pub head: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StatementKind {
    Empty,
    CommentOnly,
    Directive,
    Instruction,
    LabelOnly,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncodedStatementSummary {
    pub file: PathBuf,
    pub line: u32,
    pub address: u32,
    pub operator: String,
    pub words: Vec<u32>,
}
