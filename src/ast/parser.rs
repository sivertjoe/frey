/*
# Sample code:

let main = () -> Int {
    return 0;
}

This should turn into

program ::= { <declaration> }
declaration ::= "let" [ "mut" ] <ident> "=" <expr> ";"

block ::= "{" { <block-item> } [<expr>] "}"
block-item ::=
    <declaration>
    | <statement>

statement ::=
    "return" [<expr>] ";"
    | "break" ";"
    | <expr> ";"

<expr> ::=
    <const>
    | <ident>
    | <function-literal>
    | <block>
    | "(" <expr> ")"
    | <expr> "(" [ <expr> { "," <expr> } ] ")"
    | <expr> "[" <expr> "]"
    | "[" [ <expr> { "," <expr> } ] "]"
    | <unary-op> <expr>
    | <expr> "as" <type>
    | <expr> <binary-op> <expr>
    | <expr> "=" <expr>
    | if <expr> <block> [ "else" <expr> ]
    | while <expr> <block>

<const> ::= <integer-literal> | <float-literal>

<unary-op> ::= "-" | "!" | "&" | "*"

<binary-op> ::=
      "+" | "-" | "*" | "/" | "%"
    | "<<" | ">>"
    | "<" | "<=" | ">" | ">="
    | "==" | "!="
    | "&" | "^" | "|"
    | "&&" | "||"

`|>` is the pipe operator: `a |> f(b, c)` desugars to `f(a, b, c)`.
Left-associative, lowest precedence among binary operators. The right
operand must syntactically be a call.

<function-literal> ::= "(" [<params>] ")" [ "->" <type> ] <block>
<params> ::= <param> { "," <param> }
<param>  ::= <ident> ":" <type>

<type> ::=
    "Int"
    | "UInt"
    | "Float"
    | "i8"
    | "i32"
    | "i64"
    | "u8"
    | "u32"
    | "u64"
    | "f32"
    | "f64"
    | <function-type>
    | <array-type>
    | <ptr-type>

<ptr-type> ::= "*" <type>

<array-type> ::= "[" <type> ";" <integer-literal> "]"

<function-type> ::= "(" [<type-list>] ")" "->" <type>
<type-list> ::= <type> { "," <type> }

<ident> is any identifier matching [A-Za-z_][A-Za-z0-9_]*.
<integer-literal> and <float-literal> are decimal numeric literals; the
integer form is parsed as i32.
*/

use crate::{
    ast::{
        UnaryOperator,
        error::Error,
        token_iter::TokenIter,
        types::{
            BinaryOperator, Block, BlockItem, Const, Declaration, EnumVariantDef, Expr, ExprKind,
            ImportDecl, MatchArm, NodeIdGen, Param, Pattern, PatternKind, Program, Statement,
            StatementKind, StructLiteralField, StructTypeField, TypeExpr, TypeExprKind,
        },
    },
    lexer::types::{Literal, Span, Token, TokenKind},
};

pub(super) struct Parser {
    iter: TokenIter,
    id_gen: NodeIdGen,
    /// Suppresses struct-literal recognition. Set while parsing the
    /// condition of an `if`/`while` so `while x < cap { ... }` doesn't read
    /// `cap { ... }` as an empty struct literal. Parens reset it, so users
    /// can write `if (Foo { x: 1 }) { ... }` if they really want one.
    no_struct_literal: bool,
}

impl Parser {
    #[cfg(test)]
    pub(super) fn new(tokens: Vec<Token>) -> Self {
        Self {
            iter: TokenIter::new(tokens),
            id_gen: NodeIdGen::new(),
            no_struct_literal: false,
        }
    }

    /// Like `new`, but starts node numbering at `node_base` so ids are unique
    /// across the files merged by the module loader.
    pub(super) fn new_at(tokens: Vec<Token>, node_base: u32) -> Self {
        Self {
            iter: TokenIter::new(tokens),
            id_gen: NodeIdGen::with_next(node_base),
            no_struct_literal: false,
        }
    }

    /// The next node id this parser would hand out (for chaining across files).
    pub(super) fn node_id_count(&self) -> u32 {
        self.id_gen.next_value()
    }

    pub(super) fn parse(&mut self) -> Result<Program, Error> {
        self.parse_program()
    }

    pub(super) fn parse_declaration(&mut self) -> Result<Declaration, Error> {
        // Optional `#comptime` attribute: `#comptime let ... = ...;`.
        let (comptime, attr_span) = if self.check(TokenKind::Hash) {
            let hash = self.expect(TokenKind::Hash)?;
            let name_tok = self.iter.consume().expect("lexer emits eof");
            match &name_tok.kind {
                TokenKind::Identifier(n) if n == "comptime" => {}
                _ => return Err(Error::unexpected(&name_tok, "`comptime`")),
            }
            (true, Some(hash.span))
        } else {
            (false, None)
        };

        let let_span = self.expect(TokenKind::Let)?.span;
        let start = attr_span.unwrap_or(let_span);
        let name = self.ident()?;
        let ty = if self.check(TokenKind::Colon) {
            self.expect(TokenKind::Colon)?;
            Some(self.parse_type()?)
        } else {
            None
        };
        // `let x: T;` — zero-initialized; `let x = expr;` or `let x: T = expr;`
        // — explicit value.
        let value = if self.check(TokenKind::Semicolon) {
            None
        } else {
            self.expect(TokenKind::Equal)?;
            Some(self.parse_expr()?)
        };
        let end = self.expect(TokenKind::Semicolon)?.span;
        let span = start.join(value.as_ref().map(|e| e.span).unwrap_or(end));

        if value.is_none() && ty.is_none() {
            return Err(Error::unexpected(
                &Token {
                    kind: TokenKind::Semicolon,
                    span: end,
                },
                "`=` and an initializer, or `: T` for zero-initialization",
            ));
        }

        Ok(Declaration {
            id: self.id_gen.fresh(),
            span,
            comptime,
            name,
            ty,
            value,
        })
    }

    pub(super) fn parse_program(&mut self) -> Result<Program, Error> {
        let mut declarations = Vec::new();
        let mut imports = Vec::new();

        while !self.eof() {
            if self.check(TokenKind::Import) {
                imports.push(self.parse_import()?);
            } else {
                declarations.push(self.parse_declaration()?);
            }
        }

        if declarations.is_empty() && imports.is_empty() {
            let eof = self.iter.peek().expect("lexer emits eof");
            return Err(Error::unexpected(eof, "declaration"));
        }

        let span = if let (Some(first), Some(last)) = (declarations.first(), declarations.last()) {
            first.span.join(last.span)
        } else {
            // declarations is empty, so imports is not (checked above).
            imports
                .first()
                .unwrap()
                .span
                .join(imports.last().unwrap().span)
        };
        Ok(Program {
            span,
            declarations,
            imports,
        })
    }

    fn parse_import(&mut self) -> Result<ImportDecl, Error> {
        let start = self.expect(TokenKind::Import)?.span;
        let tok = self.iter.consume().expect("lexer emits eof");
        let TokenKind::Literal(Literal::Str(path)) = tok.kind else {
            return Err(Error::unexpected(&tok, "a module path string"));
        };
        let end = self.expect(TokenKind::Semicolon)?.span;
        Ok(ImportDecl {
            span: start.join(end),
            path,
        })
    }

