//! Recursive-descent parser for Ember.
//!
//! Statements are separated by newlines or `;`. The lexer does not emit
//! newline tokens, so the parser compares source lines to decide whether a
//! statement ended.

use ember_ast::*;
use ember_lexer::{lex, Token, TokenKind};
use std::mem::discriminant;

/// Lex and parse `source` into a surface syntax tree.
pub fn parse(source: &str) -> Result<Program, Diagnostic> {
    let tokens = lex(source)?;
    parse_tokens(&tokens)
}

/// Parse an already lexed token stream (must end with [`TokenKind::Eof`]).
pub fn parse_tokens(tokens: &[Token]) -> Result<Program, Diagnostic> {
    let mut parser = Parser { tokens, pos: 0 };
    parser.parse_program()
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &'a Token {
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn prev(&self) -> &'a Token {
        &self.tokens[self.pos.saturating_sub(1)]
    }

    fn at(&self, kind: &TokenKind) -> bool {
        discriminant(&self.peek().kind) == discriminant(kind)
    }

    fn bump(&mut self) -> &'a Token {
        let tok = self.peek();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        tok
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn error(&self, message: impl Into<String>) -> Diagnostic {
        Diagnostic::new("parse", message, Some(self.peek().span))
    }

    fn expect(&mut self, kind: &TokenKind, what: &str) -> Result<&'a Token, Diagnostic> {
        if self.at(kind) {
            Ok(self.bump())
        } else {
            Err(self.error(format!(
                "expected {what}, found {}",
                self.peek().kind.describe()
            )))
        }
    }

    fn expect_ident(&mut self, what: &str) -> Result<(String, Span), Diagnostic> {
        let tok = self.peek();
        match &tok.kind {
            TokenKind::Ident(name) => {
                let name = name.clone();
                let span = tok.span;
                self.bump();
                Ok((name, span))
            }
            _ => Err(self.error(format!(
                "expected {what}, found {}",
                tok.kind.describe()
            ))),
        }
    }

    // ----- items ---------------------------------------------------------

    fn parse_program(&mut self) -> Result<Program, Diagnostic> {
        let mut items = Vec::new();
        while !self.at(&TokenKind::Eof) {
            if self.eat(&TokenKind::Semicolon) {
                continue;
            }
            if !self.at(&TokenKind::Fn) {
                return Err(self.error(format!(
                    "expected `fn` to start a function, found {}",
                    self.peek().kind.describe()
                )));
            }
            items.push(self.parse_fn()?);
        }
        Ok(Program { items })
    }

    fn parse_fn(&mut self) -> Result<FnDecl, Diagnostic> {
        let fn_tok = self.bump(); // `fn`
        let (name, name_span) = self.expect_ident("a function name")?;
        self.expect(&TokenKind::LParen, "`(` after function name")?;

        let mut params = Vec::new();
        while !self.at(&TokenKind::RParen) {
            let (pname, pname_span) = self.expect_ident("a parameter name")?;
            self.expect(&TokenKind::Colon, "`:` after parameter name")?;
            let ty = self.parse_type()?;
            let span = pname_span.join(ty.span);
            params.push(Param { name: pname, name_span: pname_span, ty, span });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::RParen, "`)` after parameters")?;

        let ret = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let body = self.parse_block()?;
        let span = fn_tok.span.join(body.span);
        Ok(FnDecl { name, name_span, params, ret, body, span })
    }

    fn parse_type(&mut self) -> Result<TypeExpr, Diagnostic> {
        let (name, span) = self.expect_ident("a type name")?;
        Ok(TypeExpr { name, span })
    }

    // ----- statements ----------------------------------------------------

    fn parse_block(&mut self) -> Result<Block, Diagnostic> {
        let open = self.expect(&TokenKind::LBrace, "`{`")?;
        let mut stmts = Vec::new();
        while !self.at(&TokenKind::RBrace) {
            if self.at(&TokenKind::Eof) {
                return Err(self.error("unterminated block: expected `}`"));
            }
            stmts.push(self.parse_stmt()?);
        }
        let close = self.bump(); // `}`
        Ok(Block { stmts, span: open.span.join(close.span) })
    }

    fn parse_stmt(&mut self) -> Result<Stmt, Diagnostic> {
        if self.at(&TokenKind::Fn) {
            return Err(self.error("nested functions are not supported"));
        }
        if self.at(&TokenKind::Let) || self.at(&TokenKind::Var) {
            return self.parse_let();
        }
        if self.at(&TokenKind::Return) {
            return self.parse_return();
        }
        if self.at(&TokenKind::If) {
            let if_stmt = self.parse_if()?;
            self.finish_stmt()?;
            return Ok(Stmt::If(if_stmt));
        }
        if self.at(&TokenKind::While) {
            return self.parse_while();
        }
        self.parse_expr_or_assign()
    }

    /// Consume an optional `;` run, then require the next statement to start
    /// on a later line (or the block / file to end).
    fn finish_stmt(&mut self) -> Result<(), Diagnostic> {
        if self.at(&TokenKind::Semicolon) {
            while self.eat(&TokenKind::Semicolon) {}
            return Ok(());
        }
        if self.at(&TokenKind::RBrace) || self.at(&TokenKind::Eof) {
            return Ok(());
        }
        if self.peek().span.line > self.prev().span.line {
            return Ok(());
        }
        Err(self.error(format!(
            "expected newline or `;` after statement, found {}",
            self.peek().kind.describe()
        )))
    }

    fn parse_let(&mut self) -> Result<Stmt, Diagnostic> {
        let kw = self.bump();
        let mutable = discriminant(&kw.kind) == discriminant(&TokenKind::Var);
        let (name, name_span) = self.expect_ident("a variable name")?;
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        self.expect(&TokenKind::Eq, "`=` in binding")?;
        let value = self.parse_expr()?;
        self.finish_stmt()?;
        let span = kw.span.join(value.span);
        Ok(Stmt::Let { mutable, name, name_span, ty, value, span })
    }

    fn parse_return(&mut self) -> Result<Stmt, Diagnostic> {
        let kw = self.bump();
        let bare = self.at(&TokenKind::RBrace)
            || self.at(&TokenKind::Eof)
            || self.at(&TokenKind::Semicolon)
            || self.peek().span.line > kw.span.line;
        let value = if bare { None } else { Some(self.parse_expr()?) };
        self.finish_stmt()?;
        let end = value.as_ref().map(|v| v.span).unwrap_or(kw.span);
        Ok(Stmt::Return { value, span: kw.span.join(end) })
    }

    fn parse_if(&mut self) -> Result<IfStmt, Diagnostic> {
        let kw = self.expect(&TokenKind::If, "`if`")?;
        let cond = self.parse_expr()?;
        let then_block = self.parse_block()?;
        let mut end = then_block.span;
        let else_branch = if self.eat(&TokenKind::Else) {
            if self.at(&TokenKind::If) {
                let inner = self.parse_if()?;
                end = inner.span;
                Some(ElseBranch::If(Box::new(inner)))
            } else {
                let block = self.parse_block()?;
                end = block.span;
                Some(ElseBranch::Block(block))
            }
        } else {
            None
        };
        Ok(IfStmt { cond, then_block, else_branch, span: kw.span.join(end) })
    }

    fn parse_while(&mut self) -> Result<Stmt, Diagnostic> {
        let kw = self.expect(&TokenKind::While, "`while`")?;
        let cond = self.parse_expr()?;
        let body = self.parse_block()?;
        let span = kw.span.join(body.span);
        self.finish_stmt()?;
        Ok(Stmt::While { cond, body, span })
    }

    fn parse_expr_or_assign(&mut self) -> Result<Stmt, Diagnostic> {
        let target = self.parse_expr()?;
        if self.eat(&TokenKind::Eq) {
            let value = self.parse_expr()?;
            let span = target.span.join(value.span);
            self.finish_stmt()?;
            Ok(Stmt::Assign { target, value, span })
        } else {
            self.finish_stmt()?;
            Ok(Stmt::Expr(target))
        }
    }

    // ----- expressions ---------------------------------------------------

    fn parse_expr(&mut self) -> Result<Expr, Diagnostic> {
        self.parse_binary(0)
    }

    fn peek_binop(&self, level: usize) -> Option<BinOp> {
        Some(match (level, &self.peek().kind) {
            (0, TokenKind::OrOr) => BinOp::Or,
            (1, TokenKind::AndAnd) => BinOp::And,
            (2, TokenKind::EqEq) => BinOp::Eq,
            (2, TokenKind::BangEq) => BinOp::Ne,
            (3, TokenKind::Lt) => BinOp::Lt,
            (3, TokenKind::Gt) => BinOp::Gt,
            (3, TokenKind::LtEq) => BinOp::Le,
            (3, TokenKind::GtEq) => BinOp::Ge,
            (4, TokenKind::Plus) => BinOp::Add,
            (4, TokenKind::Minus) => BinOp::Sub,
            (5, TokenKind::Star) => BinOp::Mul,
            (5, TokenKind::Slash) => BinOp::Div,
            (5, TokenKind::Percent) => BinOp::Rem,
            _ => return None,
        })
    }

    fn parse_binary(&mut self, level: usize) -> Result<Expr, Diagnostic> {
        if level > 5 {
            return self.parse_unary();
        }
        let mut lhs = self.parse_binary(level + 1)?;
        while let Some(op) = self.peek_binop(level) {
            self.bump();
            let rhs = self.parse_binary(level + 1)?;
            let span = lhs.span.join(rhs.span);
            lhs = Expr {
                kind: ExprKind::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) },
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<Expr, Diagnostic> {
        let op = match self.peek().kind {
            TokenKind::Minus => Some(UnaryOp::Neg),
            TokenKind::Bang => Some(UnaryOp::Not),
            _ => None,
        };
        if let Some(op) = op {
            let tok = self.bump();
            let operand = self.parse_unary()?;
            let span = tok.span.join(operand.span);
            return Ok(Expr {
                kind: ExprKind::Unary { op, operand: Box::new(operand) },
                span,
            });
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<Expr, Diagnostic> {
        let tok = self.peek();
        let span = tok.span;
        match &tok.kind {
            TokenKind::Int(v) => {
                let v = *v;
                self.bump();
                Ok(Expr { kind: ExprKind::Int(v), span })
            }
            TokenKind::Float(v) => {
                let v = *v;
                self.bump();
                Ok(Expr { kind: ExprKind::Float(v), span })
            }
            TokenKind::Str(v) => {
                let v = v.clone();
                self.bump();
                Ok(Expr { kind: ExprKind::Str(v), span })
            }
            TokenKind::True | TokenKind::False => {
                let v = matches!(tok.kind, TokenKind::True);
                self.bump();
                Ok(Expr { kind: ExprKind::Bool(v), span })
            }
            TokenKind::Ident(name) => {
                let name = name.clone();
                self.bump();
                if self.at(&TokenKind::LParen) {
                    self.bump();
                    let mut args = Vec::new();
                    while !self.at(&TokenKind::RParen) {
                        args.push(self.parse_expr()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    let close = self.expect(&TokenKind::RParen, "`)` after arguments")?;
                    Ok(Expr {
                        kind: ExprKind::Call { name, name_span: span, args },
                        span: span.join(close.span),
                    })
                } else {
                    Ok(Expr { kind: ExprKind::Var(name), span })
                }
            }
            TokenKind::LParen => {
                self.bump();
                let inner = self.parse_expr()?;
                let close = self.expect(&TokenKind::RParen, "`)`")?;
                Ok(Expr { kind: inner.kind, span: span.join(close.span) })
            }
            other => Err(Diagnostic::new(
                "parse",
                format!("expected expression, found {}", other.describe()),
                Some(span),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expr_of(stmt: &Stmt) -> &Expr {
        match stmt {
            Stmt::Expr(e) => e,
            other => panic!("expected expression statement, got {other:?}"),
        }
    }

    #[test]
    fn parses_hello_example() {
        let src = r#"
fn greet(name: String) -> String {
    return "Hello, " + name
}

fn main() {
    let user = "Developer"
    print(greet(user))
}
"#;
        let program = parse(src).unwrap();
        assert_eq!(program.items.len(), 2);
        let greet = &program.items[0];
        assert_eq!(greet.name, "greet");
        assert_eq!(greet.params.len(), 1);
        assert_eq!(greet.params[0].name, "name");
        assert_eq!(greet.params[0].ty.name, "String");
        assert_eq!(greet.ret.as_ref().unwrap().name, "String");
        assert_eq!(greet.body.stmts.len(), 1);
        assert!(matches!(greet.body.stmts[0], Stmt::Return { .. }));
        let main = &program.items[1];
        assert_eq!(main.name, "main");
        assert!(main.ret.is_none());
        assert!(matches!(main.body.stmts[0], Stmt::Let { mutable: false, .. }));
        assert!(matches!(main.body.stmts[1], Stmt::Expr(Expr { kind: ExprKind::Call { .. }, .. })));
    }

    #[test]
    fn respects_precedence() {
        let program = parse("fn main() { 1 + 2 * 3 }").unwrap();
        let expr = expr_of(&program.items[0].body.stmts[0]);
        match &expr.kind {
            ExprKind::Binary { op: BinOp::Add, lhs, rhs } => {
                assert!(matches!(lhs.kind, ExprKind::Int(1)));
                assert!(matches!(rhs.kind, ExprKind::Binary { op: BinOp::Mul, .. }));
            }
            other => panic!("unexpected expr: {other:?}"),
        }
    }

    #[test]
    fn logical_and_comparison_precedence() {
        let program = parse("fn main() { a || b && c == 1 }").unwrap();
        let expr = expr_of(&program.items[0].body.stmts[0]);
        match &expr.kind {
            ExprKind::Binary { op: BinOp::Or, rhs, .. } => match &rhs.kind {
                ExprKind::Binary { op: BinOp::And, rhs, .. } => {
                    assert!(matches!(rhs.kind, ExprKind::Binary { op: BinOp::Eq, .. }));
                }
                other => panic!("unexpected rhs: {other:?}"),
            },
            other => panic!("unexpected expr: {other:?}"),
        }
    }

    #[test]
    fn left_associative_subtraction() {
        let program = parse("fn main() { 1 - 2 - 3 }").unwrap();
        let expr = expr_of(&program.items[0].body.stmts[0]);
        match &expr.kind {
            ExprKind::Binary { op: BinOp::Sub, lhs, rhs } => {
                assert!(matches!(lhs.kind, ExprKind::Binary { op: BinOp::Sub, .. }));
                assert!(matches!(rhs.kind, ExprKind::Int(3)));
            }
            other => panic!("unexpected expr: {other:?}"),
        }
    }

    #[test]
    fn parses_if_else_if_chain() {
        let src = r#"
fn main() {
    let x = 1
    if x == 1 {
        print("one")
    } else if x == 2 {
        print("two")
    } else {
        print("many")
    }
}
"#;
        let program = parse(src).unwrap();
        let if_stmt = match &program.items[0].body.stmts[1] {
            Stmt::If(i) => i,
            other => panic!("expected if, got {other:?}"),
        };
        match &if_stmt.else_branch {
            Some(ElseBranch::If(inner)) => assert!(matches!(inner.else_branch, Some(ElseBranch::Block(_)))),
            other => panic!("expected else-if, got {other:?}"),
        }
    }

    #[test]
    fn parses_while_and_assignment() {
        let src = "fn main() {\n    var i = 0\n    while i < 3 {\n        i = i + 1\n    }\n}\n";
        let program = parse(src).unwrap();
        let while_stmt = &program.items[0].body.stmts[1];
        match while_stmt {
            Stmt::While { body, .. } => {
                assert!(matches!(body.stmts[0], Stmt::Assign { .. }));
            }
            other => panic!("expected while, got {other:?}"),
        }
    }

    #[test]
    fn semicolons_are_optional() {
        parse("fn main() { let a = 1; let b = 2; print(a + b); }").unwrap();
    }

    #[test]
    fn requires_statement_separator() {
        let d = parse("fn main() { let a = 1 let b = 2 }").unwrap_err();
        assert!(d.message.contains("expected newline or `;`"), "{}", d.message);
        assert_eq!(d.span.unwrap().line, 1);
    }

    #[test]
    fn parses_empty_return_and_bare_return() {
        let program = parse("fn main() {\n    return\n}\n").unwrap();
        assert!(matches!(program.items[0].body.stmts[0], Stmt::Return { value: None, .. }));
    }

    #[test]
    fn parses_trailing_commas() {
        parse("fn add(a: Int, b: Int,) -> Int { return a + b }\nfn main() { print(add(1, 2,)) }").unwrap();
    }

    #[test]
    fn parses_unary_ops() {
        let program = parse("fn main() { !(-1 == 2) }").unwrap();
        assert!(matches!(
            expr_of(&program.items[0].body.stmts[0]).kind,
            ExprKind::Unary { op: UnaryOp::Not, .. }
        ));
    }

    #[test]
    fn reports_missing_brace() {
        let d = parse("fn main() {\n    print(1)\n").unwrap_err();
        assert!(d.message.contains("expected `}`"), "{}", d.message);
    }

    #[test]
    fn reports_bad_top_level_item() {
        let d = parse("let x = 1").unwrap_err();
        assert!(d.message.contains("expected `fn`"), "{}", d.message);
    }

    #[test]
    fn reports_nested_function() {
        let d = parse("fn main() {\n    fn inner() {}\n}").unwrap_err();
        assert!(d.message.contains("nested functions"), "{}", d.message);
    }
}
