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
    pub stdin: Option<String>,
    pub delayed_branching: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunResponse {
    pub stop_reason: StopReason,
    pub stop: StopMetadata,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub snapshot: Option<ExecutionSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugStartRequest {
    pub input: PathBuf,
    pub breakpoints: Vec<BreakpointTarget>,
    pub stdin: Option<String>,
    pub delayed_branching: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugStartResponse {
    pub session_id: String,
    pub snapshot: Option<ExecutionSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugContinueRequest {
    pub session_id: String,
    pub max_steps: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugStepRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugPauseRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugReadRegistersRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugReadRegistersResponse {
    pub pc: Option<u32>,
    pub current_location: Option<SourceLocation>,
    pub delayed_branching: bool,
    pub delay_slot: Option<DelaySlotMetadata>,
    pub registers: BTreeMap<String, i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugReadMemoryRequest {
    pub session_id: String,
    pub start: u32,
    pub length: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugReadMemoryResponse {
    pub window: MemoryWindow,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugSetBreakpointsRequest {
    pub session_id: String,
    pub breakpoints: Vec<BreakpointTarget>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugSetBreakpointsResponse {
    pub session_id: String,
    pub resolved_addresses: Vec<u32>,
    pub snapshot: Option<ExecutionSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugWriteStdinRequest {
    pub session_id: String,
    pub data: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugWriteStdinResponse {
    pub session_id: String,
    pub buffered_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugReadOutputRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugReadOutputResponse {
    pub session_id: String,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugStopRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebugStopResponse {
    pub session_id: String,
    pub stopped: bool,
    pub stop: StopMetadata,
    pub snapshot: Option<ExecutionSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BreakpointTarget {
    Address(u32),
    Source { file: PathBuf, line: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StopReason {
    NotStarted,
    Finished,
    Breakpoint,
    MaxSteps,
    Exception,
    Paused,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceLocation {
    pub file: PathBuf,
    pub line: u32,
    pub address: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionSnapshot {
    pub pc: Option<u32>,
    pub current_location: Option<SourceLocation>,
    pub delayed_branching: bool,
    pub delay_slot: Option<DelaySlotMetadata>,
    pub registers: BTreeMap<String, i64>,
    pub memory_windows: Vec<MemoryWindow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BreakpointHit {
    pub address: u32,
    pub location: Option<SourceLocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExceptionMetadata {
    pub message: String,
    pub address: Option<u32>,
    pub location: Option<SourceLocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopMetadata {
    pub reason: StopReason,
    pub message: Option<String>,
    pub steps_executed: u64,
    pub breakpoint: Option<BreakpointHit>,
    pub exception: Option<ExceptionMetadata>,
    pub delay_slot: Option<DelaySlotMetadata>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelaySlotMetadata {
    pub source: Option<SourceLocation>,
    pub target_address: u32,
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
