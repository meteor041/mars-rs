use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, text::LayoutJob, Color32, FontId, RichText, ScrollArea, Sense, TextEdit, TextFormat, Ui};
use mars_core::MarsApp;
use mars_protocol::{
    AssembleRequest, AssembleResponse, BreakpointTarget, DebugContinueRequest, DebugPauseRequest,
    DebugReadMemoryRequest, DebugReadOutputRequest, DebugSetBreakpointsRequest, DebugStartRequest,
    DebugStepRequest, DebugStopRequest, DebugWriteStdinRequest, DiagnosticSeverity,
    DiagnosticSummary, ExecutionSnapshot, MemoryWindow, RunResponse, StopMetadata,
};

fn main() -> eframe::Result<()> {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1600.0, 980.0])
            .with_min_inner_size([1280.0, 820.0])
            .with_title("Mars IDE Alpha"),
        ..Default::default()
    };

    eframe::run_native(
        "Mars IDE Alpha",
        native_options,
        Box::new(|cc| Ok(Box::new(MarsIdeApp::new(cc)))),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BottomTab {
    Console,
    Memory,
    Inspector,
}

#[derive(Debug, Clone)]
struct EventEntry {
    title: String,
    json: String,
}

#[derive(Debug, Clone)]
struct SymbolEntry {
    name: String,
    line: u32,
    address: Option<u32>,
}

const RUN_SPEED_OPTIONS: &[(f32, &str)] = &[
    (0.5, "0.5 Hz"),
    (1.0, "1 Hz"),
    (2.0, "2 Hz"),
    (4.0, "4 Hz"),
    (8.0, "8 Hz"),
    (15.0, "15 Hz"),
    (30.0, "30 Hz"),
];

struct MarsIdeApp {
    workspace_root: PathBuf,
    mars_app: Option<MarsApp>,
    startup_error: Option<String>,
    example_files: Vec<PathBuf>,
    selected_example: Option<usize>,
    file_input: String,
    current_file: Option<PathBuf>,
    source_lines: Vec<String>,
    assemble_report: Option<AssembleResponse>,
    diagnostics_by_line: BTreeMap<u32, Vec<DiagnosticSummary>>,
    symbols: Vec<SymbolEntry>,
    search_query: String,
    search_hits: Vec<u32>,
    search_hit_index: usize,
    pending_scroll_line: Option<u32>,
    breakpoints: BTreeSet<u32>,
    breakpoints_dirty: bool,
    session_id: Option<String>,
    snapshot: Option<ExecutionSnapshot>,
    previous_registers: BTreeMap<String, i64>,
    stop_metadata: Option<StopMetadata>,
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
    delayed_branching: bool,
    stdin_input: String,
    memory_start_input: String,
    memory_length_input: String,
    memory_window: Option<MemoryWindow>,
    last_request_json: String,
    last_response_json: String,
    events: Vec<EventEntry>,
    selected_tab: BottomTab,
    status_message: String,
    error_message: String,
    auto_run: bool,
    run_speed_index: usize,
    next_tick_at: Option<Instant>,
}

impl MarsIdeApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_theme(&cc.egui_ctx);

        let workspace_root = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mars_app = MarsApp::discover_from(&workspace_root).ok();
        let startup_error = if mars_app.is_none() {
            Some("Failed to discover Mars resources from the current workspace.".to_string())
        } else {
            None
        };
        let example_files = load_example_files(&workspace_root);

        let mut app = Self {
            workspace_root: workspace_root.clone(),
            mars_app,
            startup_error,
            example_files,
            selected_example: None,
            file_input: String::new(),
            current_file: None,
            source_lines: Vec::new(),
            assemble_report: None,
            diagnostics_by_line: BTreeMap::new(),
            symbols: Vec::new(),
            search_query: String::new(),
            search_hits: Vec::new(),
            search_hit_index: 0,
            pending_scroll_line: None,
            breakpoints: BTreeSet::new(),
            breakpoints_dirty: false,
            session_id: None,
            snapshot: None,
            previous_registers: BTreeMap::new(),
            stop_metadata: None,
            exit_code: None,
            stdout: String::new(),
            stderr: String::new(),
            delayed_branching: false,
            stdin_input: String::new(),
            memory_start_input: "0x00400000".to_string(),
            memory_length_input: "64".to_string(),
            memory_window: None,
            last_request_json: String::new(),
            last_response_json: String::new(),
            events: Vec::new(),
            selected_tab: BottomTab::Console,
            status_message: "Ready.".to_string(),
            error_message: String::new(),
            auto_run: false,
            run_speed_index: 3,
            next_tick_at: None,
        };

        let default_file = workspace_root.join("examples").join("minimal.asm");
        if default_file.exists() {
            app.selected_example = app
                .example_files
                .iter()
                .position(|path| same_path(path, &default_file));
            let _ = app.load_file(default_file);
        }

        app
    }

    fn load_file(&mut self, path: PathBuf) -> Result<(), String> {
        self.stop_existing_session();
        let path = canonical_or_original(path);
        let content = fs::read_to_string(&path)
            .map_err(|error| format!("Failed to read {}: {error}", path.display()))?;
        self.file_input = path.display().to_string();
        self.selected_example = self
            .example_files
            .iter()
            .position(|candidate| same_path(candidate, &path));
        self.current_file = Some(path);
        self.source_lines = content.lines().map(ToOwned::to_owned).collect();
        self.assemble_report = None;
        self.diagnostics_by_line.clear();
        self.symbols.clear();
        self.breakpoints.clear();
        self.breakpoints_dirty = false;
        self.snapshot = None;
        self.previous_registers.clear();
        self.stop_metadata = None;
        self.exit_code = None;
        self.stdout.clear();
        self.stderr.clear();
        self.memory_window = None;
        self.status_message = "Loaded source file.".to_string();
        self.error_message.clear();
        self.refresh_analysis()?;
        self.refresh_search_hits();
        Ok(())
    }

    fn run_speed_hz(&self) -> f32 {
        RUN_SPEED_OPTIONS[self.run_speed_index].0
    }

    fn run_interval(&self) -> Duration {
        Duration::from_secs_f32(1.0 / self.run_speed_hz())
    }

    fn start_auto_run(&mut self) {
        self.auto_run = true;
        self.next_tick_at = Some(Instant::now());
        self.status_message = format!("Running at {}.", RUN_SPEED_OPTIONS[self.run_speed_index].1);
        self.error_message.clear();
    }

    fn stop_auto_run(&mut self) {
        self.auto_run = false;
        self.next_tick_at = None;
    }

    fn maybe_load_from_input(&mut self) {
        if self.file_input.trim().is_empty() {
            self.set_error("Choose or enter a source file first.");
            return;
        }

        let raw = PathBuf::from(self.file_input.trim());
        let path = if raw.is_absolute() {
            raw
        } else {
            self.workspace_root.join(raw)
        };

        if let Err(error) = self.load_file(path) {
            self.set_error(&error);
        }
    }

    fn load_selected_example(&mut self) {
        let Some(index) = self.selected_example else {
            self.set_error("Choose an example first.");
            return;
        };
        let Some(path) = self.example_files.get(index).cloned() else {
            self.set_error("The selected example is no longer available.");
            return;
        };
        if let Err(error) = self.load_file(path) {
            self.set_error(&error);
        }
    }

    fn refresh_analysis(&mut self) -> Result<(), String> {
        let input = self
            .current_file
            .clone()
            .ok_or_else(|| "Open a source file first.".to_string())?;
        let request = AssembleRequest { input };
        self.record_request("assemble", &request);
        let response = {
            let app = self
                .mars_app
                .as_ref()
                .ok_or_else(|| "Mars backend is not available.".to_string())?;
            app.assemble(request).map_err(|error| error.to_string())?
        };
        self.record_response("assemble", &response);

        let mut diagnostics_by_line = BTreeMap::<u32, Vec<DiagnosticSummary>>::new();
        for diagnostic in &response.diagnostics {
            if let Some(line) = diagnostic.line {
                diagnostics_by_line
                    .entry(line)
                    .or_default()
                    .push(diagnostic.clone());
            }
        }

        let mut address_by_line = BTreeMap::<u32, u32>::new();
        for statement in &response.encoded_statements {
            address_by_line.entry(statement.line).or_insert(statement.address);
        }

        let symbols = response
            .statements
            .iter()
            .filter_map(|statement| {
                statement.label.as_ref().map(|label| SymbolEntry {
                    name: label.clone(),
                    line: statement.line,
                    address: address_by_line.get(&statement.line).copied(),
                })
            })
            .collect::<Vec<_>>();

        let diagnostic_count = response.diagnostics.len();
        let symbol_count = symbols.len();

        self.assemble_report = Some(response);
        self.diagnostics_by_line = diagnostics_by_line;
        self.symbols = symbols;
        self.status_message = format!(
            "Loaded source file. {} diagnostic(s), {} symbol(s).",
            diagnostic_count, symbol_count
        );
        self.error_message.clear();
        Ok(())
    }

    fn refresh_search_hits(&mut self) {
        let query = self.search_query.trim().to_ascii_lowercase();
        self.search_hits = if query.is_empty() {
            Vec::new()
        } else {
            self.source_lines
                .iter()
                .enumerate()
                .filter_map(|(index, line)| {
                    line.to_ascii_lowercase()
                        .contains(&query)
                        .then_some(index as u32 + 1)
                })
                .collect()
        };
        if self.search_hit_index >= self.search_hits.len() {
            self.search_hit_index = 0;
        }
    }

    fn current_search_line(&self) -> Option<u32> {
        self.search_hits.get(self.search_hit_index).copied()
    }

    fn jump_to_next_search_hit(&mut self) {
        self.refresh_search_hits();
        if self.search_hits.is_empty() {
            self.status_message = "Search found no matches.".to_string();
            return;
        }
        self.search_hit_index = (self.search_hit_index + 1) % self.search_hits.len();
        self.pending_scroll_line = self.current_search_line();
        self.status_message = format!(
            "Search hit {}/{}.",
            self.search_hit_index + 1,
            self.search_hits.len()
        );
    }

    fn jump_to_previous_search_hit(&mut self) {
        self.refresh_search_hits();
        if self.search_hits.is_empty() {
            self.status_message = "Search found no matches.".to_string();
            return;
        }
        self.search_hit_index = if self.search_hit_index == 0 {
            self.search_hits.len() - 1
        } else {
            self.search_hit_index - 1
        };
        self.pending_scroll_line = self.current_search_line();
        self.status_message = format!(
            "Search hit {}/{}.",
            self.search_hit_index + 1,
            self.search_hits.len()
        );
    }

    fn start_session(&mut self, include_stdin: bool) {
        if let Err(error) = self.start_session_inner(include_stdin) {
            self.set_error(&error);
        }
    }

    fn start_session_inner(&mut self, include_stdin: bool) -> Result<(), String> {
        self.stop_existing_session();
        let input = self
            .current_file
            .clone()
            .ok_or_else(|| "Open a source file first.".to_string())?;
        let request = DebugStartRequest {
            input,
            breakpoints: self.collect_breakpoints(),
            stdin: include_stdin
                .then(|| self.stdin_input.clone())
                .filter(|value| !value.is_empty()),
            delayed_branching: Some(self.delayed_branching),
        };
        self.record_request("debug start", &request);
        let response = {
            let app = self
                .mars_app
                .as_ref()
                .ok_or_else(|| "Mars backend is not available.".to_string())?;
            app.debug_start(request).map_err(|error| error.to_string())?
        };
        self.record_response("debug start", &response);
        self.session_id = Some(response.session_id.clone());
        self.apply_snapshot(response.snapshot);
        self.stop_metadata = None;
        self.exit_code = None;
        self.status_message = format!("Session started: {}", response.session_id);
        self.error_message.clear();
        Ok(())
    }

    fn run(&mut self) {
        if let Err(error) = self.start_session_inner(true) {
            self.set_error(&error);
            return;
        }
        self.start_auto_run();
    }

    fn resume(&mut self) {
        if self.session_id.is_none() {
            if let Err(error) = self.start_session_inner(true) {
                self.set_error(&error);
                return;
            }
        }
        if let Err(error) = self.sync_breakpoints_to_session() {
            self.set_error(&error);
            return;
        }
        self.start_auto_run();
    }

    fn step(&mut self) {
        self.stop_auto_run();
        if self.session_id.is_none() {
            if let Err(error) = self.start_session_inner(false) {
                self.set_error(&error);
                return;
            }
        }
        if let Err(error) = self.sync_breakpoints_to_session() {
            self.set_error(&error);
            return;
        }
        let session_id = match &self.session_id {
            Some(session_id) => session_id.clone(),
            None => return,
        };
        let request = DebugStepRequest { session_id };
        self.record_request("debug step", &request);
        let response = match self
            .mars_app
            .as_ref()
            .ok_or_else(|| "Mars backend is not available.".to_string())
            .and_then(|app| app.debug_step(request).map_err(|error| error.to_string()))
        {
            Ok(response) => response,
            Err(error) => {
                self.set_error(&error);
                return;
            }
        };
        self.record_response("debug step", &response);
        self.apply_run_response(response);
    }

    fn pause(&mut self) {
        self.stop_auto_run();
        let Some(session_id) = self.session_id.clone() else {
            self.set_error("There is no active debug session to pause.");
            return;
        };
        let request = DebugPauseRequest { session_id };
        self.record_request("debug pause", &request);
        let response = match self
            .mars_app
            .as_ref()
            .ok_or_else(|| "Mars backend is not available.".to_string())
            .and_then(|app| app.debug_pause(request).map_err(|error| error.to_string()))
        {
            Ok(response) => response,
            Err(error) => {
                self.set_error(&error);
                return;
            }
        };
        self.record_response("debug pause", &response);
        self.apply_run_response(response);
    }

    fn stop_existing_session(&mut self) {
        self.stop_auto_run();
        let Some(session_id) = self.session_id.take() else {
            return;
        };
        if self.mars_app.is_some() {
            let request = DebugStopRequest {
                session_id: session_id.clone(),
            };
            self.record_request("debug stop", &request);
            let response = {
                let app = self.mars_app.as_ref().expect("checked above");
                app.debug_stop(request)
            };
            match response {
                Ok(response) => {
                    self.record_response("debug stop", &response);
                    self.apply_snapshot(response.snapshot);
                    self.stop_metadata = Some(response.stop);
                    self.status_message = format!("Session stopped: {session_id}");
                }
                Err(error) => {
                    self.set_error(&error.to_string());
                }
            }
        }
        self.session_id = None;
    }

    fn sync_breakpoints_to_session(&mut self) -> Result<(), String> {
        if !self.breakpoints_dirty {
            return Ok(());
        }
        let Some(session_id) = self.session_id.clone() else {
            return Ok(());
        };
        let request = DebugSetBreakpointsRequest {
            session_id,
            breakpoints: self.collect_breakpoints(),
        };
        self.record_request("debug set-breakpoints", &request);
        let response = {
            let app = self
                .mars_app
                .as_ref()
                .ok_or_else(|| "Mars backend is not available.".to_string())?;
            app.debug_set_breakpoints(request)
                .map_err(|error| error.to_string())?
        };
        self.record_response("debug set-breakpoints", &response);
        self.apply_snapshot(response.snapshot);
        self.breakpoints_dirty = false;
        self.status_message = format!(
            "Applied {} breakpoint(s).",
            response.resolved_addresses.len()
        );
        Ok(())
    }

    fn send_stdin(&mut self) {
        if self.stdin_input.is_empty() {
            self.set_error("Enter stdin text before sending.");
            return;
        }
        let Some(session_id) = self.session_id.clone() else {
            self.status_message =
                "Stdin will be sent automatically when you start the next session.".to_string();
            self.error_message.clear();
            return;
        };
        let request = DebugWriteStdinRequest {
            session_id,
            data: self.stdin_input.clone(),
        };
        self.record_request("debug stdin", &request);
        let response = match self
            .mars_app
            .as_ref()
            .ok_or_else(|| "Mars backend is not available.".to_string())
            .and_then(|app| app.debug_write_stdin(request).map_err(|error| error.to_string()))
        {
            Ok(response) => response,
            Err(error) => {
                self.set_error(&error);
                return;
            }
        };
        self.record_response("debug stdin", &response);
        self.status_message = format!("Buffered {} stdin byte(s).", response.buffered_bytes);
        self.error_message.clear();
    }

    fn refresh_memory(&mut self) {
        let start = match parse_u32_input(&self.memory_start_input) {
            Ok(value) => value,
            Err(error) => {
                self.set_error(&error);
                return;
            }
        };
        let length = match self.memory_length_input.trim().parse::<u32>() {
            Ok(value) if value > 0 => value,
            _ => {
                self.set_error("Memory length must be a positive decimal integer.");
                return;
            }
        };

        if self.session_id.is_none() {
            if let Err(error) = self.start_session_inner(false) {
                self.set_error(&error);
                return;
            }
        }
        let Some(session_id) = self.session_id.clone() else {
            return;
        };

        let request = DebugReadMemoryRequest {
            session_id,
            start,
            length,
        };
        self.record_request("debug read-memory", &request);
        let response = match self
            .mars_app
            .as_ref()
            .ok_or_else(|| "Mars backend is not available.".to_string())
            .and_then(|app| app.debug_read_memory(request).map_err(|error| error.to_string()))
        {
            Ok(response) => response,
            Err(error) => {
                self.set_error(&error);
                return;
            }
        };
        self.record_response("debug read-memory", &response);
        self.memory_window = Some(response.window);
        self.status_message = "Memory window refreshed.".to_string();
        self.error_message.clear();
    }

    fn refresh_outputs(&mut self) {
        let Some(session_id) = self.session_id.clone() else {
            return;
        };
        let request = DebugReadOutputRequest { session_id };
        self.record_request("debug read-output", &request);
        let response = match self
            .mars_app
            .as_ref()
            .ok_or_else(|| "Mars backend is not available.".to_string())
            .and_then(|app| app.debug_read_output(request).map_err(|error| error.to_string()))
        {
            Ok(response) => response,
            Err(error) => {
                self.set_error(&error);
                return;
            }
        };
        self.record_response("debug read-output", &response);
        self.stdout = response.stdout;
        self.stderr = response.stderr;
    }

    fn apply_run_response(&mut self, response: RunResponse) {
        self.exit_code = response.exit_code;
        self.stdout = response.stdout;
        self.stderr = response.stderr;
        self.stop_metadata = Some(response.stop.clone());
        self.apply_snapshot(response.snapshot);
        self.status_message = format!("Stopped with {:?}.", response.stop_reason);
        self.error_message.clear();
    }

    fn apply_tick_response(&mut self, response: RunResponse) {
        self.exit_code = response.exit_code;
        self.stdout = response.stdout;
        self.stderr = response.stderr;
        self.apply_snapshot(response.snapshot);

        match response.stop_reason {
            mars_protocol::StopReason::MaxSteps => {
                self.stop_metadata = Some(response.stop);
                self.status_message =
                    format!("Running at {}.", RUN_SPEED_OPTIONS[self.run_speed_index].1);
            }
            _ => {
                self.stop_auto_run();
                self.stop_metadata = Some(response.stop.clone());
                self.status_message = format!("Stopped with {:?}.", response.stop_reason);
            }
        }
        self.error_message.clear();
    }

    fn apply_snapshot(&mut self, snapshot: Option<ExecutionSnapshot>) {
        self.previous_registers = self
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.registers.clone())
            .unwrap_or_default();
        self.snapshot = snapshot;
    }

    fn collect_breakpoints(&self) -> Vec<BreakpointTarget> {
        let Some(file) = &self.current_file else {
            return Vec::new();
        };
        self.breakpoints
            .iter()
            .copied()
            .map(|line| BreakpointTarget::Source {
                file: file.clone(),
                line,
            })
            .collect()
    }

    fn current_line(&self) -> Option<u32> {
        let location = self.snapshot.as_ref()?.current_location.as_ref()?;
        let current_file = self.current_file.as_ref()?;
        same_path(&location.file, current_file).then_some(location.line)
    }

    fn delay_slot_source_line(&self) -> Option<u32> {
        let delay_slot = self.snapshot.as_ref()?.delay_slot.as_ref()?;
        let source = delay_slot.source.as_ref()?;
        let current_file = self.current_file.as_ref()?;
        same_path(&source.file, current_file).then_some(source.line)
    }

    fn current_location_text(&self) -> String {
        self.snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.current_location.as_ref())
            .map(|location| format!("{}:{} @ 0x{:08x}", location.file.display(), location.line, location.address))
            .unwrap_or_else(|| "No active source location".to_string())
    }

    fn focus_line(&self) -> Option<u32> {
        self.current_line()
            .or_else(|| self.current_search_line())
            .or_else(|| (!self.source_lines.is_empty()).then_some(1))
    }

    fn focus_line_text(&self) -> Option<&str> {
        let line = self.focus_line()? as usize;
        self.source_lines.get(line.saturating_sub(1)).map(String::as_str)
    }

    fn diagnostics_for_line(&self, line: u32) -> &[DiagnosticSummary] {
        self.diagnostics_by_line
            .get(&line)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    fn line_fill(
        &self,
        line: u32,
        is_current: bool,
        is_breakpoint: bool,
        is_search_hit: bool,
        is_delay_slot_source: bool,
    ) -> Color32 {
        if is_current {
            return Color32::from_rgb(255, 242, 204);
        }

        let diagnostics = self.diagnostics_for_line(line);
        if diagnostics
            .iter()
            .any(|diagnostic| matches!(diagnostic.severity, DiagnosticSeverity::Error))
        {
            return Color32::from_rgb(255, 232, 232);
        }
        if diagnostics
            .iter()
            .any(|diagnostic| matches!(diagnostic.severity, DiagnosticSeverity::Warning))
        {
            return Color32::from_rgb(255, 244, 220);
        }
        if is_breakpoint {
            return Color32::from_rgb(250, 230, 230);
        }
        if is_delay_slot_source {
            return Color32::from_rgb(226, 238, 250);
        }
        if is_search_hit {
            return Color32::from_rgb(230, 246, 224);
        }

        Color32::TRANSPARENT
    }

    fn syntax_job(&self, line: &str) -> LayoutJob {
        let mut job = LayoutJob::default();
        let default = TextFormat {
            font_id: FontId::monospace(14.0),
            color: Color32::from_rgb(53, 48, 40),
            ..Default::default()
        };
        let comment = TextFormat {
            font_id: FontId::monospace(14.0),
            color: Color32::from_rgb(107, 120, 98),
            italics: true,
            ..Default::default()
        };
        let directive = TextFormat {
            font_id: FontId::monospace(14.0),
            color: Color32::from_rgb(79, 92, 145),
            ..Default::default()
        };
        let register = TextFormat {
            font_id: FontId::monospace(14.0),
            color: Color32::from_rgb(154, 74, 37),
            ..Default::default()
        };
        let label = TextFormat {
            font_id: FontId::monospace(14.0),
            color: Color32::from_rgb(64, 104, 77),
            ..Default::default()
        };
        let number = TextFormat {
            font_id: FontId::monospace(14.0),
            color: Color32::from_rgb(116, 73, 140),
            ..Default::default()
        };
        let string = TextFormat {
            font_id: FontId::monospace(14.0),
            color: Color32::from_rgb(168, 92, 44),
            ..Default::default()
        };

        let comment_index = line.find('#').unwrap_or(line.len());
        let code = &line[..comment_index];
        let comment_part = &line[comment_index..];
        let chars: Vec<char> = code.chars().collect();
        let mut index = 0_usize;
        let mut label_colored = false;

        while index < chars.len() {
            let ch = chars[index];
            if ch.is_whitespace() {
                let start = index;
                while index < chars.len() && chars[index].is_whitespace() {
                    index += 1;
                }
                job.append(&code[start..index], 0.0, default.clone());
                continue;
            }

            if ch == '"' {
                let start = index;
                index += 1;
                while index < chars.len() {
                    if chars[index] == '"' && chars.get(index.saturating_sub(1)) != Some(&'\\') {
                        index += 1;
                        break;
                    }
                    index += 1;
                }
                job.append(&code[start..index.min(code.len())], 0.0, string.clone());
                continue;
            }

            let start = index;
            while index < chars.len()
                && !chars[index].is_whitespace()
                && chars[index] != '"'
            {
                index += 1;
            }
            let token = &code[start..index];
            let trimmed = token.trim_end_matches(',');

            let format = if !label_colored && trimmed.ends_with(':') {
                label_colored = true;
                label.clone()
            } else if trimmed.starts_with('.') {
                directive.clone()
            } else if looks_like_register(trimmed) {
                register.clone()
            } else if looks_like_number(trimmed) {
                number.clone()
            } else {
                default.clone()
            };
            job.append(token, 0.0, format);
        }

        if !comment_part.is_empty() {
            job.append(comment_part, 0.0, comment);
        }

        job
    }

    fn context_instruction(&self) -> Option<String> {
        let line = self.focus_line_text()?.trim();
        let code = line.split('#').next()?.trim();
        if code.is_empty() {
            return None;
        }
        let after_label = if let Some((_, rest)) = code.split_once(':') {
            rest.trim()
        } else {
            code
        };
        let token = after_label
            .split(|ch: char| ch.is_whitespace() || ch == ',')
            .find(|token| !token.is_empty())?;
        Some(token.to_ascii_lowercase())
    }

    fn context_registers(&self) -> Vec<String> {
        let Some(line) = self.focus_line_text() else {
            return Vec::new();
        };
        let mut registers = Vec::new();
        for token in line.split(|ch: char| ch.is_whitespace() || matches!(ch, ',' | '(' | ')' | ':')) {
            if token.is_empty() {
                continue;
            }
            if looks_like_register(token) {
                let normalized = token.trim_start_matches('$').to_ascii_lowercase();
                if !registers.iter().any(|entry| entry == &normalized) {
                    registers.push(normalized);
                }
            }
        }
        registers
    }

    fn set_error(&mut self, message: &str) {
        self.error_message = message.to_string();
    }

    fn record_request<T: serde::Serialize>(&mut self, title: &str, value: &T) {
        self.last_request_json = serde_json::to_string_pretty(value).unwrap_or_else(|error| {
            format!("{{\"serialization_error\":\"{error}\"}}")
        });
        self.events.insert(
            0,
            EventEntry {
                title: format!("Request: {title}"),
                json: self.last_request_json.clone(),
            },
        );
        self.events.truncate(40);
    }

    fn record_response<T: serde::Serialize>(&mut self, title: &str, value: &T) {
        self.last_response_json = serde_json::to_string_pretty(value).unwrap_or_else(|error| {
            format!("{{\"serialization_error\":\"{error}\"}}")
        });
        self.events.insert(
            0,
            EventEntry {
                title: format!("Response: {title}"),
                json: self.last_response_json.clone(),
            },
        );
        self.events.truncate(40);
    }

    fn update_auto_run(&mut self, ctx: &egui::Context) {
        if !self.auto_run {
            return;
        }

        let now = Instant::now();
        let next_tick = self.next_tick_at.unwrap_or(now);
        if now < next_tick {
            ctx.request_repaint_after(next_tick - now);
            return;
        }

        if let Err(error) = self.sync_breakpoints_to_session() {
            self.stop_auto_run();
            self.set_error(&error);
            return;
        }

        let Some(session_id) = self.session_id.clone() else {
            self.stop_auto_run();
            self.set_error("Auto-run lost its debug session.");
            return;
        };

        let request = DebugContinueRequest {
            session_id,
            max_steps: Some(1),
        };
        self.last_request_json = serde_json::to_string_pretty(&request)
            .unwrap_or_else(|error| format!("{{\"serialization_error\":\"{error}\"}}"));
        let response = match self
            .mars_app
            .as_ref()
            .ok_or_else(|| "Mars backend is not available.".to_string())
            .and_then(|app| app.debug_continue(request).map_err(|error| error.to_string()))
        {
            Ok(response) => response,
            Err(error) => {
                self.stop_auto_run();
                self.set_error(&error);
                return;
            }
        };
        self.last_response_json = serde_json::to_string_pretty(&response)
            .unwrap_or_else(|error| format!("{{\"serialization_error\":\"{error}\"}}"));
        self.apply_tick_response(response);

        if self.auto_run {
            self.next_tick_at = Some(Instant::now() + self.run_interval());
            ctx.request_repaint_after(self.run_interval());
        }
    }

    fn render_toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Source").strong());
            ui.add_sized(
                [420.0, 28.0],
                TextEdit::singleline(&mut self.file_input).hint_text("Path to .asm/.s file"),
            );
            if ui.button("Open...").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("MIPS Assembly", &["asm", "s"])
                    .set_directory(&self.workspace_root)
                    .pick_file()
                {
                    if let Err(error) = self.load_file(path) {
                        self.set_error(&error);
                    }
                }
            }
            if ui.button("Load").clicked() {
                self.maybe_load_from_input();
            }
            if ui.button("Reload").clicked() {
                if let Some(path) = self.current_file.clone() {
                    if let Err(error) = self.load_file(path) {
                        self.set_error(&error);
                    }
                }
            }

            ui.separator();
            ui.label(RichText::new("Example").strong());
            egui::ComboBox::from_id_salt("example-picker")
                .selected_text(
                    self.selected_example
                        .and_then(|index| self.example_files.get(index))
                        .and_then(|path| path.file_name().and_then(|name| name.to_str()))
                        .unwrap_or("<none>"),
                )
                .show_ui(ui, |ui| {
                    for (index, path) in self.example_files.iter().enumerate() {
                        let label = path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("<unknown>");
                        ui.selectable_value(&mut self.selected_example, Some(index), label);
                    }
                });
            if ui.button("Load Example").clicked() {
                self.load_selected_example();
            }

            ui.separator();

            if ui.button("Start").clicked() {
                self.start_session(false);
            }
            if ui.button("Run").clicked() {
                self.run();
            }
            if ui.button("Continue").clicked() {
                self.resume();
            }
            if ui.button("Step").clicked() {
                self.step();
            }
            if ui.button("Pause").clicked() {
                self.pause();
            }
            if ui.button("Stop").clicked() {
                self.stop_existing_session();
            }

            ui.separator();
            ui.label(RichText::new("Run speed").strong());
            egui::ComboBox::from_id_salt("run-speed")
                .selected_text(RUN_SPEED_OPTIONS[self.run_speed_index].1)
                .show_ui(ui, |ui| {
                    for (index, (_, label)) in RUN_SPEED_OPTIONS.iter().enumerate() {
                        ui.selectable_value(&mut self.run_speed_index, index, *label);
                    }
                });
            ui.checkbox(&mut self.delayed_branching, "Delayed branching");

            ui.separator();
            ui.label(RichText::new("Session").strong());
            ui.monospace(
                self.session_id
                    .clone()
                    .unwrap_or_else(|| "<none>".to_string()),
            );
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Search").strong());
            let changed = ui
                .add_sized(
                    [260.0, 28.0],
                    TextEdit::singleline(&mut self.search_query).hint_text("Find in current file"),
                )
                .changed();
            if changed {
                self.refresh_search_hits();
                self.search_hit_index = 0;
                self.pending_scroll_line = self.current_search_line();
            }
            if ui.button("Prev").clicked() {
                self.jump_to_previous_search_hit();
            }
            if ui.button("Next").clicked() {
                self.jump_to_next_search_hit();
            }
            let hit_text = if self.search_hits.is_empty() {
                "0 hits".to_string()
            } else {
                format!(
                    "{}/{}",
                    self.search_hit_index.saturating_add(1),
                    self.search_hits.len()
                )
            };
            ui.monospace(hit_text);
            if ui.button("Re-analyze").clicked() {
                if let Err(error) = self.refresh_analysis() {
                    self.set_error(&error);
                }
            }
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Stop").strong());
            if self.auto_run {
                ui.label(format!("Running @ {}", RUN_SPEED_OPTIONS[self.run_speed_index].1));
            } else {
                ui.label(
                    self.stop_metadata
                        .as_ref()
                        .map(|stop| format!("{:?}", stop.reason))
                        .unwrap_or_else(|| "Not started".to_string()),
                );
            }
            ui.separator();
            ui.label(RichText::new("Location").strong());
            ui.monospace(self.current_location_text());
            ui.separator();
            ui.label(RichText::new("Pipeline").strong());
            ui.label(if self.delayed_branching {
                "Delayed branching ON"
            } else {
                "Delayed branching OFF"
            });
            if let Some(exit_code) = self.exit_code {
                ui.separator();
                ui.label(RichText::new("Exit").strong());
                ui.monospace(exit_code.to_string());
            }
        });

        if let Some(error) = &self.startup_error {
            ui.colored_label(Color32::from_rgb(170, 32, 32), error);
        }
        if !self.error_message.is_empty() {
            ui.colored_label(Color32::from_rgb(180, 38, 38), &self.error_message);
        } else {
            ui.colored_label(Color32::from_rgb(43, 94, 61), &self.status_message);
        }
    }

    fn render_source_view(&mut self, ui: &mut Ui) {
        ui.heading("Source");
        ui.label(
            RichText::new("Click the gutter to toggle source breakpoints. Diagnostics are highlighted inline.")
                .small()
                .color(Color32::from_rgb(108, 94, 72)),
        );
        ui.add_space(8.0);

        let current_line = self.current_line();
        let delay_slot_source_line = self.delay_slot_source_line();
        let rendered_lines = self.source_lines.clone();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (index, line) in rendered_lines.iter().enumerate() {
                    let line_number = index as u32 + 1;
                    let is_breakpoint = self.breakpoints.contains(&line_number);
                    let is_current = current_line == Some(line_number);
                    let is_search_hit = self.search_hits.contains(&line_number);
                    let is_delay_slot_source = delay_slot_source_line == Some(line_number);
                    let diagnostics = self.diagnostics_for_line(line_number).to_vec();
                    let fill = self.line_fill(
                        line_number,
                        is_current,
                        is_breakpoint,
                        is_search_hit,
                        is_delay_slot_source,
                    );

                    let shown = egui::Frame::new()
                        .fill(fill)
                        .corner_radius(4.0)
                        .inner_margin(egui::Margin::symmetric(4, 2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let symbol = if is_breakpoint { "●" } else { "○" };
                                let symbol_color = if is_breakpoint {
                                    Color32::from_rgb(187, 42, 48)
                                } else {
                                    Color32::from_rgb(168, 151, 120)
                                };
                                let toggle = ui.add(
                                    egui::Label::new(
                                        RichText::new(symbol)
                                            .size(18.0)
                                            .color(symbol_color),
                                    )
                                    .sense(Sense::click()),
                                );
                                if toggle.clicked() {
                                    if is_breakpoint {
                                        self.breakpoints.remove(&line_number);
                                    } else {
                                        self.breakpoints.insert(line_number);
                                    }
                                    self.breakpoints_dirty = true;
                                }

                                let line_text = RichText::new(format!("{line_number:>4}"))
                                    .monospace()
                                    .color(Color32::from_rgb(110, 96, 78));
                                ui.label(line_text);

                                let marker = if diagnostics
                                    .iter()
                                    .any(|diagnostic| matches!(diagnostic.severity, DiagnosticSeverity::Error))
                                {
                                    RichText::new("!")
                                        .strong()
                                        .color(Color32::from_rgb(176, 33, 33))
                                } else if diagnostics.iter().any(|diagnostic| {
                                    matches!(diagnostic.severity, DiagnosticSeverity::Warning)
                                }) {
                                    RichText::new("!")
                                        .strong()
                                        .color(Color32::from_rgb(181, 122, 27))
                                } else {
                                    RichText::new(" ").color(Color32::TRANSPARENT)
                                };
                                ui.label(marker);

                                if is_delay_slot_source {
                                    ui.label(
                                        RichText::new("DS")
                                            .small()
                                            .strong()
                                            .color(Color32::from_rgb(52, 94, 148)),
                                    );
                                } else {
                                    ui.label(RichText::new(" ").color(Color32::TRANSPARENT));
                                }

                                ui.label(self.syntax_job(line));
                            });

                            if !diagnostics.is_empty() {
                                ui.add_space(2.0);
                                for diagnostic in diagnostics {
                                    let color = match diagnostic.severity {
                                        DiagnosticSeverity::Error => {
                                            Color32::from_rgb(176, 33, 33)
                                        }
                                        DiagnosticSeverity::Warning => {
                                            Color32::from_rgb(181, 122, 27)
                                        }
                                        DiagnosticSeverity::Note => {
                                            Color32::from_rgb(64, 104, 77)
                                        }
                                    };
                                    ui.horizontal_wrapped(|ui| {
                                        ui.add_space(54.0);
                                        ui.label(
                                            RichText::new(format!(
                                                "{:?}: {}",
                                                diagnostic.severity, diagnostic.message
                                            ))
                                            .small()
                                            .color(color),
                                        );
                                    });
                                }
                            }
                        });
                    if self.pending_scroll_line == Some(line_number) {
                        ui.scroll_to_rect(shown.response.rect, Some(egui::Align::Center));
                    }
                }
                if self.pending_scroll_line.is_some() {
                    self.pending_scroll_line = None;
                }
            });
    }

    fn render_register_panel(&mut self, ui: &mut Ui) {
        ui.heading("Sidebar");
        ui.label(
            RichText::new("Registers, breakpoints, symbols and diagnostics")
                .small()
                .color(Color32::from_rgb(108, 94, 72)),
        );
        ui.add_space(8.0);

        let registers = self
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.registers.clone())
            .unwrap_or_default();

        egui::CollapsingHeader::new("Core")
            .default_open(true)
            .show(ui, |ui| {
                for name in [
                    "zero", "at", "v0", "v1", "a0", "a1", "a2", "a3", "t0", "t1", "t2",
                    "t3", "t4", "t5", "t6", "t7", "s0", "s1", "s2", "s3", "s4", "s5", "s6",
                    "s7", "t8", "t9", "gp", "sp", "fp", "ra", "hi", "lo",
                ] {
                    self.render_register_row(ui, &registers, name);
                }
            });

        egui::CollapsingHeader::new("CP0 / MMIO")
            .default_open(true)
            .show(ui, |ui| {
                for name in [
                    "c0_vaddr",
                    "c0_status",
                    "c0_cause",
                    "c0_epc",
                    "mmio_rc",
                    "mmio_rd",
                    "mmio_tc",
                    "mmio_td",
                ] {
                    self.render_register_row(ui, &registers, name);
                }
            });

        egui::CollapsingHeader::new("Breakpoints")
            .default_open(true)
            .show(ui, |ui| {
                if self.breakpoints.is_empty() {
                    ui.label("No breakpoints.");
                } else {
                    for line in &self.breakpoints {
                        ui.monospace(format!("line {}", line));
                    }
                }
            });

        egui::CollapsingHeader::new("Symbols")
            .default_open(true)
            .show(ui, |ui| {
                if self.symbols.is_empty() {
                    ui.label("No symbols.");
                } else {
                    ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        for symbol in &self.symbols {
                            let address = symbol
                                .address
                                .map(|address| format!("0x{address:08x}"))
                                .unwrap_or_else(|| "<addr?>".to_string());
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&symbol.name).monospace().strong());
                                ui.label(
                                    RichText::new(format!("line {}", symbol.line))
                                        .small()
                                        .color(Color32::from_rgb(109, 96, 78)),
                                );
                                ui.monospace(address);
                            });
                        }
                    });
                }
            });

        egui::CollapsingHeader::new("Diagnostics")
            .default_open(true)
            .show(ui, |ui| {
                let diagnostics = self
                    .assemble_report
                    .as_ref()
                    .map(|report| report.diagnostics.as_slice())
                    .unwrap_or(&[]);
                if diagnostics.is_empty() {
                    ui.label("No diagnostics.");
                } else {
                    ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        for diagnostic in diagnostics {
                            let color = match diagnostic.severity {
                                DiagnosticSeverity::Error => Color32::from_rgb(176, 33, 33),
                                DiagnosticSeverity::Warning => Color32::from_rgb(181, 122, 27),
                                DiagnosticSeverity::Note => Color32::from_rgb(64, 104, 77),
                            };
                            let where_text = match (&diagnostic.file, diagnostic.line) {
                                (Some(file), Some(line)) => {
                                    format!("{}:{}", file.display(), line)
                                }
                                (Some(file), None) => file.display().to_string(),
                                _ => "<unknown>".to_string(),
                            };
                            ui.group(|ui| {
                                ui.label(
                                    RichText::new(format!("{:?}", diagnostic.severity))
                                        .small()
                                        .color(color)
                                        .strong(),
                                );
                                ui.label(
                                    RichText::new(where_text)
                                        .small()
                                        .color(Color32::from_rgb(108, 94, 72)),
                                );
                                ui.label(&diagnostic.message);
                            });
                        }
                    });
                }
            });

        egui::CollapsingHeader::new("Docs")
            .default_open(true)
            .show(ui, |ui| {
                if let Some(line) = self.focus_line() {
                    ui.label(
                        RichText::new(format!("Context line {}", line))
                            .small()
                            .color(Color32::from_rgb(108, 94, 72)),
                    );
                }
                if let Some(source) = self.focus_line_text() {
                    ui.label(RichText::new(source).monospace().small());
                }
                ui.add_space(6.0);

                if let Some(instruction) = self.context_instruction() {
                    ui.label(RichText::new("Instruction").strong());
                    let (title, body) = instruction_doc(&instruction);
                    ui.label(RichText::new(title).monospace().strong());
                    ui.label(body);
                    ui.add_space(6.0);
                }

                let registers = self.context_registers();
                if !registers.is_empty() {
                    ui.label(RichText::new("Registers").strong());
                    for register in registers {
                        let (title, body) = register_doc(&register);
                        ui.label(RichText::new(title).monospace().strong());
                        ui.label(body);
                        ui.add_space(4.0);
                    }
                }
            });
    }

    fn render_register_row(
        &self,
        ui: &mut Ui,
        registers: &BTreeMap<String, i64>,
        name: &str,
    ) {
        let value = registers.get(name).copied().unwrap_or_default();
        let changed = self.previous_registers.get(name).copied().unwrap_or(value) != value;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{name:>8}"))
                    .monospace()
                    .color(Color32::from_rgb(114, 98, 77)),
            );
            ui.label(
                RichText::new(format!("0x{:08x}", value as u32))
                    .monospace()
                    .color(if changed {
                        Color32::from_rgb(166, 68, 32)
                    } else {
                        Color32::from_rgb(58, 55, 48)
                    }),
            );
        });
    }

    fn render_bottom_panel(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            for (tab, label) in [
                (BottomTab::Console, "Console"),
                (BottomTab::Memory, "Memory"),
                (BottomTab::Inspector, "Inspector"),
            ] {
                let selected = self.selected_tab == tab;
                if ui.selectable_label(selected, label).clicked() {
                    self.selected_tab = tab;
                }
            }
        });
        ui.separator();

        match self.selected_tab {
            BottomTab::Console => self.render_console_tab(ui),
            BottomTab::Memory => self.render_memory_tab(ui),
            BottomTab::Inspector => self.render_inspector_tab(ui),
        }
    }

    fn render_console_tab(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("stdin").strong());
                ui.add_sized(
                    [260.0, 72.0],
                    TextEdit::multiline(&mut self.stdin_input)
                        .font(egui::TextStyle::Monospace)
                        .hint_text("Input buffer"),
                );
                ui.horizontal(|ui| {
                    if ui.button("Send stdin").clicked() {
                        self.send_stdin();
                    }
                    if ui.button("Refresh output").clicked() {
                        self.refresh_outputs();
                    }
                });

                ui.add_space(10.0);
                ui.label(RichText::new("Stop metadata").strong());
                if let Some(stop) = &self.stop_metadata {
                    ui.monospace(format!("reason: {:?}", stop.reason));
                    ui.monospace(format!("steps: {}", stop.steps_executed));
                    if let Some(message) = &stop.message {
                        ui.label(message);
                    }
                    if let Some(delay_slot) = &stop.delay_slot {
                        ui.monospace(format!(
                            "delay slot target: 0x{:08x}",
                            delay_slot.target_address
                        ));
                        if let Some(source) = &delay_slot.source {
                            ui.label(format!(
                                "delay slot source: {}:{}",
                                source.file.display(),
                                source.line
                            ));
                        }
                    }
                    if let Some(breakpoint) = &stop.breakpoint {
                        ui.monospace(format!("breakpoint: 0x{:08x}", breakpoint.address));
                    }
                    if let Some(exception) = &stop.exception {
                        ui.colored_label(Color32::from_rgb(170, 42, 42), &exception.message);
                    }
                } else {
                    ui.label("No stop metadata yet.");
                }
            });

            ui.separator();

            ui.vertical(|ui| {
                ui.label(RichText::new("stdout").strong());
                ui.add_sized(
                    [ui.available_width() * 0.48, 180.0],
                    TextEdit::multiline(&mut self.stdout)
                        .font(egui::TextStyle::Monospace)
                        .interactive(false),
                );
            });

            ui.separator();

            ui.vertical(|ui| {
                ui.label(RichText::new("stderr").strong());
                ui.add_sized(
                    [ui.available_width(), 180.0],
                    TextEdit::multiline(&mut self.stderr)
                        .font(egui::TextStyle::Monospace)
                        .interactive(false),
                );
            });
        });
    }

    fn render_memory_tab(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Start");
            ui.add_sized([120.0, 28.0], TextEdit::singleline(&mut self.memory_start_input));
            ui.label("Length");
            ui.add_sized([80.0, 28.0], TextEdit::singleline(&mut self.memory_length_input));
            if ui.button("Read").clicked() {
                self.refresh_memory();
            }
            if ui.button("PC").clicked() {
                if let Some(pc) = self.snapshot.as_ref().and_then(|snapshot| snapshot.pc) {
                    self.memory_start_input = format!("0x{pc:08x}");
                }
            }
            if ui.button("SP").clicked() {
                if let Some(sp) = self
                    .snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.registers.get("sp").copied())
                {
                    self.memory_start_input = format!("0x{:08x}", sp as u32);
                }
            }
            if ui.button("GP").clicked() {
                if let Some(gp) = self
                    .snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.registers.get("gp").copied())
                {
                    self.memory_start_input = format!("0x{:08x}", gp as u32);
                }
            }
            if ui.button("Handler").clicked() {
                self.memory_start_input = "0x80000180".to_string();
            }
            if ui.button("MMIO").clicked() {
                self.memory_start_input = "0xffff0000".to_string();
            }
        });

        ui.add_space(8.0);
        ScrollArea::vertical().show(ui, |ui| {
            if let Some(window) = &self.memory_window {
                for (row, chunk) in window.bytes.chunks(16).enumerate() {
                    let address = window.start.wrapping_add((row * 16) as u32);
                    let hex = chunk
                        .iter()
                        .map(|byte| format!("{byte:02x}"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    let ascii = chunk
                        .iter()
                        .map(|byte| {
                            if byte.is_ascii_graphic() || *byte == b' ' {
                                *byte as char
                            } else {
                                '.'
                            }
                        })
                        .collect::<String>();
                    ui.label(
                        RichText::new(format!("0x{address:08x}  {:<47}  {}", hex, ascii))
                            .monospace(),
                    );
                }
            } else {
                ui.label("Read a memory range to populate this panel.");
            }
        });
    }

    fn render_inspector_tab(&mut self, ui: &mut Ui) {
        ui.columns(2, |columns| {
            columns[0].label(RichText::new("Recent events").strong());
            ScrollArea::vertical()
                .max_height(240.0)
                .show(&mut columns[0], |ui| {
                    for event in &self.events {
                        ui.group(|ui| {
                            ui.label(RichText::new(&event.title).strong());
                            ui.add(
                                TextEdit::multiline(&mut event.json.clone())
                                    .font(egui::TextStyle::Monospace)
                                    .interactive(false)
                                    .desired_rows(5),
                            );
                        });
                    }
                });

            columns[1].label(RichText::new("Last request").strong());
            columns[1].add(
                TextEdit::multiline(&mut self.last_request_json)
                    .font(egui::TextStyle::Monospace)
                    .interactive(false)
                    .desired_rows(12),
            );
            columns[1].add_space(8.0);
            columns[1].label(RichText::new("Last response").strong());
            columns[1].add(
                TextEdit::multiline(&mut self.last_response_json)
                    .font(egui::TextStyle::Monospace)
                    .interactive(false)
                    .desired_rows(18),
            );
        });
    }
}

