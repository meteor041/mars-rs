use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use mars_protocol::{
    DiagnosticSeverity, DiagnosticSummary, EncodedStatementSummary, SourceLocation, StatementKind,
    StatementSummary,
};

use crate::error::MarsResult;
use crate::pseudo_ops::{PseudoOpSpec, PseudoOpTable};
use crate::source::{SourceLine, SourceProgram};
use crate::token::{Token, TokenKind, TokenLine};
use crate::tokenizer::Tokenizer;

pub(crate) const DEFAULT_TEXT_BASE: u32 = 0x0040_0000;
pub(crate) const DEFAULT_DATA_BASE: u32 = 0x1001_0000;
pub(crate) const DEFAULT_KERNEL_TEXT_BASE: u32 = 0x8000_0000;
pub(crate) const DEFAULT_KERNEL_DATA_BASE: u32 = 0x9000_0000;

#[derive(Debug, Clone, Default)]
pub struct Assembler {
    tokenizer: Tokenizer,
    compiled_pseudo_ops: HashMap<String, Vec<CompiledPseudoOp>>,
}

#[derive(Debug, Clone)]
struct CompiledPseudoOp {
    spec: PseudoOpSpec,
    syntax_tokens: Vec<Token>,
}

#[derive(Debug, Clone)]
pub(crate) struct LoadableProgram {
    pub report: AssemblyReport,
    pub image: ProgramImage,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ProgramImage {
    pub entry_pc: Option<u32>,
    pub bytes: BTreeMap<u32, u8>,
    pub symbols: BTreeMap<String, u32>,
    pub source_line_addresses: BTreeMap<(PathBuf, u32), u32>,
    pub address_locations: BTreeMap<u32, SourceLocation>,
}

impl Assembler {
    pub fn with_pseudo_ops(pseudo_ops: PseudoOpTable) -> Self {
        let tokenizer = Tokenizer;
        let compiled_pseudo_ops = compile_pseudo_op_specs(&tokenizer, &pseudo_ops);
        Self {
            tokenizer,
            compiled_pseudo_ops,
        }
    }

    pub fn assemble_path(&self, path: impl AsRef<Path>) -> MarsResult<AssemblyReport> {
        let source = SourceProgram::read_entry(path)?;
        Ok(self.assemble_loadable_source(source).report)
    }

    pub fn assemble_source(&self, source: SourceProgram) -> AssemblyReport {
        self.assemble_loadable_source(source).report
    }

    pub(crate) fn assemble_loadable_path(
        &self,
        path: impl AsRef<Path>,
    ) -> MarsResult<LoadableProgram> {
        let source = SourceProgram::read_entry(path)?;
        Ok(self.assemble_loadable_source(source))
    }

    pub(crate) fn assemble_loadable_source(&self, source: SourceProgram) -> LoadableProgram {
        let tokenized = self.tokenizer.tokenize_program(&source);
        let mut statements = tokenized
            .lines
            .iter()
            .map(parse_statement)
            .collect::<Vec<_>>();

        let mut diagnostics = tokenized.diagnostics.clone();
        let symbols = self.first_pass(&mut statements, &mut diagnostics);
        let encoded_statements = self.second_pass(&statements, &symbols, &mut diagnostics);
        let image = build_program_image(&statements, &symbols, &encoded_statements, &mut diagnostics);

        let report = AssemblyReport {
            source_lines: source.len(),
            token_lines: tokenized.lines.len(),
            token_count: tokenized.token_count(),
            statements: statements
                .into_iter()
                .map(|statement| statement.summary)
                .collect(),
            diagnostics,
            encoded_statements,
        };

        LoadableProgram { report, image }
    }

    fn first_pass(
        &self,
        statements: &mut [ParsedStatement],
        diagnostics: &mut Vec<DiagnosticSummary>,
    ) -> BTreeMap<String, u32> {
        let mut state = CursorState::default();
        let mut symbols = BTreeMap::new();

        for statement in statements {
            statement.section = state.section;

            if let Some(label) = &statement.summary.label {
                let address = state.current_address();
                if symbols.insert(label.clone(), address).is_some() {
                    diagnostics.push(error_at(
                        &statement.summary.file,
                        statement.summary.line,
                        format!("label \"{label}\" already defined"),
                    ));
                }
            }

            match statement.summary.kind {
                StatementKind::Directive => {
                    first_pass_directive(statement, &mut state, diagnostics);
                }
                StatementKind::Instruction => {
                    if !state.section.is_text() {
                        diagnostics.push(error_at(
                            &statement.summary.file,
                            statement.summary.line,
                            "instruction emitted outside text segment".to_string(),
                        ));
                    }
                    statement.address = Some(state.current_address());
                    let words = self.estimate_instruction_words(statement, &symbols);
                    state.advance(words * 4);
                }
                StatementKind::Unknown => diagnostics.push(error_at(
                    &statement.summary.file,
                    statement.summary.line,
                    "statement head could not yet be classified".to_string(),
                )),
                StatementKind::Empty | StatementKind::CommentOnly | StatementKind::LabelOnly => {}
            }
        }

        symbols
    }

    fn estimate_instruction_words(
        &self,
        statement: &ParsedStatement,
        symbols: &BTreeMap<String, u32>,
    ) -> u32 {
        if encode_basic_statement(statement, symbols).is_ok() {
            return 1;
        }

        if let Some(expansion) = self.expand_pseudo(statement, symbols) {
            return expansion.len() as u32;
        }

        1
    }

    fn second_pass(
        &self,
        statements: &[ParsedStatement],
        symbols: &BTreeMap<String, u32>,
        diagnostics: &mut Vec<DiagnosticSummary>,
    ) -> Vec<EncodedStatementSummary> {
        let mut encoded = Vec::new();

        for statement in statements {
            if statement.summary.kind != StatementKind::Instruction {
                continue;
            }

            let Some(address) = statement.address else {
                continue;
            };

            match self.encode_statement(statement, symbols) {
                Ok(words) if !words.is_empty() => encoded.push(EncodedStatementSummary {
                    file: statement.summary.file.clone(),
                    line: statement.summary.line,
                    address,
                    operator: statement.head.clone().unwrap_or_default(),
                    words,
                }),
                Ok(_) => {}
                Err(message) => diagnostics.push(error_at(
                    &statement.summary.file,
                    statement.summary.line,
                    message,
                )),
            }
        }

        encoded
    }

    fn encode_statement(
        &self,
        statement: &ParsedStatement,
        symbols: &BTreeMap<String, u32>,
    ) -> Result<Vec<u32>, String> {
        if let Ok(words) = self.encode_basic_statement(statement, symbols) {
            return Ok(words);
        }

        if let Some(expansion) = self.expand_pseudo(statement, symbols) {
            let mut words = Vec::new();
            for expanded in expansion {
                words.extend(self.encode_basic_statement(&expanded, symbols)?);
            }
            return Ok(words);
        }

        self.encode_basic_statement(statement, symbols)
    }

    fn encode_basic_statement(
        &self,
        statement: &ParsedStatement,
        symbols: &BTreeMap<String, u32>,
    ) -> Result<Vec<u32>, String> {
        encode_basic_statement(statement, symbols)
    }

    fn expand_pseudo(
        &self,
        statement: &ParsedStatement,
        symbols: &BTreeMap<String, u32>,
    ) -> Option<Vec<ParsedStatement>> {
        let compiled = self.matching_pseudo_spec(statement, symbols)?;
        let templates = select_pseudo_templates(&compiled.spec, statement, symbols);
        let context_tokens = statement_source_tokens(statement);

        let mut expanded = Vec::new();
        for (index, template) in templates.into_iter().enumerate() {
            let current_address = statement
                .address
                .map(|address| address.wrapping_add(index as u32 * 4))
                .unwrap_or(DEFAULT_TEXT_BASE);
            let expanded_line = substitute_template(
                &template,
                &context_tokens,
                statement,
                symbols,
                current_address,
            )?;
            let token_line = self.tokenize_virtual_line(
                &expanded_line,
                statement.summary.file.clone(),
                statement.summary.line,
            );
            let mut parsed = parse_statement(&token_line);
            parsed.section = statement.section;
            parsed.address = statement
                .address
                .map(|address| address.wrapping_add(index as u32 * 4));
            expanded.push(parsed);
        }
        Some(expanded)
    }

    fn matching_pseudo_spec(
        &self,
        statement: &ParsedStatement,
        symbols: &BTreeMap<String, u32>,
    ) -> Option<CompiledPseudoOp> {
        let operator = statement.head.as_deref()?;
        let source_tokens = statement_source_tokens(statement);

        self.compiled_pseudo_ops
            .get(&operator.to_ascii_lowercase())?
            .iter()
            .filter_map(|spec| {
                matches_pseudo_spec(spec, &source_tokens, symbols).then_some(spec.clone())
            })
            .next()
    }

    fn tokenize_virtual_line(&self, source: &str, file: PathBuf, line_number: u32) -> TokenLine {
        let line = SourceLine {
            file,
            line_number,
            text: source.to_string(),
        };
        let mut diagnostics = Vec::new();
        self.tokenizer.tokenize_line(&line, &mut diagnostics)
    }
}

fn build_program_image(
    statements: &[ParsedStatement],
    symbols: &BTreeMap<String, u32>,
    encoded_statements: &[EncodedStatementSummary],
    diagnostics: &mut Vec<DiagnosticSummary>,
) -> ProgramImage {
    let mut image = ProgramImage {
        entry_pc: encoded_statements.first().map(|statement| statement.address),
        bytes: BTreeMap::new(),
        symbols: symbols.clone(),
        source_line_addresses: BTreeMap::new(),
        address_locations: BTreeMap::new(),
    };

    for statement in encoded_statements {
        image
            .source_line_addresses
            .entry((statement.file.clone(), statement.line))
            .or_insert(statement.address);
        for (index, word) in statement.words.iter().enumerate() {
            let address = statement.address.wrapping_add(index as u32 * 4);
            image.address_locations.insert(
                address,
                SourceLocation {
                    file: statement.file.clone(),
                    line: statement.line,
                    address,
                },
            );
            write_bytes(&mut image.bytes, address, &word.to_le_bytes());
        }
    }

    for statement in statements {
        let Some(address) = statement.address else {
            continue;
        };
        let Some(head) = statement.head.as_deref() else {
            continue;
        };
        let bytes = match materialize_directive_bytes(statement, symbols, diagnostics) {
            Some(bytes) => bytes,
            None => continue,
        };
        if matches!(head, ".word" | ".half" | ".byte" | ".space" | ".ascii" | ".asciiz") {
            write_bytes(&mut image.bytes, address, &bytes);
        }
    }

    image
}

fn materialize_directive_bytes(
    statement: &ParsedStatement,
    symbols: &BTreeMap<String, u32>,
    diagnostics: &mut Vec<DiagnosticSummary>,
) -> Option<Vec<u8>> {
    let head = statement.head.as_deref()?;

    match head {
        ".word" => materialize_numeric_directive(statement, symbols, diagnostics, 4),
        ".half" => materialize_numeric_directive(statement, symbols, diagnostics, 2),
        ".byte" => materialize_numeric_directive(statement, symbols, diagnostics, 1),
        ".space" => {
            let Some(size) = statement
                .operands
                .first()
                .and_then(|token| parse_token_i32(token, symbols))
            else {
                return None;
            };
            if size < 0 {
                diagnostics.push(error_at(
                    &statement.summary.file,
                    statement.summary.line,
                    ".space does not accept negative sizes".to_string(),
                ));
                return Some(Vec::new());
            }
            Some(vec![0; size as usize])
        }
        ".ascii" => materialize_string_directive(statement, diagnostics, false),
        ".asciiz" => materialize_string_directive(statement, diagnostics, true),
        _ => None,
    }
}

fn materialize_numeric_directive(
    statement: &ParsedStatement,
    symbols: &BTreeMap<String, u32>,
    diagnostics: &mut Vec<DiagnosticSummary>,
    width: usize,
) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut saw_value = false;

    for token in &statement.operands {
        if matches!(token.kind, TokenKind::LeftParen | TokenKind::RightParen) {
            continue;
        }
        let Some(value) = parse_token_i32(token, symbols) else {
            diagnostics.push(error_at(
                &statement.summary.file,
                statement.summary.line,
                format!("data value {} could not be resolved", token.lexeme),
            ));
            return Some(bytes);
        };
        saw_value = true;
        let raw = value as u32;
        match width {
            1 => bytes.push(raw as u8),
            2 => bytes.extend((raw as u16).to_le_bytes()),
            4 => bytes.extend(raw.to_le_bytes()),
            _ => {}
        }
    }

    if saw_value {
        Some(bytes)
    } else {
        None
    }
}

fn materialize_string_directive(
    statement: &ParsedStatement,
    diagnostics: &mut Vec<DiagnosticSummary>,
    null_terminated: bool,
) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();

    for token in &statement.operands {
        if token.kind != TokenKind::QuotedString {
            diagnostics.push(error_at(
                &statement.summary.file,
                statement.summary.line,
                "string directive operands must be quoted strings".to_string(),
            ));
            return Some(bytes);
        }
        bytes.extend(decode_string_literal(&token.lexeme));
        if null_terminated {
            bytes.push(0);
        }
    }

    Some(bytes)
}

fn write_bytes(memory: &mut BTreeMap<u32, u8>, start: u32, bytes: &[u8]) {
    for (offset, byte) in bytes.iter().copied().enumerate() {
        memory.insert(start.wrapping_add(offset as u32), byte);
    }
}

#[derive(Debug, Clone)]
pub struct AssemblyReport {
    pub source_lines: usize,
    pub token_lines: usize,
    pub token_count: usize,
    pub statements: Vec<StatementSummary>,
    pub diagnostics: Vec<DiagnosticSummary>,
    pub encoded_statements: Vec<EncodedStatementSummary>,
}