    pub(super) fn parse_type(&mut self) -> Result<TypeExpr, Error> {
        let tok = self.iter.peek().expect("lexer always emits Eof");
        let kind = match &tok.kind {
            TokenKind::Int => TypeExprKind::Int,
            TokenKind::UInt => TypeExprKind::UInt,
            TokenKind::Float => TypeExprKind::Float,
            TokenKind::I8 => TypeExprKind::I8,
            TokenKind::I32 => TypeExprKind::I32,
            TokenKind::I64 => TypeExprKind::I64,
            TokenKind::U8 => TypeExprKind::U8,
            TokenKind::U32 => TypeExprKind::U32,
            TokenKind::U64 => TypeExprKind::U64,
            TokenKind::F32 => TypeExprKind::F32,
            TokenKind::F64 => TypeExprKind::F64,
            TokenKind::Identifier(name) => {
                let name = name.clone();
                // `Identifier<` in type position is a generic application
                // like `Vec<Int>`. The angle brackets are unambiguous here
                // because comparisons don't occur in type positions.
                if matches!(
                    self.iter.peek_nth(1).map(|t| &t.kind),
                    Some(TokenKind::LessThan)
                ) {
                    return self.parse_named_generic_type(name);
                }
                TypeExprKind::Named(name)
            }
            TokenKind::Star => return self.parse_ptr_type(),
            TokenKind::LeftParen => return self.parse_paren_type(),
            TokenKind::LeftBracket => return self.parse_array_type(),
            TokenKind::Dollar => return self.parse_generic_type(),
            _ => return Err(Error::unexpected(tok, "type")),
        };
        let span = self.iter.consume().unwrap().span;
        Ok(TypeExpr {
            id: self.id_gen.fresh(),
            span,
            kind,
        })
    }

    fn parse_named_generic_type(&mut self, name: String) -> Result<TypeExpr, Error> {
        let start = self.iter.consume().unwrap().span; // consume the Identifier
        self.expect(TokenKind::LessThan)?;
        let mut args = Vec::new();
        while !self.check_close_gt() {
            if !args.is_empty() {
                self.expect(TokenKind::Comma)?;
                if self.check_close_gt() {
                    break;
                }
            }
            args.push(self.parse_type()?);
        }
        let end = self.consume_close_gt()?.span;
        Ok(TypeExpr {
            id: self.id_gen.fresh(),
            span: start.join(end),
            kind: TypeExprKind::NamedGeneric { name, args },
        })
    }

    pub(super) fn parse_generic_type(&mut self) -> Result<TypeExpr, Error> {
        let tok = self.iter.consume().unwrap();
        let next = self.iter.peek().expect("lexer always emits Eof");
        let TokenKind::Identifier(_) = &next.kind else {
            return Err(Error::unexpected(next, "named type"));
        };
        let next = self.iter.consume().unwrap();
        let TokenKind::Identifier(name) = &next.kind else {
            unreachable!();
        };

        let span = tok.span.join(next.span);
        Ok(TypeExpr {
            id: self.id_gen.fresh(),
            span,
            kind: TypeExprKind::Named(format!("${name}")),
        })
    }

    pub(super) fn parse_ptr_type(&mut self) -> Result<TypeExpr, Error> {
        let start = self.expect(TokenKind::Star)?.span;
        let target = Box::new(self.parse_type()?);
        let span = start.join(target.span);
        Ok(TypeExpr {
            id: self.id_gen.fresh(),
            span,
            kind: TypeExprKind::Ptr(target),
        })
    }

    pub(super) fn parse_array_type(&mut self) -> Result<TypeExpr, Error> {
        let start = self.expect(TokenKind::LeftBracket)?.span;
        let element_ty = Box::new(self.parse_type()?);
        self.expect(TokenKind::Semicolon)?;

        let count_tok = self.iter.consume().expect("lexer emits eof");
        let count = match count_tok.kind {
            TokenKind::Literal(Literal::Int(n)) if n >= 0 => n as usize,
            _ => {
                return Err(Error::unexpected(
                    &count_tok,
                    "non-negative integer literal",
                ));
            }
        };

        let end = self.expect(TokenKind::RightBracket)?.span;
        let span = start.join(end);
        Ok(TypeExpr {
            id: self.id_gen.fresh(),
            span,
            kind: TypeExprKind::Array { element_ty, count },
        })
    }

    /// Parses any `(...)` type form: a function type (`(T, ...) -> R`), a
    /// tuple type (`(T, U, ...)` with no `->`), or simply a parenthesised
    /// single type (`(T)` reads as `T`).
    pub(super) fn parse_paren_type(&mut self) -> Result<TypeExpr, Error> {
        let left = self.expect(TokenKind::LeftParen)?.span;

        let mut elems = Vec::new();
        while !matches!(self.iter.peek(), Some(t) if t.kind == TokenKind::RightParen) {
            if !elems.is_empty() {
                self.expect(TokenKind::Comma)?;
                if self.check(TokenKind::RightParen) {
                    break; // trailing comma
                }
            }
            elems.push(self.parse_type()?);
        }
        let close = self.expect(TokenKind::RightParen)?.span;

        // Followed by `->` → function type.
        if self.check(TokenKind::Minus)
            && matches!(
                self.iter.peek_nth(1).map(|t| &t.kind),
                Some(TokenKind::GreaterThan)
            )
        {
            self.expect(TokenKind::Minus)?;
            self.expect(TokenKind::GreaterThan)?;
            let return_ty = Box::new(self.parse_type()?);
            let span = left.join(return_ty.span);
            return Ok(TypeExpr {
                id: self.id_gen.fresh(),
                span,
                kind: TypeExprKind::Function {
                    params: elems,
                    return_ty,
                },
            });
        }

        // No `->`: either a parenthesised single type or a tuple.
        match elems.len() {
            0 => {
                let next = self.iter.peek().expect("lexer emits eof");
                Err(Error::unexpected(
                    next,
                    "`->` after `()` for a function type, or two or more types for a tuple",
                ))
            }
            1 => {
                let mut ty = elems.into_iter().next().unwrap();
                ty.span = left.join(close);
                Ok(ty)
            }
            _ => Ok(TypeExpr {
                id: self.id_gen.fresh(),
                span: left.join(close),
                kind: TypeExprKind::Tuple(elems),
            }),
        }
    }

    pub(super) fn parse_param(&mut self) -> Result<Param, Error> {
        let start = self.iter.peek().expect("lexer emits eof").span;
        let name = self.ident()?;
        self.expect(TokenKind::Colon)?;
        let ty = self.parse_type()?;
        let span = start.join(ty.span);
        Ok(Param {
            id: self.id_gen.fresh(),
            span,
            name,
            ty,
        })
    }

    /// True when the upcoming `{ ident (, ident)* :` or `{ :` shape is a
    /// closure literal — `{x : expr}`, `{x, y : expr}`, or the zero-param
    /// `{ : expr}`. The `{` must be the current token. Blocks never start
    /// with `:` or `ident :` (a declaration would require `let`), so this
    /// check is non-ambiguous.
    fn looks_like_closure(&self) -> bool {
        debug_assert!(matches!(
            self.iter.peek().map(|t| &t.kind),
            Some(TokenKind::LeftBrace)
        ));
        // Zero-param form: `{ : ... }`.
        if matches!(
            self.iter.peek_nth(1).map(|t| &t.kind),
            Some(TokenKind::Colon)
        ) {
            return true;
        }
        let mut at = 1;
        loop {
            if !matches!(
                self.iter.peek_nth(at).map(|t| &t.kind),
                Some(TokenKind::Identifier(_))
            ) {
                return false;
            }
            at += 1;
            match self.iter.peek_nth(at).map(|t| &t.kind) {
                Some(TokenKind::Colon) => return true,
                Some(TokenKind::Comma) => at += 1,
                _ => return false,
            }
        }
    }

    fn parse_closure(&mut self) -> Result<Expr, Error> {
        let left = self.expect(TokenKind::LeftBrace)?.span;
        let mut params = Vec::new();
        // Zero-param form `{ : body }` skips the param loop.
        if !self.check(TokenKind::Colon) {
            loop {
                params.push(self.ident()?);
                if self.check(TokenKind::Colon) {
                    break;
                }
                self.expect(TokenKind::Comma)?;
            }
        }
        self.expect(TokenKind::Colon)?;
        let body = self.parse_expr()?;
        let right = self.expect(TokenKind::RightBrace)?.span;
        Ok(Expr {
            id: self.id_gen.fresh(),
            span: left.join(right),
            kind: ExprKind::Closure {
                params,
                body: Box::new(body),
            },
        })
    }