impl eframe::App for MarsIdeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update_auto_run(ctx);

        egui::TopBottomPanel::top("toolbar")
            .resizable(false)
            .show(ctx, |ui| self.render_toolbar(ui));

        egui::SidePanel::right("registers")
            .default_width(320.0)
            .resizable(true)
            .show(ctx, |ui| self.render_register_panel(ui));

        egui::TopBottomPanel::bottom("bottom")
            .default_height(290.0)
            .resizable(true)
            .show(ctx, |ui| self.render_bottom_panel(ui));

        egui::CentralPanel::default().show(ctx, |ui| self.render_source_view(ui));
    }
}

fn install_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::light();
    visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(247, 244, 236);
    visuals.panel_fill = Color32::from_rgb(250, 247, 240);
    visuals.window_fill = Color32::from_rgb(252, 250, 244);
    visuals.selection.bg_fill = Color32::from_rgb(203, 220, 189);
    visuals.hyperlink_color = Color32::from_rgb(42, 98, 61);
    visuals.widgets.active.bg_fill = Color32::from_rgb(213, 228, 196);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(234, 227, 205);
    ctx.set_visuals(visuals);
}

fn canonical_or_original(path: PathBuf) -> PathBuf {
    fs::canonicalize(&path).unwrap_or(path)
}