impl AssemblyReport {
    pub fn parsed_statement_count(&self) -> usize {
        self.statements
            .iter()
            .filter(|statement| {
                matches!(
                    statement.kind,
                    StatementKind::Directive
                        | StatementKind::Instruction
                        | StatementKind::LabelOnly
                        | StatementKind::Unknown
                )
            })
            .count()
    }

    pub fn binary_statement_count(&self) -> usize {
        self.encoded_statements.iter().map(|item| item.words.len()).sum()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Text,
    Data,
    KernelText,
    KernelData,
}

impl Section {
    fn is_text(self) -> bool {
        matches!(self, Self::Text | Self::KernelText)
    }

    fn is_data(self) -> bool {
        matches!(self, Self::Data | Self::KernelData)
    }
}

#[derive(Debug, Clone)]
struct ParsedStatement {
    summary: StatementSummary,
    section: Section,
    address: Option<u32>,
    head: Option<String>,
    operands: Vec<Token>,
}

#[derive(Debug, Clone, Copy)]
struct CursorState {
    section: Section,
    text: u32,
    data: u32,
    kernel_text: u32,
    kernel_data: u32,
}

impl Default for CursorState {
    fn default() -> Self {
        Self {
            section: Section::Text,
            text: DEFAULT_TEXT_BASE,
            data: DEFAULT_DATA_BASE,
            kernel_text: DEFAULT_KERNEL_TEXT_BASE,
            kernel_data: DEFAULT_KERNEL_DATA_BASE,
        }
    }
}

impl CursorState {
    fn current_address(self) -> u32 {
        match self.section {
            Section::Text => self.text,
            Section::Data => self.data,
            Section::KernelText => self.kernel_text,
            Section::KernelData => self.kernel_data,
        }
    }

    fn section_base(self) -> u32 {
        match self.section {
            Section::Text => DEFAULT_TEXT_BASE,
            Section::Data => DEFAULT_DATA_BASE,
            Section::KernelText => DEFAULT_KERNEL_TEXT_BASE,
            Section::KernelData => DEFAULT_KERNEL_DATA_BASE,
        }
    }

    fn set_current_address(&mut self, value: u32) {
        match self.section {
            Section::Text => self.text = value,
            Section::Data => self.data = value,
            Section::KernelText => self.kernel_text = value,
            Section::KernelData => self.kernel_data = value,
        }
    }

