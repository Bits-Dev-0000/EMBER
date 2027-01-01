//! Lexer for Ember source text.

use ember_ast::{Diagnostic, Span};

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Ident(String),
    Int(i64),
    Float(f64),
    Str(String),
    // A character literal such as `'a'`. Ember values it as a one-character
    // `String`; there is no separate `Char` type.
    // Keywords
    Fn,
    Let,
    Var,
    Return,
    If,
    Else,
    While,
    Loop,
    For,
    Break,
    Continue,
    True,
    False,
    Struct,
    Enum,
    Match,
    Impl,
    Trait,
    Import,
    Pub,
    Mod,
    Use,
    Export,
    // Punctuation and operators
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Dot,
    DotDot,
    Colon,
    ColonColon,
    Question,
    Arrow,
    FatArrow,
    Pipe,
    Semicolon,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Eq,
    EqEq,
    Bang,
    BangEq,
    Lt,
    Gt,
    LtEq,
    GtEq,
    AndAnd,
    OrOr,
    Eof,
}

impl TokenKind {
    /// Human-readable description used in parser error messages.
    pub fn describe(&self) -> String {
        match self {
            TokenKind::Ident(name) => format!("identifier `{name}`"),
            TokenKind::Int(v) => format!("integer `{v}`"),
            TokenKind::Float(v) => format!("float `{v}`"),
            TokenKind::Str(_) => "string literal".to_string(),
            TokenKind::Eof => "end of file".to_string(),
            other => format!("`{}`", other.symbol()),
        }
    }

    fn symbol(&self) -> &'static str {
        match self {
            TokenKind::Fn => "fn",
            TokenKind::Let => "let",
            TokenKind::Var => "var",
            TokenKind::Return => "return",
            TokenKind::If => "if",
            TokenKind::Else => "else",
            TokenKind::While => "while",
            TokenKind::Loop => "loop",
            TokenKind::For => "for",
            TokenKind::Break => "break",
            TokenKind::Continue => "continue",
            TokenKind::True => "true",
            TokenKind::False => "false",
            TokenKind::Struct => "struct",
            TokenKind::Enum => "enum",
            TokenKind::Match => "match",
            TokenKind::Impl => "impl",
            TokenKind::Trait => "trait",
            TokenKind::Import => "import",
            TokenKind::Pub => "pub",
            TokenKind::Mod => "mod",
            TokenKind::Use => "use",
            TokenKind::Export => "export",
            TokenKind::LParen => "(",
            TokenKind::RParen => ")",
            TokenKind::LBrace => "{",
            TokenKind::RBrace => "}",
            TokenKind::LBracket => "[",
            TokenKind::RBracket => "]",
            TokenKind::Comma => ",",
            TokenKind::Dot => ".",
            TokenKind::DotDot => "..",
            TokenKind::Colon => ":",
            TokenKind::ColonColon => "::",
            TokenKind::Question => "?",
            TokenKind::Arrow => "->",
            TokenKind::FatArrow => "=>",
            TokenKind::Pipe => "|",
            TokenKind::Semicolon => ";",
            TokenKind::Plus => "+",
            TokenKind::Minus => "-",
            TokenKind::Star => "*",
            TokenKind::Slash => "/",
            TokenKind::Percent => "%",
            TokenKind::Eq => "=",
            TokenKind::EqEq => "==",
            TokenKind::Bang => "!",
            TokenKind::BangEq => "!=",
            TokenKind::Lt => "<",
            TokenKind::Gt => ">",
            TokenKind::LtEq => "<=",
            TokenKind::GtEq => ">=",
            TokenKind::AndAnd => "&&",
            TokenKind::OrOr => "||",
            TokenKind::Ident(_) | TokenKind::Int(_) | TokenKind::Float(_) | TokenKind::Str(_) | TokenKind::Eof => "",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

fn err(message: impl Into<String>, span: Span) -> Diagnostic {
    Diagnostic::new("lex", message, Some(span))
}

fn keyword(word: &str) -> Option<TokenKind> {
    Some(match word {
        "fn" => TokenKind::Fn,
        "let" => TokenKind::Let,
        "var" => TokenKind::Var,
        "return" => TokenKind::Return,
        "if" => TokenKind::If,
        "else" => TokenKind::Else,
        "while" => TokenKind::While,
        "loop" => TokenKind::Loop,
        "for" => TokenKind::For,
        "break" => TokenKind::Break,
        "continue" => TokenKind::Continue,
        "true" => TokenKind::True,
        "false" => TokenKind::False,
        "struct" => TokenKind::Struct,
        "enum" => TokenKind::Enum,
        "match" => TokenKind::Match,
        "impl" => TokenKind::Impl,
        "trait" => TokenKind::Trait,
        "import" => TokenKind::Import,
        "pub" => TokenKind::Pub,
        "mod" => TokenKind::Mod,
        "use" => TokenKind::Use,
        "export" => TokenKind::Export,
        _ => return None,
    })
}

struct Lexer {
    chars: Vec<char>,
    pos: usize,
    line: u32,
    col: u32,
}

impl Lexer {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.pos + offset).copied()
    }