    pub(super) fn parse_block(&mut self) -> Result<Block, Error> {
        let left = self.expect(TokenKind::LeftBrace)?.span;
        let mut items = Vec::new();
        let mut tail = None;

        while !matches!(self.iter.peek(), Some(t) if t.kind == TokenKind::RightBrace) {
            match &self.iter.peek().expect("lexer emits eof").kind {
                TokenKind::Let | TokenKind::Hash => {
                    let decl = self.parse_declaration()?;
                    items.push(BlockItem::Declaration(decl));
                }
                TokenKind::Return => {
                    let start = self.expect(TokenKind::Return)?.span;
                    let expr = if self.check(TokenKind::Semicolon) {
                        None
                    } else {
                        Some(self.parse_expr()?)
                    };
                    let end = self.expect(TokenKind::Semicolon)?.span;
                    items.push(BlockItem::Statement(Statement {
                        id: self.id_gen.fresh(),
                        span: start.join(end),
                        kind: StatementKind::Return(expr),
                    }));
                }
                TokenKind::Break => {
                    let start = self.expect(TokenKind::Break)?.span;
                    let end = self.expect(TokenKind::Semicolon)?.span;
                    items.push(BlockItem::Statement(Statement {
                        id: self.id_gen.fresh(),
                        span: start.join(end),
                        kind: StatementKind::Break,
                    }));
                }
                TokenKind::Defer => {
                    let start = self.expect(TokenKind::Defer)?.span;
                    let expr = self.parse_expr()?;
                    let end = self.expect(TokenKind::Semicolon)?.span;
                    items.push(BlockItem::Statement(Statement {
                        id: self.id_gen.fresh(),
                        span: start.join(end),
                        kind: StatementKind::Defer(expr),
                    }));
                }
                _ => {
                    // Bare expression at statement position. Outcomes:
                    //   - followed by `;`  → expression statement
                    //   - followed by `}`  → tail expression
                    //   - block-like expr  → statement with no `;` required
                    //     (since `}` already terminates it visually)
                    //   - anything else    → error
                    let expr = self.parse_expr()?;
                    let after_kind = self.iter.peek().expect("lexer emits eof").kind.clone();
                    match after_kind {
                        TokenKind::Semicolon => {
                            let end = self.expect(TokenKind::Semicolon)?.span;
                            items.push(BlockItem::Statement(Statement {
                                id: self.id_gen.fresh(),
                                span: expr.span.join(end),
                                kind: StatementKind::Expr(expr),
                            }));
                        }
                        TokenKind::RightBrace => {
                            tail = Some(Box::new(expr));
                            break;
                        }
                        _ if is_block_like(&expr) => {
                            let span = expr.span;
                            items.push(BlockItem::Statement(Statement {
                                id: self.id_gen.fresh(),
                                span,
                                kind: StatementKind::Expr(expr),
                            }));
                        }
                        _ => {
                            let next = self.iter.peek().expect("lexer emits eof");
                            return Err(Error::unexpected(next, "`;` or `}`"));
                        }
                    }
                }
            }
        }

        let right = self.expect(TokenKind::RightBrace)?.span;

        let span = left.join(right);
        Ok(Block {
            id: self.id_gen.fresh(),
            span,
            items,
            tail,
        })
    }

    pub(super) fn parse_expr(&mut self) -> Result<Expr, Error> {
        let lhs = self.parse_binary_expr(0)?;
        // Assignment: lowest precedence, right-associative, LHS must be a
        // place expression (identifier or subscript).
        if self.check(TokenKind::Equal) {
            self.expect(TokenKind::Equal)?;
            if !is_place_expr(&lhs) {
                return Err(Error::unexpected(
                    &Token {
                        kind: TokenKind::Equal,
                        span: lhs.span,
                    },
                    "assignable place expression on the left of `=`",
                ));
            }
            let value = self.parse_expr()?;
            let span = lhs.span.join(value.span);
            return Ok(Expr {
                id: self.id_gen.fresh(),
                span,
                kind: ExprKind::Assign {
                    target: Box::new(lhs),
                    value: Box::new(value),
                },
            });
        }

        // Compound assignment (`a += b`, `a <<= b`, ...): same precedence and
        // place-expression requirement as `=`. Lowering rewrites it to
        // `a = a <op> b`.
        if let Some(op) = self.iter.peek().and_then(|t| compound_assign_op(&t.kind)) {
            let op_token = self.iter.consume().expect("peeked token must exist");
            if !is_place_expr(&lhs) {
                return Err(Error::unexpected(
                    &op_token,
                    "assignable place expression on the left of a compound assignment",
                ));
            }
            let value = self.parse_expr()?;
            let span = lhs.span.join(value.span);
            return Ok(Expr {
                id: self.id_gen.fresh(),
                span,
                kind: ExprKind::CompoundAssign {
                    target: Box::new(lhs),
                    op,
                    value: Box::new(value),
                },
            });
        }
        Ok(lhs)
    }

