use std::path::PathBuf;

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct TokenLine {
    pub file: PathBuf,
    pub line_number: u32,
    pub source: String,
    pub processed_source: String,
    pub tokens: Vec<Token>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Token {
    pub kind: TokenKind,
    pub lexeme: String,
    pub span: SourceSpan,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceSpan {
    pub file: PathBuf,
    pub line: u32,
    pub column: u32,
    pub length: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TokenKind {
    Comment,
    Directive,
    Operator,
    RegisterName,
    RegisterNumber,
    FpRegisterName,
    Identifier,
    LeftParen,
    RightParen,
    Integer5,
    Integer16,
    Integer16U,
    Integer32,
    Integer64,
    RealNumber,
    QuotedString,
    Plus,
    Minus,
    Star,
    Ampersand,
    Pipe,
    ShiftLeft,
    ShiftRight,
    Colon,
    MacroParameter,
    LocalLabelRef,
    Error,
}

impl TokenKind {
    pub fn is_comment(self) -> bool {
        matches!(self, Self::Comment)
    }

    pub fn is_identifier_like(self) -> bool {
        matches!(self, Self::Identifier | Self::Operator)
    }
}