fn same_path(left: &Path, right: &Path) -> bool {
    canonical_or_original(left.to_path_buf()) == canonical_or_original(right.to_path_buf())
}

fn parse_u32_input(value: &str) -> Result<u32, String> {
    let trimmed = value.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u32::from_str_radix(hex, 16)
            .map_err(|_| format!("Invalid hexadecimal address: {value}"))
    } else {
        trimmed
            .parse::<u32>()
            .map_err(|_| format!("Invalid decimal address: {value}"))
    }
}

fn load_example_files(workspace_root: &Path) -> Vec<PathBuf> {
    let examples_dir = workspace_root.join("examples");
    let mut files = fs::read_dir(&examples_dir)
        .ok()
        .into_iter()
        .flat_map(|entries| entries.filter_map(Result::ok))
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "asm" | "s"))
        })
        .collect::<Vec<_>>();

    files.sort_by_key(|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.to_ascii_lowercase())
            .unwrap_or_default()
    });
    files
}

fn instruction_doc(name: &str) -> (&'static str, &'static str) {
    match name {
        "add" | "addu" => ("add / addu", "Adds two registers and writes the result to the destination register. `add` traps on signed overflow; `addu` wraps."),
        "addi" | "addiu" => ("addi / addiu", "Adds a 16-bit immediate to a register. `addi` traps on signed overflow; `addiu` wraps."),
        "sub" | "subu" => ("sub / subu", "Subtracts the second register from the first. `sub` traps on signed overflow; `subu` wraps."),
        "lw" => ("lw", "Loads a 32-bit word from memory. Address must be word aligned."),
        "sw" => ("sw", "Stores a 32-bit word to memory. Address must be word aligned."),
        "lb" | "lbu" => ("lb / lbu", "Loads a byte from memory. `lb` sign-extends; `lbu` zero-extends."),
        "lh" | "lhu" => ("lh / lhu", "Loads a halfword from memory. Address must be halfword aligned."),
        "sb" | "sh" => ("sb / sh", "Stores a byte or halfword to memory. `sh` requires halfword alignment."),
        "beq" | "bne" => ("beq / bne", "Compares two registers and branches relative to the current PC if the condition matches."),
        "j" | "jal" | "jr" | "jalr" => ("jump family", "Transfers control to a new address. `jal`/`jalr` also write the return address."),
        "syscall" => ("syscall", "Invokes the MARS syscall dispatcher. `$v0` selects the service, argument registers carry parameters."),
        "break" => ("break", "Raises a breakpoint exception. If an exception handler is installed at `0x80000180`, execution transfers there."),
        "mfc0" | "mtc0" => ("mfc0 / mtc0", "Moves values between general-purpose registers and CP0 registers such as `status`, `cause`, and `epc`."),
        "eret" => ("eret", "Returns from exception handling by clearing EXL and jumping to the address stored in CP0 EPC."),
        "li" => ("li", "Loads an immediate into a register. May expand to one or more real instructions depending on the value."),
        "la" => ("la", "Loads the address of a label into a register. Usually expands to `lui`/`ori`."),
        "nop" => ("nop", "No operation. Encoded as all-zero word."),
        _ if name.starts_with('.') => ("directive", "Assembler directive. Directives affect layout, data emission, or assembly state rather than executing at runtime."),
        _ => ("instruction", "No inline note yet for this token. The raw request/response inspector still shows the exact runtime state."),
    }
}