    fn advance(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        if c == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(c)
    }

    fn span(&self, start: usize, line: u32, col: u32) -> Span {
        Span::new(start as u32, self.pos as u32, line, col)
    }

    fn skip_trivia(&mut self) -> Result<(), Diagnostic> {
        loop {
            match self.peek() {
                Some(' ' | '\t' | '\r' | '\n') => {
                    self.advance();
                }
                Some('/') if self.peek_at(1) == Some('/') => {
                    while let Some(c) = self.peek() {
                        if c == '\n' {
                            break;
                        }
                        self.advance();
                    }
                }
                Some('/') if self.peek_at(1) == Some('*') => {
                    let (start, line, col) = (self.pos, self.line, self.col);
                    self.advance();
                    self.advance();
                    loop {
                        match self.peek() {
                            None => {
                                return Err(err(
                                    "unterminated block comment",
                                    self.span(start, line, col),
                                ))
                            }
                            Some('*') if self.peek_at(1) == Some('/') => {
                                self.advance();
                                self.advance();
                                break;
                            }
                            Some(_) => {
                                self.advance();
                            }
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn lex_string(&mut self, start: usize, line: u32, col: u32) -> Result<Token, Diagnostic> {
        self.advance(); // opening quote
        let mut value = String::new();
        loop {
            match self.peek() {
                None => return Err(err("unterminated string literal", self.span(start, line, col))),
                Some('\n') => {
                    return Err(err(
                        "unterminated string literal (newline in string)",
                        self.span(start, line, col),
                    ))
                }
                Some('"') => {
                    self.advance();
                    break;
                }
                Some('\\') => {
                    let esc_start = self.pos;
                    self.advance();
                    let Some(esc) = self.advance() else {
                        return Err(err("unterminated string literal", self.span(start, line, col)));
                    };
                    let decoded = match esc {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        '\\' => '\\',
                        '"' => '"',
                        '0' => '\0',
                        other => {
                            return Err(err(
                                format!("invalid escape sequence `\\{other}` in string literal"),
                                self.span(esc_start, self.line, self.col),
                            ))
                        }
                    };
                    value.push(decoded);
                }
                Some(c) => {
                    self.advance();
                    value.push(c);
                }
            }
        }
        Ok(Token { kind: TokenKind::Str(value), span: self.span(start, line, col) })
    }

    fn lex_number(&mut self, start: usize, line: u32, col: u32) -> Result<Token, Diagnostic> {
        // Hexadecimal integers: `0xFF`, `0xDEAD_BEEF`.
        if self.peek() == Some('0') && matches!(self.peek_at(1), Some('x' | 'X')) {
            self.advance();
            self.advance();
            let digits_start = self.pos;
            while matches!(self.peek(), Some(c) if c.is_ascii_hexdigit() || c == '_') {
                self.advance();
            }
            let raw: String = self.chars[digits_start..self.pos].iter().collect();
            let span = self.span(start, line, col);
            if raw.is_empty() || raw.chars().all(|c| c == '_') {
                return Err(err("invalid hex literal: expected hex digits after `0x`", span));
            }
            if matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || c == '_') {
                let bad = self.peek().unwrap();
                return Err(err(
                    format!("invalid number literal: unexpected `{bad}` after hex digits"),
                    span,
                ));
            }
            let clean: String = raw.chars().filter(|c| *c != '_').collect();
            let value = i64::from_str_radix(&clean, 16)
                .map_err(|_| err(format!("hex literal `0x{raw}` is out of range for `Int` (64-bit signed)"), span))?;
            return Ok(Token { kind: TokenKind::Int(value), span });
        }

        while matches!(self.peek(), Some('0'..='9' | '_')) {
            self.advance();
        }
        let mut is_float = false;
        if self.peek() == Some('.') && matches!(self.peek_at(1), Some('0'..='9')) {
            is_float = true;
            self.advance();
            while matches!(self.peek(), Some('0'..='9' | '_')) {
                self.advance();
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            is_float = true;
            self.advance();
            if matches!(self.peek(), Some('+' | '-')) {
                self.advance();
            }
            let exp_start = self.pos;
            while matches!(self.peek(), Some('0'..='9' | '_')) {
                self.advance();
            }
            let exp: String = self.chars[exp_start..self.pos].iter().collect();
            if exp.is_empty() || exp.chars().all(|c| c == '_') {
                let span = self.span(start, line, col);
                return Err(err("invalid float literal: expected exponent digits after `e`", span));
            }
        }
        let raw: String = self.chars[start..self.pos].iter().collect();
        let span = self.span(start, line, col);
        if matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || c == '_') {
            let bad = self.peek().unwrap();
            return Err(err(
                format!("invalid number literal: unexpected `{bad}` after digits"),
                span,
            ));
        }
        let text: String = raw.chars().filter(|c| *c != '_').collect();
        if is_float {
            let value = text
                .parse::<f64>()
                .map_err(|_| err(format!("invalid float literal `{raw}`"), span))?;
            Ok(Token { kind: TokenKind::Float(value), span })
        } else {
            let value = text.parse::<i64>().map_err(|_| {
                err(
                    format!("integer literal `{raw}` is out of range for `Int` (64-bit signed)"),
                    span,
                )
            })?;
            Ok(Token { kind: TokenKind::Int(value), span })
        }
    }

    fn lex_char(&mut self, start: usize, line: u32, col: u32) -> Result<Token, Diagnostic> {
        self.advance(); // opening quote
        let value = match self.peek() {
            None => return Err(err("unterminated character literal", self.span(start, line, col))),
            Some('\n') => {
                return Err(err(
                    "unterminated character literal (newline in literal)",
                    self.span(start, line, col),
                ))
            }
            Some('\\') => {
                let esc_start = self.pos;
                self.advance();
                let Some(esc) = self.advance() else {
                    return Err(err("unterminated character literal", self.span(start, line, col)));
                };
                match esc {
                    'n' => '\n',
                    't' => '\t',
                    'r' => '\r',
                    '\\' => '\\',
                    '\'' => '\'',
                    '"' => '"',
                    '0' => '\0',
                    other => {
                        return Err(err(
                            format!("invalid escape sequence `\\{other}` in character literal"),
                            self.span(esc_start, self.line, self.col),
                        ))
                    }
                }
            }
            Some(c) => {
                self.advance();
                c
            }
        };
        if self.peek() != Some('\'') {
            return Err(err(
                "character literal must contain exactly one character",
                self.span(start, line, col),
            ));
        }
        self.advance(); // closing quote
        Ok(Token {
            kind: TokenKind::Str(value.to_string()),
            span: self.span(start, line, col),
        })
    }

    fn lex_ident(&mut self, start: usize, line: u32, col: u32) -> Token {
        while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || c == '_') {
            self.advance();
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        let kind = keyword(&text).unwrap_or(TokenKind::Ident(text));
        Token { kind, span: self.span(start, line, col) }
    }
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

/// Tokenize `source`, including a trailing [`TokenKind::Eof`] token.
pub fn lex(source: &str) -> Result<Vec<Token>, Diagnostic> {
    let mut lx = Lexer { chars: source.chars().collect(), pos: 0, line: 1, col: 1 };
    let mut tokens = Vec::new();
    loop {
        lx.skip_trivia()?;
        let (start, line, col) = (lx.pos, lx.line, lx.col);
        let Some(c) = lx.peek() else {
            tokens.push(Token { kind: TokenKind::Eof, span: lx.span(start, line, col) });
            return Ok(tokens);
        };
        let token = match c {
            '"' => lx.lex_string(start, line, col)?,
            '\'' => lx.lex_char(start, line, col)?,
            '0'..='9' => lx.lex_number(start, line, col)?,
            c if is_ident_start(c) => lx.lex_ident(start, line, col),
            _ => {
                lx.advance();
                let kind = match c {
                    '(' => TokenKind::LParen,
                    ')' => TokenKind::RParen,
                    '{' => TokenKind::LBrace,
                    '}' => TokenKind::RBrace,
                    '[' => TokenKind::LBracket,
                    ']' => TokenKind::RBracket,
                    ',' => TokenKind::Comma,
                    '.' => {
                        if lx.peek() == Some('.') {
                            lx.advance();
                            TokenKind::DotDot
                        } else {
                            TokenKind::Dot
                        }
                    }
                    ':' => {
                        if lx.peek() == Some(':') {
                            lx.advance();
                            TokenKind::ColonColon
                        } else {
                            TokenKind::Colon
                        }
                    }
                    ';' => TokenKind::Semicolon,
                    '?' => TokenKind::Question,
                    '+' => TokenKind::Plus,
                    '*' => TokenKind::Star,
                    '/' => TokenKind::Slash,
                    '%' => TokenKind::Percent,
                    '-' => {
                        if lx.peek() == Some('>') {
                            lx.advance();
                            TokenKind::Arrow
                        } else {
                            TokenKind::Minus
                        }
                    }
                    '=' => {
                        if lx.peek() == Some('=') {
                            lx.advance();
                            TokenKind::EqEq
                        } else if lx.peek() == Some('>') {
                            lx.advance();
                            TokenKind::FatArrow
                        } else {
                            TokenKind::Eq
                        }
                    }
                    '!' => {
                        if lx.peek() == Some('=') {
                            lx.advance();
                            TokenKind::BangEq
                        } else {
                            TokenKind::Bang
                        }
                    }
                    '<' => {
                        if lx.peek() == Some('=') {
                            lx.advance();
                            TokenKind::LtEq
                        } else {
                            TokenKind::Lt
                        }
                    }
                    '>' => {
                        if lx.peek() == Some('=') {
                            lx.advance();
                            TokenKind::GtEq
                        } else {
                            TokenKind::Gt
                        }
                    }
                    '&' if lx.peek() == Some('&') => {
                        lx.advance();
                        TokenKind::AndAnd
                    }
                    '|' => {
                        if lx.peek() == Some('|') {
                            lx.advance();
                            TokenKind::OrOr
                        } else {
                            TokenKind::Pipe
                        }
                    }
                    other => {
                        let span = lx.span(start, line, col);
                        let hint = match other {
                            '&' => " (did you mean `&&`?)",
                            _ => "",
                        };
                        return Err(err(
                            format!("unexpected character `{other}`{hint}"),
                            span,
                        ));
                    }
                };
                Token { kind, span: lx.span(start, line, col) }
            }
        };
        tokens.push(token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<TokenKind> {
        lex(src).unwrap().into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn lexes_hello_example() {
        let src = "fn main() {\n    let user = \"Developer\"\n    print(user)\n}\n";
        assert_eq!(
            kinds(src),
            vec![
                TokenKind::Fn,
                TokenKind::Ident("main".into()),
                TokenKind::LParen,
                TokenKind::RParen,
                TokenKind::LBrace,
                TokenKind::Let,
                TokenKind::Ident("user".into()),
                TokenKind::Eq,
                TokenKind::Str("Developer".into()),
                TokenKind::Ident("print".into()),
                TokenKind::LParen,
                TokenKind::Ident("user".into()),
                TokenKind::RParen,
                TokenKind::RBrace,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn lexes_numbers() {
        assert_eq!(
            kinds("0 42 3.5 10 0.25"),
            vec![
                TokenKind::Int(0),
                TokenKind::Int(42),
                TokenKind::Float(3.5),
                TokenKind::Int(10),
                TokenKind::Float(0.25),
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn lexes_hex_underscores_exponents_and_chars() {
        assert_eq!(
            kinds("0xFF 1_000 1.5e2 1e3 2.5E-1 'a' '\\n'"),
            vec![
                TokenKind::Int(255),
                TokenKind::Int(1000),
                TokenKind::Float(150.0),
                TokenKind::Float(1000.0),
                TokenKind::Float(0.25),
                TokenKind::Str("a".into()),
                TokenKind::Str("\n".into()),
                TokenKind::Eof,
            ]
        );
        assert!(lex("0x").unwrap_err().message.contains("invalid hex literal"));
        assert!(lex("'ab'").unwrap_err().message.contains("exactly one character"));
        assert!(lex("1e").unwrap_err().message.contains("exponent digits"));
    }

    #[test]
    fn lexes_operators_and_punctuation() {
        assert_eq!(
            kinds("-> : , ; + - * / % == = != ! < <= > >= && ||"),
            vec![
                TokenKind::Arrow,
                TokenKind::Colon,
                TokenKind::Comma,
                TokenKind::Semicolon,
                TokenKind::Plus,
                TokenKind::Minus,
                TokenKind::Star,
                TokenKind::Slash,
                TokenKind::Percent,
                TokenKind::EqEq,
                TokenKind::Eq,
                TokenKind::BangEq,
                TokenKind::Bang,
                TokenKind::Lt,
                TokenKind::LtEq,
                TokenKind::Gt,
                TokenKind::GtEq,
                TokenKind::AndAnd,
                TokenKind::OrOr,
                TokenKind::Eof,
            ]
        );
    }

    #[test]
    fn lexes_string_escapes() {
        assert_eq!(
            kinds(r#""a\nb\t\"c\"\\\0""#),
            vec![TokenKind::Str("a\nb\t\"c\"\\\0".into()), TokenKind::Eof]
        );
    }

    #[test]
    fn skips_comments() {
        assert_eq!(
            kinds("1 // line comment\n/* block\ncomment */ 2"),
            vec![TokenKind::Int(1), TokenKind::Int(2), TokenKind::Eof]
        );
    }

    #[test]
    fn tracks_line_and_column() {
        let tokens = lex("let x = 1\n  x").unwrap();
        let x_use = &tokens[4];
        assert_eq!(x_use.kind, TokenKind::Ident("x".into()));
        assert_eq!((x_use.span.line, x_use.span.col), (2, 3));
    }

    #[test]
    fn rejects_unterminated_string() {
        let d = lex("let s = \"abc").unwrap_err();
        assert_eq!(d.phase, "lex");
        assert!(d.message.contains("unterminated string"), "{}", d.message);
        assert_eq!(d.span.unwrap().line, 1);
    }

    #[test]
    fn rejects_bad_escape() {
        let d = lex(r#""\q""#).unwrap_err();
        assert!(d.message.contains("invalid escape sequence"), "{}", d.message);
    }

    #[test]
    fn rejects_unexpected_character() {
        let d = lex("let x = 1 @ 2").unwrap_err();
        assert!(d.message.contains("unexpected character `@`"), "{}", d.message);
        assert_eq!(d.span.unwrap().col, 11);
    }

    #[test]
    fn rejects_integer_overflow() {
        let d = lex("99999999999999999999999").unwrap_err();
        assert!(d.message.contains("out of range"), "{}", d.message);
    }

    #[test]
    fn rejects_number_with_trailing_letters() {
        let d = lex("12abc").unwrap_err();
        assert!(d.message.contains("invalid number literal"), "{}", d.message);
    }

    #[test]
    fn rejects_unterminated_block_comment() {
        let d = lex("/* nope").unwrap_err();
        assert!(d.message.contains("unterminated block comment"), "{}", d.message);
    }
}