    fn parse_binary_expr(&mut self, min_prec: i32) -> Result<Expr, Error> {
        let mut lhs = self.parse_unary_with_cast()?;

        // A block-form primary (`{...}`, `if {...}`, `while {...}`, `match`)
        // terminates the expression — otherwise the next statement's leading
        // `*x` or `-y` gets glued on as a binary op (`(while {}) * x`).
        // Following ops must come after an explicit `;` or be inside parens.
        if is_block_like(&lhs) {
            return Ok(lhs);
        }

        loop {
            // `|>` desugars to a function call. It sits at the lowest binary
            // precedence (below `||`), is left-associative, and the RHS must
            // syntactically be a call.
            if self.check(TokenKind::PipeArrow) {
                const PIPE_PREC: i32 = 1;
                if PIPE_PREC < min_prec {
                    break;
                }
                self.expect(TokenKind::PipeArrow)?;
                let rhs = self.parse_binary_expr(PIPE_PREC + 1)?;
                lhs = self.splice_pipe(lhs, rhs)?;
                continue;
            }

            let Some((prec, op)) = self.iter.peek().and_then(|t| binary_precedence(&t.kind)) else {
                break;
            };
            if prec < min_prec {
                break;
            }
            self.iter.consume();
            let rhs = self.parse_binary_expr(prec + 1)?;
            let span = lhs.span.join(rhs.span);
            lhs = Expr {
                id: self.id_gen.fresh(),
                span,
                kind: ExprKind::Binary {
                    op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
            };
        }
        Ok(lhs)
    }

    fn splice_pipe(&mut self, lhs: Expr, rhs: Expr) -> Result<Expr, Error> {
        let span = lhs.span.join(rhs.span);
        match rhs.kind {
            ExprKind::Call {
                callee,
                type_args,
                mut args,
            } => {
                // `x |> f(args)` rewrites to `x.f(args)` when the callee is a
                // bare identifier — same shape as a method call, so the HIR
                // routes it through UFCS lowering with the same auto-ref
                // treatment of the receiver. For non-identifier callees
                // (e.g. `x |> obj.f(args)`), keep the legacy splice — `x`
                // becomes the first arg of `obj.f`.
                if let ExprKind::Identifier(name) = callee.kind {
                    let callee_span = callee.span;
                    let lhs_span = lhs.span;
                    let field = Expr {
                        id: self.id_gen.fresh(),
                        span: lhs_span.join(callee_span),
                        kind: ExprKind::Field {
                            target: Box::new(lhs),
                            name,
                        },
                    };
                    return Ok(Expr {
                        id: self.id_gen.fresh(),
                        span,
                        kind: ExprKind::Call {
                            callee: Box::new(field),
                            type_args,
                            args,
                        },
                    });
                }
                args.insert(0, lhs);
                Ok(Expr {
                    id: self.id_gen.fresh(),
                    span,
                    kind: ExprKind::Call {
                        callee,
                        type_args,
                        args,
                    },
                })
            }
            _ => Err(Error {
                span: rhs.span,
                kind: crate::ast::error::ErrorKind::PipeRhsNotCall,
            }),
        }
    }

    fn parse_unary_with_cast(&mut self) -> Result<Expr, Error> {
        let mut e = self.parse_unary()?;
        while self.check(TokenKind::As) {
            self.expect(TokenKind::As)?;
            let target = self.parse_type()?;
            let span = e.span.join(target.span);
            e = Expr {
                id: self.id_gen.fresh(),
                span,
                kind: ExprKind::Cast {
                    expr: Box::new(e),
                    target,
                },
            };
        }
        Ok(e)
    }

    fn parse_unary(&mut self) -> Result<Expr, Error> {
        if !self.check_is_unop() {
            return self.parse_postfix();
        }
        let tok = self.iter.consume().unwrap();
        let start = tok.span;
        let operand = self.parse_unary()?;
        let span = start.join(operand.span);
        let kind = match tok.kind {
            TokenKind::Not => ExprKind::Unary {
                op: UnaryOperator::Not,
                expr: Box::new(operand),
            },
            TokenKind::Minus => ExprKind::Unary {
                op: UnaryOperator::Minus,
                expr: Box::new(operand),
            },
            TokenKind::Ampersand => ExprKind::Ref(Box::new(operand)),
            TokenKind::Star => ExprKind::Deref(Box::new(operand)),
            _ => unreachable!(),
        };
        Ok(Expr {
            id: self.id_gen.fresh(),
            span,
            kind,
        })
    }

    fn parse_postfix(&mut self) -> Result<Expr, Error> {
        let mut e = self.parse_primary()?;
        loop {
            if self.check(TokenKind::LeftParen) {
                e = self.parse_call_suffix(e, Vec::new())?;
            } else if self.check(TokenKind::LessThan) && self.generic_call_ahead() {
                // `callee<T, U>(args)` — explicit type arguments on a call.
                let type_args = self.parse_type_args()?;
                e = self.parse_call_suffix(e, type_args)?;
            } else if self.check(TokenKind::LessThan)
                && self.generic_function_ref_ahead()
                && matches!(e.kind, ExprKind::Identifier(_))
            {
                // `f<T, U>` in value position — a typed function reference.
                let name = match e.kind {
                    ExprKind::Identifier(n) => n,
                    _ => unreachable!(),
                };
                let type_args = self.parse_type_args()?;
                let span = e
                    .span
                    .join(type_args.last().map(|t| t.span).unwrap_or(e.span));
                e = Expr {
                    id: self.id_gen.fresh(),
                    span,
                    kind: ExprKind::TypedFunctionRef { name, type_args },
                };
            } else if self.check(TokenKind::LeftBracket) {
                e = self.parse_subscript_suffix(e)?;
            } else if self.check(TokenKind::Dot) {
                e = self.parse_field_suffix(e)?;
            } else {
                break;
            }
        }
        Ok(e)
    }

    fn parse_field_suffix(&mut self, target: Expr) -> Result<Expr, Error> {
        self.expect(TokenKind::Dot)?;
        let name_tok = self.iter.consume().expect("lexer emits eof");
        let span = target.span.join(name_tok.span);
        match name_tok.kind {
            TokenKind::Identifier(name) => Ok(Expr {
                id: self.id_gen.fresh(),
                span,
                kind: ExprKind::Field {
                    target: Box::new(target),
                    name,
                },
            }),
            TokenKind::Literal(Literal::Int(n)) if n >= 0 => Ok(Expr {
                id: self.id_gen.fresh(),
                span,
                kind: ExprKind::TupleField {
                    target: Box::new(target),
                    index: n as usize,
                },
            }),
            _ => Err(Error::unexpected(&name_tok, "field name or tuple index")),
        }
    }

    /// `Identifier { Identifier :` or `Identifier { }` — disambiguates a
    /// struct literal from an identifier followed by a block. Also handles an
    /// explicit type-argument list: `Identifier<...> { ... }`.
    fn looks_like_struct_literal(&self) -> bool {
        if self.no_struct_literal {
            return false;
        }
        // Find where the `{` would be: right after the name, or after a
        // `<...>` type-argument list if one is present.
        let brace_at = if matches!(
            self.iter.peek_nth(1).map(|t| &t.kind),
            Some(TokenKind::LessThan)
        ) {
            match self.type_arg_list_end(1) {
                Some(after) => after,
                None => return false,
            }
        } else {
            1
        };
        if !matches!(
            self.iter.peek_nth(brace_at).map(|t| &t.kind),
            Some(TokenKind::LeftBrace)
        ) {
            return false;
        }
        match (
            self.iter.peek_nth(brace_at + 1).map(|t| &t.kind),
            self.iter.peek_nth(brace_at + 2).map(|t| &t.kind),
        ) {
            (Some(TokenKind::RightBrace), _) => true,
            (Some(TokenKind::Identifier(_)), Some(TokenKind::Colon)) => true,
            _ => false,
        }
    }

    fn parse_struct_literal(&mut self) -> Result<Expr, Error> {
        let name_tok = self.iter.consume().expect("checked by caller");
        let start = name_tok.span;
        let TokenKind::Identifier(name) = name_tok.kind else {
            unreachable!("caller verified identifier");
        };
        let type_args = if self.check(TokenKind::LessThan) {
            self.parse_type_args()?
        } else {
            Vec::new()
        };
        self.expect(TokenKind::LeftBrace)?;
        let mut fields = Vec::new();
        while !self.check(TokenKind::RightBrace) {
            if !fields.is_empty() {
                self.expect(TokenKind::Comma)?;
                if self.check(TokenKind::RightBrace) {
                    break;
                }
            }
            let field_start = self.iter.peek().expect("lexer emits eof").span;
            let field_name = self.ident()?;
            self.expect(TokenKind::Colon)?;
            let value = self.parse_expr()?;
            let span = field_start.join(value.span);
            fields.push(StructLiteralField {
                id: self.id_gen.fresh(),
                span,
                name: field_name,
                value,
            });
        }
        let end = self.expect(TokenKind::RightBrace)?.span;
        Ok(Expr {
            id: self.id_gen.fresh(),
            span: start.join(end),
            kind: ExprKind::StructLiteral {
                name,
                type_args,
                fields,
            },
        })
    }

    /// `extern ["c_name"] (params [, ...]) [-> Ret]` — a function value backed
    /// by an external C symbol. `...` is allowed only here.
    fn parse_extern_function(&mut self) -> Result<Expr, Error> {
        let start = self.expect(TokenKind::Extern)?.span;

        let c_name = match self.iter.peek().map(|t| &t.kind) {
            Some(TokenKind::Literal(Literal::Str(_))) => {
                let tok = self.iter.consume().expect("checked");
                let TokenKind::Literal(Literal::Str(s)) = tok.kind else {
                    unreachable!();
                };
                Some(s)
            }
            _ => None,
        };

        self.expect(TokenKind::LeftParen)?;
        let mut params = Vec::new();
        let mut varargs = false;
        while !self.check(TokenKind::RightParen) {
            if !params.is_empty() || varargs {
                self.expect(TokenKind::Comma)?;
                if self.check(TokenKind::RightParen) {
                    break;
                }
            }
            if self.check(TokenKind::Ellipsis) {
                let ell = self.expect(TokenKind::Ellipsis)?;
                if varargs {
                    return Err(Error::unexpected(
                        &Token {
                            kind: TokenKind::Ellipsis,
                            span: ell.span,
                        },
                        "only one `...` allowed",
                    ));
                }
                varargs = true;
                continue;
            }
            let p_start = self.iter.peek().expect("lexer emits eof").span;
            let name = self.ident()?;
            self.expect(TokenKind::Colon)?;
            let ty = self.parse_type()?;
            params.push(Param {
                id: self.id_gen.fresh(),
                span: p_start.join(ty.span),
                name,
                ty,
            });
        }
        let mut end = self.expect(TokenKind::RightParen)?.span;

        let return_ty = if self.check(TokenKind::Minus) {
            self.expect(TokenKind::Minus)?;
            self.expect(TokenKind::GreaterThan)?;
            let ty = self.parse_type()?;
            end = ty.span;
            Some(ty)
        } else {
            None
        };

        Ok(Expr {
            id: self.id_gen.fresh(),
            span: start.join(end),
            kind: ExprKind::ExternFunction {
                c_name,
                params,
                varargs,
                return_ty,
            },
        })
    }

    fn parse_struct_def(&mut self) -> Result<Expr, Error> {
        let start = self.expect(TokenKind::Struct)?.span;

        // Optional type parameter list: struct<$K, $V> { ... }
        let type_params = if self.check(TokenKind::LessThan) {
            self.parse_type_param_list()?
        } else {
            Vec::new()
        };

        self.expect(TokenKind::LeftBrace)?;
        let mut fields = Vec::new();
        while !self.check(TokenKind::RightBrace) {
            if !fields.is_empty() {
                self.expect(TokenKind::Comma)?;
                if self.check(TokenKind::RightBrace) {
                    break;
                }
            }
            let field_start = self.iter.peek().expect("lexer emits eof").span;
            let name = self.ident()?;
            self.expect(TokenKind::Colon)?;
            let ty = self.parse_type()?;
            let span = field_start.join(ty.span);
            fields.push(StructTypeField {
                id: self.id_gen.fresh(),
                span,
                name,
                ty,
            });
        }
        let end = self.expect(TokenKind::RightBrace)?.span;
        Ok(Expr {
            id: self.id_gen.fresh(),
            span: start.join(end),
            kind: ExprKind::StructDef {
                type_params,
                fields,
            },
        })
    }

    fn parse_enum_def(&mut self) -> Result<Expr, Error> {
        let start = self.expect(TokenKind::Enum)?.span;

        let type_params = if self.check(TokenKind::LessThan) {
            self.parse_type_param_list()?
        } else {
            Vec::new()
        };

        self.expect(TokenKind::LeftBrace)?;
        let mut variants = Vec::new();
        while !self.check(TokenKind::RightBrace) {
            if !variants.is_empty() {
                self.expect(TokenKind::Comma)?;
                if self.check(TokenKind::RightBrace) {
                    break;
                }
            }
            let v_start = self.iter.peek().expect("lexer emits eof").span;
            let name = self.ident()?;
            let mut fields = Vec::new();
            let mut end = v_start;
            if self.check(TokenKind::LeftParen) {
                self.expect(TokenKind::LeftParen)?;
                while !self.check(TokenKind::RightParen) {
                    if !fields.is_empty() {
                        self.expect(TokenKind::Comma)?;
                    }
                    fields.push(self.parse_type()?);
                }
                end = self.expect(TokenKind::RightParen)?.span;
            }
            variants.push(EnumVariantDef {
                id: self.id_gen.fresh(),
                span: v_start.join(end),
                name,
                fields,
            });
        }
        let end = self.expect(TokenKind::RightBrace)?.span;
        Ok(Expr {
            id: self.id_gen.fresh(),
            span: start.join(end),
            kind: ExprKind::EnumDef {
                type_params,
                variants,
            },
        })
    }

    fn parse_match(&mut self) -> Result<Expr, Error> {
        let start = self.expect(TokenKind::Match)?.span;
        let scrutinee = self.parse_expr()?;
        self.expect(TokenKind::LeftBrace)?;
        let mut arms = Vec::new();
        while !self.check(TokenKind::RightBrace) {
            if !arms.is_empty() {
                self.expect(TokenKind::Comma)?;
                if self.check(TokenKind::RightBrace) {
                    break;
                }
            }
            let arm_start = self.iter.peek().expect("lexer emits eof").span;
            let pattern = self.parse_pattern()?;
            // `-> body`
            self.expect(TokenKind::Minus)?;
            self.expect(TokenKind::GreaterThan)?;
            let body = self.parse_expr()?;
            let span = arm_start.join(body.span);
            arms.push(MatchArm {
                id: self.id_gen.fresh(),
                span,
                pattern,
                body,
            });
        }
        let end = self.expect(TokenKind::RightBrace)?.span;
        Ok(Expr {
            id: self.id_gen.fresh(),
            span: start.join(end),
            kind: ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms,
            },
        })
    }