    fn advance(&mut self, bytes: u32) {
        let next = self.current_address().wrapping_add(bytes);
        self.set_current_address(next);
    }
}

fn parse_statement(line: &TokenLine) -> ParsedStatement {
    let content_end = line
        .tokens
        .iter()
        .position(|token| token.kind == TokenKind::Comment)
        .unwrap_or(line.tokens.len());
    let content = &line.tokens[..content_end];

    let empty_summary = || StatementSummary {
        file: line.file.clone(),
        line: line.line_number,
        token_count: line.tokens.len(),
        kind: if line.tokens.iter().any(|token| token.kind == TokenKind::Comment) {
            StatementKind::CommentOnly
        } else {
            StatementKind::Empty
        },
        label: None,
        head: None,
    };

    if content.is_empty() {
        return ParsedStatement {
            summary: empty_summary(),
            section: Section::Text,
            address: None,
            head: None,
            operands: Vec::new(),
        };
    }

    let (label, head_index) = if content.len() >= 2
        && content[0].kind.is_identifier_like()
        && content[1].kind == TokenKind::Colon
    {
        (Some(content[0].lexeme.clone()), 2)
    } else {
        (None, 0)
    };

    let head_token = content.get(head_index).cloned();
    let head = head_token.as_ref().map(|token| token.lexeme.clone());
    let kind = match head_token.as_ref().map(|token| token.kind) {
        None if label.is_some() => StatementKind::LabelOnly,
        None => StatementKind::Empty,
        Some(TokenKind::Directive) => StatementKind::Directive,
        Some(TokenKind::Operator) => StatementKind::Instruction,
        Some(_) => StatementKind::Unknown,
    };

    ParsedStatement {
        summary: StatementSummary {
            file: line.file.clone(),
            line: line.line_number,
            token_count: line.tokens.len(),
            kind,
            label,
            head: head.clone(),
        },
        section: Section::Text,
        address: None,
        head,
        operands: content
            .get(head_index + 1..)
            .unwrap_or(&[])
            .to_vec(),
    }
}

fn first_pass_directive(
    statement: &mut ParsedStatement,
    state: &mut CursorState,
    diagnostics: &mut Vec<DiagnosticSummary>,
) {
    let Some(head) = statement.head.as_deref() else {
        return;
    };

    match head {
        ".text" => switch_section(statement, state, diagnostics, Section::Text),
        ".data" => switch_section(statement, state, diagnostics, Section::Data),
        ".ktext" => switch_section(statement, state, diagnostics, Section::KernelText),
        ".kdata" => switch_section(statement, state, diagnostics, Section::KernelData),
        ".word" => reserve_numeric_data(statement, state, diagnostics, 4),
        ".half" => reserve_numeric_data(statement, state, diagnostics, 2),
        ".byte" => reserve_numeric_data(statement, state, diagnostics, 1),
        ".space" => reserve_space(statement, state, diagnostics),
        ".ascii" => reserve_string_data(statement, state, diagnostics, false),
        ".asciiz" => reserve_string_data(statement, state, diagnostics, true),
        ".align" => apply_align(statement, state, diagnostics),
        ".balign" | ".balignl" => apply_balign(statement, state, diagnostics),
        ".org" => apply_org(statement, state, diagnostics),
        ".globl" | ".global" | ".extern" | ".set" | ".eqv" | ".include" | ".abicalls" | ".ent" | ".end" | ".frame" => {}
        _ => diagnostics.push(error_at(
            &statement.summary.file,
            statement.summary.line,
            format!("directive {head} is not implemented yet"),
        )),
    }
}

fn switch_section(
    statement: &mut ParsedStatement,
    state: &mut CursorState,
    diagnostics: &mut Vec<DiagnosticSummary>,
    section: Section,
) {
    state.section = section;
    statement.section = section;

    if let Some(address) = statement
        .operands
        .first()
        .and_then(|token| parse_token_i32(token, &BTreeMap::new()))
        .map(|value| value as u32)
    {
        state.set_current_address(address);
    } else if !statement.operands.is_empty() {
        diagnostics.push(error_at(
            &statement.summary.file,
            statement.summary.line,
            "section directive address must be an integer".to_string(),
        ));
    }
}

fn reserve_numeric_data(
    statement: &mut ParsedStatement,
    state: &mut CursorState,
    diagnostics: &mut Vec<DiagnosticSummary>,
    width: u32,
) {
    if !state.section.is_data() && !state.section.is_text() {
        diagnostics.push(error_at(
            &statement.summary.file,
            statement.summary.line,
            "numeric data directive used outside data segment".to_string(),
        ));
    }

    let values = statement
        .operands
        .iter()
        .filter(|token| !matches!(token.kind, TokenKind::LeftParen | TokenKind::RightParen))
        .count() as u32;
    if values == 0 {
        diagnostics.push(error_at(
            &statement.summary.file,
            statement.summary.line,
            "data directive requires at least one operand".to_string(),
        ));
        return;
    }

    statement.address = Some(state.current_address());
    state.advance(values * width);
}

fn reserve_space(
    statement: &mut ParsedStatement,
    state: &mut CursorState,
    diagnostics: &mut Vec<DiagnosticSummary>,
) {
    let Some(size) = statement
        .operands
        .first()
        .and_then(|token| parse_token_i32(token, &BTreeMap::new()))
    else {
        diagnostics.push(error_at(
            &statement.summary.file,
            statement.summary.line,
            ".space requires an integer operand".to_string(),
        ));
        return;
    };

    if size < 0 {
        diagnostics.push(error_at(
            &statement.summary.file,
            statement.summary.line,
            ".space does not accept negative sizes".to_string(),
        ));
        return;
    }

    statement.address = Some(state.current_address());
    state.advance(size as u32);
}

fn reserve_string_data(
    statement: &mut ParsedStatement,
    state: &mut CursorState,
    diagnostics: &mut Vec<DiagnosticSummary>,
    null_terminated: bool,
) {
    let mut total = 0_u32;

    for token in &statement.operands {
        if token.kind != TokenKind::QuotedString {
            diagnostics.push(error_at(
                &statement.summary.file,
                statement.summary.line,
                "string directive operands must be quoted strings".to_string(),
            ));
            return;
        }
        total = total.saturating_add(decode_string_literal(&token.lexeme).len() as u32);
        if null_terminated {
            total = total.saturating_add(1);
        }
    }

    statement.address = Some(state.current_address());
    state.advance(total);
}

fn apply_align(
    statement: &mut ParsedStatement,
    state: &mut CursorState,
    diagnostics: &mut Vec<DiagnosticSummary>,
) {
    let Some(alignment) = statement
        .operands
        .first()
        .and_then(|token| parse_token_i32(token, &BTreeMap::new()))
    else {
        diagnostics.push(error_at(
            &statement.summary.file,
            statement.summary.line,
            ".align requires an integer operand".to_string(),
        ));
        return;
    };

    if alignment <= 0 {
        return;
    }

    let boundary = 1_u32.checked_shl(alignment as u32).unwrap_or(1);
    let aligned = align_up(state.current_address(), boundary);
    state.set_current_address(aligned);
}

fn apply_balign(
    statement: &mut ParsedStatement,
    state: &mut CursorState,
    diagnostics: &mut Vec<DiagnosticSummary>,
) {
    let Some(boundary) = statement
        .operands
        .first()
        .and_then(|token| parse_token_i32(token, &BTreeMap::new()))
    else {
        diagnostics.push(error_at(
            &statement.summary.file,
            statement.summary.line,
            ".balign requires an integer operand".to_string(),
        ));
        return;
    };

    if boundary <= 1 {
        return;
    }

    state.set_current_address(align_up(state.current_address(), boundary as u32));
}

fn apply_org(
    statement: &mut ParsedStatement,
    state: &mut CursorState,
    diagnostics: &mut Vec<DiagnosticSummary>,
) {
    let Some(origin) = statement
        .operands
        .first()
        .and_then(|token| parse_token_i32(token, &BTreeMap::new()))
    else {
        diagnostics.push(error_at(
            &statement.summary.file,
            statement.summary.line,
            ".org requires an integer operand".to_string(),
        ));
        return;
    };

    if origin < 0 {
        diagnostics.push(error_at(
            &statement.summary.file,
            statement.summary.line,
            ".org does not accept negative addresses".to_string(),
        ));
        return;
    }

    let origin = origin as u32;
    let target = if origin < state.section_base() {
        state.section_base().wrapping_add(origin)
    } else {
        origin
    };
    state.set_current_address(target);
}

fn statement_source_tokens(statement: &ParsedStatement) -> Vec<Token> {
    let mut tokens = Vec::with_capacity(statement.operands.len() + 1);
    if let Some(head) = &statement.head {
        tokens.push(Token {
            kind: TokenKind::Operator,
            lexeme: head.clone(),
            span: source_span_for_statement(statement, head.len() as u32),
        });
    }
    tokens.extend(statement.operands.iter().cloned());
    tokens
}

fn source_span_for_statement(statement: &ParsedStatement, length: u32) -> crate::token::SourceSpan {
    crate::token::SourceSpan {
        file: statement.summary.file.clone(),
        line: statement.summary.line,
        column: 1,
        length,
    }
}

fn matches_pseudo_spec(
    compiled: &CompiledPseudoOp,
    source_tokens: &[Token],
    symbols: &BTreeMap<String, u32>,
) -> bool {
    if compiled.syntax_tokens.len() != source_tokens.len() {
        return false;
    }

    compiled
        .syntax_tokens
        .iter()
        .zip(source_tokens)
        .all(|(pattern, actual)| token_matches_pattern(pattern, actual, symbols))
}

fn compile_pseudo_op_specs(
    tokenizer: &Tokenizer,
    pseudo_ops: &PseudoOpTable,
) -> HashMap<String, Vec<CompiledPseudoOp>> {
    let mut compiled = HashMap::<String, Vec<CompiledPseudoOp>>::new();

    for spec in &pseudo_ops.entries {
        let token_line = tokenize_virtual_line(tokenizer, &spec.syntax, PathBuf::from("<pseudo-op>"), 0);
        compiled
            .entry(spec.operator.to_ascii_lowercase())
            .or_default()
            .push(CompiledPseudoOp {
                spec: spec.clone(),
                syntax_tokens: token_line.tokens,
            });
    }

    compiled
}

fn tokenize_virtual_line(
    tokenizer: &Tokenizer,
    source: &str,
    file: PathBuf,
    line_number: u32,
) -> TokenLine {
    let line = SourceLine {
        file,
        line_number,
        text: source.to_string(),
    };
    let mut diagnostics = Vec::new();
    tokenizer.tokenize_line(&line, &mut diagnostics)
}

fn token_matches_pattern(
    pattern: &Token,
    actual: &Token,
    symbols: &BTreeMap<String, u32>,
) -> bool {
    match pattern.kind {
        TokenKind::Operator => actual.kind == TokenKind::Operator && pattern.lexeme.eq_ignore_ascii_case(&actual.lexeme),
        TokenKind::RegisterName | TokenKind::RegisterNumber => {
            matches!(actual.kind, TokenKind::RegisterName | TokenKind::RegisterNumber)
        }
        TokenKind::FpRegisterName => actual.kind == TokenKind::FpRegisterName,
        TokenKind::Integer5 => actual.kind == TokenKind::Integer5,
        TokenKind::Integer16 => actual.kind == TokenKind::Integer16,
        TokenKind::Integer16U => matches!(actual.kind, TokenKind::Integer5 | TokenKind::Integer16U),
        TokenKind::Integer32 => matches!(
            actual.kind,
            TokenKind::Integer5 | TokenKind::Integer16 | TokenKind::Integer16U | TokenKind::Integer32
        ) || parse_token_i32(actual, symbols).is_some(),
        TokenKind::Identifier => actual.kind == TokenKind::Identifier,
        _ => pattern.kind == actual.kind && pattern.lexeme.eq_ignore_ascii_case(&actual.lexeme),
    }
}

fn select_pseudo_templates(
    spec: &PseudoOpSpec,
    statement: &ParsedStatement,
    symbols: &BTreeMap<String, u32>,
) -> Vec<String> {
    let templates = spec
        .templates
        .iter()
        .filter(|template| template.as_str() != "DBNOP")
        .cloned()
        .collect::<Vec<_>>();

    let Some(compact_index) = spec.templates.iter().position(|template| template == "COMPACT") else {
        return templates;
    };

    let compact_ok = should_use_compact_template(statement, symbols);
    if compact_ok {
        spec.templates[compact_index + 1..]
            .iter()
            .filter(|template| template.as_str() != "DBNOP")
            .cloned()
            .collect()
    } else {
        spec.templates[..compact_index]
            .iter()
            .filter(|template| template.as_str() != "DBNOP")
            .cloned()
            .collect()
    }
}

fn should_use_compact_template(
    statement: &ParsedStatement,
    symbols: &BTreeMap<String, u32>,
) -> bool {
    statement
        .operands
        .iter()
        .find_map(|token| match token.kind {
            TokenKind::Identifier => parse_token_i32(token, symbols),
            _ => None,
        })
        .is_some_and(|value| (-32_768..=32_767).contains(&value))
}

fn substitute_template(
    template: &str,
    context_tokens: &[Token],
    statement: &ParsedStatement,
    symbols: &BTreeMap<String, u32>,
    current_address: u32,
) -> Option<String> {
    let tokenizer = Tokenizer;
    let template_line = tokenizer.tokenize_line(
        &SourceLine {
            file: statement.summary.file.clone(),
            line_number: statement.summary.line,
            text: template.to_string(),
        },
        &mut Vec::new(),
    );

    let mut parts = Vec::new();
    for token in template_line.tokens {
        parts.push(substitute_template_token(
            &token.lexeme,
            context_tokens,
            symbols,
            current_address,
        )?);
    }
    Some(parts.join(" "))
}

fn substitute_template_token(
    template_token: &str,
    context_tokens: &[Token],
    symbols: &BTreeMap<String, u32>,
    current_address: u32,
) -> Option<String> {
    if let Some(index) = template_token.strip_prefix("RG").and_then(|value| value.parse::<usize>().ok()) {
        return context_tokens.get(index).map(|token| token.lexeme.clone());
    }

    if let Some(target) = resolve_broff_target(template_token, current_address) {
        return Some(target.to_string());
    }

    if let Some((index, add, unsigned)) = parse_indexed_placeholder(template_token, "VL") {
        let value = resolve_context_value(context_tokens, index, symbols)?.wrapping_add(add);
        return Some(if unsigned {
            low16_unsigned(value).to_string()
        } else {
            low16_signed(value).to_string()
        });
    }

    if let Some((index, add, _)) = parse_indexed_placeholder(template_token, "VHL") {
        let value = resolve_context_value(context_tokens, index, symbols)?.wrapping_add(add);
        return Some(high16_unsigned(value).to_string());
    }

    if let Some((index, add, _)) = parse_indexed_placeholder(template_token, "VH") {
        let value = resolve_context_value(context_tokens, index, symbols)?.wrapping_add(add);
        return Some(high16_adjusted(value).to_string());
    }

    if let Some((index, add, unsigned)) = parse_indexed_placeholder(template_token, "LL") {
        let value = resolve_context_value(context_tokens, index, symbols)?.wrapping_add(add);
        return Some(if unsigned {
            low16_unsigned(value).to_string()
        } else {
            low16_signed(value).to_string()
        });
    }

    if let Some((base, addend)) = resolve_label_plus_addend(context_tokens, symbols) {
        let combined = base.wrapping_add(addend);

        if template_token == "LLP" {
            return Some(low16_signed(combined).to_string());
        }
        if template_token == "LLPU" {
            return Some(low16_unsigned(combined).to_string());
        }
        if let Some(extra) = parse_constant_suffix(template_token, "LLPP") {
            return Some(low16_signed(combined.wrapping_add(extra)).to_string());
        }
        if template_token == "LHPA" {
            return Some(high16_adjusted(combined).to_string());
        }
        if template_token == "LHPN" {
            return Some(high16_unsigned(combined).to_string());
        }
        if let Some(extra) = parse_constant_suffix(template_token, "LHPAP") {
            return Some(high16_adjusted(combined.wrapping_add(extra)).to_string());
        }
    }

    if let Some((index, add, _)) = parse_indexed_placeholder(template_token, "LH") {
        let value = resolve_context_value(context_tokens, index, symbols)?.wrapping_add(add);
        return Some(high16_adjusted(value).to_string());
    }

    if template_token == "LHL" {
        let value = resolve_context_value(context_tokens, 2, symbols)?;
        return Some(high16_unsigned(value).to_string());
    }

    if template_token == "LAB" {
        return context_tokens.last().map(|token| token.lexeme.clone());
    }

    Some(template_token.to_string())
}

fn resolve_context_value(
    context_tokens: &[Token],
    index: usize,
    symbols: &BTreeMap<String, u32>,
) -> Option<i32> {
    context_tokens
        .get(index)
        .and_then(|token| parse_token_i32(token, symbols))
}

fn resolve_label_plus_addend(
    context_tokens: &[Token],
    symbols: &BTreeMap<String, u32>,
) -> Option<(i32, i32)> {
    let label = resolve_context_value(context_tokens, 2, symbols)?;
    let sign_token = context_tokens.get(3)?;
    let addend_token = context_tokens.get(4)?;
    let addend = parse_token_i32(addend_token, symbols)?;
    let signed_addend = match sign_token.kind {
        TokenKind::Plus => addend,
        TokenKind::Minus => -addend,
        _ => return None,
    };
    Some((label, signed_addend))
}

fn parse_indexed_placeholder(token: &str, prefix: &str) -> Option<(usize, i32, bool)> {
    let mut rest = token.strip_prefix(prefix)?;
    let unsigned = rest.ends_with('U');
    if unsigned {
        rest = &rest[..rest.len() - 1];
    }

    let (index_part, add_part) = if let Some((left, right)) = rest.split_once('P') {
        (left, Some(right))
    } else {
        (rest, None)
    };

    let index = index_part.parse::<usize>().ok()?;
    let add = match add_part {
        Some(part) => part.parse::<i32>().ok()?,
        None => 0,
    };
    Some((index, add, unsigned))
}

fn parse_constant_suffix(token: &str, prefix: &str) -> Option<i32> {
    token.strip_prefix(prefix)?.parse::<i32>().ok()
}

fn resolve_broff_target(token: &str, current_address: u32) -> Option<u32> {
    let digits = token.strip_prefix("BROFF")?;
    let words = digits.chars().next()?.to_digit(10)?;
    Some(current_address.wrapping_add(4 + words * 4))
}

fn low16_unsigned(value: i32) -> u32 {
    value as u32 & 0xffff
}

fn low16_signed(value: i32) -> i32 {
    ((value as u32 & 0xffff) as i16) as i32
}

fn high16_unsigned(value: i32) -> u32 {
    ((value as u32) >> 16) & 0xffff
}

fn high16_adjusted(value: i32) -> u32 {
    ((value as u32).wrapping_add(0x8000) >> 16) & 0xffff
}

fn encode_basic_statement(
    statement: &ParsedStatement,
    symbols: &BTreeMap<String, u32>,
) -> Result<Vec<u32>, String> {
    let operator = statement
        .head
        .as_deref()
        .ok_or_else(|| "missing operator".to_string())?;
    let address = statement.address.unwrap_or(DEFAULT_TEXT_BASE);

    match operator {
        "li" => {
            let (rt, imm) = parse_rt_imm(&statement.operands, symbols)?;
            if imm < 0 && (-32_768..=32_767).contains(&imm) {
                Ok(vec![encode_i_type(0x09, 0, rt, imm)])
            } else if (0..=65_535).contains(&imm) {
                Ok(vec![encode_i_type(0x0d, 0, rt, imm)])
            } else {
                Ok(vec![
                    encode_i_type(0x0f, 0, 1, high16_unsigned(imm) as i32),
                    encode_i_type(0x0d, 1, rt, low16_unsigned(imm) as i32),
                ])
            }
        }
        "addi" => {
            let (rt, rs, imm) = parse_rt_rs_imm_allow_self(&statement.operands, symbols)?;
            ensure_signed_16(imm, "addi immediate out of 16-bit signed range")?;
            Ok(vec![encode_i_type(0x08, rs, rt, imm)])
        }
        "addiu" => {
            let (rt, rs, imm) = parse_rt_rs_imm_allow_self(&statement.operands, symbols)?;
            ensure_signed_16(imm, "addiu immediate out of 16-bit signed range")?;
            Ok(vec![encode_i_type(0x09, rs, rt, imm)])
        }
        "andi" => {
            let (rt, rs, imm) = parse_rt_rs_imm_allow_self(&statement.operands, symbols)?;
            ensure_unsigned_16(imm, "andi immediate out of 16-bit unsigned range")?;
            Ok(vec![encode_i_type(0x0c, rs, rt, imm)])
        }
        "ori" => {
            let (rt, rs, imm) = parse_rt_rs_imm_allow_self(&statement.operands, symbols)?;
            ensure_unsigned_16(imm, "ori immediate out of 16-bit unsigned range")?;
            Ok(vec![encode_i_type(0x0d, rs, rt, imm)])
        }
        "xori" => {
            let (rt, rs, imm) = parse_rt_rs_imm_allow_self(&statement.operands, symbols)?;
            ensure_unsigned_16(imm, "xori immediate out of 16-bit unsigned range")?;
            Ok(vec![encode_i_type(0x0e, rs, rt, imm)])
        }
        "lui" => {
            let (rt, imm) = parse_rt_imm(&statement.operands, symbols)?;
            ensure_unsigned_16(imm, "lui immediate out of 16-bit range")?;
            Ok(vec![encode_i_type(0x0f, 0, rt, imm)])
        }
        "slti" => {
            let (rt, rs, imm) = parse_rt_rs_imm_allow_self(&statement.operands, symbols)?;
            ensure_16_field(imm, "slti immediate out of 16-bit range")?;
            Ok(vec![encode_i_type(0x0a, rs, rt, imm)])
        }
        "sltiu" => {
            let (rt, rs, imm) = parse_rt_rs_imm_allow_self(&statement.operands, symbols)?;
            ensure_16_field(imm, "sltiu immediate out of 16-bit range")?;
            Ok(vec![encode_i_type(0x0b, rs, rt, imm)])
        }
        "add" => {
            let (rd, rs, rt) = parse_rd_rs_rt(&statement.operands)?;
            Ok(vec![encode_r_type(rs, rt, rd, 0, 0x20)])
        }
        "addu" => {
            let (rd, rs, rt) = parse_rd_rs_rt(&statement.operands)?;
            Ok(vec![encode_r_type(rs, rt, rd, 0, 0x21)])
        }
        "sub" => {
            let (rd, rs, rt) = parse_rd_rs_rt(&statement.operands)?;
            Ok(vec![encode_r_type(rs, rt, rd, 0, 0x22)])
        }
        "subu" => {
            let (rd, rs, rt) = parse_rd_rs_rt(&statement.operands)?;
            Ok(vec![encode_r_type(rs, rt, rd, 0, 0x23)])
        }
        "and" => {
            let (rd, rs, rt) = parse_rd_rs_rt(&statement.operands)?;
            Ok(vec![encode_r_type(rs, rt, rd, 0, 0x24)])
        }
        "or" => {
            let (rd, rs, rt) = parse_rd_rs_rt(&statement.operands)?;
            Ok(vec![encode_r_type(rs, rt, rd, 0, 0x25)])
        }
        "xor" => {
            let (rd, rs, rt) = parse_rd_rs_rt(&statement.operands)?;
            Ok(vec![encode_r_type(rs, rt, rd, 0, 0x26)])
        }
        "nor" => {
            let (rd, rs, rt) = parse_rd_rs_rt(&statement.operands)?;
            Ok(vec![encode_r_type(rs, rt, rd, 0, 0x27)])
        }
        "slt" => {
            let (rd, rs, rt) = parse_rd_rs_rt(&statement.operands)?;
            Ok(vec![encode_r_type(rs, rt, rd, 0, 0x2a)])
        }
        "sltu" => {
            let (rd, rs, rt) = parse_rd_rs_rt(&statement.operands)?;
            Ok(vec![encode_r_type(rs, rt, rd, 0, 0x2b)])
        }
        "sll" => {
            let (rd, rt, shamt) = parse_rd_rt_shamt_allow_self(&statement.operands, symbols)?;
            Ok(vec![encode_r_type(0, rt, rd, shamt, 0x00)])
        }
        "sllv" => {
            let (rd, rs, rt) = parse_rd_rs_rt_variant(&statement.operands)?;
            Ok(vec![encode_r_type(rs, rt, rd, 0, 0x04)])
        }
        "srl" => {
            let (rd, rt, shamt) = parse_rd_rt_shamt_allow_self(&statement.operands, symbols)?;
            Ok(vec![encode_r_type(0, rt, rd, shamt, 0x02)])
        }
        "srlv" => {
            let (rd, rs, rt) = parse_rd_rs_rt_variant(&statement.operands)?;
            Ok(vec![encode_r_type(rs, rt, rd, 0, 0x06)])
        }
        "sra" => {
            let (rd, rt, shamt) = parse_rd_rt_shamt_allow_self(&statement.operands, symbols)?;
            Ok(vec![encode_r_type(0, rt, rd, shamt, 0x03)])
        }
        "srav" => {
            let (rd, rs, rt) = parse_rd_rs_rt_variant(&statement.operands)?;
            Ok(vec![encode_r_type(rs, rt, rd, 0, 0x07)])
        }
        "mfhi" => {
            let rd = parse_single_register_destination(&statement.operands, "mfhi expects one register")?;
            Ok(vec![encode_r_type(0, 0, rd, 0, 0x10)])
        }
        "mthi" => {
            let rs = parse_single_register_source(&statement.operands, "mthi expects one register")?;
            Ok(vec![encode_r_type(rs, 0, 0, 0, 0x11)])
        }
        "mflo" => {
            let rd = parse_single_register_destination(&statement.operands, "mflo expects one register")?;
            Ok(vec![encode_r_type(0, 0, rd, 0, 0x12)])
        }
        "mtlo" => {
            let rs = parse_single_register_source(&statement.operands, "mtlo expects one register")?;
            Ok(vec![encode_r_type(rs, 0, 0, 0, 0x13)])
        }
        "mult" => {
            let (rs, rt) = parse_two_register_sources(&statement.operands, "mult expects two registers")?;
            Ok(vec![encode_r_type(rs, rt, 0, 0, 0x18)])
        }
        "multu" => {
            let (rs, rt) = parse_two_register_sources(&statement.operands, "multu expects two registers")?;
            Ok(vec![encode_r_type(rs, rt, 0, 0, 0x19)])
        }
        "madd" => {
            let (rs, rt) = parse_two_register_sources(&statement.operands, "madd expects two registers")?;
            Ok(vec![encode_special2_type(rs, rt, 0, 0, 0x00)])
        }
        "maddu" => {
            let (rs, rt) = parse_two_register_sources(&statement.operands, "maddu expects two registers")?;
            Ok(vec![encode_special2_type(rs, rt, 0, 0, 0x01)])
        }
        "msub" => {
            let (rs, rt) = parse_two_register_sources(&statement.operands, "msub expects two registers")?;
            Ok(vec![encode_special2_type(rs, rt, 0, 0, 0x04)])
        }
        "msubu" => {
            let (rs, rt) = parse_two_register_sources(&statement.operands, "msubu expects two registers")?;
            Ok(vec![encode_special2_type(rs, rt, 0, 0, 0x05)])
        }
        "div" => {
            let (rs, rt) = parse_two_register_sources(&statement.operands, "div expects two registers")?;
            Ok(vec![encode_r_type(rs, rt, 0, 0, 0x1a)])
        }
        "divu" => {
            let (rs, rt) = parse_two_register_sources(&statement.operands, "divu expects two registers")?;
            Ok(vec![encode_r_type(rs, rt, 0, 0, 0x1b)])
        }
        "clz" => {
            let (rd, rs) = parse_two_register_operands_dest_source(&statement.operands, "clz expects rd, rs")?;
            Ok(vec![encode_special2_type(rs, 0, rd, 0, 0x20)])
        }
        "clo" => {
            let (rd, rs) = parse_two_register_operands_dest_source(&statement.operands, "clo expects rd, rs")?;
            Ok(vec![encode_special2_type(rs, 0, rd, 0, 0x21)])
        }
        "syscall" => Ok(vec![0x0000_000c]),
        "break" => {
            let code = match statement.operands.as_slice() {
                [] => 0_u32,
                [token] => {
                    let value = parse_token_i32(token, symbols)
                        .ok_or_else(|| "break code could not be resolved".to_string())?;
                    if !(0..=(1 << 20) - 1).contains(&value) {
                        return Err("break code out of 20-bit range".to_string());
                    }
                    value as u32
                }
                _ => return Err("break expects zero or one operand".to_string()),
            };
            Ok(vec![(code << 6) | 0x0000_000d])
        }
        "nop" => Ok(vec![0x0000_0000]),
        "beq" => {
            let (rs, rt, imm) = parse_branch_operands(&statement.operands, address, symbols)?;
            ensure_signed_16(imm, "beq branch offset out of range")?;
            Ok(vec![encode_i_type(0x04, rs, rt, imm)])
        }
        "bne" => {
            let (rs, rt, imm) = parse_branch_operands(&statement.operands, address, symbols)?;
            ensure_signed_16(imm, "bne branch offset out of range")?;
            Ok(vec![encode_i_type(0x05, rs, rt, imm)])
        }
        "blez" => {
            let (rs, imm) = parse_single_register_branch(&statement.operands, address, symbols)?;
            ensure_signed_16(imm, "blez branch offset out of range")?;
            Ok(vec![encode_i_type(0x06, rs, 0x00, imm)])
        }
        "bgtz" => {
            let (rs, imm) = parse_single_register_branch(&statement.operands, address, symbols)?;
            ensure_signed_16(imm, "bgtz branch offset out of range")?;
            Ok(vec![encode_i_type(0x07, rs, 0x00, imm)])
        }
        "j" => {
            let target = parse_jump_target(&statement.operands, symbols)?;
            Ok(vec![encode_j_type(0x02, target)])
        }
        "jal" => {
            let target = parse_jump_target(&statement.operands, symbols)?;
            Ok(vec![encode_j_type(0x03, target)])
        }
        "jr" => {
            let rs = parse_register(statement.operands.first().ok_or_else(|| "jr expects one register".to_string())?)?;
            Ok(vec![encode_r_type(rs, 0, 0, 0, 0x08)])
        }
        "jalr" => {
            let (rd, rs) = parse_jalr_operands(&statement.operands)?;
            Ok(vec![encode_r_type(rs, 0, rd, 0, 0x09)])
        }
        "rotr" => {
            let (rd, rt, shamt) = parse_rd_rt_shamt(&statement.operands, symbols)?;
            Ok(vec![encode_r_type(1, rt, rd, shamt, 0x02)])
        }
        "rotrv" => {
            let (rd, rs, rt) = parse_rd_rs_rt_variant(&statement.operands)?;
            Ok(vec![encode_r_type(rs, rt, rd, 1, 0x06)])
        }
        "mfc0" => {
            let (rt, rd) = parse_cop0_move_operands(&statement.operands, "mfc0 expects rt, rd")?;
            Ok(vec![encode_cop0_type(0x00, rt, rd)])
        }
        "mtc0" => {
            let (rt, rd) = parse_cop0_move_operands(&statement.operands, "mtc0 expects rt, rd")?;
            Ok(vec![encode_cop0_type(0x04, rt, rd)])
        }
        "mfc1" => {
            let (rt, fs) = parse_cop1_move_operands(&statement.operands, "mfc1 expects rt, fs")?;
            Ok(vec![encode_cop1_type(0x00, rt, fs)])
        }
        "mtc1" => {
            let (rt, fs) = parse_cop1_move_operands(&statement.operands, "mtc1 expects rt, fs")?;
            Ok(vec![encode_cop1_type(0x04, rt, fs)])
        }
        "add.s" => {
            let (fd, fs, ft) = parse_cop1_binary_operands(&statement.operands, "add.s expects fd, fs, ft")?;
            Ok(vec![encode_cop1_arith(0x10, ft, fs, fd, 0x00)])
        }
        "add.d" => {
            let (fd, fs, ft) = parse_cop1_binary_operands(&statement.operands, "add.d expects fd, fs, ft")?;
            Ok(vec![encode_cop1_arith(0x11, ft, fs, fd, 0x00)])
        }
        "sub.s" => {
            let (fd, fs, ft) = parse_cop1_binary_operands(&statement.operands, "sub.s expects fd, fs, ft")?;
            Ok(vec![encode_cop1_arith(0x10, ft, fs, fd, 0x01)])
        }
        "sub.d" => {
            let (fd, fs, ft) = parse_cop1_binary_operands(&statement.operands, "sub.d expects fd, fs, ft")?;
            Ok(vec![encode_cop1_arith(0x11, ft, fs, fd, 0x01)])
        }
        "mul.s" => {
            let (fd, fs, ft) = parse_cop1_binary_operands(&statement.operands, "mul.s expects fd, fs, ft")?;
            Ok(vec![encode_cop1_arith(0x10, ft, fs, fd, 0x02)])
        }
        "mul.d" => {
            let (fd, fs, ft) = parse_cop1_binary_operands(&statement.operands, "mul.d expects fd, fs, ft")?;
            Ok(vec![encode_cop1_arith(0x11, ft, fs, fd, 0x02)])
        }
        "div.s" => {
            let (fd, fs, ft) = parse_cop1_binary_operands(&statement.operands, "div.s expects fd, fs, ft")?;
            Ok(vec![encode_cop1_arith(0x10, ft, fs, fd, 0x03)])
        }
        "div.d" => {
            let (fd, fs, ft) = parse_cop1_binary_operands(&statement.operands, "div.d expects fd, fs, ft")?;
            Ok(vec![encode_cop1_arith(0x11, ft, fs, fd, 0x03)])
        }
        "sqrt.s" => {
            let (fd, fs) = parse_cop1_unary_operands(&statement.operands, "sqrt.s expects fd, fs")?;
            Ok(vec![encode_cop1_arith(0x10, 0, fs, fd, 0x04)])
        }
        "sqrt.d" => {
            let (fd, fs) = parse_cop1_unary_operands(&statement.operands, "sqrt.d expects fd, fs")?;
            Ok(vec![encode_cop1_arith(0x11, 0, fs, fd, 0x04)])
        }
        "mov.s" => {
            let (fd, fs) = parse_cop1_unary_operands(&statement.operands, "mov.s expects fd, fs")?;
            Ok(vec![encode_cop1_arith(0x10, 0, fs, fd, 0x06)])
        }
        "mov.d" => {
            let (fd, fs) = parse_cop1_unary_operands(&statement.operands, "mov.d expects fd, fs")?;
            Ok(vec![encode_cop1_arith(0x11, 0, fs, fd, 0x06)])
        }
        "neg.s" => {
            let (fd, fs) = parse_cop1_unary_operands(&statement.operands, "neg.s expects fd, fs")?;
            Ok(vec![encode_cop1_arith(0x10, 0, fs, fd, 0x07)])
        }
        "neg.d" => {
            let (fd, fs) = parse_cop1_unary_operands(&statement.operands, "neg.d expects fd, fs")?;
            Ok(vec![encode_cop1_arith(0x11, 0, fs, fd, 0x07)])
        }
        "lwc1" => {
            let (rt, base, imm) = parse_memory_operands(&statement.operands, symbols)?;
            ensure_16_field(imm, "lwc1 offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x31, base, rt, imm)])
        }
        "swc1" => {
            let (rt, base, imm) = parse_memory_operands(&statement.operands, symbols)?;
            ensure_16_field(imm, "swc1 offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x39, base, rt, imm)])
        }
        "ldc1" => {
            let (rt, base, imm) = parse_memory_operands(&statement.operands, symbols)?;
            ensure_16_field(imm, "ldc1 offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x35, base, rt, imm)])
        }
        "sdc1" => {
            let (rt, base, imm) = parse_memory_operands(&statement.operands, symbols)?;
            ensure_16_field(imm, "sdc1 offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x3d, base, rt, imm)])
        }
        "pref" => {
            let (hint, base, imm) = parse_pref_operands(&statement.operands, symbols)?;
            ensure_unsigned_16(hint as i32, "pref hint out of range")?;
            ensure_16_field(imm, "pref offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x33, base, hint, imm)])
        }
        "cache" => {
            let (op, base, imm) = parse_pref_operands(&statement.operands, symbols)?;
            ensure_unsigned_16(op as i32, "cache op out of range")?;
            ensure_16_field(imm, "cache offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x2f, base, op, imm)])
        }
        "lw" => {
            let (rt, base, imm) = parse_memory_operands(&statement.operands, symbols)?;
            ensure_16_field(imm, "lw offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x23, base, rt, imm)])
        }
        "sw" => {
            let (rt, base, imm) = parse_memory_operands(&statement.operands, symbols)?;
            ensure_16_field(imm, "sw offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x2b, base, rt, imm)])
        }
        "lb" => {
            let (rt, base, imm) = parse_memory_operands(&statement.operands, symbols)?;
            ensure_16_field(imm, "lb offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x20, base, rt, imm)])
        }
        "lbu" => {
            let (rt, base, imm) = parse_memory_operands(&statement.operands, symbols)?;
            ensure_16_field(imm, "lbu offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x24, base, rt, imm)])
        }
        "lh" => {
            let (rt, base, imm) = parse_memory_operands(&statement.operands, symbols)?;
            ensure_16_field(imm, "lh offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x21, base, rt, imm)])
        }
        "lhu" => {
            let (rt, base, imm) = parse_memory_operands(&statement.operands, symbols)?;
            ensure_16_field(imm, "lhu offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x25, base, rt, imm)])
        }
        "sb" => {
            let (rt, base, imm) = parse_memory_operands(&statement.operands, symbols)?;
            ensure_16_field(imm, "sb offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x28, base, rt, imm)])
        }
        "sh" => {
            let (rt, base, imm) = parse_memory_operands(&statement.operands, symbols)?;
            ensure_16_field(imm, "sh offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x29, base, rt, imm)])
        }
        "ll" => {
            let (rt, base, imm) = parse_memory_operands(&statement.operands, symbols)?;
            ensure_16_field(imm, "ll offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x30, base, rt, imm)])
        }
        "sc" => {
            let (rt, base, imm) = parse_memory_operands(&statement.operands, symbols)?;
            ensure_16_field(imm, "sc offset out of 16-bit range")?;
            Ok(vec![encode_i_type(0x38, base, rt, imm)])
        }
        "bgez" => {
            let (rs, imm) = parse_single_register_branch(&statement.operands, address, symbols)?;
            ensure_signed_16(imm, "bgez branch offset out of range")?;
            Ok(vec![encode_i_type(0x01, rs, 0x01, imm)])
        }
        "bltz" => {
            let (rs, imm) = parse_single_register_branch(&statement.operands, address, symbols)?;
            ensure_signed_16(imm, "bltz branch offset out of range")?;
            Ok(vec![encode_i_type(0x01, rs, 0x00, imm)])
        }
        "bltzal" => {
            let (rs, imm) = parse_single_register_branch(&statement.operands, address, symbols)?;
            ensure_signed_16(imm, "bltzal branch offset out of range")?;
            Ok(vec![encode_i_type(0x01, rs, 0x10, imm)])
        }
        "bgezal" => {
            let (rs, imm) = parse_single_register_branch(&statement.operands, address, symbols)?;
            ensure_signed_16(imm, "bgezal branch offset out of range")?;
            Ok(vec![encode_i_type(0x01, rs, 0x11, imm)])
        }
        "seb" => {
            let (rd, rt) = parse_two_register_operands_dest_source(&statement.operands, "seb expects rd, rt")?;
            Ok(vec![encode_special3_shift(rt, rd, 0x10, 0x20)])
        }
        "seh" => {
            let (rd, rt) = parse_two_register_operands_dest_source(&statement.operands, "seh expects rd, rt")?;
            Ok(vec![encode_special3_shift(rt, rd, 0x18, 0x20)])
        }
        "wsbh" => {
            let (rd, rt) = parse_two_register_operands_dest_source(&statement.operands, "wsbh expects rd, rt")?;
            Ok(vec![encode_special3_shift(rt, rd, 0x02, 0x20)])
        }
        "ext" => {
            let (rt, rs, pos, size) = parse_ext_ins_operands(&statement.operands, symbols, "ext expects rt, rs, pos, size")?;
            Ok(vec![encode_special3_ext(rs, rt, size.saturating_sub(1), pos, 0x00)])
        }
        "ins" => {
            let (rt, rs, pos, size) = parse_ext_ins_operands(&statement.operands, symbols, "ins expects rt, rs, pos, size")?;
            let msb = pos + size.saturating_sub(1);
            Ok(vec![encode_special3_ext(rs, rt, msb, pos, 0x04)])
        }
        "eret" => Ok(vec![0x4200_0018]),
        "tlbr" => Ok(vec![0x4200_0001]),
        "tlbp" => Ok(vec![0x4200_0008]),
        "tlbwi" => Ok(vec![0x4200_0002]),
        "tlbwr" => Ok(vec![0x4200_0006]),
        _ => Err(format!("instruction {operator} is not implemented yet")),
    }
}

fn parse_rd_rs_rt(operands: &[Token]) -> Result<(u8, u8, u8), String> {
    if operands.len() != 3 {
        return Err("expected exactly three register operands".to_string());
    }
    Ok((
        parse_register(&operands[0])?,
        parse_register(&operands[1])?,
        parse_register(&operands[2])?,
    ))
}

fn parse_rd_rs_rt_variant(operands: &[Token]) -> Result<(u8, u8, u8), String> {
    if operands.len() != 3 {
        return Err("expected exactly three register operands".to_string());
    }
    Ok((
        parse_register(&operands[0])?,
        parse_register(&operands[2])?,
        parse_register(&operands[1])?,
    ))
}

fn parse_single_register_destination(operands: &[Token], message: &str) -> Result<u8, String> {
    if operands.len() != 1 {
        return Err(message.to_string());
    }
    parse_register(&operands[0])
}

fn parse_single_register_source(operands: &[Token], message: &str) -> Result<u8, String> {
    if operands.len() != 1 {
        return Err(message.to_string());
    }
    parse_register(&operands[0])
}

fn parse_two_register_sources(operands: &[Token], message: &str) -> Result<(u8, u8), String> {
    if operands.len() != 2 {
        return Err(message.to_string());
    }
    Ok((parse_register(&operands[0])?, parse_register(&operands[1])?))
}

fn parse_two_register_operands_dest_source(
    operands: &[Token],
    message: &str,
) -> Result<(u8, u8), String> {
    if operands.len() != 2 {
        return Err(message.to_string());
    }
    Ok((parse_register(&operands[0])?, parse_register(&operands[1])?))
}

fn parse_rt_rs_imm_allow_self(
    operands: &[Token],
    symbols: &BTreeMap<String, u32>,
) -> Result<(u8, u8, i32), String> {
    match operands {
        [rt, rest @ ..] if rest.len() >= 2 && is_register_token(&rest[0]) => {
            let rt = parse_register(rt)?;
            let rs = parse_register(&rest[0])?;
            let imm = parse_expression_i32(&rest[1..], symbols)
                .ok_or_else(|| "immediate could not be resolved".to_string())?;
            Ok((rt, rs, imm))
        }
        [rt, imm @ ..] if !imm.is_empty() => {
            let rt = parse_register(rt)?;
            let imm = parse_expression_i32(imm, symbols)
                .ok_or_else(|| "immediate could not be resolved".to_string())?;
            Ok((rt, rt, imm))
        }
        _ => Err("expected register, register, immediate".to_string()),
    }
}

fn parse_rt_imm(operands: &[Token], symbols: &BTreeMap<String, u32>) -> Result<(u8, i32), String> {
    if operands.len() < 2 {
        return Err("expected register and immediate".to_string());
    }
    let rt = parse_register(&operands[0])?;
    let imm = parse_expression_i32(&operands[1..], symbols)
        .ok_or_else(|| "immediate could not be resolved".to_string())?;
    Ok((rt, imm))
}

fn parse_branch_operands(
    operands: &[Token],
    address: u32,
    symbols: &BTreeMap<String, u32>,
) -> Result<(u8, u8, i32), String> {
    if operands.len() < 3 {
        return Err("branch expects two registers and a label/immediate".to_string());
    }

    let rs = parse_register(&operands[0])?;
    let rt = parse_register(&operands[1])?;
    let target = parse_expression_i32(&operands[2..], symbols)
        .ok_or_else(|| "branch target could not be resolved".to_string())? as i64;
    let offset = ((target - (address as i64 + 4)) >> 2) as i32;
    Ok((rs, rt, offset))
}

fn parse_single_register_branch(
    operands: &[Token],
    address: u32,
    symbols: &BTreeMap<String, u32>,
) -> Result<(u8, i32), String> {
    if operands.len() < 2 {
        return Err("branch expects register and label/immediate".to_string());
    }

    let rs = parse_register(&operands[0])?;
    let target = parse_expression_i32(&operands[1..], symbols)
        .ok_or_else(|| "branch target could not be resolved".to_string())? as i64;
    let offset = ((target - (address as i64 + 4)) >> 2) as i32;
    Ok((rs, offset))
}

fn parse_jalr_operands(operands: &[Token]) -> Result<(u8, u8), String> {
    match operands.len() {
        1 => Ok((31, parse_register(&operands[0])?)),
        2 => Ok((parse_register(&operands[0])?, parse_register(&operands[1])?)),
        _ => Err("jalr expects one or two registers".to_string()),
    }
}

fn parse_pref_operands(
    operands: &[Token],
    symbols: &BTreeMap<String, u32>,
) -> Result<(u8, u8, i32), String> {
    let Some(open_index) = find_base_paren_index(operands) else {
        return Err("pref operands must look like hint, offset(base)".to_string());
    };
    if open_index + 3 != operands.len() || operands[open_index + 2].kind != TokenKind::RightParen {
        return Err("pref operands must look like hint, offset(base)".to_string());
    }

    let hint = parse_expression_i32(&operands[..1], symbols)
        .ok_or_else(|| "pref hint could not be resolved".to_string())?;
    if !(0..=31).contains(&hint) {
        return Err("pref hint out of range".to_string());
    }
    let imm = parse_expression_i32(&operands[1..open_index], symbols)
        .ok_or_else(|| "pref offset could not be resolved".to_string())?;
    let base = parse_register(&operands[open_index + 1])?;
    Ok((hint as u8, base, imm))
}

fn parse_cop0_move_operands(operands: &[Token], message: &str) -> Result<(u8, u8), String> {
    if operands.len() != 2 {
        return Err(message.to_string());
    }
    let rt = parse_register(&operands[0])?;
    let rd = parse_cop0_register(&operands[1])?;
    Ok((rt, rd))
}

fn parse_cop0_register(token: &Token) -> Result<u8, String> {
    if let Ok(number) = parse_register(token) {
        return Ok(number);
    }

    cop0_name_to_number(&token.lexeme)
        .ok_or_else(|| format!("expected coprocessor 0 register, got {}", token.lexeme))
}

fn parse_cop1_move_operands(operands: &[Token], message: &str) -> Result<(u8, u8), String> {
    if operands.len() != 2 {
        return Err(message.to_string());
    }
    let rt = parse_register(&operands[0])?;
    let fs = parse_cop1_register(&operands[1])?;
    Ok((rt, fs))
}

fn parse_cop1_register(token: &Token) -> Result<u8, String> {
    match token.kind {
        TokenKind::FpRegisterName => token
            .lexeme
            .trim_start_matches('$')
            .trim_start_matches('f')
            .parse::<u8>()
            .map_err(|_| format!("expected coprocessor 1 register, got {}", token.lexeme)),
        TokenKind::RegisterNumber => token
            .lexeme
            .strip_prefix('$')
            .ok_or_else(|| format!("expected coprocessor 1 register, got {}", token.lexeme))?
            .parse::<u8>()
            .map_err(|_| format!("expected coprocessor 1 register, got {}", token.lexeme)),
        _ => Err(format!("expected coprocessor 1 register, got {}", token.lexeme)),
    }
}

fn parse_cop1_binary_operands(
    operands: &[Token],
    message: &str,
) -> Result<(u8, u8, u8), String> {
    if operands.len() != 3 {
        return Err(message.to_string());
    }
    let fd = parse_cop1_register(&operands[0])?;
    let fs = parse_cop1_register(&operands[1])?;
    let ft = parse_cop1_register(&operands[2])?;
    Ok((fd, fs, ft))
}

fn parse_cop1_unary_operands(operands: &[Token], message: &str) -> Result<(u8, u8), String> {
    if operands.len() != 2 {
        return Err(message.to_string());
    }
    let fd = parse_cop1_register(&operands[0])?;
    let fs = parse_cop1_register(&operands[1])?;
    Ok((fd, fs))
}

fn parse_ext_ins_operands(
    operands: &[Token],
    symbols: &BTreeMap<String, u32>,
    message: &str,
) -> Result<(u8, u8, u8, u8), String> {
    if operands.len() != 4 {
        return Err(message.to_string());
    }
    let rt = parse_register(&operands[0])?;
    let rs = parse_register(&operands[1])?;
    let pos = parse_expression_i32(&operands[2..3], symbols)
        .ok_or_else(|| "bit position could not be resolved".to_string())?;
    let size = parse_expression_i32(&operands[3..4], symbols)
        .ok_or_else(|| "bit size could not be resolved".to_string())?;
    if !(0..=31).contains(&pos) || !(1..=32).contains(&size) {
        return Err("bit position/size out of range".to_string());
    }
    Ok((rt, rs, pos as u8, size as u8))
}

fn parse_rd_rt_shamt(
    operands: &[Token],
    symbols: &BTreeMap<String, u32>,
) -> Result<(u8, u8, u8), String> {
    if operands.len() != 3 {
        return Err("shift expects rd, rt, shamt".to_string());
    }

    let rd = parse_register(&operands[0])?;
    let rt = parse_register(&operands[1])?;
    let shamt = parse_expression_i32(&operands[2..], symbols)
        .ok_or_else(|| "shift amount could not be resolved".to_string())?;
    if !(0..=31).contains(&shamt) {
        return Err("shift amount must be between 0 and 31".to_string());
    }
    Ok((rd, rt, shamt as u8))
}

fn parse_rd_rt_shamt_allow_self(
    operands: &[Token],
    symbols: &BTreeMap<String, u32>,
) -> Result<(u8, u8, u8), String> {
    match operands {
        [rd, shamt @ ..] if !shamt.is_empty() && !is_register_token(&shamt[0]) => {
            let rd = parse_register(rd)?;
            let shamt = parse_expression_i32(shamt, symbols)
                .ok_or_else(|| "shift amount could not be resolved".to_string())?;
            if !(0..=31).contains(&shamt) {
                return Err("shift amount must be between 0 and 31".to_string());
            }
            Ok((rd, rd, shamt as u8))
        }
        _ => parse_rd_rt_shamt(operands, symbols),
    }
}

fn parse_jump_target(operands: &[Token], symbols: &BTreeMap<String, u32>) -> Result<u32, String> {
    let target = parse_expression_i32(
        operands
            .first()
            .map(|_| operands)
            .ok_or_else(|| "jump expects a target operand".to_string())?,
        symbols,
    )
    .ok_or_else(|| "jump target could not be resolved".to_string())?;
    Ok(target as u32)
}

fn parse_memory_operands(
    operands: &[Token],
    symbols: &BTreeMap<String, u32>,
) -> Result<(u8, u8, i32), String> {
    let Some(open_index) = find_base_paren_index(operands) else {
        return Err("memory operand must look like rt, offset(base)".to_string());
    };
    if open_index + 3 != operands.len() || operands[open_index + 2].kind != TokenKind::RightParen {
        return Err("memory operand must look like rt, offset(base)".to_string());
    }

    let rt = parse_register(&operands[0])?;
    let offset = parse_expression_i32(&operands[1..open_index], symbols)
        .ok_or_else(|| "memory offset could not be resolved".to_string())?;
    let base = parse_register(&operands[open_index + 1])?;
    Ok((rt, base, offset))
}

fn is_register_token(token: &Token) -> bool {
    matches!(token.kind, TokenKind::RegisterName | TokenKind::RegisterNumber)
}

fn find_base_paren_index(operands: &[Token]) -> Option<usize> {
    operands.iter().rposition(|token| token.kind == TokenKind::LeftParen)
}

fn parse_register(token: &Token) -> Result<u8, String> {
    match token.kind {
        TokenKind::RegisterNumber => token
            .lexeme
            .strip_prefix('$')
            .ok_or_else(|| format!("invalid register {}", token.lexeme))?
            .parse::<u8>()
            .map_err(|_| format!("invalid register {}", token.lexeme)),
        TokenKind::RegisterName => register_name_to_number(&token.lexeme)
            .ok_or_else(|| format!("invalid register {}", token.lexeme)),
        _ => Err(format!("expected register, got {}", token.lexeme)),
    }
}

fn parse_token_i32(token: &Token, symbols: &BTreeMap<String, u32>) -> Option<i32> {
    match token.kind {
        TokenKind::Integer5
        | TokenKind::Integer16
        | TokenKind::Integer16U
        | TokenKind::Integer32
        | TokenKind::Integer64 => parse_mips_i128(&token.lexeme).and_then(normalize_i128_to_i32),
        TokenKind::Identifier | TokenKind::Operator => symbols.get(&token.lexeme).copied().map(|value| value as i32),
        _ => None,
    }
}

fn parse_expression_i32(tokens: &[Token], symbols: &BTreeMap<String, u32>) -> Option<i32> {
    let (value, consumed) = parse_bitwise_or(tokens, symbols)?;
    if consumed != tokens.len() {
        return None;
    }
    normalize_i128_to_i32(value)
}

fn parse_bitwise_or(tokens: &[Token], symbols: &BTreeMap<String, u32>) -> Option<(i128, usize)> {
    let (mut value, mut consumed) = parse_bitwise_and(tokens, symbols)?;
    while matches!(tokens.get(consumed).map(|token| token.kind), Some(TokenKind::Pipe)) {
        let (rhs, rhs_consumed) = parse_bitwise_and(&tokens[consumed + 1..], symbols)?;
        value |= rhs;
        consumed += 1 + rhs_consumed;
    }
    Some((value, consumed))
}

fn parse_bitwise_and(tokens: &[Token], symbols: &BTreeMap<String, u32>) -> Option<(i128, usize)> {
    let (mut value, mut consumed) = parse_shift(tokens, symbols)?;
    while matches!(tokens.get(consumed).map(|token| token.kind), Some(TokenKind::Ampersand)) {
        let (rhs, rhs_consumed) = parse_shift(&tokens[consumed + 1..], symbols)?;
        value &= rhs;
        consumed += 1 + rhs_consumed;
    }
    Some((value, consumed))
}

fn parse_shift(tokens: &[Token], symbols: &BTreeMap<String, u32>) -> Option<(i128, usize)> {
    let (mut value, mut consumed) = parse_additive(tokens, symbols)?;
    loop {
        match tokens.get(consumed).map(|token| token.kind) {
            Some(TokenKind::ShiftLeft) => {
                let (rhs, rhs_consumed) = parse_additive(&tokens[consumed + 1..], symbols)?;
                value <<= rhs as u32;
                consumed += 1 + rhs_consumed;
            }
            Some(TokenKind::ShiftRight) => {
                let (rhs, rhs_consumed) = parse_additive(&tokens[consumed + 1..], symbols)?;
                value >>= rhs as u32;
                consumed += 1 + rhs_consumed;
            }
            _ => break,
        }
    }
    Some((value, consumed))
}

fn parse_additive(tokens: &[Token], symbols: &BTreeMap<String, u32>) -> Option<(i128, usize)> {
    let (mut value, mut consumed) = parse_multiplicative(tokens, symbols)?;
    loop {
        match tokens.get(consumed).map(|token| token.kind) {
            Some(TokenKind::Plus) => {
                let (rhs, rhs_consumed) = parse_multiplicative(&tokens[consumed + 1..], symbols)?;
                value += rhs;
                consumed += 1 + rhs_consumed;
            }
            Some(TokenKind::Minus) => {
                let (rhs, rhs_consumed) = parse_multiplicative(&tokens[consumed + 1..], symbols)?;
                value -= rhs;
                consumed += 1 + rhs_consumed;
            }
            _ => break,
        }
    }
    Some((value, consumed))
}

fn parse_multiplicative(tokens: &[Token], symbols: &BTreeMap<String, u32>) -> Option<(i128, usize)> {
    let (mut value, mut consumed) = parse_unary(tokens, symbols)?;
    while matches!(tokens.get(consumed).map(|token| token.kind), Some(TokenKind::Star)) {
        let (rhs, rhs_consumed) = parse_unary(&tokens[consumed + 1..], symbols)?;
        value *= rhs;
        consumed += 1 + rhs_consumed;
    }
    Some((value, consumed))
}

fn parse_unary(tokens: &[Token], symbols: &BTreeMap<String, u32>) -> Option<(i128, usize)> {
    match tokens.first()?.kind {
        TokenKind::Plus => {
            let (value, consumed) = parse_unary(&tokens[1..], symbols)?;
            Some((value, consumed + 1))
        }
        TokenKind::Minus => {
            let (value, consumed) = parse_unary(&tokens[1..], symbols)?;
            Some((-value, consumed + 1))
        }
        _ => parse_primary(tokens, symbols),
    }
}

fn parse_primary(tokens: &[Token], symbols: &BTreeMap<String, u32>) -> Option<(i128, usize)> {
    let token = tokens.first()?;
    match token.kind {
        TokenKind::LeftParen => {
            let (value, consumed) = parse_bitwise_or(&tokens[1..], symbols)?;
            if tokens.get(consumed + 1)?.kind != TokenKind::RightParen {
                return None;
            }
            Some((value, consumed + 2))
        }
        TokenKind::Integer5
        | TokenKind::Integer16
        | TokenKind::Integer16U
        | TokenKind::Integer32
        | TokenKind::Integer64 => Some((parse_mips_i128(&token.lexeme)?, 1)),
        TokenKind::Identifier | TokenKind::Operator => {
            Some((*symbols.get(&token.lexeme)? as i128, 1))
        }
        _ => None,
    }
}

fn parse_mips_i128(candidate: &str) -> Option<i128> {
    if candidate.is_empty() {
        return None;
    }

    let (sign, magnitude) = if let Some(rest) = candidate.strip_prefix('-') {
        (-1_i128, rest)
    } else if let Some(rest) = candidate.strip_prefix('+') {
        (1_i128, rest)
    } else {
        (1_i128, candidate)
    };

    if magnitude.is_empty() {
        return None;
    }

    if let Some(hex) = magnitude
        .strip_prefix("0x")
        .or_else(|| magnitude.strip_prefix("0X"))
    {
        let value = i128::from_str_radix(hex, 16).ok()?;
        return Some(sign * value);
    }

    if magnitude.len() > 1
        && magnitude.starts_with('0')
        && magnitude.chars().all(|ch| matches!(ch, '0'..='7'))
    {
        let value = i128::from_str_radix(magnitude, 8).ok()?;
        return Some(sign * value);
    }

    if magnitude.chars().all(|ch| ch.is_ascii_digit()) {
        let value = magnitude.parse::<i128>().ok()?;
        return Some(sign * value);
    }

    None
}

fn normalize_i128_to_i32(value: i128) -> Option<i32> {
    if (i32::MIN as i128..=i32::MAX as i128).contains(&value) {
        Some(value as i32)
    } else if (0..=u32::MAX as i128).contains(&value) {
        Some(value as u32 as i32)
    } else {
        None
    }
}

fn ensure_signed_16(value: i32, message: &str) -> Result<(), String> {
    if (-32_768..=32_767).contains(&value) {
        Ok(())
    } else {
        Err(message.to_string())
    }
}

fn ensure_unsigned_16(value: i32, message: &str) -> Result<(), String> {
    if (0..=65_535).contains(&value) {
        Ok(())
    } else {
        Err(message.to_string())
    }
}

fn ensure_16_field(value: i32, message: &str) -> Result<(), String> {
    if (-32_768..=65_535).contains(&value) {
        Ok(())
    } else {
        Err(message.to_string())
    }
}

fn register_name_to_number(name: &str) -> Option<u8> {
    Some(match name {
        "$zero" | "zero" => 0,
        "$at" | "at" => 1,
        "$v0" | "v0" => 2,
        "$v1" | "v1" => 3,
        "$a0" | "a0" => 4,
        "$a1" | "a1" => 5,
        "$a2" | "a2" => 6,
        "$a3" | "a3" => 7,
        "$t0" | "t0" => 8,
        "$t1" | "t1" => 9,
        "$t2" | "t2" => 10,
        "$t3" | "t3" => 11,
        "$t4" | "t4" => 12,
        "$t5" | "t5" => 13,
        "$t6" | "t6" => 14,
        "$t7" | "t7" => 15,
        "$s0" | "s0" => 16,
        "$s1" | "s1" => 17,
        "$s2" | "s2" => 18,
        "$s3" | "s3" => 19,
        "$s4" | "s4" => 20,
        "$s5" | "s5" => 21,
        "$s6" | "s6" => 22,
        "$s7" | "s7" => 23,
        "$t8" | "t8" => 24,
        "$t9" | "t9" => 25,
        "$k0" | "k0" => 26,
        "$k1" | "k1" => 27,
        "$gp" | "gp" => 28,
        "$sp" | "sp" => 29,
        "$fp" | "fp" => 30,
        "$ra" | "ra" => 31,
        _ => return None,
    })
}

fn encode_i_type(opcode: u8, rs: u8, rt: u8, imm: i32) -> u32 {
    ((opcode as u32) << 26)
        | ((rs as u32) << 21)
        | ((rt as u32) << 16)
        | (imm as u32 & 0xffff)
}

fn encode_r_type(rs: u8, rt: u8, rd: u8, shamt: u8, funct: u8) -> u32 {
    ((rs as u32) << 21)
        | ((rt as u32) << 16)
        | ((rd as u32) << 11)
        | ((shamt as u32) << 6)
        | funct as u32
}

fn encode_j_type(opcode: u8, target: u32) -> u32 {
    ((opcode as u32) << 26) | ((target >> 2) & 0x03ff_ffff)
}

fn encode_cop0_type(rs: u8, rt: u8, rd: u8) -> u32 {
    (0x10_u32 << 26) | ((rs as u32) << 21) | ((rt as u32) << 16) | ((rd as u32) << 11)
}

fn encode_cop1_type(rs: u8, rt: u8, fs: u8) -> u32 {
    (0x11_u32 << 26) | ((rs as u32) << 21) | ((rt as u32) << 16) | ((fs as u32) << 11)
}

fn encode_cop1_arith(fmt: u8, ft: u8, fs: u8, fd: u8, funct: u8) -> u32 {
    (0x11_u32 << 26)
        | ((fmt as u32) << 21)
        | ((ft as u32) << 16)
        | ((fs as u32) << 11)
        | ((fd as u32) << 6)
        | funct as u32
}

fn encode_special2_type(rs: u8, rt: u8, rd: u8, shamt: u8, funct: u8) -> u32 {
    (0x1c_u32 << 26)
        | ((rs as u32) << 21)
        | ((rt as u32) << 16)
        | ((rd as u32) << 11)
        | ((shamt as u32) << 6)
        | funct as u32
}

fn encode_special3_shift(rt: u8, rd: u8, shamt: u8, funct: u8) -> u32 {
    (0x1f_u32 << 26)
        | ((rt as u32) << 16)
        | ((rd as u32) << 11)
        | ((shamt as u32) << 6)
        | funct as u32
}

fn encode_special3_ext(rs: u8, rt: u8, rd: u8, shamt: u8, funct: u8) -> u32 {
    (0x1f_u32 << 26)
        | ((rs as u32) << 21)
        | ((rt as u32) << 16)
        | ((rd as u32) << 11)
        | ((shamt as u32) << 6)
        | funct as u32
}

fn decode_string_literal(literal: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    let Some(inner) = literal.strip_prefix('"').and_then(|value| value.strip_suffix('"')) else {
        return bytes;
    };

    let chars: Vec<char> = inner.chars().collect();
    let mut index = 0_usize;
    while index < chars.len() {
        let ch = chars[index];
        if ch != '\\' {
            bytes.extend(ch.to_string().as_bytes());
            index += 1;
            continue;
        }

        let Some(next) = chars.get(index + 1).copied() else {
            break;
        };
        match next {
            'n' => bytes.push(b'\n'),
            't' => bytes.push(b'\t'),
            'b' => bytes.push(8),
            'r' => bytes.push(b'\r'),
            'f' => bytes.push(12),
            '0' => bytes.push(0),
            '\\' => bytes.push(b'\\'),
            '"' => bytes.push(b'"'),
            '\'' => bytes.push(b'\''),
            '0'..='7' => {
                let mut octal = String::new();
                let mut lookahead = index + 1;
                while lookahead < chars.len() && octal.len() < 3 && matches!(chars[lookahead], '0'..='7') {
                    octal.push(chars[lookahead]);
                    lookahead += 1;
                }
                if let Ok(value) = u8::from_str_radix(&octal, 8) {
                    bytes.push(value);
                }
                index = lookahead;
                continue;
            }
            other => bytes.extend(other.to_string().as_bytes()),
        }
        index += 2;
    }

    bytes
}

fn cop0_name_to_number(name: &str) -> Option<u8> {
    Some(match name {
        "c0_index" => 0,
        "c0_random" => 1,
        "c0_entrylo0" => 2,
        "c0_entrylo1" => 3,
        "c0_conf" => 3,
        "c0_context" => 4,
        "c0_pagemask" => 5,
        "c0_wired" => 6,
        "c0_info" => 7,
        "c0_badvaddr" => 8,
        "c0_count" => 9,
        "c0_entryhi" => 10,
        "c0_compare" => 11,
        "c0_status" => 12,
        "c0_cause" => 13,
        "c0_epc" => 14,
        "c0_prid" => 15,
        "c0_config" => 16,
        "c0_lladdr" => 17,
        "c0_watchlo" => 18,
        "c0_watchhi" => 19,
        "c0_xcontext" => 20,
        "c0_framemask" => 21,
        "c0_diagnostic" => 22,
        "c0_debug" => 23,
        "c0_depc" => 24,
        "c0_performance" => 25,
        "c0_ecc" => 26,
        "c0_cacheerr" => 27,
        "c0_taglo" => 28,
        "c0_taghi" => 29,
        "c0_errorepc" => 30,
        "c0_desave" => 31,
        _ => return None,
    })
}

fn align_up(value: u32, boundary: u32) -> u32 {
    if boundary <= 1 {
        value
    } else {
        value.next_multiple_of(boundary)
    }
}

fn error_at(file: &PathBuf, line: u32, message: String) -> DiagnosticSummary {
    DiagnosticSummary {
        severity: DiagnosticSeverity::Error,
        message,
        file: Some(file.clone()),
        line: Some(line),
        column: None,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use crate::pseudo_ops::PseudoOpTable;
    use crate::source::{SourceLine, SourceProgram};

    use super::{Assembler, DEFAULT_DATA_BASE, DEFAULT_TEXT_BASE};

    fn program(lines: &[&str]) -> SourceProgram {
        SourceProgram {
            path: PathBuf::from("test.asm"),
            lines: lines
                .iter()
                .enumerate()
                .map(|(index, text)| SourceLine {
                    file: PathBuf::from("test.asm"),
                    line_number: index as u32 + 1,
                    text: (*text).to_string(),
                })
                .collect(),
        }
    }

    fn pseudo_table(lines: &[&str]) -> PseudoOpTable {
        PseudoOpTable::parse(&lines.join("\n"), PathBuf::from("PseudoOps.txt")).unwrap()
    }

    fn temp_test_dir(name: &str) -> PathBuf {
        let path = std::env::temp_dir()
            .join("mars_rust_assembler_tests")
            .join(name);
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn li_la_table() -> PseudoOpTable {
        pseudo_table(&[
            "li $t1,-100\taddiu RG1, $0, VL2\t# li signed",
            "li $t1,100\tori RG1, $0, VL2U\t# li unsigned",
            "li $t1,100000\tlui $1, VHL2\tori RG1, $1, VL2U\t# li wide",
            "la $t1,label\tlui $1, LHL\tori RG1, $1, LL2U\tCOMPACT\taddi RG1, $0, LL2\t# la label",
        ])
    }

    #[test]
    fn assembles_minimal_text_program() {
        let report = Assembler::with_pseudo_ops(li_la_table()).assemble_source(program(&[
            "main:",
            "addi $t0, $zero, 1",
            "li $v0, 10",
            "syscall",
        ]));

        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert_eq!(report.binary_statement_count(), 3);
        assert_eq!(report.encoded_statements[0].address, DEFAULT_TEXT_BASE);
        assert_eq!(report.encoded_statements[0].words, vec![0x2008_0001]);
        assert_eq!(report.encoded_statements[1].words, vec![0x3402_000a]);
        assert_eq!(report.encoded_statements[2].words, vec![0x0000_000c]);
    }

    #[test]
    fn resolves_labels_across_data_and_text_segments() {
        let report = Assembler::with_pseudo_ops(li_la_table()).assemble_source(program(&[
            ".data",
            "value: .word 1 2",
            ".text",
            "main:",
            "li $t0, value",
        ]));

        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert_eq!(report.binary_statement_count(), 2);
        assert_eq!(report.encoded_statements[0].address, DEFAULT_TEXT_BASE);
        assert_eq!(report.encoded_statements[0].words, vec![0x3c01_1001, 0x3428_0000]);
        assert_eq!(DEFAULT_DATA_BASE, 0x1001_0000);
    }

    #[test]
    fn encodes_backward_branch_offset() {
        let report = Assembler::default().assemble_source(program(&[
            "start:",
            "addi $t0, $zero, 1",
            "loop:",
            "bne $t0, $zero, loop",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 2);
        assert_eq!(report.encoded_statements[1].words, vec![0x1500_ffff]);
    }

    #[test]
    fn applies_org_relative_to_section_base() {
        let report = Assembler::default().assemble_source(program(&[
            "j target",
            "nop",
            ".org 0x20",
            "target: nop",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 3);
        assert_eq!(report.encoded_statements[0].address, DEFAULT_TEXT_BASE);
        assert_eq!(report.encoded_statements[0].words, vec![0x0810_0008]);
        assert_eq!(report.encoded_statements[2].address, DEFAULT_TEXT_BASE + 0x20);
    }

    #[test]
    fn allows_inline_word_data_in_text_segments() {
        let report = Assembler::default().assemble_source(program(&[
            ".text",
            ".word 0x12345678",
            "target: nop",
        ]));

        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert_eq!(report.binary_statement_count(), 1);
        assert_eq!(report.encoded_statements[0].address, DEFAULT_TEXT_BASE + 4);
    }

    #[test]
    fn applies_balign_and_encodes_cache() {
        let report = Assembler::default().assemble_source(program(&[
            ".text",
            "nop",
            ".balign 16",
            "cache 1, 4($sp)",
            ".balignl 8",
            "target: nop",
        ]));

        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert_eq!(report.binary_statement_count(), 3);
        assert_eq!(report.encoded_statements[0].address, DEFAULT_TEXT_BASE);
        assert_eq!(report.encoded_statements[1].address, DEFAULT_TEXT_BASE + 16);
        assert_eq!(report.encoded_statements[1].words, vec![0xBFA1_0004]);
        assert_eq!(report.encoded_statements[2].address, DEFAULT_TEXT_BASE + 24);
    }

    #[test]
    fn allows_two_operand_immediate_shorthand() {
        let report = Assembler::default().assemble_source(program(&[
            "addiu t0, 1",
            "ori t1, 7",
            "sltiu t2, 0xffff",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 3);
        assert_eq!(report.encoded_statements[0].words, vec![0x2508_0001]);
        assert_eq!(report.encoded_statements[1].words, vec![0x3529_0007]);
        assert_eq!(report.encoded_statements[2].words, vec![0x2d4a_ffff]);
    }

    #[test]
    fn evaluates_li_expression_immediates() {
        let report = Assembler::default().assemble_source(program(&[
            "li t0, 1<<13",
            "li t1, (0xbfcdf<<6)|2",
        ]));

        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert_eq!(report.binary_statement_count(), 3);
        assert_eq!(report.encoded_statements[0].words, vec![0x3408_2000]);
        assert_eq!(report.encoded_statements[1].words, vec![0x3c01_02ff, 0x3429_37c2]);
    }

    #[test]
    fn allows_two_operand_shift_shorthand() {
        let report = Assembler::default().assemble_source(program(&[
            "srl a0, 31",
            "sra t0, 8",
        ]));

        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert_eq!(report.binary_statement_count(), 2);
        assert_eq!(report.encoded_statements[0].words, vec![0x0004_27c2]);
        assert_eq!(report.encoded_statements[1].words, vec![0x0008_4203]);
    }

    #[test]
    fn encodes_break_instruction() {
        let report = Assembler::default().assemble_source(program(&[
            "break",
            "break 7",
        ]));

        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert_eq!(report.binary_statement_count(), 2);
        assert_eq!(report.encoded_statements[0].words, vec![0x0000_000d]);
        assert_eq!(report.encoded_statements[1].words, vec![0x0000_01cd]);
    }

    #[test]
    fn encodes_tlb_probe_and_read_instructions() {
        let report = Assembler::default().assemble_source(program(&[
            "tlbp",
            "tlbr",
        ]));

        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert_eq!(report.binary_statement_count(), 2);
        assert_eq!(report.encoded_statements[0].words, vec![0x4200_0008]);
        assert_eq!(report.encoded_statements[1].words, vec![0x4200_0001]);
    }

    #[test]
    fn expands_broff_templates_without_dbnop() {
        let assembler = Assembler::with_pseudo_ops(pseudo_table(&[
            "div $t1,$t2,$t3\tbne RG3, $0, BROFF12\tDBNOP\tbreak\tdiv RG2, RG3\tmflo RG1\t# div pseudo",
        ]));

        let report = assembler.assemble_source(program(&[
            "div $s0, $s1, $s2",
        ]));

        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert_eq!(report.binary_statement_count(), 4);
        assert_eq!(report.encoded_statements[0].words, vec![0x1640_0001, 0x0000_000d, 0x0232_001a, 0x0000_8012]);
    }

    #[test]
    fn assembles_project_entry_with_shared_sibling_includes() {
        let root = temp_test_dir("project-entry");
        let header = root.join("common.h");
        let start = root.join("start.S");
        let worker = root.join("n1_worker.S");
        let helper = root.join("n2_helper.S");

        fs::write(&header, "shared_error:\n  nop\n").unwrap();
        fs::write(&start, "jal worker\nnop\njal helper\nnop\n").unwrap();
        fs::write(
            &worker,
            "#include \"common.h\"\nworker:\n  beq $zero, $zero, shared_error\n  nop\n",
        )
        .unwrap();
        fs::write(
            &helper,
            "#include \"common.h\"\nhelper:\n  beq $zero, $zero, shared_error\n  nop\n",
        )
        .unwrap();

        let report = Assembler::default().assemble_path(&start).unwrap();

        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert!(report
            .encoded_statements
            .iter()
            .any(|statement| statement.file == worker));
        assert!(report
            .encoded_statements
            .iter()
            .any(|statement| statement.file == helper));
    }

    #[test]
    fn keeps_local_numeric_labels_scoped_per_project_file() {
        let root = temp_test_dir("project-local-labels");
        let start = root.join("start.S");
        let worker = root.join("n1_worker.S");
        let helper = root.join("n2_helper.S");

        fs::write(&start, "jal worker\nnop\njal helper\nnop\n").unwrap();
        fs::write(
            &worker,
            "worker:\n1: addiu $t0, $t0, 1\nbne $t0, $zero, 1b\nnop\njr $ra\nnop\n",
        )
        .unwrap();
        fs::write(
            &helper,
            "helper:\n1: addiu $t1, $t1, 1\nbne $t1, $zero, 1b\nnop\njr $ra\nnop\n",
        )
        .unwrap();

        let report = Assembler::default().assemble_path(&start).unwrap();

        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }

    #[test]
    fn assembles_la_and_logic_instructions() {
        let report = Assembler::with_pseudo_ops(li_la_table()).assemble_source(program(&[
            ".data",
            "value: .word 1",
            ".text",
            "la $t0, value",
            "andi $t1, $t0, 255",
            "sll $t2, $t1, 2",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 4);
        assert_eq!(report.encoded_statements[0].words, vec![0x3c01_1001, 0x3428_0000]);
        assert_eq!(report.encoded_statements[1].words, vec![0x3109_00ff]);
        assert_eq!(report.encoded_statements[2].words, vec![0x0009_5080]);
    }

    #[test]
    fn expands_common_pseudo_ops_from_table() {
        let assembler = Assembler::with_pseudo_ops(pseudo_table(&[
            "move $t1,$t2\taddu RG1, $0, RG2\t# move",
            "not $t1,$t2\tnor RG1, RG2, $0\t# not",
            "beqz $t1,label\tbeq RG1, $0, LAB\t# beqz",
            "bnez $t1,label\tbne RG1, $0, LAB\t# bnez",
            "b label\tbgez $0, LAB\t# b",
            "li $t1,-100\taddiu RG1, $0, VL2\t# li signed",
            "li $t1,100\tori RG1, $0, VL2U\t# li unsigned",
            "li $t1,100000\tlui $1, VHL2\tori RG1, $1, VL2U\t# li wide",
        ]));

        let report = assembler.assemble_source(program(&[
            "target:",
            "move $t0, $t1",
            "not $t2, $t3",
            "beqz $t0, target",
            "bnez $t2, target",
            "b target",
            "li $v0, 10",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 6);
        assert_eq!(report.encoded_statements[0].words, vec![0x0009_4021]);
        assert_eq!(report.encoded_statements[1].words, vec![0x0160_5027]);
        assert_eq!(report.encoded_statements[2].words, vec![0x1100_fffd]);
        assert_eq!(report.encoded_statements[3].words, vec![0x1540_fffc]);
        assert_eq!(report.encoded_statements[4].words, vec![0x0401_fffb]);
        assert_eq!(report.encoded_statements[5].words, vec![0x3402_000a]);
    }

    #[test]
    fn expands_branch_compare_and_memory_pseudo_ops() {
        let assembler = Assembler::with_pseudo_ops(pseudo_table(&[
            "bge $t1,$t2,label\tslt $1, RG1, RG2\tbeq $1, $0, LAB\t# bge",
            "blt $t1,$t2,label\tslt $1, RG1, RG2\tbne $1, $0, LAB\t# blt",
            "seq $t1,$t2,$t3\tsubu RG1, RG2, RG3\tori $1, $0, 1\tsltu RG1, RG1, $1\t# seq",
            "lw $t1,label\tlui $1, LH2\tlw RG1, LL2($1)\tCOMPACT\tlw RG1, LL2($0)\t# lw label",
            "sw $t1,label($t2)\tlui $1, LH2\taddu $1, $1, RG4\tsw RG1, LL2($1)\tCOMPACT\tsw RG1, LL2(RG4)\t# sw label(base)",
            "lb $t1,100000($t2)\tlui $1, VH2\taddu $1, $1, RG4\tlb RG1, VL2($1)\t# lb wide",
        ]));

        let report = assembler.assemble_source(program(&[
            ".data",
            "value: .word 1",
            ".text",
            "top:",
            "bge $t0, $t1, top",
            "blt $t0, $t1, top",
            "seq $s0, $s1, $s2",
            "lw $a0, value",
            "sw $a0, value($gp)",
            "lb $a1, 100000($gp)",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 15);
        assert_eq!(report.encoded_statements[0].words, vec![0x0109_082a, 0x1020_fffe]);
        assert_eq!(report.encoded_statements[1].words, vec![0x0109_082a, 0x1420_fffc]);
        assert_eq!(report.encoded_statements[2].words, vec![0x0232_8023, 0x3401_0001, 0x0201_802b]);
        assert_eq!(report.encoded_statements[3].words, vec![0x3c01_1001, 0x8c24_0000]);
        assert_eq!(report.encoded_statements[4].words, vec![0x3c01_1001, 0x003c_0821, 0xac24_0000]);
        assert_eq!(report.encoded_statements[5].words, vec![0x3c01_0002, 0x003c_0821, 0x8025_86a0]);
    }

    #[test]
    fn expands_label_plus_immediate_address_pseudo_ops() {
        let assembler = Assembler::with_pseudo_ops(pseudo_table(&[
            "la $t1,label+100000\tlui $1, LHPN\tori RG1, $1, LLPU\t# la label+imm",
            "lw $t1,label+100000\tlui $1, LHPA\tlw RG1, LLP($1)\t# lw label+imm",
            "sw $t1,label+100000($t2)\tlui $1, LHPA\taddu $1, $1, RG6\tsw RG1, LLP($1)\t# sw label+imm(base)",
            "lb $t1,label+100000\tlui $1, LHPA\tlb RG1, LLP($1)\t# lb label+imm",
        ]));

        let report = assembler.assemble_source(program(&[
            ".data",
            "value: .word 1",
            ".text",
            "la $a0, value+100000",
            "lw $a1, value+100000",
            "sw $a1, value+100000($gp)",
            "lb $a2, value+100000",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 9);
        assert_eq!(report.encoded_statements[0].words, vec![0x3c01_1002, 0x3424_86a0]);
        assert_eq!(report.encoded_statements[1].words, vec![0x3c01_1003, 0x8c25_86a0]);
        assert_eq!(report.encoded_statements[2].words, vec![0x3c01_1003, 0x003c_0821, 0xac25_86a0]);
        assert_eq!(report.encoded_statements[3].words, vec![0x3c01_1003, 0x8026_86a0]);
    }

    #[test]
    fn prefers_32_bit_immediate_templates_when_needed() {
        let assembler = Assembler::with_pseudo_ops(pseudo_table(&[
            "li $t1,-100\taddiu RG1, $0, VL2\t# li signed",
            "li $t1,100\tori RG1, $0, VL2U\t# li unsigned",
            "li $t1,100000\tlui $1, VHL2\tori RG1, $1, VL2U\t# li wide",
            "bgt $t1,100000,label\tlui $1, VHL2P1\tori $1, $1, VL2P1U\tslt $1, RG1, $1\tbeq $1, $0, LAB\t# bgt wide",
            "sne $t1,$t2,100000\tlui $1, VHL3\tori $1, $1, VL3U\tsubu RG1, RG2, $1\tsltu RG1, $0, RG1\t# sne wide",
        ]));

        let report = assembler.assemble_source(program(&[
            "top:",
            "li $v0, 100000",
            "bgt $t0, 100000, top",
            "sne $s0, $s1, 100000",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 10);
        assert_eq!(report.encoded_statements[0].words, vec![0x3c01_0001, 0x3422_86a0]);
        assert_eq!(report.encoded_statements[1].words, vec![0x3c01_0001, 0x3421_86a1, 0x0101_082a, 0x1020_fffb]);
        assert_eq!(report.encoded_statements[2].words, vec![0x3c01_0001, 0x3421_86a0, 0x0221_8023, 0x0010_802b]);
    }

    #[test]
    fn expands_more_label_base_load_store_variants() {
        let assembler = Assembler::with_pseudo_ops(pseudo_table(&[
            "lhu $t1,label($t2)\tlui $1, LH2\taddu $1, $1, RG4\tlhu RG1, LL2($1)\tCOMPACT\tlhu RG1, LL2(RG4)\t# lhu label(base)",
            "sb $t1,label($t2)\tlui $1, LH2\taddu $1, $1, RG4\tsb RG1, LL2($1)\tCOMPACT\tsb RG1, LL2(RG4)\t# sb label(base)",
            "sh $t1,label+100000($t2)\tlui $1, LHPA\taddu $1, $1, RG6\tsh RG1, LLP($1)\t# sh label+imm(base)",
        ]));

        let report = assembler.assemble_source(program(&[
            ".data",
            "value: .word 1",
            ".text",
            "lhu $a0, value($gp)",
            "sb $a0, value($gp)",
            "sh $a0, value+100000($gp)",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 9);
        assert_eq!(report.encoded_statements[0].words, vec![0x3c01_1001, 0x003c_0821, 0x9424_0000]);
        assert_eq!(report.encoded_statements[1].words, vec![0x3c01_1001, 0x003c_0821, 0xa024_0000]);
        assert_eq!(report.encoded_statements[2].words, vec![0x3c01_1003, 0x003c_0821, 0xa424_86a0]);
    }

    #[test]
    fn expands_macros_with_parameters_and_local_labels() {
        let report = Assembler::default().assemble_source(program(&[
            ".macro dec_loop %reg",
            "loop: addi %reg, %reg, -1",
            "bne %reg, $zero, loop",
            ".end_macro",
            "dec_loop $t0",
            "dec_loop $t1",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 4);
        assert_eq!(report.encoded_statements[0].words, vec![0x2108_ffff]);
        assert_eq!(report.encoded_statements[1].words, vec![0x1500_fffe]);
        assert_eq!(report.encoded_statements[2].words, vec![0x2129_ffff]);
        assert_eq!(report.encoded_statements[3].words, vec![0x1520_fffe]);
    }

    #[test]
    fn rejects_recursive_macro_expansion() {
        let report = Assembler::default().assemble_source(program(&[
            ".macro recurse %x",
            "recurse %x",
            ".end_macro",
            "recurse $t0",
        ]));

        assert!(report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("Recursive macro expansion")));
    }

    #[test]
    fn assembles_bare_register_names() {
        let report = Assembler::default().assemble_source(program(&[
            "addiu s0, zero, 1",
            "jr ra",
            "nop",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 3);
        assert_eq!(report.encoded_statements[0].words, vec![0x2410_0001]);
        assert_eq!(report.encoded_statements[1].words, vec![0x03e0_0008]);
        assert_eq!(report.encoded_statements[2].words, vec![0x0000_0000]);
    }

    #[test]
    fn assembles_local_numeric_labels() {
        let report = Assembler::default().assemble_source(program(&[
            "1: addi $t0, $zero, 1",
            "bne $t0, $zero, 1b",
            "beq $t0, $zero, 2f",
            "2: nop",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 4);
        assert_eq!(report.encoded_statements[1].words, vec![0x1500_fffe]);
        assert_eq!(report.encoded_statements[2].words, vec![0x1100_0000]);
    }

    #[test]
    fn expands_leaf_and_end_builtins() {
        let report = Assembler::default().assemble_source(program(&[
            "LEAF(test_func)",
            "addiu s0, zero, 1",
            "jr ra",
            "nop",
            "END(test_func)",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 3);
        assert_eq!(report.statements[0].label.as_deref(), Some("test_func"));
    }

    #[test]
    fn assembles_hilo_shiftv_and_branch_family_instructions() {
        let report = Assembler::default().assemble_source(program(&[
            "mult $t0, $t1",
            "multu $t0, $t1",
            "div $t0, $t1",
            "divu $t0, $t1",
            "mfhi $s0",
            "mflo $s1",
            "mthi $t0",
            "mtlo $t1",
            "sllv $t0, $t1, $t2",
            "srlv $t0, $t1, $t2",
            "srav $t0, $t1, $t2",
            "target:",
            "blez $t0, target",
            "bgtz $t0, target",
            "bltz $t0, target",
            "bgezal $t0, target",
            "bltzal $t0, target",
            "jalr $t1, $t0",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 17);
        assert_eq!(report.encoded_statements[0].words, vec![0x0109_0018]);
        assert_eq!(report.encoded_statements[1].words, vec![0x0109_0019]);
        assert_eq!(report.encoded_statements[2].words, vec![0x0109_001a]);
        assert_eq!(report.encoded_statements[3].words, vec![0x0109_001b]);
        assert_eq!(report.encoded_statements[4].words, vec![0x0000_8010]);
        assert_eq!(report.encoded_statements[5].words, vec![0x0000_8812]);
        assert_eq!(report.encoded_statements[6].words, vec![0x0100_0011]);
        assert_eq!(report.encoded_statements[7].words, vec![0x0120_0013]);
        assert_eq!(report.encoded_statements[8].words, vec![0x0149_4004]);
        assert_eq!(report.encoded_statements[9].words, vec![0x0149_4006]);
        assert_eq!(report.encoded_statements[10].words, vec![0x0149_4007]);
        assert_eq!(report.encoded_statements[11].words, vec![0x1900_ffff]);
        assert_eq!(report.encoded_statements[12].words, vec![0x1d00_fffe]);
        assert_eq!(report.encoded_statements[13].words, vec![0x0500_fffd]);
        assert_eq!(report.encoded_statements[14].words, vec![0x0511_fffc]);
        assert_eq!(report.encoded_statements[15].words, vec![0x0510_fffb]);
        assert_eq!(report.encoded_statements[16].words, vec![0x0100_4809]);
    }

    #[test]
    fn assembles_cop0_and_ll_sc_instructions() {
        let report = Assembler::default().assemble_source(program(&[
            "mfc0 $t0, $12",
            "mtc0 $t1, c0_epc",
            "ll $t0, 4($sp)",
            "sc $t1, -8($gp)",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 4);
        assert_eq!(report.encoded_statements[0].words, vec![0x4008_6000]);
        assert_eq!(report.encoded_statements[1].words, vec![0x4089_7000]);
        assert_eq!(report.encoded_statements[2].words, vec![0xC3A8_0004]);
        assert_eq!(report.encoded_statements[3].words, vec![0xE389_FFF8]);
    }

    #[test]
    fn assembles_mfc1_and_mtc1() {
        let report = Assembler::default().assemble_source(program(&[
            "mtc1 $t0, $1",
            "mfc1 $v0, $1",
            "mtc1 t1, $f2",
            "mfc1 v1, $f2",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 4);
        assert_eq!(report.encoded_statements[0].words, vec![0x4488_0800]);
        assert_eq!(report.encoded_statements[1].words, vec![0x4402_0800]);
        assert_eq!(report.encoded_statements[2].words, vec![0x4489_1000]);
        assert_eq!(report.encoded_statements[3].words, vec![0x4403_1000]);
    }

    #[test]
    fn assembles_basic_cop1_arithmetic_instructions() {
        let report = Assembler::default().assemble_source(program(&[
            "add.s $f4, $f0, $f2",
            "add.d $f6, $f8, $f10",
            "sqrt.s $f2, $f0",
            "mov.d $f8, $f6",
            "neg.s $f4, $f2",
        ]));

        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert_eq!(report.binary_statement_count(), 5);
        assert_eq!(report.encoded_statements[0].words, vec![0x4602_0100]);
        assert_eq!(report.encoded_statements[1].words, vec![0x462A_4180]);
        assert_eq!(report.encoded_statements[2].words, vec![0x4600_0084]);
        assert_eq!(report.encoded_statements[3].words, vec![0x4620_3206]);
        assert_eq!(report.encoded_statements[4].words, vec![0x4600_1107]);
    }

    #[test]
    fn assembles_special2_special3_and_pref_instructions() {
        let report = Assembler::default().assemble_source(program(&[
            "madd $t0, $t1",
            "maddu $t0, $t1",
            "msub $t0, $t1",
            "msubu $t0, $t1",
            "clz $t0, $t1",
            "clo $t0, $t1",
            "seb $t0, $t1",
            "seh $t0, $t1",
            "wsbh $t0, $t1",
            "ext $t0, $t1, 3, 5",
            "ins $t0, $t1, 4, 7",
            "rotr $t0, $t1, 2",
            "rotrv $t0, $t1, $t2",
            "pref 7, 4($sp)",
        ]));

        assert!(report.diagnostics.is_empty());
        assert_eq!(report.binary_statement_count(), 14);
        assert_eq!(report.encoded_statements[0].words, vec![0x7109_0000]);
        assert_eq!(report.encoded_statements[1].words, vec![0x7109_0001]);
        assert_eq!(report.encoded_statements[2].words, vec![0x7109_0004]);
        assert_eq!(report.encoded_statements[3].words, vec![0x7109_0005]);
        assert_eq!(report.encoded_statements[4].words, vec![0x7120_4020]);
        assert_eq!(report.encoded_statements[5].words, vec![0x7120_4021]);
        assert_eq!(report.encoded_statements[6].words, vec![0x7C09_4420]);
        assert_eq!(report.encoded_statements[7].words, vec![0x7C09_4620]);
        assert_eq!(report.encoded_statements[8].words, vec![0x7C09_40A0]);
        assert_eq!(report.encoded_statements[9].words, vec![0x7D28_20C0]);
        assert_eq!(report.encoded_statements[10].words, vec![0x7D28_5104]);
        assert_eq!(report.encoded_statements[11].words, vec![0x0029_4082]);
        assert_eq!(report.encoded_statements[12].words, vec![0x0149_4046]);
        assert_eq!(report.encoded_statements[13].words, vec![0xCFA7_0004]);
    }
}