fn register_doc(name: &str) -> (&'static str, &'static str) {
    match name {
        "zero" => ("zero", "Hard-wired zero register. Writes are ignored."),
        "at" => ("at", "Assembler temporary. Pseudo-instruction expansion may use it."),
        "v0" | "v1" => ("v0 / v1", "Return value registers. `v0` is also used to select syscalls."),
        "a0" | "a1" | "a2" | "a3" => ("a0-a3", "Argument registers used for calls and syscalls."),
        "t0" | "t1" | "t2" | "t3" | "t4" | "t5" | "t6" | "t7" | "t8" | "t9" => ("t0-t9", "Caller-saved temporary registers."),
        "s0" | "s1" | "s2" | "s3" | "s4" | "s5" | "s6" | "s7" => ("s0-s7", "Callee-saved registers, often useful for long-lived state."),
        "gp" => ("gp", "Global pointer. MARS defaults it near the data segment to help compact addressing."),
        "sp" => ("sp", "Stack pointer. Grows downward from high memory."),
        "fp" => ("fp", "Frame pointer. Optional anchor for stack frames."),
        "ra" => ("ra", "Return address written by `jal`/`jalr`."),
        "hi" | "lo" => ("hi / lo", "Special registers used by multiply/divide and some extended arithmetic instructions."),
        "c0_vaddr" => ("c0_vaddr", "CP0 BadVAddr. Stores the faulting address for address exceptions."),
        "c0_status" => ("c0_status", "CP0 Status register. Includes EXL and interrupt mask bits."),
        "c0_cause" => ("c0_cause", "CP0 Cause register. Encodes exception reason and pending interrupt bits."),
        "c0_epc" => ("c0_epc", "CP0 EPC register. Holds the resume PC used by `eret`."),
        "mmio_rc" | "mmio_rd" | "mmio_tc" | "mmio_td" => ("MMIO register", "Keyboard/display simulator register in the `0xffff0000` MMIO range."),
        _ => ("register", "No inline note yet for this register."),
    }
}