    /// `for <var> in <iter> { body }` — pure syntactic sugar over the iterator
    /// protocol (`Iter<T>` is a struct with a `next: () -> Option<T>` field).
    /// It desugars to the same pull loop the `iter` sinks hand-write:
    ///
    /// ```text
    /// {
    ///     let __it = <iter>;
    ///     let __done = 0;
    ///     while __done == 0 {
    ///         match (__it.next)() {
    ///             Some(<var>) -> { <body>; },
    ///             None        -> { __done = 1; },
    ///         };
    ///     }
    /// }
    /// ```
    ///
    /// `<var>` may be `_`. The body's value is discarded (wrapped as a
    /// statement) so both match arms unify to `Unit`. Requires `libs/iter`
    /// (and thus `libs/option`) to be in scope.
    fn parse_for(&mut self) -> Result<Expr, Error> {
        let start = self.expect(TokenKind::For)?.span;
        let var = self.ident()?;
        self.expect(TokenKind::In)?;
        // Suppress struct-literal parsing in the iterable, as for `while`/`if`
        // conditions, so `for x in foo { ... }` doesn't read `foo { ... }` as a
        // struct literal.
        let prev = std::mem::replace(&mut self.no_struct_literal, true);
        let iterable = self.parse_expr()?;
        self.no_struct_literal = prev;
        let body = self.parse_block()?;
        let span = start.join(body.span);

        let it_name = "__frey_it".to_string();
        let done_name = "__frey_done".to_string();

        // let __frey_it = <iterable>;
        let decl_it = Declaration {
            id: self.id_gen.fresh(),
            span,
            comptime: false,
            name: it_name.clone(),
            ty: None,
            value: Some(iterable),
        };
        // let __frey_done = 0;
        let zero = self.expr(span, ExprKind::Const(Const::Int(0)));
        let decl_done = Declaration {
            id: self.id_gen.fresh(),
            span,
            comptime: false,
            name: done_name.clone(),
            ty: None,
            value: Some(zero),
        };

        // __frey_done == 0
        let done_read = self.expr(span, ExprKind::Identifier(done_name.clone()));
        let zero_rhs = self.expr(span, ExprKind::Const(Const::Int(0)));
        let condition = self.expr(
            span,
            ExprKind::Binary {
                op: BinaryOperator::Eq,
                lhs: Box::new(done_read),
                rhs: Box::new(zero_rhs),
            },
        );

        // (__frey_it.next)()
        let it_read = self.expr(span, ExprKind::Identifier(it_name));
        let next_field = self.expr(
            span,
            ExprKind::Field {
                target: Box::new(it_read),
                name: "next".to_string(),
            },
        );
        let scrutinee = self.expr(
            span,
            ExprKind::Call {
                callee: Box::new(next_field),
                type_args: Vec::new(),
                args: Vec::new(),
            },
        );

        // Some(<var>) -> { <body>; }   (body wrapped as a statement -> Unit)
        let body_expr = self.expr(body.span, ExprKind::Block(body));
        let some_body = self.block_stmt(span, StatementKind::Expr(body_expr));
        let some_arm = MatchArm {
            id: self.id_gen.fresh(),
            span,
            pattern: Pattern {
                id: self.id_gen.fresh(),
                span,
                kind: PatternKind::Variant {
                    name: "Some".to_string(),
                    bindings: vec![var],
                },
            },
            body: some_body,
        };

        // None -> { __frey_done = 1; }
        let done_write = self.expr(span, ExprKind::Identifier(done_name));
        let one = self.expr(span, ExprKind::Const(Const::Int(1)));
        let assign = self.expr(
            span,
            ExprKind::Assign {
                target: Box::new(done_write),
                value: Box::new(one),
            },
        );
        let none_body = self.block_stmt(span, StatementKind::Expr(assign));
        let none_arm = MatchArm {
            id: self.id_gen.fresh(),
            span,
            pattern: Pattern {
                id: self.id_gen.fresh(),
                span,
                kind: PatternKind::Binding("None".to_string()),
            },
            body: none_body,
        };

        let match_expr = self.expr(
            span,
            ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                arms: vec![some_arm, none_arm],
            },
        );

