//! Shared data structures for the Ember compiler: spans, diagnostics, the
//! surface syntax tree and the typed IR that later phases consume.

use std::fmt;

pub mod syntax;
pub mod typed;

pub use syntax::*;
pub use typed::*;

/// Source location of a token or syntax node. Lines and columns are 1-based;
/// `start`/`end` are character offsets into the source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: u32,
    pub end: u32,
    pub line: u32,
    pub col: u32,
}

impl Span {
    pub fn new(start: u32, end: u32, line: u32, col: u32) -> Self {
        Self { start, end, line, col }
    }

    /// A span covering this span through the end of `other`.
    pub fn join(self, other: Span) -> Span {
        Span { start: self.start, end: other.end, line: self.line, col: self.col }
    }
}

/// A single compiler error, optionally anchored to source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub phase: &'static str,
    pub message: String,
    pub span: Option<Span>,
}

impl Diagnostic {
    pub fn new(phase: &'static str, message: impl Into<String>, span: Option<Span>) -> Self {
        Self { phase, message: message.into(), span }
    }

    /// Render with ANSI colors when `color` is true; the plain text is the
    /// same as the [`fmt::Display`] output.
    pub fn render_colored(&self, color: bool) -> String {
        if !color {
            return self.to_string();
        }
        match self.span {
            Some(s) if s.line > 0 => format!(
                "\x1b[1;31merror[{}]\x1b[0m: \x1b[1m{}\x1b[0m\n  \x1b[36m--> line {}, column {}\x1b[0m",
                self.phase, self.message, s.line, s.col
            ),
            _ => format!(
                "\x1b[1;31merror[{}]\x1b[0m: \x1b[1m{}\x1b[0m",
                self.phase, self.message
            ),
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.span {
            Some(s) if s.line > 0 => write!(
                f,
                "error[{}]: {}\n  --> line {}, column {}",
                self.phase, self.message, s.line, s.col
            ),
            _ => write!(f, "error[{}]: {}", self.phase, self.message),
        }
    }
}
