use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use mars_protocol::{DiagnosticSeverity, DiagnosticSummary};

use crate::source::{SourceLine, SourceProgram};
use crate::token::{SourceSpan, Token, TokenKind, TokenLine};

#[derive(Debug, Clone, Default)]
pub struct Tokenizer;

#[derive(Debug, Clone, Default)]
struct PreprocessState {
    equivalents: HashMap<String, String>,
    macros: Vec<MacroDefinition>,
    current_macro: Option<MacroDefinition>,
    expansion_stack: Vec<String>,
    expansion_counter: u64,
}

#[derive(Debug, Clone)]
struct MacroDefinition {
    name: String,
    args: Vec<String>,
    body: Vec<SourceLine>,
    labels: Vec<String>,
    file: PathBuf,
    line: u32,
}

#[derive(Debug, Clone)]
enum CppMacro {
    ObjectLike {
        body: String,
    },
    FunctionLike {
        params: Vec<String>,
        variadic: bool,
        body: String,
    },
}

impl Tokenizer {
    pub fn tokenize_program(&self, program: &SourceProgram) -> TokenizedProgram {
        let mut diagnostics = Vec::new();
        let mut cpp_macros = HashMap::new();
        let source_lines = self.process_cpp_lines(&program.lines, &mut cpp_macros, &mut diagnostics, &mut Vec::new());
        let source_program = SourceProgram { path: program.path.clone(), lines: source_lines };
        let source_lines = self.expand_includes(&source_program, &mut diagnostics, &mut Vec::new());
        let mut state = PreprocessState::default();
        let lines = self.process_lines(&source_lines, &mut state, &mut diagnostics);
        let lines = resolve_local_numeric_labels(lines, &mut diagnostics);

        if let Some(current_macro) = state.current_macro {
            diagnostics.push(diagnostic_error(
                &current_macro.file,
                current_macro.line,
                None,
                "Macro started but not ended (no .end_macro directive)".to_string(),
            ));
        }

        TokenizedProgram { lines, diagnostics }
    }

    pub fn tokenize_line(
        &self,
        line: &SourceLine,
        diagnostics: &mut Vec<DiagnosticSummary>,
    ) -> TokenLine {
        let mut tokens = Vec::new();
        let chars: Vec<char> = line.text.chars().collect();
        let mut buffer = String::new();
        let mut buffer_column = 1_u32;
        let mut inside_quoted_string = false;
        let mut index = 0_usize;

        while index < chars.len() {
            let ch = chars[index];
            if inside_quoted_string {
                buffer.push(ch);
                if ch == '"' && !is_escaped_quote(&buffer) {
                    push_candidate(
                        &mut tokens,
                        diagnostics,
                        line,
                        buffer_column,
                        std::mem::take(&mut buffer),
                    );
                    inside_quoted_string = false;
                }
                index += 1;
                continue;
            }

            match ch {
                '#' => {
                    if !buffer.is_empty() {
                        push_candidate(
                            &mut tokens,
                            diagnostics,
                            line,
                            buffer_column,
                            std::mem::take(&mut buffer),
                        );
                    }

                    let comment: String = chars[index..].iter().collect();
                    push_candidate(&mut tokens, diagnostics, line, index as u32 + 1, comment);
                    break;
                }
                ' ' | '\t' | ',' => {
                    if !buffer.is_empty() {
                        push_candidate(
                            &mut tokens,
                            diagnostics,
                            line,
                            buffer_column,
                            std::mem::take(&mut buffer),
                        );
                    }
                }
                '+' | '-' => {
                    let allow_unary = tokens
                        .last()
                        .map(|token| token.kind != TokenKind::Identifier)
                        .unwrap_or(true);
                    let next = chars.get(index + 1).copied();
                    let prev = if !buffer.is_empty() {
                        buffer.chars().last()
                    } else {
                        None
                    };
                    let exponent_sign = is_float_exponent_prefix(&buffer)
                        && matches!(prev, Some('e') | Some('E'))
                        && next.is_some_and(|c| c.is_ascii_digit());

                    if exponent_sign {
                        buffer.push(ch);
                    } else if allow_unary
                        && buffer.is_empty()
                        && next.is_some_and(|c| c.is_ascii_digit())
                    {
                        buffer_column = index as u32 + 1;
                        buffer.push(ch);
                    } else {
                        if !buffer.is_empty() {
                            push_candidate(
                                &mut tokens,
                                diagnostics,
                                line,
                                buffer_column,
                                std::mem::take(&mut buffer),
                            );
                        }
                        push_candidate(
                            &mut tokens,
                            diagnostics,
                            line,
                            index as u32 + 1,
                            ch.to_string(),
                        );
                    }
                }
                ':' | '(' | ')' | '*' | '&' | '|' => {
                    if !buffer.is_empty() {
                        push_candidate(
                            &mut tokens,
                            diagnostics,
                            line,
                            buffer_column,
                            std::mem::take(&mut buffer),
                        );
                    }
                    push_candidate(
                        &mut tokens,
                        diagnostics,
                        line,
                        index as u32 + 1,
                        ch.to_string(),
                    );
                }
                '<' | '>' => {
                    if !buffer.is_empty() {
                        push_candidate(
                            &mut tokens,
                            diagnostics,
                            line,
                            buffer_column,
                            std::mem::take(&mut buffer),
                        );
                    }
                    let next = chars.get(index + 1).copied();
                    if next == Some(ch) {
                        push_candidate(
                            &mut tokens,
                            diagnostics,
                            line,
                            index as u32 + 1,
                            format!("{ch}{ch}"),
                        );
                        index += 1;
                    } else {
                        push_candidate(
                            &mut tokens,
                            diagnostics,
                            line,
                            index as u32 + 1,
                            ch.to_string(),
                        );
                    }
                }
                '"' => {
                    if !buffer.is_empty() {
                        push_candidate(
                            &mut tokens,
                            diagnostics,
                            line,
                            buffer_column,
                            std::mem::take(&mut buffer),
                        );
                    }
                    buffer_column = index as u32 + 1;
                    buffer.push(ch);
                    inside_quoted_string = true;
                }
                '\'' => {
                    if !buffer.is_empty() {
                        push_candidate(
                            &mut tokens,
                            diagnostics,
                            line,
                            buffer_column,
                            std::mem::take(&mut buffer),
                        );
                    }
                    let (literal, consumed) = consume_character_literal(&chars, index);
                    push_candidate(
                        &mut tokens,
                        diagnostics,
                        line,
                        index as u32 + 1,
                        literal,
                    );
                    index += consumed.saturating_sub(1);
                }
                _ => {
                    if buffer.is_empty() {
                        buffer_column = index as u32 + 1;
                    }
                    buffer.push(ch);
                }
            }

            index += 1;
        }

        if !buffer.is_empty() {
            push_candidate(
                &mut tokens,
                diagnostics,
                line,
                buffer_column,
                std::mem::take(&mut buffer),
            );
        }

        promote_operator_token(&mut tokens);

        TokenLine {
            file: line.file.clone(),
            line_number: line.line_number,
            source: line.text.clone(),
            processed_source: line.text.clone(),
            tokens,
        }
    }