        // while __frey_done == 0 { match ...; }
        let while_body = Block {
            id: self.id_gen.fresh(),
            span,
            items: vec![BlockItem::Statement(Statement {
                id: self.id_gen.fresh(),
                span,
                kind: StatementKind::Expr(match_expr),
            })],
            tail: None,
        };
        let while_expr = self.expr(
            span,
            ExprKind::While {
                condition: Box::new(condition),
                body: while_body,
            },
        );

        // { let __it = ...; let __done = 0; while ... }
        let outer = Block {
            id: self.id_gen.fresh(),
            span,
            items: vec![
                BlockItem::Declaration(decl_it),
                BlockItem::Declaration(decl_done),
            ],
            tail: Some(Box::new(while_expr)),
        };
        Ok(self.expr(span, ExprKind::Block(outer)))
    }

    /// Builds an `Expr` with a fresh `NodeId` — used by the `for` desugaring to
    /// keep the synthetic-node construction terse.
    fn expr(&mut self, span: Span, kind: ExprKind) -> Expr {
        Expr {
            id: self.id_gen.fresh(),
            span,
            kind,
        }
    }

    /// Wraps a single statement in a tail-less block expression (evaluates to
    /// `Unit`). Used to neutralise the `for` body's value in the `Some` arm.
    fn block_stmt(&mut self, span: Span, kind: StatementKind) -> Expr {
        let block = Block {
            id: self.id_gen.fresh(),
            span,
            items: vec![BlockItem::Statement(Statement {
                id: self.id_gen.fresh(),
                span,
                kind,
            })],
            tail: None,
        };
        self.expr(span, ExprKind::Block(block))
    }

    /// `_`, `Name`, or `Name(a, b, c)`. Field patterns are identifiers — no
    /// nesting yet.
    fn parse_pattern(&mut self) -> Result<Pattern, Error> {
        let tok = self.iter.consume().expect("lexer emits eof");
        let start = tok.span;
        match tok.kind {
            TokenKind::Identifier(name) if name == "_" => Ok(Pattern {
                id: self.id_gen.fresh(),
                span: start,
                kind: PatternKind::Wildcard,
            }),
            TokenKind::Identifier(name) => {
                if self.check(TokenKind::LeftParen) {
                    self.expect(TokenKind::LeftParen)?;
                    let mut bindings = Vec::new();
                    while !self.check(TokenKind::RightParen) {
                        if !bindings.is_empty() {
                            self.expect(TokenKind::Comma)?;
                        }
                        bindings.push(self.ident()?);
                    }
                    let end = self.expect(TokenKind::RightParen)?.span;
                    Ok(Pattern {
                        id: self.id_gen.fresh(),
                        span: start.join(end),
                        kind: PatternKind::Variant { name, bindings },
                    })
                } else {
                    Ok(Pattern {
                        id: self.id_gen.fresh(),
                        span: start,
                        kind: PatternKind::Binding(name),
                    })
                }
            }
            _ => Err(Error::unexpected(
                &Token {
                    kind: tok.kind,
                    span: start,
                },
                "pattern (identifier, `Variant(...)`, or `_`)",
            )),
        }
    }

    /// Parses a `<$K, $V>` generic parameter list, returning the names without
    /// the `$`. The opening `<` must be the current token.
    fn parse_type_param_list(&mut self) -> Result<Vec<String>, Error> {
        self.expect(TokenKind::LessThan)?;
        let mut type_params: Vec<String> = Vec::new();
        while !self.check(TokenKind::GreaterThan) {
            if !type_params.is_empty() {
                self.expect(TokenKind::Comma)?;
                if self.check(TokenKind::GreaterThan) {
                    break;
                }
            }
            self.expect(TokenKind::Dollar)?;
            let name_tok = self.iter.consume().expect("lexer emits eof");
            let TokenKind::Identifier(name) = name_tok.kind else {
                return Err(Error::unexpected(&name_tok, "generic type name"));
            };
            if type_params.iter().any(|n| n == &name) {
                return Err(Error::unexpected(
                    &Token {
                        kind: TokenKind::Identifier(name.clone()),
                        span: name_tok.span,
                    },
                    "unique generic type name",
                ));
            }
            type_params.push(name);
        }
        self.expect(TokenKind::GreaterThan)?;
        Ok(type_params)
    }

    /// Parses the `(params) [-> ret] { body }` tail of a function literal,
    /// given an already-parsed (possibly empty) generic parameter list. The
    /// opening `(` must be the current token.
    fn finish_function_literal(
        &mut self,
        start: crate::lexer::types::Span,
        type_params: Vec<String>,
    ) -> Result<Expr, Error> {
        self.expect(TokenKind::LeftParen)?;
        let mut params = Vec::new();
        while !matches!(self.iter.peek(), Some(t) if t.kind == TokenKind::RightParen) {
            if !params.is_empty() {
                self.expect(TokenKind::Comma)?;
            }
            params.push(self.parse_param()?);
        }
        self.expect(TokenKind::RightParen)?;

        let return_ty = if self.check(TokenKind::Minus) {
            self.expect(TokenKind::Minus)?;
            self.expect(TokenKind::GreaterThan)?;
            Some(self.parse_type()?)
        } else {
            None
        };

        let body = self.parse_block()?;
        let span = start.join(body.span);
        Ok(Expr {
            id: self.id_gen.fresh(),
            span,
            kind: ExprKind::Function {
                type_params,
                params,
                return_ty,
                body,
            },
        })
    }

    fn parse_primary(&mut self) -> Result<Expr, Error> {
        let tok = self.iter.peek().expect("lexer emits eof");

        match &tok.kind {
            TokenKind::Literal(Literal::Int(int)) => {
                let value = *int;
                let span = tok.span;
                self.iter.consume();
                Ok(Expr {
                    id: self.id_gen.fresh(),
                    span,
                    kind: ExprKind::Const(Const::Int(value)),
                })
            }
            TokenKind::Literal(Literal::Float(float)) => {
                let value = *float;
                let span = tok.span;
                self.iter.consume();
                Ok(Expr {
                    id: self.id_gen.fresh(),
                    span,
                    kind: ExprKind::Const(Const::Float(value)),
                })
            }
            TokenKind::Literal(Literal::Str(s)) => {
                let value = s.clone();
                let span = tok.span;
                self.iter.consume();
                Ok(Expr {
                    id: self.id_gen.fresh(),
                    span,
                    kind: ExprKind::Const(Const::Str(value)),
                })
            }
            TokenKind::Literal(Literal::Char(b)) => {
                let value = *b;
                let span = tok.span;
                self.iter.consume();
                Ok(Expr {
                    id: self.id_gen.fresh(),
                    span,
                    kind: ExprKind::Const(Const::Char(value)),
                })
            }
            TokenKind::Identifier(_) => {
                if self.looks_like_struct_literal() {
                    return self.parse_struct_literal();
                }
                let span = tok.span;
                let name = self.ident()?;
                Ok(Expr {
                    id: self.id_gen.fresh(),
                    span,
                    kind: ExprKind::Identifier(name),
                })
            }
            TokenKind::Struct => self.parse_struct_def(),
            TokenKind::Enum => self.parse_enum_def(),
            TokenKind::Match => self.parse_match(),
            TokenKind::Extern => self.parse_extern_function(),
            TokenKind::Null => {
                let span = tok.span;
                self.iter.consume();
                Ok(Expr {
                    id: self.id_gen.fresh(),
                    span,
                    kind: ExprKind::Null,
                })
            }
            TokenKind::At => {
                let start = tok.span;
                self.iter.consume();
                let name_span = self.iter.peek().expect("lexer emits eof").span;
                let name = self.ident()?;
                Ok(Expr {
                    id: self.id_gen.fresh(),
                    span: start.join(name_span),
                    kind: ExprKind::Intrinsic(name),
                })
            }
            // A leading generic parameter list introduces a generic function
            // literal: `<$K, $V>(params) -> ret { body }`.
            TokenKind::LessThan => {
                let start = tok.span;
                let type_params = self.parse_type_param_list()?;
                self.finish_function_literal(start, type_params)
            }
            TokenKind::LeftBracket => {
                let start = self.expect(TokenKind::LeftBracket)?.span;

                let mut exprs = Vec::new();
                while !self.check(TokenKind::RightBracket) {
                    if !exprs.is_empty() {
                        self.expect(TokenKind::Comma)?;
                    }
                    let expr = self.parse_expr()?;
                    exprs.push(expr);
                }

                let end = self.expect(TokenKind::RightBracket)?.span;

                let span = start.join(end);

                Ok(Expr {
                    id: self.id_gen.fresh(),
                    span,
                    kind: ExprKind::Array(exprs),
                })
            }
            TokenKind::LeftParen => {
                // Disambiguate: function literal vs parenthesized expression.
                // `()` and `(ident : ...)` are function literals; everything
                // else inside `( ... )` is a grouped expression.
                let is_function_literal = matches!(
                    self.iter.peek_nth(1).map(|t| &t.kind),
                    Some(TokenKind::RightParen)
                ) || matches!(
                    (
                        self.iter.peek_nth(1).map(|t| &t.kind),
                        self.iter.peek_nth(2).map(|t| &t.kind),
                    ),
                    (Some(TokenKind::Identifier(_)), Some(TokenKind::Colon))
                );

                if is_function_literal {
                    let start = self.iter.peek().expect("lexer emits eof").span;
                    self.finish_function_literal(start, Vec::new())
                } else {
                    let left = self.expect(TokenKind::LeftParen)?.span;
                    let first = self.parse_expr()?;
                    if self.check(TokenKind::Comma) {
                        // Tuple value `(a, b, ...)`.
                        let mut elems = vec![first];
                        while self.check(TokenKind::Comma) {
                            self.expect(TokenKind::Comma)?;
                            if self.check(TokenKind::RightParen) {
                                break; // trailing comma
                            }
                            elems.push(self.parse_expr()?);
                        }
                        let right = self.expect(TokenKind::RightParen)?.span;
                        Ok(Expr {
                            id: self.id_gen.fresh(),
                            span: left.join(right),
                            kind: ExprKind::Tuple(elems),
                        })
                    } else {
                        // Parenthesised single expression.
                        let right = self.expect(TokenKind::RightParen)?.span;
                        let mut expr = first;
                        expr.span = left.join(right);
                        Ok(expr)
                    }
                }
            }
            TokenKind::LeftBrace => {
                if self.looks_like_closure() {
                    return self.parse_closure();
                }
                let block = self.parse_block()?;
                Ok(Expr {
                    id: self.id_gen.fresh(),
                    span: block.span,
                    kind: ExprKind::Block(block),
                })
            }
            TokenKind::If => {
                let start = self.expect(TokenKind::If)?.span;

                let prev = std::mem::replace(&mut self.no_struct_literal, true);
                let condition = self.parse_expr()?;
                self.no_struct_literal = prev;
                let then_branch = self.parse_block()?;

                let else_branch = if self.check(TokenKind::Else) {
                    self.expect(TokenKind::Else)?;
                    Some(Box::new(self.parse_expr()?))
                } else {
                    None
                };

                let span = if let Some(e) = &else_branch {
                    start.join(e.span)
                } else {
                    start.join(then_branch.span)
                };

                Ok(Expr {
                    id: self.id_gen.fresh(),
                    span,
                    kind: ExprKind::If {
                        condition: Box::new(condition),
                        then_branch,
                        else_branch,
                    },
                })
            }
            TokenKind::While => {
                let start = self.expect(TokenKind::While)?.span;
                let prev = std::mem::replace(&mut self.no_struct_literal, true);
                let condition = self.parse_expr()?;
                self.no_struct_literal = prev;
                let body = self.parse_block()?;
                let span = start.join(body.span);
                Ok(Expr {
                    id: self.id_gen.fresh(),
                    span,
                    kind: ExprKind::While {
                        condition: Box::new(condition),
                        body,
                    },
                })
            }
            TokenKind::For => self.parse_for(),
            // Type keywords in expression position are only meaningful inside
            // a `#comptime` function (e.g. the `Int` in `T == Int`). The parser
            // accepts them as a `TypeValue`; lowering rejects them outside
            // comptime.
            TokenKind::Int
            | TokenKind::UInt
            | TokenKind::Float
            | TokenKind::I8
            | TokenKind::I32
            | TokenKind::I64
            | TokenKind::U8
            | TokenKind::U32
            | TokenKind::U64
            | TokenKind::F32
            | TokenKind::F64 => {
                let ty = self.parse_type()?;
                let span = ty.span;
                Ok(Expr {
                    id: self.id_gen.fresh(),
                    span,
                    kind: ExprKind::TypeValue(ty),
                })
            }
            _ => Err(Error::unexpected(tok, "expression")),
        }
    }

    fn parse_call_suffix(&mut self, callee: Expr, type_args: Vec<TypeExpr>) -> Result<Expr, Error> {
        self.expect(TokenKind::LeftParen)?;

        // Inside call args, struct literals are unambiguous (each arg is
        // delimited by `,` and `)`), so re-allow them even when the
        // surrounding context is an `if`/`while` condition.
        let prev = std::mem::replace(&mut self.no_struct_literal, false);
        let mut args = Vec::new();
        while !self.check(TokenKind::RightParen) {
            if !args.is_empty() {
                self.expect(TokenKind::Comma)?;
            }
            args.push(self.parse_expr()?);
        }
        self.no_struct_literal = prev;

        let end = self.expect(TokenKind::RightParen)?.span;
        let span = callee.span.join(end);
        Ok(Expr {
            id: self.id_gen.fresh(),
            span,
            kind: ExprKind::Call {
                callee: Box::new(callee),
                type_args,
                args,
            },
        })
    }

    /// Consumes a `<T, U>` type-argument list. The opening `<` must be current.
    fn parse_type_args(&mut self) -> Result<Vec<TypeExpr>, Error> {
        self.expect(TokenKind::LessThan)?;
        let mut args = Vec::new();
        while !self.check_close_gt() {
            if !args.is_empty() {
                self.expect(TokenKind::Comma)?;
                if self.check_close_gt() {
                    break;
                }
            }
            args.push(self.parse_type()?);
        }
        self.consume_close_gt()?;
        Ok(args)
    }

    /// Lookahead for the closing `>` of a type-arg list. A leading `>>`
    /// counts as a `>` — it'll be split when actually consumed.
    fn check_close_gt(&self) -> bool {
        matches!(
            self.iter.peek().map(|t| &t.kind),
            Some(TokenKind::GreaterThan | TokenKind::ShiftRight)
        )
    }

    /// Consumes the closing `>` of a type-arg list. If the token is `>>`
    /// (which happens at the end of nested generics like `Vec<Bucket<V>>`),
    /// splits it: one `>` is consumed here, the other is pushed back for
    /// the outer parse to pick up.
    fn consume_close_gt(&mut self) -> Result<Token, Error> {
        match self.iter.peek().map(|t| &t.kind) {
            Some(TokenKind::ShiftRight) => {
                let tok = self.iter.consume().expect("checked");
                let span = tok.span;
                self.iter.push_front(Token {
                    kind: TokenKind::GreaterThan,
                    span,
                });
                Ok(Token {
                    kind: TokenKind::GreaterThan,
                    span,
                })
            }
            _ => self.expect(TokenKind::GreaterThan),
        }
    }

    /// Non-consuming lookahead to resolve the `<` ambiguity: starting at the
    /// `<` token at offset `at`, scan a balanced angle-bracket group made only
    /// of tokens that can appear in a type-argument list. Returns the offset of
    /// the token just past the closing `>` (or `>>`), or None if it doesn't
    /// look like a type-argument list.
    fn type_arg_list_end(&self, mut at: usize) -> Option<usize> {
        if !matches!(
            self.iter.peek_nth(at).map(|t| &t.kind),
            Some(TokenKind::LessThan)
        ) {
            return None;
        }
        let mut depth: i32 = 0;
        loop {
            let kind = &self.iter.peek_nth(at)?.kind;
            match kind {
                TokenKind::LessThan => depth += 1,
                TokenKind::GreaterThan => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(at + 1);
                    }
                    if depth < 0 {
                        return None;
                    }
                }
                // A `>>` token closes two levels at once (`Map<Vec<Int>>`).
                TokenKind::ShiftRight => {
                    depth -= 2;
                    if depth == 0 {
                        return Some(at + 1);
                    }
                    if depth < 0 {
                        return None;
                    }
                }
                // Tokens that may legitimately appear inside a type argument.
                TokenKind::Identifier(_)
                | TokenKind::Int
                | TokenKind::UInt
                | TokenKind::Float
                | TokenKind::I8
                | TokenKind::I32
                | TokenKind::I64
                | TokenKind::U8
                | TokenKind::U32
                | TokenKind::U64
                | TokenKind::F32
                | TokenKind::F64
                | TokenKind::Comma
                | TokenKind::Star
                | TokenKind::LeftBracket
                | TokenKind::RightBracket
                // Tuple types: `<(Int, Int)>`.
                | TokenKind::LeftParen
                | TokenKind::RightParen
                | TokenKind::Semicolon
                | TokenKind::Literal(_)
                | TokenKind::Dollar => {}
                // Anything else means this `<` was a comparison, not type args.
                _ => return None,
            }
            at += 1;
        }
    }

    /// True when the upcoming `<...>` is a call's type-argument list (i.e. the
    /// matching `>` is immediately followed by `(`).
    fn generic_call_ahead(&self) -> bool {
        match self.type_arg_list_end(0) {
            Some(after) => matches!(
                self.iter.peek_nth(after).map(|t| &t.kind),
                Some(TokenKind::LeftParen)
            ),
            None => false,
        }
    }

    /// True when the upcoming `<...>` is a typed function reference (i.e. the
    /// matching `>` is followed by a token that ends or continues a value
    /// position — `;`, `,`, `)`, `}`, `]`). Distinguishes `hash<K>` (a
    /// function value) from `a < b > c` (a chained comparison).
    fn generic_function_ref_ahead(&self) -> bool {
        let Some(after) = self.type_arg_list_end(0) else {
            return false;
        };
        matches!(
            self.iter.peek_nth(after).map(|t| &t.kind),
            Some(
                TokenKind::Semicolon
                    | TokenKind::Comma
                    | TokenKind::RightParen
                    | TokenKind::RightBrace
                    | TokenKind::RightBracket
            )
        )
    }

    fn parse_subscript_suffix(&mut self, target: Expr) -> Result<Expr, Error> {
        self.expect(TokenKind::LeftBracket)?;
        let index = self.parse_expr()?;
        let end = self.expect(TokenKind::RightBracket)?.span;
        let span = target.span.join(end);
        Ok(Expr {
            id: self.id_gen.fresh(),
            span,
            kind: ExprKind::Subscript {
                expr: Box::new(target),
                index: Box::new(index),
            },
        })
    }
}