fn looks_like_register(token: &str) -> bool {
    let trimmed = token.trim_matches(|ch: char| matches!(ch, ',' | '(' | ')' | ':'));
    let lower = trimmed.trim_start_matches('$').to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "zero"
            | "at"
            | "v0"
            | "v1"
            | "a0"
            | "a1"
            | "a2"
            | "a3"
            | "t0"
            | "t1"
            | "t2"
            | "t3"
            | "t4"
            | "t5"
            | "t6"
            | "t7"
            | "s0"
            | "s1"
            | "s2"
            | "s3"
            | "s4"
            | "s5"
            | "s6"
            | "s7"
            | "t8"
            | "t9"
            | "k0"
            | "k1"
            | "gp"
            | "sp"
            | "fp"
            | "ra"
    ) || lower.starts_with('f') && lower[1..].chars().all(|ch| ch.is_ascii_digit())
        || lower.chars().all(|ch| ch.is_ascii_digit())
}

fn looks_like_number(token: &str) -> bool {
    let trimmed = token.trim_matches(|ch: char| matches!(ch, ',' | '(' | ')' | ':'));
    trimmed.starts_with("0x")
        || trimmed.starts_with("0X")
        || trimmed.starts_with('-')
            && trimmed[1..].chars().all(|ch| ch.is_ascii_digit())
        || trimmed.starts_with('+')
            && trimmed[1..].chars().all(|ch| ch.is_ascii_digit())
        || trimmed.chars().all(|ch| ch.is_ascii_digit())
}