    fn process_lines(
        &self,
        source_lines: &[SourceLine],
        state: &mut PreprocessState,
        diagnostics: &mut Vec<DiagnosticSummary>,
    ) -> Vec<TokenLine> {
        let mut lines = Vec::new();

        for line in source_lines {
            let raw_token_line = self.tokenize_line(line, diagnostics);

            if let Some(builtin_lines) = expand_builtin_macro_like(line, &raw_token_line.tokens) {
                lines.extend(self.process_lines(&builtin_lines, state, diagnostics));
                continue;
            }

            if state.current_macro.is_some() {
                if let Some(name_token) = macro_definition_start(&raw_token_line.tokens) {
                    diagnostics.push(diagnostic_error(
                        &line.file,
                        line.line_number,
                        Some(name_token.span.column),
                        "Nested macros are not allowed".to_string(),
                    ));
                    continue;
                }

                if end_macro_directive(&raw_token_line.tokens) {
                    if let Some(extra) = extra_tokens_after_end_macro(&raw_token_line.tokens) {
                        diagnostics.push(diagnostic_error(
                            &line.file,
                            line.line_number,
                            Some(extra.span.column),
                            "invalid text after .END_MACRO".to_string(),
                        ));
                    }
                    if let Some(current) = state.current_macro.take() {
                        state.macros.push(current);
                    }
                    continue;
                }

                if let Some(current) = state.current_macro.as_mut() {
                    if let Some(label) = leading_label_name(&raw_token_line.tokens) {
                        if !current.labels.contains(&label) {
                            current.labels.push(label);
                        }
                    }
                    current.body.push(line.clone());
                }
                continue;
            }

            if let Some(name_token) = macro_definition_start(&raw_token_line.tokens) {
                match build_macro_definition(line, &raw_token_line.tokens) {
                    Ok(definition) => state.current_macro = Some(definition),
                    Err(message) => diagnostics.push(diagnostic_error(
                        &line.file,
                        line.line_number,
                        Some(name_token.span.column),
                        message,
                    )),
                }
                continue;
            }

            if end_macro_directive(&raw_token_line.tokens) {
                diagnostics.push(diagnostic_error(
                    &line.file,
                    line.line_number,
                    None,
                    ".END_MACRO without .MACRO".to_string(),
                ));
                continue;
            }

            let processed = self.process_eqv(
                line,
                raw_token_line,
                &mut state.equivalents,
                diagnostics,
            );

            if let Some((macro_def, args)) = matching_macro(&state.macros, &processed.tokens) {
                if state.expansion_stack.contains(&macro_def.name) {
                    diagnostics.push(diagnostic_error(
                        &line.file,
                        line.line_number,
                        None,
                        format!("Recursive macro expansion involving {}", macro_def.name),
                    ));
                    continue;
                }

                state.expansion_stack.push(macro_def.name.clone());
                let counter = state.expansion_counter;
                state.expansion_counter += 1;
                let expanded_lines =
                    self.expand_macro_lines(line, &macro_def, &args, counter, diagnostics);
                lines.extend(self.process_lines(&expanded_lines, state, diagnostics));
                state.expansion_stack.pop();
                continue;
            }

            lines.push(processed);
        }

        lines
    }

    fn expand_includes(
        &self,
        program: &SourceProgram,
        diagnostics: &mut Vec<DiagnosticSummary>,
        include_stack: &mut Vec<PathBuf>,
    ) -> Vec<SourceLine> {
        let mut expanded = Vec::new();
        let program_key = normalized_path(&program.path);
        include_stack.push(program_key.clone());

        for line in &program.lines {
            let token_line = self.tokenize_line(line, diagnostics);
            if let Some(path_token) = include_argument(&token_line.tokens) {
                let Some(include_path) = resolve_include_path(&line.file, &path_token.lexeme) else {
                    diagnostics.push(diagnostic_error(
                        &line.file,
                        line.line_number,
                        Some(path_token.span.column),
                        "malformed .include path".to_string(),
                    ));
                    continue;
                };
                let include_key = normalized_path(&include_path);
                if include_stack.contains(&include_key) {
                    diagnostics.push(diagnostic_error(
                        &line.file,
                        line.line_number,
                        Some(path_token.span.column),
                        format!("Recursive include of file {}", include_path.display()),
                    ));
                    continue;
                }

                let nested = match SourceProgram::read(&include_path) {
                    Ok(program) => program,
                    Err(_) => {
                        diagnostics.push(diagnostic_error(
                            &line.file,
                            line.line_number,
                            Some(path_token.span.column),
                            format!("Error reading include file {}", include_path.display()),
                        ));
                        continue;
                    }
                };
                expanded.extend(self.expand_includes(&nested, diagnostics, include_stack));
            } else {
                expanded.push(line.clone());
            }
        }

        include_stack.pop();
        expanded
    }

    fn process_eqv(
        &self,
        line: &SourceLine,
        mut token_line: TokenLine,
        equivalents: &mut HashMap<String, String>,
        diagnostics: &mut Vec<DiagnosticSummary>,
    ) -> TokenLine {
        if let Some((directive_index, symbol_index, expr_start_index, last_index)) =
            eqv_directive_positions(&token_line.tokens)
        {
            let directive_token = &token_line.tokens[directive_index];
            let symbol_token = &token_line.tokens[symbol_index];
            if symbol_token.kind != TokenKind::Identifier {
                diagnostics.push(diagnostic_error(
                    &line.file,
                    line.line_number,
                    Some(directive_token.span.column),
                    "Malformed .eqv directive".to_string(),
                ));
                return token_line;
            }

            let expression = extract_expression(&line.text, &token_line.tokens, expr_start_index, last_index);
            if expression.is_empty() {
                diagnostics.push(diagnostic_error(
                    &line.file,
                    line.line_number,
                    Some(directive_token.span.column),
                    "Too few operands for .eqv directive".to_string(),
                ));
                return token_line;
            }

            if expression_references_symbol(self, &line.file, symbol_token.lexeme.as_str(), &expression) {
                diagnostics.push(diagnostic_error(
                    &line.file,
                    line.line_number,
                    Some(symbol_token.span.column),
                    format!(
                        "Cannot substitute {} for itself in .eqv directive",
                        symbol_token.lexeme
                    ),
                ));
                return token_line;
            }

            match equivalents.get(&symbol_token.lexeme) {
                Some(existing) if existing != &expression => diagnostics.push(diagnostic_error(
                    &line.file,
                    line.line_number,
                    Some(symbol_token.span.column),
                    format!("\"{}\" is already defined", symbol_token.lexeme),
                )),
                _ => {
                    equivalents.insert(symbol_token.lexeme.clone(), expression);
                }
            }
            token_line.processed_source = line.text.clone();
            return token_line;
        }

        let mut processed_source = line.text.clone();
        loop {
            let Some(token) = token_line.tokens.iter().find(|token| {
                token.kind == TokenKind::Identifier && equivalents.contains_key(&token.lexeme)
            }) else {
                token_line.source = line.text.clone();
                token_line.processed_source = processed_source;
                return token_line;
            };

            let replacement = equivalents.get(&token.lexeme).cloned().unwrap_or_default();
            processed_source = replace_span_text(
                &processed_source,
                token.span.column,
                token.span.length,
                &replacement,
            );

            let processed_line = SourceLine {
                file: line.file.clone(),
                line_number: line.line_number,
                text: processed_source.clone(),
            };
            token_line = self.tokenize_line(&processed_line, diagnostics);
        }
    }

    fn expand_macro_lines(
        &self,
        invocation_line: &SourceLine,
        macro_def: &MacroDefinition,
        args: &[String],
        counter: u64,
        diagnostics: &mut Vec<DiagnosticSummary>,
    ) -> Vec<SourceLine> {
        let mut expanded = Vec::with_capacity(macro_def.body.len());

        for body_line in &macro_def.body {
            let token_line = self.tokenize_line(body_line, diagnostics);
            let mut substituted = body_line.text.clone();

            for token in token_line.tokens.iter().rev() {
                let replacement = if let Some(index) = macro_param_index(&macro_def.args, &token.lexeme) {
                    args.get(index).cloned().unwrap_or_default()
                } else if macro_def.labels.contains(&token.lexeme) {
                    format!("{}_M{}", token.lexeme, counter)
                } else {
                    continue;
                };

                substituted = replace_span_text(
                    &substituted,
                    token.span.column,
                    token.span.length,
                    &replacement,
                );
            }

            expanded.push(SourceLine {
                file: invocation_line.file.clone(),
                line_number: invocation_line.line_number,
                text: substituted,
            });
        }

        expanded
    }

