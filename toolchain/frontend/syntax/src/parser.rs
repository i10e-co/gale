//! Recursive-descent parser: tokens to syntax tree.
//!
//! Statement endings follow three rules:
//! 1. A statement ends at `;`, at a line break, or before `}`.
//! 2. A `(` or `[` at the start of a line never continues the line above.
//! 3. `return` with nothing else on its line returns no value.

use crate::ast::*;
use crate::diagnostic::Diagnostic;
use crate::lexer::{lex, lex_at};
use crate::token::{Keyword as K, Punct as P, Span, TemplatePart, Token, TokenKind as Tk};

/// Parses a whole file. Returns the tree and every error found.
pub fn parse(src: &str) -> (Module, Vec<Diagnostic>) {
    let (toks, mut diags) = lex(src);
    let mut p = Parser::new(src, toks);
    let module = p.parse_module();
    diags.append(&mut p.diags);
    (module, diags)
}

/// Parses one expression. Useful for tests and tools.
pub fn parse_expr(src: &str) -> Result<Expr, Vec<Diagnostic>> {
    let (toks, mut diags) = lex(src);
    if !diags.is_empty() {
        return Err(diags);
    }
    let mut p = Parser::new(src, toks);
    match p.parse_expr() {
        Ok(e) if p.at_eof() && p.diags.is_empty() => Ok(e),
        Ok(_) => {
            diags.append(&mut p.diags);
            if !p.at_eof() {
                diags.push(p.err_here("unexpected text after the expression"));
            }
            Err(diags)
        }
        Err(d) => {
            diags.push(d);
            Err(diags)
        }
    }
}

type PResult<R> = Result<R, Diagnostic>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FnKind {
    /// Top-level function. Needs a body.
    Free,
    /// Method in an `impl`. Needs a body.
    Method,
    /// In an `interface` or `extern` block. Has no body,
    /// and the `function` keyword is optional.
    Signature,
}

struct Parser<'a> {
    src: &'a str,
    toks: Vec<Token>,
    pos: usize,
    diags: Vec<Diagnostic>,
    qualified: Vec<(String, Ident)>,
}

fn is_p(t: &Token, p: P) -> bool {
    matches!(t.kind, Tk::Punct(q) if q == p)
}

fn is_kw(t: &Token, k: K) -> bool {
    matches!(t.kind, Tk::Kw(q) if q == k)
}

fn describe(kind: &Tk) -> String {
    match kind {
        Tk::Ident(n) => format!("`{n}`"),
        Tk::Int(_) | Tk::Float(_) => "a number".into(),
        Tk::Str(_) => "a string".into(),
        Tk::Template(_) => "a template string".into(),
        Tk::Kw(k) => format!("`{}`", k.as_str()),
        Tk::Punct(p) => format!("`{}`", p.as_str()),
        Tk::Eof => "the end of the file".into(),
    }
}

impl<'a> Parser<'a> {
    fn new(src: &'a str, toks: Vec<Token>) -> Self {
        debug_assert!(matches!(toks.last().map(|t| &t.kind), Some(Tk::Eof)));
        Parser { src, toks, pos: 0, diags: Vec::new(), qualified: Vec::new() }
    }

    // ---------- Token helpers ----------

    fn peek(&self) -> &Token {
        &self.toks[self.pos]
    }

