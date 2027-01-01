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
        let mut program = Program {
            items: Vec::new(),
            structs: Vec::new(),
            enums: Vec::new(),
            traits: Vec::new(),
            impls: Vec::new(),
            imports: Vec::new(),
        };
        self.parse_items_into(&mut program)?;
        Ok(program)
    }

    fn parse_items_into(&mut self, program: &mut Program) -> Result<(), Diagnostic> {
        while !self.at(&TokenKind::Eof) && !self.at(&TokenKind::RBrace) {
            if self.eat(&TokenKind::Semicolon) {
                continue;
            }
            // Visibility modifiers are accepted but do not change semantics.
            let _ = self.eat(&TokenKind::Pub);
            if self.at(&TokenKind::Mod) {
                self.bump();
                let (name, _) = self.expect_ident("a module name")?;
                let _ = name;
                if self.eat(&TokenKind::LBrace) {
                    self.parse_items_into(program)?;
                    self.expect(&TokenKind::RBrace, "`}` after module body")?;
                } else {
                    self.finish_stmt()?;
                }
                continue;
            }
            if self.at(&TokenKind::Use) || self.at(&TokenKind::Export) {
                // Re-exports and use declarations are accepted as no-ops for now.
                // Skip to the next statement terminator.
                while !self.at(&TokenKind::Semicolon)
                    && !self.at(&TokenKind::Eof)
                    && !self.at(&TokenKind::RBrace)
                {
                    self.bump();
                }
                let _ = self.eat(&TokenKind::Semicolon);
                continue;
            }
            if self.at(&TokenKind::Fn) {
                program.items.push(self.parse_fn()?);
            } else if self.at(&TokenKind::Struct) {
                program.structs.push(self.parse_struct()?);
            } else if self.at(&TokenKind::Enum) {
                program.enums.push(self.parse_enum()?);
            } else if self.at(&TokenKind::Trait) {
                program.traits.push(self.parse_trait()?);
            } else if self.at(&TokenKind::Impl) {
                program.impls.push(self.parse_impl()?);
            } else if self.at(&TokenKind::Import) {
                program.imports.push(self.parse_import()?);
            } else {
                return Err(self.error(format!(
                    "expected `fn` to start a function, found {}",
                    self.peek().kind.describe()
                )));
            }
        }
        Ok(())
    }

    fn parse_import(&mut self) -> Result<ImportDecl, Diagnostic> {
        let kw = self.bump();
        let (path, is_path, mut end) = match &self.peek().kind {
            TokenKind::Str(p) => {
                let p = p.clone();
                let span = self.bump().span;
                (p, true, span)
            }
            TokenKind::Ident(_) => {
                let (name, span) = self.parse_qualified_name()?;
                (name, false, span)
            }
            _ => {
                return Err(self.error(format!(
                    "expected module name or path after `import`, found {}",
                    self.peek().kind.describe()
                )))
            }
        };
        let alias = if matches!(&self.peek().kind, TokenKind::Ident(w) if w == "as") {
            self.bump();
            let (alias, span) = self.expect_ident("an import alias")?;
            end = span;
            Some(alias)
        } else {
            None
        };
        self.finish_stmt()?;
        Ok(ImportDecl { path, is_path, alias, span: kw.span.join(end) })
    }

    fn parse_generics(&mut self) -> Result<Vec<GenericParam>, Diagnostic> {
        if !self.eat(&TokenKind::Lt) {
            return Ok(Vec::new());
        }
        let mut generics = Vec::new();
        while !self.at(&TokenKind::Gt) {
            let (name, span) = self.expect_ident("a generic type parameter")?;
            let mut bounds = Vec::new();
            if self.eat(&TokenKind::Colon) {
                loop {
                    let (b, _) = self.expect_ident("a trait name")?;
                    bounds.push(b);
                    if !self.eat(&TokenKind::Plus) {
                        break;
                    }
                }
            }
            generics.push(GenericParam { name, bounds, span });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(&TokenKind::Gt, "`>` after generic parameters")?;
        Ok(generics)
    }

    fn parse_params(&mut self, close: &TokenKind, what: &str) -> Result<Vec<Param>, Diagnostic> {
        self.expect(&TokenKind::LParen, "`(`")?;
        let mut params = Vec::new();
        while !self.at(close) {
            let (pname, pname_span) = self.expect_ident("a parameter name")?;
            let ty = if pname == "self" && !self.at(&TokenKind::Colon) {
                TypeExpr::plain("Self", pname_span)
            } else {
                self.expect(&TokenKind::Colon, "`:` after parameter name")?;
                self.parse_type()?
            };
            let default = if self.eat(&TokenKind::Eq) {
                if pname == "self" {
                    return Err(Diagnostic::new(
                        "parse",
                        "`self` cannot have a default value",
                        Some(pname_span),
                    ));
                }
                Some(self.parse_expr()?)
            } else {
                None
            };
            let end = default.as_ref().map(|d| d.span).unwrap_or(ty.span);
            let span = pname_span.join(end);
            params.push(Param { name: pname, name_span: pname_span, ty, default, span });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        self.expect(close, what)?;
        Ok(params)
    }

    fn parse_fn(&mut self) -> Result<FnDecl, Diagnostic> {
        let fn_tok = self.bump(); // `fn`
        let (name, name_span) = self.parse_qualified_name()?;
        let generics = self.parse_generics()?;
        let params = self.parse_params(&TokenKind::RParen, "`)` after parameters")?;

        let ret = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let body = self.parse_block()?;
        let span = fn_tok.span.join(body.span);
        Ok(FnDecl { name, name_span, generics, params, ret, body, span })
    }

    /// Parse a (possibly qualified) name such as `math::add`.
    fn parse_qualified_name(&mut self) -> Result<(String, Span), Diagnostic> {
        let (first, first_span) = self.expect_ident("a name")?;
        let mut name = first;
        let mut span = first_span;
        while self.at(&TokenKind::ColonColon) {
            // Leave `::<` for an explicit generic argument list.
            if matches!(
                self.tokens.get(self.pos + 1).map(|t| &t.kind),
                Some(TokenKind::Lt)
            ) {
                break;
            }
            self.bump();
            let (part, part_span) = self.expect_ident("a name after `::`")?;
            name.push_str("::");
            name.push_str(&part);
            span = span.join(part_span);
        }
        Ok((name, span))
    }

    fn parse_struct(&mut self) -> Result<StructDecl, Diagnostic> {
        let kw = self.bump();
        let (name, name_span) = self.expect_ident("a struct name")?;
        let generics = self.parse_generics()?;
        self.expect(&TokenKind::LBrace, "`{` after struct name")?;
        let mut fields = Vec::new();
        while !self.at(&TokenKind::RBrace) {
            if self.eat(&TokenKind::Comma) {
                continue;
            }
            let (fname, fspan) = self.expect_ident("a field name")?;
            self.expect(&TokenKind::Colon, "`:` after field name")?;
            let ty = self.parse_type()?;
            let span = fspan.join(ty.span);
            fields.push(FieldDecl { name: fname, name_span: fspan, ty, span });
            if !self.eat(&TokenKind::Comma) && !self.at(&TokenKind::RBrace) {
                if self.peek().span.line <= self.prev().span.line {
                    return Err(self.error(format!(
                        "expected `,` or `}}` after field, found {}",
                        self.peek().kind.describe()
                    )));
                }
            }
        }
        let close = self.expect(&TokenKind::RBrace, "`}` after struct fields")?;
        Ok(StructDecl {
            name,
            name_span,
            generics,
            fields,
            span: kw.span.join(close.span),
        })
    }

    fn parse_enum(&mut self) -> Result<EnumDecl, Diagnostic> {
        let kw = self.bump();
        let (name, name_span) = self.expect_ident("an enum name")?;
        let generics = self.parse_generics()?;
        self.expect(&TokenKind::LBrace, "`{` after enum name")?;
        let mut variants = Vec::new();
        while !self.at(&TokenKind::RBrace) {
            if self.eat(&TokenKind::Comma) {
                continue;
            }
            let (vname, vspan) = self.expect_ident("a variant name")?;
            let mut fields = Vec::new();
            let mut end = vspan;
            if self.eat(&TokenKind::LParen) {
                while !self.at(&TokenKind::RParen) {
                    fields.push(self.parse_type()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                end = self.expect(&TokenKind::RParen, "`)` after variant fields")?.span;
            }
            variants.push(VariantDecl { name: vname, name_span: vspan, fields, span: vspan.join(end) });
            if !self.eat(&TokenKind::Comma) && !self.at(&TokenKind::RBrace) {
                if self.peek().span.line <= self.prev().span.line {
                    return Err(self.error(format!(
                        "expected `,` or `}}` after variant, found {}",
                        self.peek().kind.describe()
                    )));
                }
            }
        }
        let close = self.expect(&TokenKind::RBrace, "`}` after enum variants")?;
        Ok(EnumDecl {
            name,
            name_span,
            generics,
            variants,
            span: kw.span.join(close.span),
        })
    }

    fn parse_trait(&mut self) -> Result<TraitDecl, Diagnostic> {
        let kw = self.bump();
        let (name, name_span) = self.expect_ident("a trait name")?;
        self.expect(&TokenKind::LBrace, "`{` after trait name")?;
        let mut methods = Vec::new();
        while !self.at(&TokenKind::RBrace) {
            if self.eat(&TokenKind::Semicolon) || self.eat(&TokenKind::Comma) {
                continue;
            }
            self.expect(&TokenKind::Fn, "`fn` in trait body")?;
            let (mname, mspan) = self.expect_ident("a method name")?;
            let params = self.parse_params(&TokenKind::RParen, "`)` after parameters")?;
            let ret = if self.eat(&TokenKind::Arrow) {
                Some(self.parse_type()?)
            } else {
                None
            };
            let mut end = ret.as_ref().map(|r| r.span).unwrap_or(mspan);
            if self.eat(&TokenKind::Semicolon) {
                end = self.prev().span;
            } else if !self.at(&TokenKind::RBrace) && self.peek().span.line <= end.line {
                return Err(self.error("expected newline or `;` after trait method"));
            }
            methods.push(TraitMethod {
                name: mname,
                name_span: mspan,
                params,
                ret,
                span: mspan.join(end),
            });
        }
        let close = self.expect(&TokenKind::RBrace, "`}` after trait methods")?;
        Ok(TraitDecl { name, name_span, methods, span: kw.span.join(close.span) })
    }

    fn parse_impl(&mut self) -> Result<ImplDecl, Diagnostic> {
        let kw = self.bump();
        let generics = self.parse_generics()?;
        let (first0, first_span0) = self.expect_ident("a trait or type name")?;
        let (first, first_span) = self.finish_qualified(first0, first_span0)?;
        let (trait_name, trait_span, type_name, type_span) =
            if self.eat(&TokenKind::For) {
                // `impl Trait for Type`
                let (ty0, tyspan0) = self.expect_ident("a type name")?;
                let (ty, tyspan) = self.finish_qualified(ty0, tyspan0)?;
                (Some(first), Some(first_span), ty, tyspan)
            } else {
                (None, None, first, first_span)
            };
        // Optional generic arguments on the target type.
        let mut type_args = Vec::new();
        if self.at(&TokenKind::Lt) {
            self.bump(); // `<`
            if !self.at(&TokenKind::Gt) {
                type_args.push(self.parse_type()?);
                while self.eat(&TokenKind::Comma) {
                    if self.at(&TokenKind::Gt) {
                        break;
                    }
                    type_args.push(self.parse_type()?);
                }
            }
            self.expect(&TokenKind::Gt, "`>` after type arguments")?;
        }
        self.expect(&TokenKind::LBrace, "`{` after impl header")?;
        let mut methods = Vec::new();
        while !self.at(&TokenKind::RBrace) {
            if self.eat(&TokenKind::Semicolon) || self.eat(&TokenKind::Comma) {
                continue;
            }
            if !self.at(&TokenKind::Fn) {
                return Err(self.error(format!(
                    "expected `fn` in impl body, found {}",
                    self.peek().kind.describe()
                )));
            }
            methods.push(self.parse_fn()?);
        }
        let close = self.expect(&TokenKind::RBrace, "`}` after impl methods")?;
        Ok(ImplDecl {
            trait_name,
            trait_span,
            generics,
            type_name,
            type_span,
            type_args,
            methods,
            span: kw.span.join(close.span),
        })
    }

    fn finish_qualified(&mut self, first: String, first_span: Span) -> Result<(String, Span), Diagnostic> {
        let mut name = first;
        let mut span = first_span;
        while self.eat(&TokenKind::ColonColon) {
            let (part, part_span) = self.expect_ident("a name after `::`")?;
            name.push_str("::");
            name.push_str(&part);
            span = span.join(part_span);
        }
        Ok((name, span))
    }

    fn parse_type(&mut self) -> Result<TypeExpr, Diagnostic> {
        if self.at(&TokenKind::LParen) {
            let open = self.bump();
            let mut args = Vec::new();
            if !self.at(&TokenKind::RParen) {
                args.push(self.parse_type()?);
                while self.eat(&TokenKind::Comma) {
                    if self.at(&TokenKind::RParen) {
                        break;
                    }
                    args.push(self.parse_type()?);
                }
            }
            let close = self.expect(&TokenKind::RParen, "`)` after tuple type")?;
            return Ok(TypeExpr {
                name: "Tuple".to_string(),
                args,
                ret: None,
                span: open.span.join(close.span),
            });
        }
        if self.at(&TokenKind::LBracket) {
            let open = self.bump();
            let elem = self.parse_type()?;
            let close = self.expect(&TokenKind::RBracket, "`]` after array element type")?;
            return Ok(TypeExpr {
                name: "Array".to_string(),
                args: vec![elem],
                ret: None,
                span: open.span.join(close.span),
            });
        }
        if self.at(&TokenKind::Fn) {
            let kw = self.bump();
            self.expect(&TokenKind::LParen, "`(` after `fn`")?;
            let mut args = Vec::new();
            while !self.at(&TokenKind::RParen) {
                args.push(self.parse_type()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::RParen, "`)` after function type parameters")?;
            let mut end = self.prev().span;
            let ret = if self.eat(&TokenKind::Arrow) {
                let r = self.parse_type()?;
                end = r.span;
                Some(Box::new(r))
            } else {
                None
            };
            return Ok(TypeExpr {
                name: "Fn".to_string(),
                args,
                ret,
                span: kw.span.join(end),
            });
        }
        let (name, span) = self.parse_qualified_name()?;
        let mut end = span;
        let args = if self.eat(&TokenKind::Lt) {
            let mut args = Vec::new();
            while !self.at(&TokenKind::Gt) {
                args.push(self.parse_type()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            end = self.expect(&TokenKind::Gt, "`>` after type arguments")?.span;
            args
        } else {
            Vec::new()
        };
        Ok(TypeExpr { name, args, ret: None, span: span.join(end) })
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
        Ok(Block { stmts, tail: None, span: open.span.join(close.span) })
    }

    /// A block used as an `if` expression branch. Its final expression
    /// statement becomes the branch value.
    fn parse_value_block(&mut self) -> Result<Block, Diagnostic> {
        let open = self.expect(&TokenKind::LBrace, "`{`")?;
        let mut stmts = Vec::new();
        while !self.at(&TokenKind::RBrace) {
            if self.at(&TokenKind::Eof) {
                return Err(self.error("unterminated block: expected `}`"));
            }
            stmts.push(self.parse_stmt()?);
        }
        let close = self.bump(); // `}`
        let tail = if matches!(stmts.last(), Some(Stmt::Expr(_))) {
            match stmts.pop() {
                Some(Stmt::Expr(e)) => Some(Box::new(e)),
                _ => None,
            }
        } else {
            None
        };
        Ok(Block { stmts, tail, span: open.span.join(close.span) })
    }

    fn parse_stmt(&mut self) -> Result<Stmt, Diagnostic> {
        if self.at(&TokenKind::Fn) {
            // Nested functions are local, non-recursive function values: the
            // declaration becomes an immutable binding holding a closure.
            let f = self.parse_fn()?;
            if f.params.iter().any(|p| p.default.is_some()) {
                return Err(Diagnostic::new(
                    "parse",
                    "default parameter values are not supported on nested functions",
                    Some(f.span),
                ));
            }
            let ret = match f.ret {
                Some(r) => Some(r),
                None => Some(TypeExpr::plain("Unit", f.span)),
            };
            let closure = Expr {
                kind: ExprKind::Closure { params: f.params, ret, body: f.body },
                span: f.span,
            };
            self.finish_stmt()?;
            return Ok(Stmt::Let {
                mutable: false,
                name: f.name,
                name_span: f.name_span,
                ty: None,
                value: closure,
                span: f.span,
            });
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
        if self.at(&TokenKind::Loop) {
            return self.parse_loop();
        }
        if self.at(&TokenKind::For) {
            return self.parse_for();
        }
        if self.at(&TokenKind::Break) {
            let kw = self.bump();
            self.finish_stmt()?;
            return Ok(Stmt::Break { span: kw.span });
        }
        if self.at(&TokenKind::Continue) {
            let kw = self.bump();
            self.finish_stmt()?;
            return Ok(Stmt::Continue { span: kw.span });
        }
        if self.at(&TokenKind::Match) {
            return self.parse_match();
        }
        self.parse_expr_or_assign()
    }

    fn parse_match(&mut self) -> Result<Stmt, Diagnostic> {
        let kw = self.expect(&TokenKind::Match, "`match`")?;
        let scrutinee = self.parse_expr()?;
        self.expect(&TokenKind::LBrace, "`{` after match value")?;
        let mut arms = Vec::new();
        while !self.at(&TokenKind::RBrace) {
            if self.eat(&TokenKind::Comma) {
                continue;
            }
            let arm_start = self.peek().span;
            let pattern = self.parse_pattern()?;
            self.expect(&TokenKind::FatArrow, "`=>` after pattern")?;
            let body = self.parse_block()?;
            let span = arm_start.join(body.span);
            arms.push(MatchArm { pattern, body, span });
            if !self.eat(&TokenKind::Comma) && !self.at(&TokenKind::RBrace) {
                if self.peek().span.line <= self.prev().span.line {
                    return Err(self.error(format!(
                        "expected `,` or `}}` after match arm, found {}",
                        self.peek().kind.describe()
                    )));
                }
            }
        }
        let close = self.expect(&TokenKind::RBrace, "`}` after match arms")?;
        self.finish_stmt()?;
        Ok(Stmt::Match { scrutinee, arms, span: kw.span.join(close.span) })
    }

    fn parse_pattern(&mut self) -> Result<Pattern, Diagnostic> {
        if self.at(&TokenKind::LParen) {
            let open = self.bump();
            let mut fields = Vec::new();
            if !self.at(&TokenKind::RParen) {
                fields.push(self.parse_pattern()?);
                while self.eat(&TokenKind::Comma) {
                    if self.at(&TokenKind::RParen) {
                        break;
                    }
                    fields.push(self.parse_pattern()?);
                }
            }
            let close = self.expect(&TokenKind::RParen, "`)` after tuple pattern")?;
            return Ok(Pattern {
                kind: PatternKind::Tuple(fields),
                span: open.span.join(close.span),
            });
        }
        let (name, span) = self.parse_qualified_name()?;
        let mut end = span;
        let mut fields = Vec::new();
        let mut has_parens = false;
        if self.eat(&TokenKind::LParen) {
            has_parens = true;
            while !self.at(&TokenKind::RParen) {
                fields.push(self.parse_pattern()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            end = self.expect(&TokenKind::RParen, "`)` after pattern fields")?.span;
        }
        let kind = if name == "_" && !has_parens {
            PatternKind::Wildcard
        } else if has_parens
            || name.contains("::")
            || name.chars().next().map(|c| c.is_ascii_uppercase()).unwrap_or(false)
        {
            PatternKind::Variant { name, fields }
        } else {
            if !fields.is_empty() {
                return Err(self.error("pattern bindings cannot have fields"));
            }
            PatternKind::Binding(name)
        };
        Ok(Pattern { kind, span: span.join(end) })
    }

    fn parse_closure(&mut self, start: Span, empty: bool) -> Result<Expr, Diagnostic> {
        let mut params = Vec::new();
        if !empty {
            while !self.at(&TokenKind::Pipe) {
                let (pname, pspan) = self.expect_ident("a closure parameter")?;
                self.expect(&TokenKind::Colon, "`:` after closure parameter")?;
                let ty = self.parse_type()?;
                let span = pspan.join(ty.span);
                params.push(Param { name: pname, name_span: pspan, ty, default: None, span });
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
            self.expect(&TokenKind::Pipe, "`|` after closure parameters")?;
        }
        let ret = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let body = self.parse_block()?;
        let span = start.join(body.span);
        Ok(Expr { kind: ExprKind::Closure { params, ret, body }, span })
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
        if self.at(&TokenKind::LParen) {
            let open = self.bump();
            let mut names = Vec::new();
            let mut name_spans = Vec::new();
            if !self.at(&TokenKind::RParen) {
                loop {
                    let (name, span) = self.expect_ident("a variable name")?;
                    names.push(name);
                    name_spans.push(span);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                    if self.at(&TokenKind::RParen) {
                        break;
                    }
                }
            }
            let _close = self.expect(&TokenKind::RParen, "`)` after binding list")?;
            let ty = if self.eat(&TokenKind::Colon) {
                Some(self.parse_type()?)
            } else {
                None
            };
            self.expect(&TokenKind::Eq, "`=` in binding")?;
            let value = self.parse_expr()?;
            self.finish_stmt()?;
            let span = kw.span.join(value.span);
            return Ok(Stmt::LetTuple {
                mutable,
                names,
                name_spans,
                ty,
                value,
                span,
            });
        }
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

    fn parse_if_expr_after_kw(&mut self, kw_span: Span) -> Result<IfExpr, Diagnostic> {
        let cond = self.parse_expr()?;
        let then_block = self.parse_value_block()?;
        let mut end = then_block.span;
        let else_branch = if self.eat(&TokenKind::Else) {
            if self.at(&TokenKind::If) {
                let kw = self.bump();
                let inner = self.parse_if_expr_after_kw(kw.span)?;
                end = inner.span;
                Some(ElseExprBranch::If(Box::new(inner)))
            } else {
                let block = self.parse_value_block()?;
                end = block.span;
                Some(ElseExprBranch::Block(block))
            }
        } else {
            None
        };
        Ok(IfExpr { cond: Box::new(cond), then_block, else_branch, span: kw_span.join(end) })
    }

    fn parse_while(&mut self) -> Result<Stmt, Diagnostic> {
        let kw = self.expect(&TokenKind::While, "`while`")?;
        let cond = self.parse_expr()?;
        let body = self.parse_block()?;
        let span = kw.span.join(body.span);
        self.finish_stmt()?;
        Ok(Stmt::While { cond, body, span })
    }

    fn parse_loop(&mut self) -> Result<Stmt, Diagnostic> {
        let kw = self.expect(&TokenKind::Loop, "`loop`")?;
        let body = self.parse_block()?;
        let span = kw.span.join(body.span);
        self.finish_stmt()?;
        Ok(Stmt::Loop { body, span })
    }

    fn parse_for(&mut self) -> Result<Stmt, Diagnostic> {
        let kw = self.expect(&TokenKind::For, "`for`")?;
        let (var, var_span) = self.expect_ident("a loop variable name")?;
        if !matches!(&self.peek().kind, TokenKind::Ident(w) if w == "in") {
            return Err(self.error(format!(
                "expected `in` after `for` variable, found {}",
                self.peek().kind.describe()
            )));
        }
        self.bump(); // `in`
        let first = self.parse_expr()?;
        let iter = if self.eat(&TokenKind::DotDot) {
            let end = self.parse_expr()?;
            // `0..n` iterates from 0 up to n - 1.
            if self.eat(&TokenKind::DotDot) {
                return Err(self.error("range step is not supported; write `a..b`"));
            }
            ForIter::Range { start: first, end }
        } else {
            ForIter::Array(first)
        };
        let body = self.parse_block()?;
        let span = kw.span.join(body.span);
        self.finish_stmt()?;
        Ok(Stmt::For { var, var_span, iter, body, span })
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

    fn parse_args(&mut self) -> Result<(Vec<Expr>, Span), Diagnostic> {
        let mut args = Vec::new();
        while !self.at(&TokenKind::RParen) {
            args.push(self.parse_expr()?);
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        let close = self.expect(&TokenKind::RParen, "`)` after arguments")?;
        Ok((args, close.span))
    }

    fn parse_primary(&mut self) -> Result<Expr, Diagnostic> {
        let tok = self.peek();
        let span = tok.span;
        let expr = match &tok.kind {
            TokenKind::Int(v) => {
                let v = *v;
                self.bump();
                Expr { kind: ExprKind::Int(v), span }
            }
            TokenKind::Float(v) => {
                let v = *v;
                self.bump();
                Expr { kind: ExprKind::Float(v), span }
            }
            TokenKind::Str(v) => {
                let v = v.clone();
                self.bump();
                Expr { kind: ExprKind::Str(v), span }
            }
            TokenKind::True | TokenKind::False => {
                let v = matches!(tok.kind, TokenKind::True);
                self.bump();
                Expr { kind: ExprKind::Bool(v), span }
            }
            TokenKind::If => {
                self.bump();
                let ie = self.parse_if_expr_after_kw(span)?;
                let span = ie.span;
                Expr { kind: ExprKind::If(Box::new(ie)), span }
            }
            TokenKind::Fn => {
                let kw_span = span;
                self.bump();
                self.expect(&TokenKind::LParen, "`(` after `fn`")?;
                let mut params = Vec::new();
                if !self.at(&TokenKind::RParen) {
                    loop {
                        let (pname, pspan) = self.expect_ident("a closure parameter")?;
                        self.expect(&TokenKind::Colon, "`:` after parameter name")?;
                        let ty = self.parse_type()?;
                        let span = pspan.join(ty.span);
                        params.push(Param {
                            name: pname,
                            name_span: pspan,
                            ty,
                            default: None,
                            span,
                        });
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                        if self.at(&TokenKind::RParen) {
                            break;
                        }
                    }
                }
                self.expect(&TokenKind::RParen, "`)` after closure parameters")?;
                let ret = if self.eat(&TokenKind::Arrow) {
                    Some(self.parse_type()?)
                } else {
                    None
                };
                let body = self.parse_block()?;
                let span = kw_span.join(body.span);
                return Ok(Expr {
                    kind: ExprKind::Closure { params, ret, body },
                    span,
                });
            }
            TokenKind::Pipe => {
                self.bump();
                return self.parse_closure(span, false);
            }
            TokenKind::OrOr => {
                self.bump();
                return self.parse_closure(span, true);
            }
            TokenKind::LBracket => {
                self.bump();
                let mut elems = Vec::new();
                while !self.at(&TokenKind::RBracket) {
                    elems.push(self.parse_expr()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                let close = self.expect(&TokenKind::RBracket, "`]` after array elements")?;
                Expr {
                    kind: ExprKind::Array(elems),
                    span: span.join(close.span),
                }
            }
            TokenKind::Ident(_) => {
                let (name, name_span) = self.parse_qualified_name()?;
                let mut type_args = Vec::new();
                let mut type_args_end = name_span;
                if self.at(&TokenKind::ColonColon)
                    && matches!(
                        self.tokens.get(self.pos + 1).map(|t| &t.kind),
                        Some(TokenKind::Lt)
                    )
                {
                    self.bump(); // `::`
                    self.bump(); // `<`
                    while !self.at(&TokenKind::Gt) {
                        type_args.push(self.parse_type()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    type_args_end = self
                        .expect(&TokenKind::Gt, "`>` after type arguments")?
                        .span;
                }
                if self.eat(&TokenKind::LParen) {
                    let (args, close) = self.parse_args()?;
                    Expr {
                        kind: ExprKind::Call { name, name_span, args, type_args },
                        span: name_span.join(close),
                    }
                } else if !type_args.is_empty() && !self.at(&TokenKind::LBrace) {
                    Expr {
                        kind: ExprKind::Var { name, type_args },
                        span: name_span.join(type_args_end),
                    }
                } else if !type_args.is_empty() {
                    return Err(Diagnostic::new(
                        "parse",
                        "explicit type arguments must be followed by `(`",
                        Some(type_args_end),
                    ));
                } else if self.at(&TokenKind::LBrace) && looks_like_type_name(&name) {
                    self.bump();
                    let mut fields = Vec::new();
                    while !self.at(&TokenKind::RBrace) {
                        if self.eat(&TokenKind::Comma) {
                            continue;
                        }
                        let (fname, fspan) = self.expect_ident("a field name")?;
                        let value = if self.eat(&TokenKind::Colon) {
                            self.parse_expr()?
                        } else {
                            // Field shorthand: `Point { x, y }` uses local `x` and `y`.
                            Expr {
                                kind: ExprKind::Var { name: fname.clone(), type_args: Vec::new() },
                                span: fspan,
                            }
                        };
                        fields.push(StructLitField { name: fname, name_span: fspan, value });
                        if !self.eat(&TokenKind::Comma) && !self.at(&TokenKind::RBrace) {
                            if self.peek().span.line <= self.prev().span.line {
                                return Err(self.error(format!(
                                    "expected `,` or `}}` after field value, found {}",
                                    self.peek().kind.describe()
                                )));
                            }
                        }
                    }
                    let close = self.expect(&TokenKind::RBrace, "`}` after struct literal")?;
                    Expr {
                        kind: ExprKind::StructLit { name, name_span, fields },
                        span: name_span.join(close.span),
                    }
                } else if !type_args.is_empty() {
                    Expr {
                        kind: ExprKind::Var { name, type_args },
                        span: name_span.join(type_args_end),
                    }
                } else {
                    Expr {
                        kind: ExprKind::Var { name, type_args: Vec::new() },
                        span: name_span,
                    }
                }
            }
            TokenKind::LParen => {
                self.bump();
                let first = self.parse_expr()?;
                if self.eat(&TokenKind::Comma) {
                    let mut elems = vec![first];
                    while !self.at(&TokenKind::RParen) {
                        elems.push(self.parse_expr()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    let close = self.expect(&TokenKind::RParen, "`)` after tuple")?;
                    Expr {
                        kind: ExprKind::Tuple(elems),
                        span: span.join(close.span),
                    }
                } else {
                    let close = self.expect(&TokenKind::RParen, "`)`")?;
                    Expr { kind: first.kind, span: span.join(close.span) }
                }
            }
            other => {
                return Err(Diagnostic::new(
                    "parse",
                    format!("expected expression, found {}", other.describe()),
                    Some(span),
                ))
            }
        };
        self.parse_postfix(expr)
    }

    fn parse_postfix(&mut self, mut expr: Expr) -> Result<Expr, Diagnostic> {
        loop {
            if self.eat(&TokenKind::Dot) {
                if let TokenKind::Int(n) = self.peek().kind {
                    let int_tok = self.bump();
                    let name = n.to_string();
                    let name_span = int_tok.span;
                    let span = expr.span.join(name_span);
                    expr = Expr {
                        kind: ExprKind::Field {
                            base: Box::new(expr),
                            name,
                            name_span,
                        },
                        span,
                    };
                    continue;
                }
                let (name, name_span) = self.expect_ident("a field or method name")?;
                if self.eat(&TokenKind::LParen) {
                    let (args, close) = self.parse_args()?;
                    let span = expr.span.join(close);
                    expr = Expr {
                        kind: ExprKind::MethodCall {
                            receiver: Box::new(expr),
                            name,
                            name_span,
                            args,
                        },
                        span,
                    };
                } else {
                    let span = expr.span.join(name_span);
                    expr = Expr {
                        kind: ExprKind::Field { base: Box::new(expr), name, name_span },
                        span,
                    };
                }
            } else if self.eat(&TokenKind::LBracket) {
                let index = self.parse_expr()?;
                let close = self.expect(&TokenKind::RBracket, "`]` after index")?;
                let span = expr.span.join(close.span);
                expr = Expr {
                    kind: ExprKind::Index {
                        base: Box::new(expr),
                        index: Box::new(index),
                    },
                    span,
                };
            } else if self.at(&TokenKind::Question) {
                let q = self.bump();
                let span = expr.span.join(q.span);
                expr = Expr {
                    kind: ExprKind::Try { base: Box::new(expr) },
                    span,
                };
            } else {
                break;
            }
        }
        Ok(expr)
    }
}

fn looks_like_type_name(name: &str) -> bool {
    name.contains("::")
        || name.chars().next().map(|c| c.is_ascii_uppercase()).unwrap_or(false)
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
    fn nested_function_desugars_to_closure_binding() {
        let program = parse("fn main() {\n    fn inner(x: Int) -> Int {\n        return x + 1\n    }\n}\n").unwrap();
        match &program.items[0].body.stmts[0] {
            Stmt::Let { name, value, .. } => {
                assert_eq!(name, "inner");
                assert!(matches!(value.kind, ExprKind::Closure { .. }));
            }
            other => panic!("unexpected stmt: {other:?}"),
        }
    }

    #[test]
    fn reports_nested_function_default() {
        let d = parse("fn main() {\n    fn inner(x: Int = 1) {}\n}").unwrap_err();
        assert!(d.message.contains("nested functions"), "{}", d.message);
    }
}