    fn process_cpp_lines(
        &self,
        source_lines: &[SourceLine],
        macros: &mut HashMap<String, CppMacro>,
        diagnostics: &mut Vec<DiagnosticSummary>,
        include_stack: &mut Vec<PathBuf>,
    ) -> Vec<SourceLine> {
        let sanitized_lines = sanitize_cpp_lines(source_lines);
        let mut result = Vec::new();
        let mut index = 0_usize;

        while index < sanitized_lines.len() {
            let line = &sanitized_lines[index];
            let trimmed = line.text.trim_start();
            if trimmed.starts_with("#include") {
                if let Some(include_path) = parse_cpp_include(trimmed)
                    .and_then(|name| resolve_cpp_include_path(&line.file, &name))
                {
                    let include_key = normalized_path(&include_path);
                    if include_stack.contains(&include_key) {
                        diagnostics.push(diagnostic_error(
                            &line.file,
                            line.line_number,
                            None,
                            format!("Recursive include of file {}", include_path.display()),
                        ));
                    } else if let Ok(program) = SourceProgram::read(&include_path) {
                        include_stack.push(include_key);
                        result.extend(self.process_cpp_lines(
                            &program.lines,
                            macros,
                            diagnostics,
                            include_stack,
                        ));
                        include_stack.pop();
                    } else {
                        diagnostics.push(diagnostic_error(
                            &line.file,
                            line.line_number,
                            None,
                            format!("Error reading include file {}", include_path.display()),
                        ));
                    }
                }
                index += 1;
                continue;
            }

            if trimmed.starts_with("#define") {
                let (logical, consumed) = collect_cpp_directive(&sanitized_lines, index);
                if let Some((name, macro_def)) = parse_cpp_define(&logical) {
                    if !matches!(name.as_str(), "LEAF" | "END" | "NLEAF" | "NON_LEAF" | "NNON_LEAF") {
                        macros.insert(name, macro_def);
                    }
                }
                index += consumed;
                continue;
            }

            if trimmed.starts_with('#') {
                index += 1;
                continue;
            }

            let expanded = expand_cpp_macros(&line.text, macros);
            for fragment in split_semicolon_lines(&expanded) {
                result.push(SourceLine {
                    file: line.file.clone(),
                    line_number: line.line_number,
                    text: fragment,
                });
            }

            index += 1;
        }

        result
    }
}