    fn nth(&self, n: usize) -> &Token {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)]
    }

    fn bump(&mut self) -> Token {
        let t = self.toks[self.pos].clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }

    fn prev_span(&self) -> Span {
        self.toks[self.pos.saturating_sub(1)].span
    }

    fn at_eof(&self) -> bool {
        matches!(self.peek().kind, Tk::Eof)
    }

    fn at_p(&self, p: P) -> bool {
        is_p(self.peek(), p)
    }

    fn at_kw(&self, k: K) -> bool {
        is_kw(self.peek(), k)
    }

    fn at_word(&self, word: &str) -> bool {
        matches!(&self.peek().kind, Tk::Ident(n) if n == word)
    }

    fn eat_p(&mut self, p: P) -> bool {
        let found = self.at_p(p);
        if found {
            self.bump();
        }
        found
    }

    fn eat_kw(&mut self, k: K) -> bool {
        let found = self.at_kw(k);
        if found {
            self.bump();
        }
        found
    }

    fn err_here(&self, message: impl Into<String>) -> Diagnostic {
        Diagnostic::error(message, self.peek().span)
    }

    fn found(&self) -> String {
        describe(&self.peek().kind)
    }

    fn expect_p(&mut self, p: P, context: &str) -> PResult<Span> {
        if self.at_p(p) {
            return Ok(self.bump().span);
        }
        Err(self.err_here(format!("expected `{}` {context}, found {}", p.as_str(), self.found())))
    }

    fn expect_kw(&mut self, k: K) -> PResult<Span> {
        if self.at_kw(k) {
            return Ok(self.bump().span);
        }
        Err(self.err_here(format!("expected `{}`, found {}", k.as_str(), self.found())))
    }

    fn expect_ident(&mut self, what: &str) -> PResult<Ident> {
        let t = self.peek();
        match &t.kind {
            Tk::Ident(name) => {
                let ident = Ident { name: name.clone(), span: t.span };
                self.bump();
                Ok(ident)
            }
            Tk::Kw(k) => Err(self
                .err_here(format!("expected {what}, found the keyword `{}`", k.as_str()))
                .with_help("keywords cannot be used as names")),
            _ => Err(self.err_here(format!("expected {what}, found {}", self.found()))),
        }
    }

    /// Member names after `.` can be keywords, for example `task.await`.
    fn expect_member_name(&mut self) -> PResult<Ident> {
        let t = self.peek().clone();
        match t.kind {
            Tk::Ident(name) => {
                self.bump();
                Ok(Ident { name, span: t.span })
            }
            Tk::Kw(k) => {
                self.bump();
                Ok(Ident { name: k.as_str().to_string(), span: t.span })
            }
            _ => Err(self.err_here(format!("expected a name after `.`, found {}", self.found()))),
        }
    }

    fn stmt_ends_here(&self) -> bool {
        let t = self.peek();
        t.newline_before || is_p(t, P::RBrace) || is_p(t, P::Semi) || matches!(t.kind, Tk::Eof)
    }

    fn end_stmt(&mut self) -> PResult<()> {
        if self.eat_p(P::Semi) || self.stmt_ends_here() || self.at_kw(K::Else) {
            return Ok(());
        }
        Err(self.err_here(format!("expected a new line or `;` after the statement, found {}", self.found())))
    }

    // ---------- Items ----------

    fn parse_module(&mut self) -> Module {
        let mut items = Vec::new();
        while !self.at_eof() {
            if self.eat_p(P::Semi) {
                continue;
            }
            match self.parse_item() {
                Ok(item) => items.push(item),
                Err(d) => {
                    self.diags.push(d);
                    self.recover_to_item();
                }
            }
        }
        // Collect references after parsing so imports can follow their uses.
        // Resolving only referenced names keeps namespace imports selective.
        for item in &mut items {
            if let Item::Import(Import { namespace: Some(alias), names, .. }) = item {
                for (base, member) in &self.qualified {
                    if base == &alias.name && !names.iter().any(|n| n.name == member.name) {
                        names.push(member.clone());
                    }
                }
            }
        }
        Module { items }
    }

    /// After an error, skips to the next line that starts a declaration.
    fn recover_to_item(&mut self) {
        self.bump();
        while !self.at_eof() {
            let t = self.peek();
            let starts_item = matches!(
                t.kind,
                Tk::Kw(K::Import | K::Export | K::Function | K::Type | K::Impl | K::Interface | K::Extern)
            );
            if t.newline_before && starts_item {
                return;
            }
            self.bump();
        }
    }

    fn parse_item(&mut self) -> PResult<Item> {
        let exported = self.eat_kw(K::Export);
        match &self.peek().kind {
            Tk::Kw(K::Import) if !exported => self.parse_import().map(Item::Import),
            Tk::Kw(K::Function) => self.parse_function(exported, FnKind::Free).map(Item::Function),
            Tk::Kw(K::Type) => self.parse_type_decl(exported).map(Item::Type),
            Tk::Kw(K::Interface) => self.parse_interface(exported).map(Item::Interface),
            Tk::Kw(K::Impl) => self.parse_impl().map(Item::Impl),
            Tk::Kw(K::Extern) => self.parse_extern(exported).map(Item::Extern),
            Tk::Kw(K::Const) => {
                let decl = self.parse_let()?;
                self.end_stmt()?;
                Ok(Item::Const { exported, decl })
            }
            Tk::Kw(K::Let) => Err(self
                .err_here("a top-level variable must be `const`")
                .with_help("Gale has no global mutable state. Keep the value in `main` and pass it to functions")),
            Tk::Ident(n) if n == "class" => Err(self
                .err_here("Gale has no classes")
                .with_help("declare the data with `type Name = { ... }` and the methods with `impl Name { ... }`")),
            Tk::Ident(n) if n == "enum" => Err(self
                .err_here("Gale has no `enum` keyword")
                .with_help("use a union type, for example `type Color = \"red\" | \"green\"`")),
            _ => Err(self.err_here(format!(
                "expected a declaration such as `function`, `type` or `import`, found {}",
                self.found()
            ))),
        }
    }

    fn parse_import(&mut self) -> PResult<Import> {
        let start = self.expect_kw(K::Import)?;
        let mut names = Vec::new();
        let namespace = if self.eat_p(P::LBrace) {
            while !self.at_p(P::RBrace) {
                names.push(self.expect_ident("a name to import")?);
                if !self.eat_p(P::Comma) {
                    break;
                }
            }
            self.expect_p(P::RBrace, "to close the import list")?;
            None
        } else {
            Some(self.expect_ident("a namespace or `{` after `import`")?)
        };
        if !self.at_word("from") {
            return Err(self.err_here(format!("expected `from` after the import list, found {}", self.found())));
        }
        self.bump();
        let path = match &self.peek().kind {
            Tk::Str(s) => s.clone(),
            _ => {
                return Err(self.err_here(format!("expected a module path such as \"std/io\", found {}", self.found())));
            }
        };
        self.bump();
        self.end_stmt()?;
        Ok(Import { namespace, names, path, span: start.to(self.prev_span()) })
    }

    fn parse_function(&mut self, exported: bool, kind: FnKind) -> PResult<Function> {
        let start = self.peek().span;
        if kind == FnKind::Signature {
            self.eat_kw(K::Function);
        } else {
            self.expect_kw(K::Function)?;
        }
        let name = self.expect_ident("a function name")?;
        let generics = self.parse_generic_params()?;
        self.expect_p(P::LParen, "to start the parameter list")?;
        let mut params = Vec::new();
        while !self.at_p(P::RParen) {
            params.push(self.parse_param()?);
            if !self.eat_p(P::Comma) {
                break;
            }
        }
        self.expect_p(P::RParen, "to end the parameter list")?;
        let ret = if self.eat_p(P::Colon) { Some(self.parse_type()?) } else { None };
        let throws = if self.eat_kw(K::Throws) { Some(self.parse_type()?) } else { None };

        let body = if self.at_p(P::LBrace) { Some(self.parse_block()?) } else { None };
        match (kind, &body) {
            (FnKind::Free | FnKind::Method, None) => {
                return Err(self.err_here(format!("expected `{{` to start the body of `{}`", name.name)));
            }
            (FnKind::Signature, Some(b)) => {
                return Err(Diagnostic::error("a function in an `interface` or `extern` block has no body", b.span));
            }
            _ => {}
        }
        if body.is_none() {
            self.end_stmt()?;
        }
        Ok(Function { exported, name, generics, params, ret, throws, body, span: start.to(self.prev_span()) })
    }

    fn parse_param(&mut self) -> PResult<Param> {
        let start = self.peek().span;
        let mode = if self.eat_kw(K::Inout) { ParamMode::Inout } else { ParamMode::Value };
        if self.at_kw(K::SelfValue) {
            let span = self.bump().span;
            return Ok(Param {
                mode,
                name: Ident { name: "self".into(), span },
                ty: None,
                is_self: true,
                span: start.to(span),
            });
        }
        let name = self.expect_ident("a parameter name")?;
        if !self.eat_p(P::Colon) {
            return Err(Diagnostic::error(format!("parameter `{}` needs a type", name.name), name.span)
                .with_help(format!("write `{}: int`, or the type it holds", name.name)));
        }
        let ty = Some(self.parse_type()?);
        Ok(Param { mode, name, ty, is_self: false, span: start.to(self.prev_span()) })
    }

    fn parse_generic_params(&mut self) -> PResult<Vec<GenericParam>> {
        let mut out = Vec::new();
        if !self.eat_p(P::Lt) {
            return Ok(out);
        }
        loop {
            let name = self.expect_ident("a type parameter name")?;
            let mut bounds = Vec::new();
            if self.eat_p(P::Colon) {
                loop {
                    bounds.push(self.parse_type_postfix()?);
                    if !self.eat_p(P::Plus) {
                        break;
                    }
                }
            }
            out.push(GenericParam { name, bounds });
            if !self.eat_p(P::Comma) {
                break;
            }
        }
        self.expect_p(P::Gt, "to close the type parameters")?;
        Ok(out)
    }

    fn parse_type_decl(&mut self, exported: bool) -> PResult<TypeDecl> {
        let start = self.expect_kw(K::Type)?;
        let name = self.expect_ident("a type name")?;
        let generics = self.parse_generic_params()?;
        self.expect_p(P::Eq, "after the type name")?;
        let c_layout = self.eat_kw(K::Extern);
        if c_layout {
            if !matches!(&self.peek().kind, Tk::Str(abi) if abi == "C") {
                return Err(self.err_here("the supported native layout is `extern \"C\"`"));
            }
            self.bump();
        }
        let ty = self.parse_type()?;
        self.end_stmt()?;
        Ok(TypeDecl { exported, c_layout, name, generics, ty, span: start.to(self.prev_span()) })
    }

    fn parse_interface(&mut self, exported: bool) -> PResult<Interface> {
        let start = self.expect_kw(K::Interface)?;
        let name = self.expect_ident("an interface name")?;
        let generics = self.parse_generic_params()?;
        self.expect_p(P::LBrace, "to start the interface")?;
        let mut methods = Vec::new();
        while !self.at_p(P::RBrace) && !self.at_eof() {
            if self.eat_p(P::Semi) {
                continue;
            }
            methods.push(self.parse_function(false, FnKind::Signature)?);
        }
        let end = self.expect_p(P::RBrace, "to close the interface")?;
        Ok(Interface { exported, name, generics, methods, span: start.to(end) })
    }

    fn parse_impl(&mut self) -> PResult<Impl> {
        let start = self.expect_kw(K::Impl)?;
        let generics = self.parse_generic_params()?;
        let target = self.parse_type_postfix()?;
        self.expect_p(P::LBrace, "to start the impl block")?;
        let mut methods = Vec::new();
        while !self.at_p(P::RBrace) && !self.at_eof() {
            if self.eat_p(P::Semi) {
                continue;
            }
            let exported = self.eat_kw(K::Export);
            methods.push(self.parse_function(exported, FnKind::Method)?);
        }
        let end = self.expect_p(P::RBrace, "to close the impl block")?;
        Ok(Impl { generics, target, methods, span: start.to(end) })
    }

    fn parse_extern(&mut self, exported: bool) -> PResult<Extern> {
        let start = self.expect_kw(K::Extern)?;
        let abi = match &self.peek().kind {
            Tk::Str(s) => s.clone(),
            _ => return Err(self.err_here(format!("expected an ABI name such as \"C\", found {}", self.found()))),
        };
        self.bump();
        self.expect_p(P::LBrace, "to start the extern block")?;
        let mut functions = Vec::new();
        let mut types = Vec::new();
        let mut impls = Vec::new();
        while !self.at_p(P::RBrace) && !self.at_eof() {
            if self.eat_p(P::Semi) {
                continue;
            }
            if self.at_kw(K::Type) {
                let start = self.bump().span;
                let name = self.expect_ident("a type name")?;
                let generics = self.parse_generic_params()?;
                self.end_stmt()?;
                types.push(OpaqueType { name, generics, span: start.to(self.prev_span()) });
            } else if self.at_kw(K::Impl) {
                let start = self.bump().span;
                let generics = self.parse_generic_params()?;
                let target = self.parse_type_postfix()?;
                self.expect_p(P::LBrace, "to start the impl block")?;
                let mut methods = Vec::new();
                while !self.at_p(P::RBrace) && !self.at_eof() {
                    if self.eat_p(P::Semi) {
                        continue;
                    }
                    methods.push(self.parse_function(false, FnKind::Signature)?);
                }
                let end = self.expect_p(P::RBrace, "to close the impl block")?;
                impls.push(Impl { generics, target, methods, span: start.to(end) });
            } else {
                functions.push(self.parse_function(false, FnKind::Signature)?);
            }
        }
        let end = self.expect_p(P::RBrace, "to close the extern block")?;
        Ok(Extern { exported, abi, functions, types, impls, span: start.to(end) })
    }

    // ---------- Types ----------

    fn parse_type(&mut self) -> PResult<TypeExpr> {
        let start = self.peek().span;
        self.eat_p(P::Pipe); // optional leading `|` in multi-line unions
        let first = self.parse_type_postfix()?;
        if !self.at_p(P::Pipe) {
            return Ok(first);
        }
        let mut alternatives = vec![first];
        while self.eat_p(P::Pipe) {
            alternatives.push(self.parse_type_postfix()?);
        }
        Ok(TypeExpr { kind: TypeKind::Union(alternatives), span: start.to(self.prev_span()) })
    }

    fn parse_type_postfix(&mut self) -> PResult<TypeExpr> {
        let mut ty = self.parse_type_primary()?;
        while self.at_p(P::LBracket) && (is_p(self.nth(1), P::RBracket) || !self.peek().newline_before) {
            let start = ty.span;
            let bracket = self.bump().span;
            let kind = if self.at_p(P::RBracket) {
                TypeKind::Array(Box::new(ty))
            } else {
                // T[N] is shorthand for Inline<T, "N">. Literal types already
                // carry compile-time strings; this needs no general const generics.
                let Tk::Int(n) = self.peek().kind else {
                    return Err(self.err_here("an inline array length must be a positive integer literal"));
                };
                let count = TypeExpr { kind: TypeKind::StrLit(n.to_string()), span: self.bump().span };
                TypeKind::Named { name: Ident { name: "Inline".into(), span: bracket }, args: vec![ty, count] }
            };
            let end = self.expect_p(P::RBracket, "to close the array type")?;
            ty = TypeExpr { kind, span: start.to(end) };
        }
        Ok(ty)
    }

    fn parse_type_args(&mut self) -> PResult<Vec<TypeExpr>> {
        let mut args = Vec::new();
        if self.eat_p(P::Lt) {
            loop {
                args.push(self.parse_type()?);
                if !self.eat_p(P::Comma) {
                    break;
                }
            }
            self.expect_p(P::Gt, "to close the type arguments")?;
        }
        Ok(args)
    }

    fn parse_type_primary(&mut self) -> PResult<TypeExpr> {
        let t = self.peek().clone();
        let start = t.span;
        let kind = match t.kind {
            Tk::Ident(name) => {
                if name == "any" || name == "unknown" {
                    return Err(Diagnostic::error(format!("Gale has no `{name}` type"), start)
                        .with_help("use a union such as `int | string`, or a type parameter `<T>`"));
                }
                if name == "undefined" {
                    return Err(Diagnostic::error("Gale has no `undefined`", start)
                        .with_help("use `T | null` for a value that can be missing"));
                }
                self.bump();
                let name = if self.eat_p(P::Dot) {
                    let member = self.expect_ident("an exported type")?;
                    let full = Ident { name: format!("{name}.{}", member.name), span: start.to(member.span) };
                    self.qualified.push((name, member));
                    full
                } else {
                    Ident { name, span: start }
                };
                let args = self.parse_type_args()?;
                TypeKind::Named { name, args }
            }
            Tk::Kw(K::Null) => {
                self.bump();
                TypeKind::Null
            }
            Tk::Str(s) => {
                self.bump();
                TypeKind::StrLit(s)
            }
            Tk::Punct(P::Star) => {
                self.bump();
                TypeKind::Pointer(Box::new(self.parse_type_primary()?))
            }
            Tk::Punct(P::LParen) if self.is_lambda_start() => {
                self.bump();
                let mut params = Vec::new();
                while !self.at_p(P::RParen) {
                    let mode = if self.eat_kw(K::Inout) { ParamMode::Inout } else { ParamMode::Value };
                    let named = matches!(self.peek().kind, Tk::Ident(_)) && is_p(self.nth(1), P::Colon);
                    let name = if named {
                        let n = self.expect_ident("a parameter name")?;
                        self.bump();
                        Some(n)
                    } else {
                        None
                    };
                    let ty = self.parse_type()?;
                    params.push(FnTypeParam { mode, name, ty });
                    if !self.eat_p(P::Comma) {
                        break;
                    }
                }
                self.expect_p(P::RParen, "to close the parameter types")?;
                self.expect_p(P::FatArrow, "in the function type")?;
                let ret = Box::new(self.parse_type()?);
                TypeKind::Function { params, ret }
            }
            Tk::Punct(P::LParen) => {
                self.bump();
                let inner = self.parse_type()?;
                self.expect_p(P::RParen, "to close the type")?;
                return Ok(inner);
            }
            Tk::Punct(P::LBrace) => {
                self.bump();
                let mut fields = Vec::new();
                while !self.at_p(P::RBrace) {
                    let name = self.expect_ident("a field name")?;
                    self.expect_p(P::Colon, "after the field name")?;
                    let ty = self.parse_type()?;
                    fields.push(FieldType { name, ty });
                    if self.eat_p(P::Comma) || self.eat_p(P::Semi) {
                        continue;
                    }
                    if !self.at_p(P::RBrace) && !self.peek().newline_before {
                        return Err(
                            self.err_here(format!("expected `,` or a new line between fields, found {}", self.found()))
                        );
                    }
                }
                self.expect_p(P::RBrace, "to close the type")?;
                TypeKind::Object(fields)
            }
            Tk::Punct(P::Amp) => {
                return Err(Diagnostic::error("a type cannot contain a reference", start).with_help(
                    "a struct owns its data. Store the value itself, or an index or `Handle<T>`. \
                     To let a function change a value, mark the parameter `inout`",
                ));
            }
            _ => return Err(self.err_here(format!("expected a type, found {}", self.found()))),
        };
        Ok(TypeExpr { kind, span: start.to(self.prev_span()) })
    }

    // ---------- Statements ----------

    fn parse_block(&mut self) -> PResult<Block> {
        let start = self.expect_p(P::LBrace, "to start a block")?;
        let mut stmts = Vec::new();
        while !self.at_p(P::RBrace) && !self.at_eof() {
            if self.eat_p(P::Semi) {
                continue;
            }
            stmts.push(self.parse_stmt()?);
        }
        let end = self.expect_p(P::RBrace, "to close the block")?;
        Ok(Block { stmts, span: start.to(end) })
    }

    fn parse_stmt(&mut self) -> PResult<Stmt> {
        let start = self.peek().span;
        let kind = match &self.peek().kind {
            Tk::Kw(K::Let | K::Const) => {
                let kind = self.parse_local()?;
                self.end_stmt()?;
                kind
            }
            Tk::Kw(K::Return) => {
                self.bump();
                let value = if self.stmt_ends_here() { None } else { Some(self.parse_expr()?) };
                self.end_stmt()?;
                StmtKind::Return(value)
            }
            Tk::Kw(K::If) => {
                self.bump();
                self.expect_p(P::LParen, "after `if`")?;
                let cond = self.parse_expr()?;
                self.expect_p(P::RParen, "after the condition")?;
                let then = Box::new(self.parse_stmt()?);
                let else_ = if self.eat_kw(K::Else) { Some(Box::new(self.parse_stmt()?)) } else { None };
                StmtKind::If { cond, then, else_ }
            }
            Tk::Kw(K::While) => {
                self.bump();
                self.expect_p(P::LParen, "after `while`")?;
                let cond = self.parse_expr()?;
                self.expect_p(P::RParen, "after the condition")?;
                StmtKind::While { cond, body: Box::new(self.parse_stmt()?) }
            }
            Tk::Kw(K::For) => self.parse_for()?,
            Tk::Kw(K::Break) => {
                self.bump();
                self.end_stmt()?;
                StmtKind::Break
            }
            Tk::Kw(K::Continue) => {
                self.bump();
                self.end_stmt()?;
                StmtKind::Continue
            }
            Tk::Kw(K::Throw) => {
                self.bump();
                let value = self.parse_expr()?;
                self.end_stmt()?;
                StmtKind::Throw(value)
            }
            Tk::Kw(K::Unsafe) => {
                self.bump();
                StmtKind::Unsafe(self.parse_block()?)
            }
            Tk::Punct(P::LBrace) => StmtKind::Block(self.parse_block()?),
            Tk::Kw(K::Function) => {
                return Err(self
                    .err_here("a function cannot be declared inside another function")
                    .with_help("use an arrow function: `const double = (x: int) => x * 2`"));
            }
            Tk::Ident(n) if n == "var" && matches!(self.nth(1).kind, Tk::Ident(_)) => {
                return Err(self
                    .err_here("Gale has no `var`")
                    .with_help("use `const` for a value that does not change, or `let` for one that does"));
            }
            _ => {
                let e = self.parse_expr()?;
                self.end_stmt()?;
                StmtKind::Expr(e)
            }
        };
        Ok(Stmt { kind, span: start.to(self.prev_span()) })
    }

    fn parse_local(&mut self) -> PResult<StmtKind> {
        if !matches!(self.nth(1).kind, Tk::Punct(P::LBrace)) {
            return self.parse_let().map(StmtKind::Let);
        }
        let mutable = self.at_kw(K::Let);
        self.bump();
        self.bump();
        let mut names = Vec::new();
        loop {
            names.push(self.expect_ident("a field or method name")?);
            if !self.eat_p(P::Comma) || self.at_p(P::RBrace) {
                break;
            }
        }
        self.expect_p(P::RBrace, "after the names")?;
        self.expect_p(P::Eq, "after a destructuring pattern")?;
        Ok(StmtKind::Destructure { mutable, names, init: self.parse_expr()? })
    }

    fn parse_let(&mut self) -> PResult<Let> {
        let start = self.peek().span;
        let mutable = self.at_kw(K::Let);
        self.bump();
        let name = self.expect_ident("a variable name")?;
        let ty = if self.eat_p(P::Colon) { Some(self.parse_type()?) } else { None };
        let init = if self.eat_p(P::Eq) { Some(self.parse_expr()?) } else { None };
        if !mutable && init.is_none() {
            return Err(Diagnostic::error(format!("`const {}` needs a value", name.name), name.span)
                .with_help("write `const x = ...`, or use `let` if you assign it later"));
        }
        Ok(Let { mutable, name, ty, init, span: start.to(self.prev_span()) })
    }

    fn parse_for(&mut self) -> PResult<StmtKind> {
        self.expect_kw(K::For)?;
        self.expect_p(P::LParen, "after `for`")?;

        let is_for_of = matches!(self.peek().kind, Tk::Kw(K::Let | K::Const))
            && matches!(self.nth(1).kind, Tk::Ident(_))
            && matches!(&self.nth(2).kind, Tk::Ident(w) if w == "of");
        if is_for_of {
            let mutable = self.at_kw(K::Let);
            self.bump();
            let binding = self.expect_ident("a loop variable")?;
            self.bump(); // `of`
            let iter = self.parse_expr()?;
            self.expect_p(P::RParen, "after the loop header")?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(StmtKind::ForOf { mutable, binding, iter, body });
        }

        let init = if self.at_p(P::Semi) {
            None
        } else if matches!(self.peek().kind, Tk::Kw(K::Let | K::Const)) {
            let start = self.peek().span;
            let kind = self.parse_local()?;
            Some(Box::new(Stmt { kind, span: start.to(self.prev_span()) }))
        } else {
            let e = self.parse_expr()?;
            let span = e.span;
            Some(Box::new(Stmt { kind: StmtKind::Expr(e), span }))
        };
        self.expect_p(P::Semi, "after the loop start")?;
        let cond = if self.at_p(P::Semi) { None } else { Some(self.parse_expr()?) };
        self.expect_p(P::Semi, "after the loop condition")?;
        let step = if self.at_p(P::RParen) { None } else { Some(self.parse_expr()?) };
        self.expect_p(P::RParen, "after the loop header")?;
        let body = Box::new(self.parse_stmt()?);
        Ok(StmtKind::For { init, cond, step, body })
    }

    // ---------- Expressions ----------

    fn parse_expr(&mut self) -> PResult<Expr> {
        self.parse_assign()
    }

    fn parse_assign(&mut self) -> PResult<Expr> {
        let target = self.parse_ternary()?;
        let op = match self.peek().kind {
            Tk::Punct(P::Eq) => AssignOp::Assign,
            Tk::Punct(P::PlusEq) => AssignOp::Add,
            Tk::Punct(P::MinusEq) => AssignOp::Sub,
            Tk::Punct(P::StarEq) => AssignOp::Mul,
            Tk::Punct(P::SlashEq) => AssignOp::Div,
            Tk::Punct(P::PercentEq) => AssignOp::Rem,
            _ => return Ok(target),
        };
        self.bump();
        let value = self.parse_assign()?;
        let span = target.span.to(value.span);
        Ok(Expr { kind: ExprKind::Assign { op, target: Box::new(target), value: Box::new(value) }, span })
    }

    fn parse_ternary(&mut self) -> PResult<Expr> {
        let cond = self.parse_binary(0)?;
        if !self.eat_p(P::Question) {
            return Ok(cond);
        }
        let then = self.parse_assign()?;
        self.expect_p(P::Colon, "in the `? :` expression")?;
        let else_ = self.parse_assign()?;
        let span = cond.span.to(else_.span);
        Ok(Expr {
            kind: ExprKind::Ternary { cond: Box::new(cond), then: Box::new(then), else_: Box::new(else_) },
            span,
        })
    }

    fn binary_op(t: &Token) -> Option<(BinaryOp, u8)> {
        let Tk::Punct(p) = t.kind else { return None };
        Some(match p {
            P::QuestionQuestion => (BinaryOp::Coalesce, 1),
            P::OrOr => (BinaryOp::Or, 2),
            P::AndAnd => (BinaryOp::And, 3),
            P::Pipe => (BinaryOp::BitOr, 4),
            P::Amp => (BinaryOp::BitAnd, 5),
            P::EqEq => (BinaryOp::Eq, 6),
            P::NotEq => (BinaryOp::Ne, 6),
            P::Lt => (BinaryOp::Lt, 7),
            P::LtEq => (BinaryOp::Le, 7),
            P::Gt => (BinaryOp::Gt, 7),
            P::GtEq => (BinaryOp::Ge, 7),
            P::Plus => (BinaryOp::Add, 8),
            P::Minus => (BinaryOp::Sub, 8),
            P::Star => (BinaryOp::Mul, 9),
            P::Slash => (BinaryOp::Div, 9),
            P::Percent => (BinaryOp::Rem, 9),
            _ => return None,
        })
    }

    /// Precedence climbing. All binary operators are left-associative.
    fn parse_binary(&mut self, min_prec: u8) -> PResult<Expr> {
        let mut lhs = self.parse_unary()?;
        while let Some((op, prec)) = Self::binary_op(self.peek()) {
            if prec <= min_prec {
                break;
            }
            self.bump();
            let rhs = self.parse_binary(prec)?;
            let span = lhs.span.to(rhs.span);
            lhs = Expr { kind: ExprKind::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) }, span };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> PResult<Expr> {
        let op = match self.peek().kind {
            Tk::Punct(P::Bang) => UnaryOp::Not,
            Tk::Punct(P::Minus) => UnaryOp::Neg,
            Tk::Punct(P::Amp) => UnaryOp::Ref,
            Tk::Kw(K::Try) => UnaryOp::Try,
            Tk::Kw(K::Await) => UnaryOp::Await,
            _ => return self.parse_postfix(),
        };
        let start = self.bump().span;
        let expr = self.parse_unary()?;
        let span = start.to(expr.span);
        Ok(Expr { kind: ExprKind::Unary { op, expr: Box::new(expr) }, span })
    }

    /// Only commit to `name<types>(...)` after a complete type list and a
    /// same-line `(`. Keeping `<` attached to the name distinguishes calls
    /// from comparisons such as `test(a < b, c > (d))`.
    fn call_type_args(&mut self, callee: &Expr) -> Option<Vec<TypeExpr>> {
        if self.peek().newline_before {
            return None;
        }
        if self.at_p(P::LParen) {
            return Some(Vec::new());
        }
        if !self.at_p(P::Lt)
            || self.peek().span.start != callee.span.end
            || !matches!(callee.kind, ExprKind::Ident(_) | ExprKind::Member { .. })
        {
            return None;
        }
        let start = self.pos;
        if let Ok(types) = self.parse_type_args()
            && self.at_p(P::LParen)
            && !self.peek().newline_before
        {
            return Some(types);
        }
        self.pos = start;
        None
    }

    fn parse_postfix(&mut self) -> PResult<Expr> {
        let mut e = self.parse_primary()?;
        loop {
            if let Some(type_args) = self.call_type_args(&e) {
                let (values, end) = self.parse_args()?;
                let span = e.span.to(end);
                let args = CallArgs { type_args, values };
                e = Expr { kind: ExprKind::Call { callee: Box::new(e), args }, span };
                continue;
            }
            let t = self.peek();
            let same_line = !t.newline_before;
            if is_p(t, P::Dot) || is_p(t, P::QuestionDot) {
                let optional = is_p(t, P::QuestionDot);
                self.bump();
                let name = self.expect_member_name()?;
                if !optional && let ExprKind::Ident(base) = &e.kind {
                    self.qualified.push((base.name.clone(), name.clone()));
                }
                let span = e.span.to(name.span);
                e = Expr { kind: ExprKind::Member { object: Box::new(e), name, optional }, span };
            } else if is_p(t, P::LBracket) && same_line {
                self.bump();
                let index = self.parse_expr()?;
                let end = self.expect_p(P::RBracket, "to close the index")?;
                let span = e.span.to(end);
                e = Expr { kind: ExprKind::Index { object: Box::new(e), index: Box::new(index) }, span };
            } else if (is_p(t, P::PlusPlus) || is_p(t, P::MinusMinus)) && same_line {
                let op = if is_p(t, P::PlusPlus) { AssignOp::Add } else { AssignOp::Sub };
                let end = self.bump().span;
                let one = Expr { kind: ExprKind::Int(1), span: end };
                let span = e.span.to(end);
                e = Expr { kind: ExprKind::Assign { op, target: Box::new(e), value: Box::new(one) }, span };
            } else {
                return Ok(e);
            }
        }
    }

    fn parse_args(&mut self) -> PResult<(Vec<Expr>, Span)> {
        self.expect_p(P::LParen, "to start the arguments")?;
        let mut args = Vec::new();
        while !self.at_p(P::RParen) {
            args.push(self.parse_expr()?);
            if !self.eat_p(P::Comma) {
                break;
            }
        }
        let end = self.expect_p(P::RParen, "to close the arguments")?;
        Ok((args, end))
    }

    fn parse_primary(&mut self) -> PResult<Expr> {
        let t = self.peek().clone();
        let start = t.span;
        let kind = match t.kind {
            Tk::Int(v) => {
                self.bump();
                ExprKind::Int(v)
            }
            Tk::Float(v) => {
                self.bump();
                ExprKind::Float(v)
            }
            Tk::Str(s) => {
                self.bump();
                ExprKind::Str(s)
            }
            Tk::Template(parts) => {
                self.bump();
                self.parse_template(parts)?
            }
            Tk::Kw(K::True) => {
                self.bump();
                ExprKind::Bool(true)
            }
            Tk::Kw(K::False) => {
                self.bump();
                ExprKind::Bool(false)
            }
            Tk::Kw(K::Null) => {
                self.bump();
                ExprKind::Null
            }
            Tk::Kw(K::SelfValue) => {
                self.bump();
                ExprKind::SelfValue
            }
            Tk::Ident(name) => {
                if name == "undefined" {
                    return Err(
                        Diagnostic::error("Gale has no `undefined`", start).with_help("use `null` for a missing value")
                    );
                }
                if is_p(self.nth(1), P::FatArrow) {
                    return self.parse_lambda();
                }
                self.bump();
                ExprKind::Ident(Ident { name, span: start })
            }
            Tk::Punct(P::LParen) => {
                if self.is_lambda_start() {
                    return self.parse_lambda();
                }
                self.bump();
                let inner = self.parse_expr()?;
                self.expect_p(P::RParen, "to close the parenthesis")?;
                return Ok(inner);
            }
            Tk::Punct(P::LBracket) => {
                self.bump();
                let mut items = Vec::new();
                while !self.at_p(P::RBracket) {
                    items.push(self.parse_expr()?);
                    if !self.eat_p(P::Comma) {
                        break;
                    }
                }
                self.expect_p(P::RBracket, "to close the array")?;
                ExprKind::Array(items)
            }
            Tk::Punct(P::LBrace) => {
                self.bump();
                ExprKind::Object(self.parse_object_fields()?)
            }
            Tk::Kw(K::New) => {
                self.bump();
                let ty = self.parse_type_primary()?;
                let (args, _) = self.parse_args()?;
                ExprKind::New { ty, args }
            }
            Tk::Kw(K::Match) => {
                self.bump();
                self.expect_p(P::LParen, "after `match`")?;
                let scrutinee = Box::new(self.parse_expr()?);
                self.expect_p(P::RParen, "after the matched value")?;
                ExprKind::Match { scrutinee, arms: self.parse_arms()? }
            }
            Tk::Kw(K::Catch) => {
                self.bump();
                self.expect_p(P::LParen, "after `catch`")?;
                let body = Box::new(self.parse_expr()?);
                self.expect_p(P::RParen, "after the expression")?;
                ExprKind::Catch { body, arms: self.parse_arms()? }
            }
            Tk::Kw(K::Function) => {
                return Err(self.err_here("use an arrow function here").with_help("write `(x: int) => x * 2`"));
            }
            _ => return Err(self.err_here(format!("expected an expression, found {}", self.found()))),
        };
        Ok(Expr { kind, span: start.to(self.prev_span()) })
    }

    /// True when the `(` at the current position starts `(params) =>`.
    fn is_lambda_start(&self) -> bool {
        let mut depth = 0usize;
        for (i, t) in self.toks[self.pos..].iter().enumerate() {
            match t.kind {
                Tk::Punct(P::LParen) => depth += 1,
                Tk::Punct(P::RParen) => {
                    depth -= 1;
                    if depth == 0 {
                        return is_p(self.nth(i + 1), P::FatArrow);
                    }
                }
                Tk::Eof => return false,
                _ => {}
            }
        }
        false
    }

    fn parse_lambda(&mut self) -> PResult<Expr> {
        let start = self.peek().span;
        let mut params = Vec::new();
        if self.eat_p(P::LParen) {
            while !self.at_p(P::RParen) {
                let param_start = self.peek().span;
                let mode = if self.eat_kw(K::Inout) { ParamMode::Inout } else { ParamMode::Value };
                let name = self.expect_ident("a parameter name")?;
                let ty = if self.eat_p(P::Colon) { Some(self.parse_type()?) } else { None };
                params.push(Param { mode, name, ty, is_self: false, span: param_start.to(self.prev_span()) });
                if !self.eat_p(P::Comma) {
                    break;
                }
            }
            self.expect_p(P::RParen, "to close the parameters")?;
        } else {
            let name = self.expect_ident("a parameter name")?;
            let span = name.span;
            params.push(Param { mode: ParamMode::Value, name, ty: None, is_self: false, span });
        }
        self.expect_p(P::FatArrow, "after the parameters")?;
        let body = if self.at_p(P::LBrace) {
            LambdaBody::Block(self.parse_block()?)
        } else {
            LambdaBody::Expr(Box::new(self.parse_assign()?))
        };
        Ok(Expr { kind: ExprKind::Lambda { params, body }, span: start.to(self.prev_span()) })
    }

    fn parse_object_fields(&mut self) -> PResult<Vec<ObjField>> {
        let mut fields = Vec::new();
        while !self.at_p(P::RBrace) {
            let name = self.expect_ident("a field name")?;
            let value = if self.eat_p(P::Colon) { Some(self.parse_expr()?) } else { None };
            fields.push(ObjField { name, value });
            if self.eat_p(P::Comma) {
                continue;
            }
            if !self.at_p(P::RBrace) && !self.peek().newline_before {
                return Err(self.err_here(format!("expected `,` or `}}` in the object, found {}", self.found())));
            }
        }
        self.expect_p(P::RBrace, "to close the object")?;
        Ok(fields)
    }

    fn parse_arms(&mut self) -> PResult<Vec<MatchArm>> {
        self.expect_p(P::LBrace, "to start the cases")?;
        let mut arms = Vec::new();
        while !self.at_p(P::RBrace) && !self.at_eof() {
            let pattern = self.parse_pattern()?;
            self.expect_p(P::FatArrow, "after the pattern")?;
            // In an arm, `{` starts a block. Wrap an object literal in `( )`.
            let body = if self.at_p(P::LBrace) {
                let block = self.parse_block()?;
                let span = block.span;
                Expr { kind: ExprKind::Block(block), span }
            } else {
                self.parse_expr()?
            };
            let span = pattern.span.to(body.span);
            arms.push(MatchArm { pattern, body, span });
            if !self.eat_p(P::Comma) && !self.at_p(P::RBrace) && !self.peek().newline_before {
                return Err(self.err_here(format!("expected `,` between cases, found {}", self.found())));
            }
        }
        self.expect_p(P::RBrace, "to close the cases")?;
        Ok(arms)
    }

    fn parse_pattern(&mut self) -> PResult<Pattern> {
        let t = self.peek().clone();
        let start = t.span;
        let kind = match t.kind {
            Tk::Ident(name) if name == "_" => {
                self.bump();
                PatternKind::Wildcard
            }
            Tk::Ident(name) => {
                self.bump();
                PatternKind::Binding(Ident { name, span: start })
            }
            Tk::Int(_) | Tk::Float(_) | Tk::Str(_) | Tk::Kw(K::True | K::False | K::Null) => {
                PatternKind::Literal(self.parse_primary()?)
            }
            Tk::Punct(P::Minus) => PatternKind::Literal(self.parse_unary()?),
            Tk::Punct(P::LBrace) => {
                self.bump();
                let mut fields = Vec::new();
                while !self.at_p(P::RBrace) {
                    let name = self.expect_ident("a field name")?;
                    let pattern = if self.eat_p(P::Colon) { Some(self.parse_pattern()?) } else { None };
                    fields.push(FieldPattern { name, pattern });
                    if !self.eat_p(P::Comma) {
                        break;
                    }
                }
                self.expect_p(P::RBrace, "to close the pattern")?;
                PatternKind::Object(fields)
            }
            _ => return Err(self.err_here(format!("expected a pattern, found {}", self.found()))),
        };
        let mut pattern = Pattern { kind, span: start.to(self.prev_span()) };
        if self.eat_kw(K::As) {
            let ty = self.parse_type_postfix()?;
            let span = start.to(self.prev_span());
            pattern = Pattern { kind: PatternKind::Typed { inner: Box::new(pattern), ty }, span };
        }
        Ok(pattern)
    }

    fn parse_template(&mut self, parts: Vec<TemplatePart>) -> PResult<ExprKind> {
        let mut segments = Vec::new();
        for part in parts {
            match part {
                TemplatePart::Text(s) => segments.push(TemplateSegment::Text(s)),
                TemplatePart::Expr(span) => {
                    let (start, end) = (span.start as usize, span.end as usize);
                    let (toks, lex_errors) = lex_at(&self.src[start..end], start);
                    if let Some(first) = lex_errors.into_iter().next() {
                        return Err(first);
                    }
                    let mut sub = Parser::new(self.src, toks);
                    let e = sub.parse_expr()?;
                    if !sub.at_eof() {
                        return Err(sub.err_here("unexpected text inside `${ }`"));
                    }
                    self.diags.append(&mut sub.diags);
                    self.qualified.append(&mut sub.qualified);
                    segments.push(TemplateSegment::Expr(e));
                }
            }
        }
        Ok(ExprKind::Template(segments))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expr(src: &str) -> Expr {
        parse_expr(src).unwrap_or_else(|d| panic!("{src}: {}", d[0].message))
    }

    fn module(src: &str) -> Module {
        let (m, diags) = parse(src);
        assert!(diags.is_empty(), "{}", diags[0].render("test.gl", src));
        m
    }

    fn first_error(src: &str) -> String {
        let (_, diags) = parse(src);
        diags.first().map(|d| d.message.clone()).unwrap_or_default()
    }

    fn body(m: &Module) -> &[Stmt] {
        match &m.items[0] {
            Item::Function(f) => &f.body.as_ref().unwrap().stmts,
            other => panic!("expected a function, got {other:?}"),
        }
    }

    #[test]
    fn multiplication_binds_tighter_than_addition() {
        let ExprKind::Binary { op: BinaryOp::Add, rhs, .. } = expr("1 + 2 * 3").kind else { panic!() };
        assert!(matches!(rhs.kind, ExprKind::Binary { op: BinaryOp::Mul, .. }));
    }

    #[test]
    fn subtraction_is_left_associative() {
        let ExprKind::Binary { op: BinaryOp::Sub, lhs, .. } = expr("10 - 4 - 3").kind else { panic!() };
        assert!(matches!(lhs.kind, ExprKind::Binary { op: BinaryOp::Sub, .. }));
    }

    #[test]
    fn lambda_and_parenthesis_are_told_apart() {
        assert!(matches!(expr("(a, b) => a + b").kind, ExprKind::Lambda { .. }));
        assert!(matches!(expr("(a + b) * 2").kind, ExprKind::Binary { op: BinaryOp::Mul, .. }));
        assert!(matches!(expr("x => x").kind, ExprKind::Lambda { .. }));
    }

    #[test]
    fn ref_argument() {
        let ExprKind::Call { args, .. } = expr("addTax(&prices, 0.2)").kind else { panic!() };
        assert!(args.type_args.is_empty());
        assert!(matches!(args.values[0].kind, ExprKind::Unary { op: UnaryOp::Ref, .. }));
    }

    #[test]
    fn explicit_call_arguments_use_the_type_grammar() {
        let src = "apply<*u8, (int) => string[], { x: T | null }, Box<Box<int>>>(x, y)";
        let e = expr(src);
        assert_eq!(e.span, Span::new(0, src.len()));
        let ExprKind::Call { callee, args } = e.kind else { panic!() };
        assert_eq!(callee.span, Span::new(0, 5));
        assert_eq!(args.values.len(), 2);
        let [ptr, func, obj, nested] = args.type_args.as_slice() else { panic!() };
        assert!(matches!(ptr.kind, TypeKind::Pointer(_)));
        assert!(matches!(&func.kind, TypeKind::Function { ret, .. } if matches!(ret.kind, TypeKind::Array(_))));
        assert!(matches!(&obj.kind, TypeKind::Object(fields) if matches!(fields[0].ty.kind, TypeKind::Union(_))));
        assert_eq!(&src[nested.span.start as usize..nested.span.end as usize], "Box<Box<int>>");
    }

    #[test]
    fn generic_calls_are_postfix_expressions_even_in_templates() {
        let src = "`width: ${item.size< /* type */\nPair<T>>() + 1}`";
        let ExprKind::Template(segs) = expr(src).kind else { panic!() };
        let TemplateSegment::Expr(e) = &segs[1] else { panic!() };
        let ExprKind::Binary { op: BinaryOp::Add, lhs, .. } = &e.kind else { panic!() };
        let ExprKind::Call { callee, args } = &lhs.kind else { panic!() };
        assert!(matches!(&callee.kind, ExprKind::Member { name, .. } if name.name == "size"));
        assert!(args.values.is_empty());
        let [ty] = args.type_args.as_slice() else { panic!() };
        assert_eq!(&src[ty.span.start as usize..ty.span.end as usize], "Pair<T>");
        assert!(matches!(expr("make<int>()?.read<string>(key)[0]").kind, ExprKind::Index { .. }));
    }

    #[test]
    fn comparisons_are_not_type_arguments() {
        for src in ["a<b", "a<b + c", "a<id<int>(x)", "a<b && c>d"] {
            assert!(matches!(expr(src).kind, ExprKind::Binary { .. }), "{src}");
        }
        for src in ["a<b>c", "a < b > (c)", "a<b>\n(c)"] {
            let ExprKind::Binary { op: BinaryOp::Gt, lhs, .. } = expr(src).kind else { panic!("{src}") };
            assert!(matches!(lhs.kind, ExprKind::Binary { op: BinaryOp::Lt, .. }));
        }
        let ExprKind::Call { args, .. } = expr("test(a < b, c > (d))").kind else { panic!() };
        assert_eq!(args.values.len(), 2);
        assert!(matches!(expr("f<int>(x) >= g(x)").kind, ExprKind::Binary { op: BinaryOp::Ge, .. }));
        assert!(parse_expr("f<>(x)").is_err());
    }

    #[test]
    fn template_segments() {
        let ExprKind::Template(segs) = expr("`a ${b + 1} c`").kind else { panic!() };
        assert_eq!(segs.len(), 3);
        assert!(matches!(&segs[1], TemplateSegment::Expr(Expr { kind: ExprKind::Binary { .. }, .. })));
    }

    #[test]
    fn return_alone_on_a_line_has_no_value() {
        let m = module("function f(): void {\n  return\n  g()\n}");
        let stmts = body(&m);
        assert_eq!(stmts.len(), 2);
        assert!(matches!(stmts[0].kind, StmtKind::Return(None)));
    }

    #[test]
    fn paren_on_a_new_line_starts_a_new_statement() {
        let m = module("function f(): void {\n  const a = b\n  (c)\n}");
        assert_eq!(body(&m).len(), 2);
    }

    #[test]
    fn method_chain_can_continue_on_the_next_line() {
        let m = module("function f(): void {\n  a\n    .b()\n}");
        assert_eq!(body(&m).len(), 1);
    }

    #[test]
    fn brace_at_statement_start_is_a_block() {
        let m = module("function f(): void {\n  { g() }\n  const p = { x: 1 }\n}");
        let stmts = body(&m);
        assert!(matches!(stmts[0].kind, StmtKind::Block(_)));
        let StmtKind::Let(l) = &stmts[1].kind else { panic!() };
        assert!(matches!(l.init.as_ref().unwrap().kind, ExprKind::Object(_)));
    }

    #[test]
    fn two_statements_on_one_line_need_a_semicolon() {
        assert!(first_error("function f(): void { a() b() }").contains("expected a new line or `;`"));
        module("function f(): void { a(); b() }");
    }

    #[test]
    fn increment_becomes_assignment() {
        let ExprKind::Assign { op: AssignOp::Add, .. } = expr("i++").kind else { panic!() };
    }

    #[test]
    fn function_types() {
        let m = module("type F = (x: int, inout acc: float) => bool | null\ntype G = (int) => void\n");
        let Item::Type(t) = &m.items[0] else { panic!() };
        let TypeKind::Function { params, ret } = &t.ty.kind else { panic!("{:?}", t.ty.kind) };
        assert_eq!(params.len(), 2);
        assert_eq!(params[1].mode, ParamMode::Inout);
        assert!(matches!(ret.kind, TypeKind::Union(_)));
        let Item::Type(g) = &m.items[1] else { panic!() };
        assert!(matches!(&g.ty.kind, TypeKind::Function { params, .. } if params[0].name.is_none()));
    }

    #[test]
    fn intrinsic_extern_blocks() {
        let m = module(
            "export extern \"intrinsic\" {\n  type Channel<T>\n  impl<T> Channel<T> {\n    send(self, v: T): void\n  }\n  function print<T>(v: T): void\n}\n",
        );
        let Item::Extern(e) = &m.items[0] else { panic!() };
        assert!(e.exported);
        assert_eq!((e.types.len(), e.impls.len(), e.functions.len()), (1, 1, 1));
    }

    #[test]
    fn errors_in_one_function_do_not_hide_the_next() {
        let (m, diags) = parse("function a(): void { ) }\nfunction b(): void {}\n");
        assert_eq!(diags.len(), 1);
        assert_eq!(m.items.len(), 1);
    }
}