impl Parser {
    fn expect(&mut self, kind: TokenKind) -> Result<Token, Error> {
        let Some(tok) = self.iter.consume() else {
            todo!()
        };

        if tok.kind == kind {
            Ok(tok)
        } else {
            Err(Error::unexpected(&tok, kind.to_string()))
        }
    }

    fn ident(&mut self) -> Result<String, Error> {
        let Some(tok) = self.iter.consume() else {
            todo!()
        };

        match tok.kind {
            TokenKind::Identifier(ident) => Ok(ident),
            _ => Err(Error::unexpected(&tok, "identifier")),
        }
    }

    fn eof(&self) -> bool {
        matches!(self.iter.peek(), Some(tok) if tok.kind == TokenKind::Eof)
    }

    fn check(&self, kind: TokenKind) -> bool {
        matches!(self.iter.peek().unwrap(), tok if tok.kind == kind)
    }

    fn check_is_unop(&self) -> bool {
        match self.iter.peek().expect("should end in eof").kind {
            TokenKind::Minus | TokenKind::Not | TokenKind::Ampersand | TokenKind::Star => true,
            _ => false,
        }
    }
}

fn is_block_like(expr: &Expr) -> bool {
    matches!(
        expr.kind,
        ExprKind::Block(_) | ExprKind::If { .. } | ExprKind::While { .. }
    )
}