fn sanitize_cpp_lines(source_lines: &[SourceLine]) -> Vec<SourceLine> {
    let mut in_block_comment = false;
    let mut in_line_comment_continuation = false;
    source_lines
        .iter()
        .map(|line| {
            let trimmed_start = line.text.trim_start();
            let trimmed_end = line.text.trim_end();
            let line_is_line_comment = trimmed_start.starts_with("//");
            let text = if in_line_comment_continuation {
                String::new()
            } else {
                strip_c_comments(&line.text, &mut in_block_comment)
            };
            in_line_comment_continuation =
                trimmed_end.ends_with('\\') && (in_line_comment_continuation || line_is_line_comment);

            SourceLine {
                file: line.file.clone(),
                line_number: line.line_number,
                text,
            }
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct TokenizedProgram {
    pub lines: Vec<TokenLine>,
    pub diagnostics: Vec<DiagnosticSummary>,
}

impl TokenizedProgram {
    pub fn token_count(&self) -> usize {
        self.lines.iter().map(|line| line.tokens.len()).sum()
    }
}

fn push_candidate(
    tokens: &mut Vec<Token>,
    diagnostics: &mut Vec<DiagnosticSummary>,
    line: &SourceLine,
    column: u32,
    candidate: String,
) {
    let (kind, lexeme) = classify_candidate(candidate);
    if kind == TokenKind::Error {
        diagnostics.push(DiagnosticSummary {
            severity: DiagnosticSeverity::Error,
            message: format!("Invalid language element: {lexeme}"),
            file: Some(line.file.clone()),
            line: Some(line.line_number),
            column: Some(column),
        });
    }

    tokens.push(Token {
        kind,
        span: SourceSpan {
            file: line.file.clone(),
            line: line.line_number,
            column,
            length: lexeme.chars().count() as u32,
        },
        lexeme,
    });
}

fn classify_candidate(candidate: String) -> (TokenKind, String) {
    if candidate.starts_with('\'') {
        let preprocessed = preprocess_character_literal(&candidate);
        if preprocessed != candidate {
            return classify_candidate(preprocessed);
        }
    }

    if candidate.is_empty() {
        return (TokenKind::Error, candidate);
    }

    let first = candidate.chars().next().unwrap_or_default();
    if first == '#' {
        return (TokenKind::Comment, candidate);
    }

    if candidate.len() == 1 {
        match first {
            '(' => return (TokenKind::LeftParen, candidate),
            ')' => return (TokenKind::RightParen, candidate),
            ':' => return (TokenKind::Colon, candidate),
            '+' => return (TokenKind::Plus, candidate),
            '-' => return (TokenKind::Minus, candidate),
            '*' => return (TokenKind::Star, candidate),
            '&' => return (TokenKind::Ampersand, candidate),
            '|' => return (TokenKind::Pipe, candidate),
            _ => {}
        }
    }

    if candidate == "<<" {
        return (TokenKind::ShiftLeft, candidate);
    }
    if candidate == ">>" {
        return (TokenKind::ShiftRight, candidate);
    }

    if is_macro_parameter(&candidate) {
        return (TokenKind::MacroParameter, candidate);
    }

    if let Some(kind) = classify_register(&candidate) {
        return (kind, candidate);
    }

    if is_local_label_reference(&candidate) {
        return (TokenKind::LocalLabelRef, candidate);
    }

    if let Some(kind) = classify_integer(&candidate) {
        return (kind, candidate);
    }

    if candidate.parse::<f64>().is_ok() {
        return (TokenKind::RealNumber, candidate);
    }

    if candidate.starts_with('.') && is_valid_identifier(&candidate) {
        return (TokenKind::Directive, candidate);
    }

    if candidate.starts_with('"') {
        return (TokenKind::QuotedString, candidate);
    }

    if is_valid_identifier(&candidate) {
        return (TokenKind::Identifier, candidate);
    }

    (TokenKind::Error, candidate)
}

fn classify_register(candidate: &str) -> Option<TokenKind> {
    if is_general_register_number(candidate) {
        return Some(TokenKind::RegisterNumber);
    }
    if is_general_register_name(candidate) {
        return Some(TokenKind::RegisterName);
    }
    if is_bare_general_register_name(candidate) {
        return Some(TokenKind::RegisterName);
    }
    if is_fp_register_name(candidate) {
        return Some(TokenKind::FpRegisterName);
    }
    if is_bare_fp_register_name(candidate) {
        return Some(TokenKind::FpRegisterName);
    }
    None
}

fn classify_integer(candidate: &str) -> Option<TokenKind> {
    let wide = parse_mips_i128(candidate)?;
    if !(-2_147_483_648_i128..=4_294_967_295_i128).contains(&wide) {
        return Some(TokenKind::Integer64);
    }

    let value = parse_mips_i32(candidate)?;
    if (0..=31).contains(&value) {
        return Some(TokenKind::Integer5);
    }
    if (0..=65_535).contains(&value) {
        return Some(TokenKind::Integer16U);
    }
    if (-32_768..=32_767).contains(&value) {
        return Some(TokenKind::Integer16);
    }
    Some(TokenKind::Integer32)
}

fn parse_mips_i32(candidate: &str) -> Option<i32> {
    if candidate.is_empty() {
        return None;
    }

    let (sign, magnitude) = if let Some(rest) = candidate.strip_prefix('-') {
        (-1_i64, rest)
    } else if let Some(rest) = candidate.strip_prefix('+') {
        (1_i64, rest)
    } else {
        (1_i64, candidate)
    };

    if magnitude.is_empty() {
        return None;
    }

    if let Some(hex) = magnitude
        .strip_prefix("0x")
        .or_else(|| magnitude.strip_prefix("0X"))
    {
        if hex.len() == 8 && sign == 1 {
            let unsigned = u32::from_str_radix(hex, 16).ok()?;
            return Some(unsigned as i32);
        }
        let value = i64::from_str_radix(hex, 16).ok()?;
        return normalize_signed_value(sign * value);
    }

    if magnitude.len() > 1
        && magnitude.starts_with('0')
        && magnitude.chars().all(|ch| matches!(ch, '0'..='7'))
    {
        let value = i64::from_str_radix(magnitude, 8).ok()?;
        return normalize_signed_value(sign * value);
    }

    if magnitude.chars().all(|ch| ch.is_ascii_digit()) {
        let value = magnitude.parse::<u64>().ok()?;
        let signed = if sign < 0 {
            -(value as i128)
        } else {
            value as i128
        };
        if sign >= 0 && value <= u32::MAX as u64 {
            return Some(value as u32 as i32);
        }
        if (-2_147_483_648_i128..=2_147_483_647_i128).contains(&signed) {
            return Some(signed as i32);
        }
    }

    None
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

fn normalize_signed_value(value: i64) -> Option<i32> {
    if (i32::MIN as i64..=i32::MAX as i64).contains(&value) {
        Some(value as i32)
    } else if (0..=u32::MAX as i64).contains(&value) {
        Some(value as u32 as i32)
    } else {
        None
    }
}

fn is_general_register_number(candidate: &str) -> bool {
    candidate
        .strip_prefix('$')
        .and_then(|digits| digits.parse::<u8>().ok())
        .is_some_and(|value| value <= 31)
}

fn is_general_register_name(candidate: &str) -> bool {
    matches!(
        candidate,
        "$zero"
            | "$at"
            | "$v0"
            | "$v1"
            | "$a0"
            | "$a1"
            | "$a2"
            | "$a3"
            | "$t0"
            | "$t1"
            | "$t2"
            | "$t3"
            | "$t4"
            | "$t5"
            | "$t6"
            | "$t7"
            | "$s0"
            | "$s1"
            | "$s2"
            | "$s3"
            | "$s4"
            | "$s5"
            | "$s6"
            | "$s7"
            | "$t8"
            | "$t9"
            | "$k0"
            | "$k1"
            | "$gp"
            | "$sp"
            | "$fp"
            | "$ra"
    )
}

fn is_bare_general_register_name(candidate: &str) -> bool {
    matches!(
        candidate,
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
    )
}

fn is_fp_register_name(candidate: &str) -> bool {
    candidate
        .strip_prefix("$f")
        .and_then(|digits| digits.parse::<u8>().ok())
        .is_some_and(|value| value <= 31)
}

fn is_bare_fp_register_name(candidate: &str) -> bool {
    candidate
        .strip_prefix('f')
        .and_then(|digits| digits.parse::<u8>().ok())
        .is_some_and(|value| value <= 31)
}

fn is_macro_parameter(candidate: &str) -> bool {
    candidate.len() > 1 && candidate.starts_with('%')
}

fn is_local_label_reference(candidate: &str) -> bool {
    let Some(last) = candidate.chars().last() else {
        return false;
    };
    if !matches!(last, 'f' | 'b') {
        return false;
    }
    let prefix = &candidate[..candidate.len() - 1];
    !prefix.is_empty() && prefix.chars().all(|ch| ch.is_ascii_digit())
}

fn is_valid_identifier(candidate: &str) -> bool {
    let mut chars = candidate.chars();
    let Some(first) = chars.next() else {
        return false;
    };

    if !(first.is_ascii_alphabetic() || matches!(first, '_' | '.' | '$')) {
        return false;
    }

    chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '$'))
}

fn is_escaped_quote(buffer: &str) -> bool {
    let mut backslashes = 0;
    for ch in buffer.chars().rev().skip(1) {
        if ch == '\\' {
            backslashes += 1;
        } else {
            break;
        }
    }

    backslashes % 2 == 1
}

fn is_float_exponent_prefix(buffer: &str) -> bool {
    if !(buffer.ends_with('e') || buffer.ends_with('E')) {
        return false;
    }

    let prefix = &buffer[..buffer.len() - 1];
    !prefix.is_empty() && prefix.parse::<f64>().is_ok()
}

fn include_argument(tokens: &[Token]) -> Option<&Token> {
    let content_end = tokens
        .iter()
        .position(|token| token.kind == TokenKind::Comment)
        .unwrap_or(tokens.len());
    let content = &tokens[..content_end];

    let directive_index = match content.first().map(|token| token.lexeme.as_str()) {
        Some(".include") => Some(0),
        _ if content.len() >= 3 && content[2].lexeme == ".include" => Some(2),
        _ => None,
    }?;

    content.get(directive_index + 1).filter(|token| token.kind == TokenKind::QuotedString)
}

fn resolve_include_path(current_file: &Path, quoted: &str) -> Option<PathBuf> {
    let inner = quoted.strip_prefix('"')?.strip_suffix('"')?;
    let include_path = PathBuf::from(inner);
    if include_path.is_absolute() {
        Some(include_path)
    } else {
        Some(current_file.parent()?.join(include_path))
    }
}

fn parse_cpp_include(line: &str) -> Option<String> {
    let rest = line.trim_start().strip_prefix("#include")?.trim();
    if let Some(inner) = rest.strip_prefix('"').and_then(|value| value.split('"').next()) {
        return Some(inner.to_string());
    }
    if let Some(inner) = rest.strip_prefix('<').and_then(|value| value.split('>').next()) {
        return Some(inner.to_string());
    }
    None
}

fn resolve_cpp_include_path(current_file: &Path, include_name: &str) -> Option<PathBuf> {
    let current_dir = current_file.parent()?;
    let candidates = [
        current_dir.join(include_name),
        current_dir.join("include").join(include_name),
        current_dir.parent().map(|parent| parent.join("include").join(include_name))?,
    ];

    candidates.into_iter().find(|candidate| candidate.exists())
}

fn collect_cpp_directive(source_lines: &[SourceLine], start: usize) -> (String, usize) {
    let mut logical = String::new();
    let mut consumed = 0;

    for line in source_lines.iter().skip(start) {
        consumed += 1;
        let trimmed_end = line.text.trim_end();
        if let Some(prefix) = trimmed_end.strip_suffix('\\') {
            logical.push_str(prefix.trim_end());
            logical.push(' ');
        } else {
            logical.push_str(trimmed_end);
            break;
        }
    }

    (logical, consumed)
}

fn parse_cpp_define(line: &str) -> Option<(String, CppMacro)> {
    let rest = line.trim_start().strip_prefix("#define")?.trim();
    if rest.is_empty() {
        return None;
    }

    if let Some(paren_index) = rest.find('(') {
        let name_candidate = &rest[..paren_index];
        if !name_candidate.contains(char::is_whitespace) {
            let end_paren = find_matching_paren(rest, paren_index)?;
            let params_text = &rest[paren_index + 1..end_paren];
            let body = strip_cpp_comment(rest[end_paren + 1..].trim().to_string());
            let params = params_text
                .split(',')
                .map(str::trim)
                .filter(|param| !param.is_empty())
                .map(|param| {
                    if param == "..." {
                        "__VA_ARGS__".to_string()
                    } else {
                        param.to_string()
                    }
                })
                .collect::<Vec<_>>();
            let variadic = params.last().is_some_and(|param| param == "__VA_ARGS__");
            return Some((
                name_candidate.to_string(),
                CppMacro::FunctionLike { params, variadic, body },
            ));
        }
    }

    let mut parts = rest.splitn(2, char::is_whitespace);
    let name = parts.next()?.to_string();
    let body = strip_cpp_comment(parts.next().unwrap_or("").trim().to_string());
    Some((name, CppMacro::ObjectLike { body }))
}

fn strip_cpp_comment(text: String) -> String {
    text.split("//").next().unwrap_or("").trim().to_string()
}

fn find_matching_paren(text: &str, open_index: usize) -> Option<usize> {
    let chars: Vec<char> = text.chars().collect();
    let mut depth = 0_i32;
    for (index, ch) in chars.iter().enumerate().skip(open_index) {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn expand_cpp_macros(line: &str, macros: &HashMap<String, CppMacro>) -> String {
    let mut current = line.to_string();

    for _ in 0..20 {
        let after_object = expand_object_macros(&current, macros);
        let after_function = expand_function_macros(&after_object, macros);
        let after_object_again = expand_object_macros(&after_function, macros);
        if after_object_again == current {
            return current;
        }
        current = after_object_again;
    }

    current
}

fn expand_object_macros(line: &str, macros: &HashMap<String, CppMacro>) -> String {
    let mut result = line.to_string();
    for (name, macro_def) in macros {
        let CppMacro::ObjectLike { body } = macro_def else {
            continue;
        };
        result = replace_identifier_occurrences(&result, name, body);
    }
    result
}

fn expand_function_macros(line: &str, macros: &HashMap<String, CppMacro>) -> String {
    let mut result = line.to_string();

    loop {
        let mut changed = false;
        for (name, macro_def) in macros {
            let CppMacro::FunctionLike {
                params,
                variadic,
                body,
            } = macro_def
            else {
                continue;
            };
            if let Some((start, end, args)) = find_macro_invocation(&result, name) {
                let required = if *variadic {
                    params.len().saturating_sub(1)
                } else {
                    params.len()
                };
                if args.len() < required {
                    continue;
                }
                let expanded_args = args
                    .into_iter()
                    .map(|arg| expand_cpp_macros(arg.trim(), macros))
                    .collect::<Vec<_>>();
                let mut substituted = body.clone();
                for (param, arg) in params.iter().take(required).zip(expanded_args.iter()) {
                    substituted = replace_identifier_occurrences(&substituted, param, arg);
                }
                if *variadic {
                    let tail = if expanded_args.len() > required {
                        expanded_args[required..].join(", ")
                    } else {
                        String::new()
                    };
                    substituted =
                        replace_identifier_occurrences(&substituted, "__VA_ARGS__", &tail);
                    if tail.is_empty() {
                        substituted = substituted.replace(", ##__VA_ARGS__", "");
                        substituted = substituted.replace("##__VA_ARGS__", "");
                    }
                }
                substituted = apply_token_paste(&substituted);
                result = format!("{}{}{}", &result[..start], substituted, &result[end..]);
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }

    result
}

fn find_macro_invocation(line: &str, name: &str) -> Option<(usize, usize, Vec<String>)> {
    let bytes = line.as_bytes();
    let mut start = 0_usize;

    while start < line.len() {
        let found = line[start..].find(name)?;
        let absolute = start + found;
        if absolute > 0 {
            let prev = line[..absolute].chars().last()?;
            if prev.is_ascii_alphanumeric() || prev == '_' {
                start = absolute + 1;
                continue;
            }
        }

        let mut open = absolute + name.len();
        while open < bytes.len() && bytes[open].is_ascii_whitespace() {
            open += 1;
        }
        if open >= bytes.len() || bytes[open] != b'(' {
            start = absolute + 1;
            continue;
        }

        let close = find_matching_paren(line, open)?;
        let args_text = &line[open + 1..close];
        let args = split_macro_args(args_text);
        return Some((absolute, close + 1, args));
    }

    None
}

fn split_macro_args(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut depth = 0_i32;
    for ch in text.chars() {
        match ch {
            '(' => {
                depth += 1;
                current.push(ch);
            }
            ')' => {
                depth -= 1;
                current.push(ch);
            }
            ',' if depth == 0 => {
                args.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        args.push(current.trim().to_string());
    }
    args
}

fn apply_token_paste(text: &str) -> String {
    let parts = text.split("##").map(str::trim).collect::<Vec<_>>();
    if parts.len() <= 1 {
        text.to_string()
    } else {
        parts.join("")
    }
}

fn replace_identifier_occurrences(source: &str, identifier: &str, replacement: &str) -> String {
    let mut result = String::new();
    let chars: Vec<char> = source.chars().collect();
    let ident_chars: Vec<char> = identifier.chars().collect();
    let mut index = 0_usize;

    while index < chars.len() {
        if matches_identifier_at(&chars, index, &ident_chars)
            && identifier_boundary(&chars, index, ident_chars.len())
        {
            result.push_str(replacement);
            index += ident_chars.len();
        } else {
            result.push(chars[index]);
            index += 1;
        }
    }

    result
}

fn matches_identifier_at(chars: &[char], index: usize, ident: &[char]) -> bool {
    chars.get(index..index + ident.len()) == Some(ident)
}

fn identifier_boundary(chars: &[char], index: usize, length: usize) -> bool {
    let left_ok = index == 0
        || !(chars[index - 1].is_ascii_alphanumeric() || chars[index - 1] == '_');
    let right_ok = index + length >= chars.len()
        || !(chars[index + length].is_ascii_alphanumeric() || chars[index + length] == '_');
    left_ok && right_ok
}

fn split_semicolon_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut in_string = false;
    let mut escape = false;

    for ch in text.chars() {
        match ch {
            '"' if !escape => {
                in_string = !in_string;
                current.push(ch);
            }
            ';' if !in_string => {
                let trimmed = current.trim();
                if !trimmed.is_empty() {
                    lines.push(trimmed.to_string());
                }
                current.clear();
            }
            _ => current.push(ch),
        }
        escape = ch == '\\' && !escape;
    }

    let trimmed = current.trim();
    if !trimmed.is_empty() {
        lines.push(trimmed.to_string());
    }

    lines
}

fn strip_c_comments(text: &str, in_block_comment: &mut bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut result = String::new();
    let mut index = 0_usize;
    let mut in_string = false;

    while index < chars.len() {
        let ch = chars[index];
        let next = chars.get(index + 1).copied();

        if *in_block_comment {
            if ch == '*' && next == Some('/') {
                *in_block_comment = false;
                index += 2;
            } else {
                index += 1;
            }
            continue;
        }

        if ch == '"' {
            in_string = !in_string;
            result.push(ch);
            index += 1;
            continue;
        }

        if !in_string && ch == '/' && next == Some('*') {
            *in_block_comment = true;
            index += 2;
            continue;
        }

        if !in_string && ch == '/' && next == Some('/') {
            break;
        }

        result.push(ch);
        index += 1;
    }

    result
}

fn normalized_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn eqv_directive_positions(tokens: &[Token]) -> Option<(usize, usize, usize, usize)> {
    let content_end = tokens
        .iter()
        .position(|token| token.kind == TokenKind::Comment)
        .unwrap_or(tokens.len());
    let content = &tokens[..content_end];

    let directive_index = match content.first().map(|token| token.lexeme.as_str()) {
        Some(".eqv") => Some(0),
        _ if content.len() >= 3 && content[2].lexeme == ".eqv" => Some(2),
        _ => None,
    }?;

    let symbol_index = directive_index + 1;
    let expr_start_index = directive_index + 2;
    if content.len() <= expr_start_index {
        return Some((directive_index, symbol_index, expr_start_index, expr_start_index));
    }
    Some((directive_index, symbol_index, expr_start_index, content.len() - 1))
}

fn macro_definition_start(tokens: &[Token]) -> Option<&Token> {
    let content_end = tokens
        .iter()
        .position(|token| token.kind == TokenKind::Comment)
        .unwrap_or(tokens.len());
    let content = &tokens[..content_end];

    match content.first().map(|token| token.lexeme.as_str()) {
        Some(".macro") => content.get(1),
        _ if content.len() >= 4 && content[0].kind == TokenKind::Identifier && content[1].kind == TokenKind::Colon && content[2].lexeme == ".macro" => content.get(3),
        _ => None,
    }
}

fn end_macro_directive(tokens: &[Token]) -> bool {
    let content_end = tokens
        .iter()
        .position(|token| token.kind == TokenKind::Comment)
        .unwrap_or(tokens.len());
    let content = &tokens[..content_end];
    matches!(content.first().map(|token| token.lexeme.as_str()), Some(".end_macro"))
}

fn extra_tokens_after_end_macro(tokens: &[Token]) -> Option<&Token> {
    let content_end = tokens
        .iter()
        .position(|token| token.kind == TokenKind::Comment)
        .unwrap_or(tokens.len());
    let content = &tokens[..content_end];
    if content.len() > 1 {
        content.get(1)
    } else {
        None
    }
}

fn build_macro_definition(line: &SourceLine, tokens: &[Token]) -> Result<MacroDefinition, String> {
    let content_end = tokens
        .iter()
        .position(|token| token.kind == TokenKind::Comment)
        .unwrap_or(tokens.len());
    let content = &tokens[..content_end];

    let (name_index, args_start) = match content.first().map(|token| token.lexeme.as_str()) {
        Some(".macro") => (1, 2),
        _ if content.len() >= 4 && content[0].kind == TokenKind::Identifier && content[1].kind == TokenKind::Colon && content[2].lexeme == ".macro" => (3, 4),
        _ => return Err("\".macro\" directive requires at least one argument.".to_string()),
    };

    let name_token = content
        .get(name_index)
        .ok_or_else(|| "\".macro\" directive requires at least one argument.".to_string())?;
    if name_token.kind != TokenKind::Identifier {
        return Err(format!("Invalid Macro name \"{}\"", name_token.lexeme));
    }

    let mut args = Vec::new();
    for token in content.iter().skip(args_start) {
        if matches!(token.kind, TokenKind::LeftParen | TokenKind::RightParen) {
            continue;
        }
        if !token_is_macro_parameter(&token.lexeme) {
            return Err(format!("Invalid macro argument '{}'", token.lexeme));
        }
        args.push(token.lexeme.clone());
    }

    Ok(MacroDefinition {
        name: name_token.lexeme.clone(),
        args,
        body: Vec::new(),
        labels: Vec::new(),
        file: line.file.clone(),
        line: line.line_number,
    })
}

fn leading_label_name(tokens: &[Token]) -> Option<String> {
    if tokens.len() >= 2
        && tokens[1].kind == TokenKind::Colon
        && tokens[0].kind.is_identifier_like()
    {
        Some(tokens[0].lexeme.clone())
    } else {
        None
    }
}

fn matching_macro(
    macros: &[MacroDefinition],
    tokens: &[Token],
) -> Option<(MacroDefinition, Vec<String>)> {
    let content_end = tokens
        .iter()
        .position(|token| token.kind == TokenKind::Comment)
        .unwrap_or(tokens.len());
    let content = &tokens[..content_end];

    let head_index = if content.len() >= 2
        && content[0].kind.is_identifier_like()
        && content[1].kind == TokenKind::Colon
    {
        2
    } else {
        0
    };

    let head = content.get(head_index)?;
    let args = content
        .iter()
        .skip(head_index + 1)
        .filter(|token| !matches!(token.kind, TokenKind::LeftParen | TokenKind::RightParen))
        .map(|token| token.lexeme.clone())
        .collect::<Vec<_>>();

    macros
        .iter()
        .rev()
        .find(|macro_def| macro_def.name == head.lexeme && macro_def.args.len() == args.len())
        .cloned()
        .map(|macro_def| (macro_def, args))
}

fn token_is_macro_parameter(value: &str) -> bool {
    if value.starts_with('%') && value.len() > 1 {
        return true;
    }
    value.starts_with('$')
        && value.len() > 1
        && !is_general_register_number(value)
        && !is_general_register_name(value)
        && !is_fp_register_name(value)
}

fn macro_param_index(args: &[String], value: &str) -> Option<usize> {
    args.iter().position(|arg| arg == value)
}

fn expand_builtin_macro_like(line: &SourceLine, tokens: &[Token]) -> Option<Vec<SourceLine>> {
    let content_end = tokens
        .iter()
        .position(|token| token.kind == TokenKind::Comment)
        .unwrap_or(tokens.len());
    let content = &tokens[..content_end];

    if matches_builtin_call(content, "LEAF") {
        let name = content.get(2)?.lexeme.clone();
        return Some(vec![SourceLine {
            file: line.file.clone(),
            line_number: line.line_number,
            text: format!("{name}:"),
        }]);
    }

    if matches_builtin_call(content, "END") {
        return Some(Vec::new());
    }

    None
}

fn matches_builtin_call(tokens: &[Token], name: &str) -> bool {
    tokens.len() >= 4
        && tokens[0].kind.is_identifier_like()
        && tokens[0].lexeme == name
        && tokens[1].kind == TokenKind::LeftParen
        && tokens[2].kind.is_identifier_like()
        && tokens[3].kind == TokenKind::RightParen
}

fn resolve_local_numeric_labels(
    mut lines: Vec<TokenLine>,
    diagnostics: &mut Vec<DiagnosticSummary>,
) -> Vec<TokenLine> {
    let mut definitions: HashMap<(u64, String), Vec<(usize, String)>> = HashMap::new();

    for (line_index, line) in lines.iter_mut().enumerate() {
        let scope = local_numeric_scope(&line.file);
        if let Some((number, token)) = numeric_label_definition(line) {
            let generated = format!("__local_{}_{}_{}", scope, number, line_index);
            token.kind = TokenKind::Identifier;
            token.lexeme = generated.clone();
            definitions
                .entry((scope, number))
                .or_default()
                .push((line_index, generated));
        }
    }

    for (line_index, line) in lines.iter_mut().enumerate() {
        let scope = local_numeric_scope(&line.file);
        for token in &mut line.tokens {
            if token.kind != TokenKind::LocalLabelRef {
                continue;
            }
            let number = token.lexeme[..token.lexeme.len() - 1].to_string();
            let direction = token.lexeme.chars().last().unwrap_or('f');
            let candidates = definitions.get(&(scope, number));
            let resolved = match (direction, candidates) {
                ('f', Some(entries)) => entries
                    .iter()
                    .find(|(candidate_line, _)| *candidate_line >= line_index)
                    .map(|(_, label)| label.clone()),
                ('b', Some(entries)) => entries
                    .iter()
                    .rev()
                    .find(|(candidate_line, _)| *candidate_line <= line_index)
                    .map(|(_, label)| label.clone()),
                _ => None,
            };

            match resolved {
                Some(label) => {
                    token.kind = TokenKind::Identifier;
                    token.lexeme = label;
                }
                None => diagnostics.push(diagnostic_error(
                    &line.file,
                    line.line_number,
                    Some(token.span.column),
                    format!("Unresolved local label reference {}", token.lexeme),
                )),
            }
        }

        promote_operator_token(&mut line.tokens);
    }

    lines
}

fn local_numeric_scope(file: &Path) -> u64 {
    let mut hasher = DefaultHasher::new();
    file.hash(&mut hasher);
    hasher.finish()
}

fn numeric_label_definition(line: &mut TokenLine) -> Option<(String, &mut Token)> {
    if line.tokens.len() >= 2
        && matches!(
            line.tokens[0].kind,
            TokenKind::Integer5 | TokenKind::Integer16 | TokenKind::Integer16U | TokenKind::Integer32
        )
        && line.tokens[1].kind == TokenKind::Colon
        && line.tokens[0].lexeme.chars().all(|ch| ch.is_ascii_digit())
    {
        let number = line.tokens[0].lexeme.clone();
        return Some((number, &mut line.tokens[0]));
    }
    None
}

fn extract_expression(source: &str, tokens: &[Token], start: usize, end: usize) -> String {
    let Some(first) = tokens.get(start) else {
        return String::new();
    };
    let Some(last) = tokens.get(end) else {
        return String::new();
    };

    slice_columns(
        source,
        first.span.column,
        last.span.column + last.span.length - first.span.column,
    )
    .trim()
    .to_string()
}

fn expression_references_symbol(
    tokenizer: &Tokenizer,
    file: &Path,
    symbol: &str,
    expression: &str,
) -> bool {
    let mut diagnostics = Vec::new();
    let line = SourceLine {
        file: file.to_path_buf(),
        line_number: 0,
        text: expression.to_string(),
    };
    let token_line = tokenizer.tokenize_line(&line, &mut diagnostics);
    token_line
        .tokens
        .iter()
        .any(|token| token.kind.is_identifier_like() && token.lexeme == symbol)
}

fn replace_span_text(source: &str, column: u32, length: u32, replacement: &str) -> String {
    let start = char_to_byte_index(source, column.saturating_sub(1) as usize);
    let end = char_to_byte_index(source, (column.saturating_sub(1) + length) as usize);
    format!("{}{}{}", &source[..start], replacement, &source[end..])
}

fn slice_columns(source: &str, column: u32, length: u32) -> String {
    let start = char_to_byte_index(source, column.saturating_sub(1) as usize);
    let end = char_to_byte_index(source, (column.saturating_sub(1) + length) as usize);
    source[start..end].to_string()
}

fn char_to_byte_index(source: &str, char_index: usize) -> usize {
    source
        .char_indices()
        .nth(char_index)
        .map(|(index, _)| index)
        .unwrap_or(source.len())
}

fn diagnostic_error(
    file: &Path,
    line: u32,
    column: Option<u32>,
    message: String,
) -> DiagnosticSummary {
    DiagnosticSummary {
        severity: DiagnosticSeverity::Error,
        message,
        file: Some(file.to_path_buf()),
        line: Some(line),
        column,
    }
}

fn consume_character_literal(chars: &[char], start: usize) -> (String, usize) {
    let mut consumed = 1;
    let mut literal = String::from("'");

    for ch in chars.iter().skip(start + 1) {
        literal.push(*ch);
        consumed += 1;
        if *ch == '\'' && literal.len() > 1 && !literal.ends_with("\\'") {
            break;
        }
        if consumed >= 6 {
            break;
        }
    }

    (literal, consumed)
}

fn preprocess_character_literal(candidate: &str) -> String {
    if candidate.len() < 3 || !candidate.starts_with('\'') || !candidate.ends_with('\'') {
        return candidate.to_string();
    }

    let quotes_removed = &candidate[1..candidate.len() - 1];
    if !quotes_removed.starts_with('\\') {
        let mut chars = quotes_removed.chars();
        if let (Some(ch), None) = (chars.next(), chars.next()) {
            return (ch as u32).to_string();
        }
        return candidate.to_string();
    }

    match quotes_removed {
        "\\'" => "39".to_string(),
        "\\\"" => "34".to_string(),
        "\\\\" => "92".to_string(),
        "\\n" => "10".to_string(),
        "\\t" => "9".to_string(),
        "\\b" => "8".to_string(),
        "\\r" => "13".to_string(),
        "\\f" => "12".to_string(),
        "\\0" => "0".to_string(),
        _ if quotes_removed.len() == 4
            && quotes_removed.starts_with('\\')
            && quotes_removed[1..].chars().all(|ch| matches!(ch, '0'..='7')) =>
        {
            u32::from_str_radix(&quotes_removed[1..], 8)
                .ok()
                .filter(|value| *value <= 255)
                .map(|value| value.to_string())
                .unwrap_or_else(|| candidate.to_string())
        }
        _ => candidate.to_string(),
    }
}

fn promote_operator_token(tokens: &mut [Token]) {
    let content_end = tokens
        .iter()
        .position(|token| token.kind.is_comment())
        .unwrap_or(tokens.len());

    let content = &mut tokens[..content_end];
    let start_index = if content.len() >= 2
        && content[0].kind == TokenKind::Identifier
        && content[1].kind == TokenKind::Colon
    {
        2
    } else {
        0
    };

    if let Some(token) = content.get_mut(start_index) {
        if token.kind == TokenKind::Identifier {
            token.kind = TokenKind::Operator;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use crate::source::{SourceLine, SourceProgram};
    use crate::token::TokenKind;

    use super::Tokenizer;

    #[test]
    fn tokenizes_basic_instruction_line() {
        let tokenizer = Tokenizer;
        let line = SourceLine {
            file: PathBuf::from("sample.asm"),
            line_number: 1,
            text: "main: addi $t0, $zero, 1 # init".to_string(),
        };
        let mut diagnostics = Vec::new();
        let token_line = tokenizer.tokenize_line(&line, &mut diagnostics);

        let kinds: Vec<_> = token_line.tokens.iter().map(|token| token.kind).collect();
        assert_eq!(
            kinds,
            vec![
                TokenKind::Identifier,
                TokenKind::Colon,
                TokenKind::Operator,
                TokenKind::RegisterName,
                TokenKind::RegisterName,
                TokenKind::Integer5,
                TokenKind::Comment,
            ]
        );
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn tokenizes_character_literals_and_hex() {
        let tokenizer = Tokenizer;
        let line = SourceLine {
            file: PathBuf::from("sample.asm"),
            line_number: 2,
            text: ".byte 'A' 0xffff".to_string(),
        };
        let mut diagnostics = Vec::new();
        let token_line = tokenizer.tokenize_line(&line, &mut diagnostics);

        assert_eq!(token_line.tokens[0].kind, TokenKind::Directive);
        assert_eq!(token_line.tokens[1].lexeme, "65");
        assert_eq!(token_line.tokens[1].kind, TokenKind::Integer16U);
        assert_eq!(token_line.tokens[2].kind, TokenKind::Integer16U);
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn parses_octal_like_mars() {
        assert_eq!(super::parse_mips_i32("010"), Some(8));
    }

    #[test]
    fn does_not_confuse_label_plus_immediate_with_float_exponent() {
        let tokenizer = Tokenizer;
        let line = SourceLine {
            file: PathBuf::from("sample.asm"),
            line_number: 3,
            text: "la $a0, value+100000".to_string(),
        };
        let mut diagnostics = Vec::new();
        let token_line = tokenizer.tokenize_line(&line, &mut diagnostics);

        let lexemes: Vec<_> = token_line.tokens.iter().map(|token| token.lexeme.as_str()).collect();
        assert_eq!(lexemes, vec!["la", "$a0", "value", "+", "100000"]);
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn expands_cpp_function_macros() {
        let program = SourceProgram {
            path: PathBuf::from("cpp.asm"),
            lines: vec![
                SourceLine { file: PathBuf::from("cpp.asm"), line_number: 1, text: "#define LI(reg, imm) li reg, imm".to_string() },
                SourceLine { file: PathBuf::from("cpp.asm"), line_number: 2, text: "LI(v0, 10)".to_string() },
            ],
        };

        let tokenized = Tokenizer.tokenize_program(&program);
        assert!(tokenized.diagnostics.is_empty());
        assert_eq!(tokenized.lines.len(), 1);
        assert_eq!(tokenized.lines[0].processed_source, "li v0, 10");
    }

    #[test]
    fn expands_cpp_function_macros_with_space_before_paren() {
        let program = SourceProgram {
            path: PathBuf::from("cpp.asm"),
            lines: vec![
                SourceLine { file: PathBuf::from("cpp.asm"), line_number: 1, text: "#define LI(reg, imm) li reg, imm".to_string() },
                SourceLine { file: PathBuf::from("cpp.asm"), line_number: 2, text: "LI (v0, 10)".to_string() },
            ],
        };

        let tokenized = Tokenizer.tokenize_program(&program);
        assert!(tokenized.diagnostics.is_empty());
        assert_eq!(tokenized.lines.len(), 1);
        assert_eq!(tokenized.lines[0].processed_source, "li v0, 10");
    }

    #[test]
    fn expands_cpp_token_paste_macros() {
        let program = SourceProgram {
            path: PathBuf::from("cpp.asm"),
            lines: vec![
                SourceLine { file: PathBuf::from("cpp.asm"), line_number: 1, text: "#define HEAP_ADDR_HI 0x800f".to_string() },
                SourceLine { file: PathBuf::from("cpp.asm"), line_number: 2, text: "#define CatImpl(a, b) a ## b".to_string() },
                SourceLine { file: PathBuf::from("cpp.asm"), line_number: 3, text: "#define Cat(a, b) CatImpl(a, b)".to_string() },
                SourceLine { file: PathBuf::from("cpp.asm"), line_number: 4, text: "#define DADDR(lo) Cat(HEAP_ADDR_HI, lo)".to_string() },
                SourceLine { file: PathBuf::from("cpp.asm"), line_number: 5, text: "li v0, DADDR(0000)".to_string() },
            ],
        };

        let tokenized = Tokenizer.tokenize_program(&program);
        assert!(tokenized.diagnostics.is_empty());
        assert_eq!(tokenized.lines.len(), 1);
        assert_eq!(tokenized.lines[0].processed_source, "li v0, 0x800f0000");
    }

    #[test]
    fn tokenizes_bare_register_names() {
        let tokenizer = Tokenizer;
        let line = SourceLine {
            file: PathBuf::from("sample.asm"),
            line_number: 4,
            text: "addiu s0, zero, 1".to_string(),
        };
        let mut diagnostics = Vec::new();
        let token_line = tokenizer.tokenize_line(&line, &mut diagnostics);

        let kinds: Vec<_> = token_line.tokens.iter().map(|token| token.kind).collect();
        assert_eq!(
            kinds,
            vec![
                TokenKind::Operator,
                TokenKind::RegisterName,
                TokenKind::RegisterName,
                TokenKind::Integer5
            ]
        );
        assert!(diagnostics.is_empty());
    }

    #[test]
    fn resolves_local_numeric_labels() {
        let program = SourceProgram {
            path: PathBuf::from("local.asm"),
            lines: vec![
                SourceLine { file: PathBuf::from("local.asm"), line_number: 1, text: "1: addi $t0, $zero, 1".to_string() },
                SourceLine { file: PathBuf::from("local.asm"), line_number: 2, text: "bne $t0, $zero, 1b".to_string() },
                SourceLine { file: PathBuf::from("local.asm"), line_number: 3, text: "beq $t0, $zero, 2f".to_string() },
                SourceLine { file: PathBuf::from("local.asm"), line_number: 4, text: "2: nop".to_string() },
            ],
        };

        let tokenized = Tokenizer.tokenize_program(&program);
        assert!(tokenized.diagnostics.is_empty());
        let line1 = &tokenized.lines[0].tokens[0];
        let line2 = tokenized.lines[1].tokens.last().unwrap();
        let line3 = tokenized.lines[2].tokens.last().unwrap();
        let line4 = &tokenized.lines[3].tokens[0];
        assert_eq!(line1.lexeme, line2.lexeme);
        assert_eq!(line3.lexeme, line4.lexeme);
    }

    #[test]
    fn expands_include_files() {
        let root = temp_test_dir("include");
        let nested = root.join("nested.asm");
        let main = root.join("main.asm");

        fs::write(&nested, "addi $t1, $zero, 2\n").unwrap();
        fs::write(
            &main,
            format!(".include \"{}\"\naddi $t0, $zero, 1\n", nested.display()),
        )
        .unwrap();

        let program = SourceProgram::read(&main).unwrap();
        let tokenized = Tokenizer.tokenize_program(&program);

        assert!(tokenized.diagnostics.is_empty());
        assert_eq!(tokenized.lines.len(), 2);
        assert_eq!(tokenized.lines[0].file, nested);
        assert_eq!(tokenized.lines[1].file, main);
    }

    #[test]
    fn detects_recursive_include() {
        let root = temp_test_dir("recursive-include");
        let a = root.join("a.asm");
        let b = root.join("b.asm");

        fs::write(&a, ".include \"b.asm\"\n").unwrap();
        fs::write(&b, ".include \"a.asm\"\n").unwrap();

        let program = SourceProgram::read(&a).unwrap();
        let tokenized = Tokenizer.tokenize_program(&program);

        assert!(!tokenized.diagnostics.is_empty());
        assert!(tokenized
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("Recursive include")));
    }

    #[test]
    fn applies_eqv_substitutions_and_processed_source() {
        let program = SourceProgram {
            path: PathBuf::from("eqv.asm"),
            lines: vec![
                SourceLine {
                    file: PathBuf::from("eqv.asm"),
                    line_number: 1,
                    text: ".eqv LIMIT 100000".to_string(),
                },
                SourceLine {
                    file: PathBuf::from("eqv.asm"),
                    line_number: 2,
                    text: "li $v0, LIMIT".to_string(),
                },
            ],
        };

        let tokenized = Tokenizer.tokenize_program(&program);
        assert!(tokenized.diagnostics.is_empty());
        assert_eq!(tokenized.lines[1].processed_source, "li $v0, 100000");
        let lexemes: Vec<_> = tokenized.lines[1]
            .tokens
            .iter()
            .map(|token| token.lexeme.as_str())
            .collect();
        assert_eq!(lexemes, vec!["li", "$v0", "100000"]);
    }

    #[test]
    fn rejects_self_referential_eqv() {
        let program = SourceProgram {
            path: PathBuf::from("eqv.asm"),
            lines: vec![SourceLine {
                file: PathBuf::from("eqv.asm"),
                line_number: 1,
                text: ".eqv LIMIT LIMIT+1".to_string(),
            }],
        };

        let tokenized = Tokenizer.tokenize_program(&program);
        assert!(tokenized
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("Cannot substitute LIMIT for itself")));
    }

    fn temp_test_dir(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join("mars_rust_tests").join(name);
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }
}