fn is_place_expr(expr: &Expr) -> bool {
    matches!(
        expr.kind,
        ExprKind::Identifier(_)
            | ExprKind::Subscript { .. }
            | ExprKind::Deref(_)
            | ExprKind::Field { .. }
            | ExprKind::TupleField { .. }
    )
}

fn binary_precedence(kind: &TokenKind) -> Option<(i32, BinaryOperator)> {
    Some(match kind {
        TokenKind::Star => (50, BinaryOperator::Mul),
        TokenKind::Slash => (50, BinaryOperator::Div),
        TokenKind::Percent => (50, BinaryOperator::Mod),
        TokenKind::Plus => (45, BinaryOperator::Add),
        TokenKind::Minus => (45, BinaryOperator::Sub),
        TokenKind::ShiftLeft => (40, BinaryOperator::Shl),
        TokenKind::ShiftRight => (40, BinaryOperator::Shr),
        TokenKind::LessThan => (35, BinaryOperator::Lt),
        TokenKind::LessEqual => (35, BinaryOperator::Le),
        TokenKind::GreaterThan => (35, BinaryOperator::Gt),
        TokenKind::GreaterEqual => (35, BinaryOperator::Ge),
        TokenKind::EqualEqual => (30, BinaryOperator::Eq),
        TokenKind::NotEqual => (30, BinaryOperator::Ne),
        TokenKind::Ampersand => (25, BinaryOperator::BitAnd),
        TokenKind::Caret => (20, BinaryOperator::BitXor),
        TokenKind::Pipe => (15, BinaryOperator::BitOr),
        TokenKind::AmpAmp => (10, BinaryOperator::And),
        TokenKind::PipePipe => (5, BinaryOperator::Or),
        _ => return None,
    })
}

/// Maps a compound-assignment token (`+=`, `<<=`, ...) to the binary operator
/// it applies. Only arithmetic and bitwise operators have compound forms.
fn compound_assign_op(kind: &TokenKind) -> Option<BinaryOperator> {
    Some(match kind {
        TokenKind::PlusEqual => BinaryOperator::Add,
        TokenKind::MinusEqual => BinaryOperator::Sub,
        TokenKind::StarEqual => BinaryOperator::Mul,
        TokenKind::SlashEqual => BinaryOperator::Div,
        TokenKind::PercentEqual => BinaryOperator::Mod,
        TokenKind::AmpEqual => BinaryOperator::BitAnd,
        TokenKind::PipeEqual => BinaryOperator::BitOr,
        TokenKind::CaretEqual => BinaryOperator::BitXor,
        TokenKind::ShiftLeftEqual => BinaryOperator::Shl,
        TokenKind::ShiftRightEqual => BinaryOperator::Shr,
        _ => return None,
    })
}
