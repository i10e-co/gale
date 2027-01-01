//! Checks function bodies and builds the typed tree in `typed`.
//!
//! The checker finds the type of every expression, applies the implicit
//! conversions (such as `User` to `User | null`), and reports errors in
//! types, null safety, `throws`, `match` coverage and `inout` use.

use std::collections::{HashMap, HashSet};

use syntax::ast::{self, AssignOp, BinaryOp, ExprKind as AK, ParamMode, PatternKind, StmtKind, UnaryOp};
use syntax::token::Span;

use crate::program::*;
use crate::resolve::{Resolver, Scope, Sym};
use crate::typed::*;
use crate::types::{self, FLOAT, GenericId, INT, Subst, Ty};

#[derive(Debug, Clone)]
enum Binding {
    Local(LocalId),
    /// A local call name, not a reference that can escape its receiver.
    Method {
        receiver: LocalId,
        function: FnId,
        subst: Subst,
    },
    /// A local whose type is narrower here, after a null check.
    Narrowed {
        local: LocalId,
        ty: Ty,
    },
}

#[derive(Default)]
struct FnCtx {
    locals: Vec<Local>,
    scopes: Vec<HashMap<String, Binding>>,
    /// The return type. For a lambda without a known return type, `None`
    /// until a `return` sets it.
    ret: Option<Ty>,
    /// True if the function has no written return type.
    ret_implicit: bool,
    throws: Option<Ty>,
    is_lambda: bool,
    captures: Vec<(LocalId, Expr)>,
    captured: HashSet<LocalId>,
    loops: usize,
    /// Locals that a `for ... of` loop is reading. They cannot change inside the loop.
    iterating: Vec<(LocalId, Span)>,
    self_local: Option<LocalId>,
}

pub struct Checker<'r, 'p> {
    r: &'r mut Resolver<'p>,
    file: FileId,
    ctxs: Vec<FnCtx>,
    generics: Scope,
    unsafe_depth: usize,
    /// Set by `try` and `catch` for the call right inside them.
    allow_throw: bool,
    current_fn: Option<FnId>,
    derived: crate::derive::Derivations,
}

/// Which variants of the matched value a pattern covers.
#[derive(Debug, Clone, PartialEq)]
enum Cover {
    All,
    Some(HashSet<usize>),
    Partial,
}

impl<'r, 'p> Checker<'r, 'p> {
    pub fn new(r: &'r mut Resolver<'p>) -> Self {
        Checker {
            r,
            file: 0,
            ctxs: Vec::new(),
            generics: Vec::new(),
            unsafe_depth: 0,
            allow_throw: false,
            current_fn: None,
            derived: Default::default(),
        }
    }

    // ---------- Entry points ----------

    pub fn check_all(&mut self) {
        for (id, decl) in self.r.const_syntax.clone() {
            self.check_const(id, &decl);
        }
        // A concrete derivation can enqueue additional private Gale helpers.
        let mut id = 0;
        let end = self.r.prog.fns.len();
        while id < end {
            if self.r.prog.fns[id].kind == FnKind::Gale {
                self.check_fn(id);
            }
            id += 1;
        }
        self.derived.specialize(self.r);
        while id < self.r.prog.fns.len() {
            if self.r.fn_syntax.contains_key(&id) {
                self.check_fn(id);
            }
            id += 1;
        }
    }

    pub fn check_main(&mut self) {
        let Some(id) = self.r.prog.main else { return };
        let f = self.r.prog.fns[id].clone();
        let (span, file) = (f.name_span, f.file);
        if !f.params.is_empty() || !f.generics.is_empty() {
            self.r.error_help(
                file,
                span,
                "`main` takes no parameters",
                "read the arguments with `args()` from \"std/process\"",
            );
        }
        if f.ret != Ty::Void {
            self.r.error_help(
                file,
                span,
                "`main` must return `void`",
                "stop with an exit code by calling `exit(code)` from \"std/process\"",
            );
        }
    }

    fn check_const(&mut self, id: ConstId, decl: &ast::Let) {
        self.file = self.r.prog.consts[id].file;
        self.generics.clear();
        self.ctxs.push(FnCtx { scopes: vec![HashMap::new()], ..Default::default() });
        let declared = self.r.prog.consts[id].ty.clone();
        let Some(init) = &decl.init else {
            self.ctxs.pop();
            return;
        };
        let value = if decl.ty.is_some() {
            self.check_as(init, &declared)
        } else {
            let e = self.check_expr(init, None);
            self.r.prog.consts[id].ty = e.ty.clone();
            e
        };
        let ctx = self.ctxs.pop().unwrap();
        if !ctx.locals.is_empty() {
            self.err(init.span, "a top-level `const` cannot use `match`, `?.` or lambdas yet");
        }
        self.r.prog.consts[id].value = value;
    }

    fn check_fn(&mut self, id: FnId) {
        let f = self.r.fn_syntax[&id].clone();
        let Some(body) = &f.body else { return };
        let def = self.r.prog.fns[id].clone();
        self.current_fn = Some(id);
        self.file = def.file;
        self.generics = self.r.fn_scope.get(&id).cloned().unwrap_or_default();
        let mut ctx = FnCtx {
            scopes: vec![HashMap::new()],
            ret: Some(def.ret.clone()),
            ret_implicit: f.ret.is_none(),
            throws: def.throws.clone(),
            ..Default::default()
        };
        let mut params = Vec::new();
        for p in &def.params {
            let local = ctx.locals.len();
            ctx.locals.push(Local {
                name: p.name.clone(),
                ty: p.ty.clone(),
                mutable: p.mode == ParamMode::Inout,
                by_ref: p.mode == ParamMode::Inout,
            });
            if p.name == "self" {
                ctx.self_local = Some(local);
            } else {
                ctx.scopes[0].insert(p.name.clone(), Binding::Local(local));
            }
            params.push(local);
        }
        self.ctxs.push(ctx);
        let block = self.check_block(body, false, None);
        let ctx = self.ctxs.pop().unwrap();
        if def.ret != Ty::Void && !block.diverges() {
            let msg = if def.ret == Ty::Never {
                format!("function `{}` returns `never`, but it can reach its end", def.name)
            } else {
                format!("function `{}` does not return a value on every path", def.name)
            };
            self.r.error_help(
                self.file,
                def.name_span,
                msg,
                format!("add `return` with a value of type `{}` at the end", self.show(&def.ret)),
            );
        }
        self.r.prog.fns[id].body = Some(Body { locals: ctx.locals, params, block });
    }

    // ---------- Helpers ----------

    fn err(&mut self, span: Span, msg: impl Into<String>) {
        self.r.error(self.file, span, msg);
    }

    fn err_help(&mut self, span: Span, msg: impl Into<String>, help: impl Into<String>) {
        self.r.error_help(self.file, span, msg, help);
    }

    fn show(&self, t: &Ty) -> String {
        self.r.prog.display(t)
    }

    fn prog(&self) -> &Program {
        self.r.prog
    }

    fn ctx(&mut self) -> &mut FnCtx {
        self.ctxs.last_mut().unwrap()
    }

    fn push_scope(&mut self) {
        self.ctx().scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.ctx().scopes.pop();
    }

    fn new_local(&mut self, name: &str, ty: Ty, mutable: bool) -> LocalId {
        let ctx = self.ctx();
        ctx.locals.push(Local { name: name.to_string(), ty, mutable, by_ref: false });
        ctx.locals.len() - 1
    }

    fn bind(&mut self, name: &str, b: Binding) {
        self.ctx().scopes.last_mut().unwrap().insert(name.to_string(), b);
    }

    fn local(&self, id: LocalId) -> &Local {
        &self.ctxs.last().unwrap().locals[id]
    }

    fn resolve_ty(&mut self, t: &ast::TypeExpr) -> Ty {
        let scope = self.generics.clone();
        let file = self.file;
        let ty = self.r.resolve_ty(file, &scope, t);
        if matches!(ty, Ty::Ptr(_)) && self.unsafe_depth == 0 {
            self.err_help(
                t.span,
                "raw pointers can only be used in `unsafe` code",
                "put this code in an `unsafe { }` block",
            );
        }
        ty
    }

    /// Finds a local by name, capturing it from enclosing functions if a
    /// lambda uses it.
    fn lookup_local(&mut self, level: usize, name: &str) -> Option<Binding> {
        for scope in self.ctxs[level].scopes.iter().rev() {
            if let Some(b) = scope.get(name) {
                return Some(b.clone());
            }
        }
        if !self.ctxs[level].is_lambda || level == 0 {
            return None;
        }
        let outer = self.lookup_local(level - 1, name)?;
        let (outer_expr, ty) = {
            let ctx = &self.ctxs[level - 1];
            match &outer {
                Binding::Local(l) | Binding::Method { receiver: l, .. } => {
                    let ty = ctx.locals[*l].ty.clone();
                    let place = Place { root: *l, projs: Vec::new(), ty: ty.clone() };
                    (Expr::new(ExprKind::Read(place), ty.clone(), Span::default()), ty)
                }
                Binding::Narrowed { local, ty } => {
                    let base_ty = ctx.locals[*local].ty.clone();
                    let place = Place { root: *local, projs: Vec::new(), ty: base_ty.clone() };
                    let read = Expr::new(ExprKind::Read(place), base_ty, Span::default());
                    (Expr::new(ExprKind::Narrow(Box::new(read)), ty.clone(), Span::default()), ty.clone())
                }
            }
        };
        let ctx = &mut self.ctxs[level];
        ctx.locals.push(Local { name: name.to_string(), ty, mutable: false, by_ref: false });
        let inner = ctx.locals.len() - 1;
        ctx.captures.push((inner, outer_expr));
        ctx.captured.insert(inner);
        let binding = match outer {
            Binding::Method { function, subst, .. } => Binding::Method { receiver: inner, function, subst },
            _ => Binding::Local(inner),
        };
        ctx.scopes[0].insert(name.to_string(), binding.clone());
        Some(binding)
    }

    fn lookup(&mut self, name: &str) -> Option<Binding> {
        let level = self.ctxs.len() - 1;
        self.lookup_local(level, name)
    }

    fn self_local(&mut self) -> Option<LocalId> {
        let level = self.ctxs.len() - 1;
        if self.ctxs[level].self_local.is_some() {
            return self.ctxs[level].self_local;
        }
        if self.ctxs[level].is_lambda {
            // Inside a lambda in a method, `self` is captured like a local.
            let mut l = level;
            while l > 0 && self.ctxs[l].is_lambda {
                l -= 1;
            }
            let outer = self.ctxs[l].self_local?;
            let name = "self";
            if let Some(Binding::Local(id)) = self.ctxs[level].scopes[0].get(name) {
                return Some(*id);
            }
            self.ctxs[l].scopes[0].insert(name.to_string(), Binding::Local(outer));
            let b = self.lookup_local(level, name);
            self.ctxs[l].scopes[0].remove(name);
            return match b {
                Some(Binding::Local(id)) => Some(id),
                _ => None,
            };
        }
        None
    }

    fn read_local(&self, id: LocalId, span: Span) -> Expr {
        let ty = self.local(id).ty.clone();
        Expr::new(ExprKind::Read(Place { root: id, projs: Vec::new(), ty: ty.clone() }), ty, span)
    }

    fn read_binding(&mut self, b: &Binding, span: Span) -> Expr {
        match b {
            Binding::Local(id) => self.read_local(*id, span),
            Binding::Method { function, .. } => {
                let name = &self.prog().fns[*function].name;
                self.err(span, format!("`{name}` is a bound method; call it or wrap it in a lambda"));
                Expr::error(span)
            }
            Binding::Narrowed { local, ty } => {
                let read = self.read_local(*local, span);
                Expr::new(ExprKind::Narrow(Box::new(read)), ty.clone(), span)
            }
        }
    }

    // ---------- Conversions ----------

    /// Checks an expression and converts it to `target`.
    fn check_as(&mut self, e: &ast::Expr, target: &Ty) -> Expr {
        let checked = self.check_expr(e, Some(target));
        self.coerce(checked, target)
    }

    fn variant_index(&self, union: &Ty, t: &Ty) -> Option<usize> {
        self.prog().variants(union)?.iter().position(|v| v == t)
    }

    /// Converts a value to `target`, or reports why it cannot.
    fn coerce(&mut self, e: Expr, target: &Ty) -> Expr {
        match self.try_coerce(e, target) {
            Ok(e) => e,
            Err(e) => {
                let (span, found) = (e.span, e.ty.clone());
                self.mismatch(span, target, &found);
                Expr::error(span)
            }
        }
    }

    #[allow(clippy::result_large_err)]
    fn try_coerce(&mut self, e: Expr, target: &Ty) -> Result<Expr, Expr> {
        if e.ty == *target || e.ty.is_error() || target.is_error() || e.ty == Ty::Never {
            return Ok(e);
        }
        let span = e.span;
        if *target == Ty::Str && matches!(e.ty, Ty::Lit(_)) {
            return Ok(Expr::new(ExprKind::ToString(Box::new(e)), Ty::Str, span));
        }
        if let Some(tv) = self.prog().variants(target) {
            // A generic union can contain a whole union as one payload.
            if let Some(i) = tv.iter().position(|v| *v == e.ty) {
                return Ok(Expr::new(ExprKind::Inject { value: Box::new(e), variant: i }, target.clone(), span));
            }
            if let Some(sv) = self.prog().variants(&e.ty) {
                if sv.iter().all(|v| tv.contains(v)) {
                    return Ok(Expr::new(ExprKind::Widen(Box::new(e)), target.clone(), span));
                }
                return Err(e);
            }
            // A string literal type into a union that holds `string`.
            if matches!(e.ty, Ty::Lit(_))
                && let Some(i) = tv.iter().position(|v| *v == Ty::Str)
            {
                let s = Expr::new(ExprKind::ToString(Box::new(e)), Ty::Str, span);
                return Ok(Expr::new(ExprKind::Inject { value: Box::new(s), variant: i }, target.clone(), span));
            }
        }
        Err(e)
    }

    fn mismatch(&mut self, span: Span, want: &Ty, found: &Ty) {
        let (w, f) = (self.show(want), self.show(found));
        let msg = format!("expected `{w}`, found `{f}`");
        let help = if want.is_numeric() && found.is_numeric() {
            Some(format!("Gale never converts numbers on its own. Write `{w}(value)`"))
        } else if self.prog().has_null(found) && self.prog().without_null(found) == *want {
            Some(
                "the value can be `null`. Check it first with `if (x != null)`, or give a fallback with `x ?? other`"
                    .into(),
            )
        } else if *want == Ty::Str && found.is_numeric() {
            Some("convert it with `string(value)`, or use a template string".into())
        } else {
            None
        };
        match help {
            Some(h) => self.err_help(span, msg, h),
            None => self.err(span, msg),
        }
    }

    // ---------- Statements ----------

    /// Checks a block. If `value` is true, a final expression statement
    /// becomes the value of the block, checked against `expected`.
    fn check_block(&mut self, b: &ast::Block, value: bool, expected: Option<&Ty>) -> Block {
        self.push_scope();
        let mut out = Block::default();
        let n = b.stmts.len();
        for (i, s) in b.stmts.iter().enumerate() {
            if value
                && i == n - 1
                && let StmtKind::Expr(e) = &s.kind
            {
                let v = match expected {
                    Some(t) => self.check_as(e, t),
                    None => self.check_expr(e, None),
                };
                out.tail = Some(Box::new(v));
                continue;
            }
            self.check_stmt(s, &mut out.stmts);
            let after = self.narrow_after(s, out.stmts.last().unwrap());
            for (name, b) in after {
                self.bind(&name, b);
            }
        }
        self.pop_scope();
        out
    }

    /// After `if (x == null) return`, the rest of the block can use `x` as not null.
    fn narrow_after(&mut self, s: &ast::Stmt, checked: &Stmt) -> Vec<(String, Binding)> {
        let (StmtKind::If { cond, else_, .. }, Stmt::If { then, else_: else_hir, .. }) = (&s.kind, checked) else {
            return Vec::new();
        };
        let (when_true, when_false) = self.narrowings(cond);
        let then_exits = then.diverges();
        let else_exits = else_hir.as_ref().is_some_and(Block::diverges);
        if then_exits && !else_exits {
            when_false
        } else if else_exits && !then_exits && else_.is_some() {
            when_true
        } else {
            Vec::new()
        }
    }

    fn check_stmt(&mut self, s: &ast::Stmt, out: &mut Vec<Stmt>) {
        let stmt = match &s.kind {
            StmtKind::Let(l) => self.check_let(l),
            StmtKind::Destructure { mutable, names, init } => return self.destructure(*mutable, names, init, out),
            StmtKind::Expr(e) => Stmt::Expr(self.check_expr(e, None)),
            StmtKind::Return(value) => self.check_return(value.as_ref(), s.span),
            StmtKind::If { cond, then, else_ } => {
                let c = self.check_cond(cond);
                let (when_true, when_false) = self.narrowings(cond);
                let then = self.with_narrowing(when_true, |c| c.stmt_block(then));
                let else_ = else_.as_ref().map(|e| self.with_narrowing(when_false, |c| c.stmt_block(e)));
                Stmt::If { cond: c, then, else_ }
            }
            StmtKind::While { cond, body } => {
                let c = self.check_cond(cond);
                self.ctx().loops += 1;
                let body = self.stmt_block(body);
                self.ctx().loops -= 1;
                Stmt::While { cond: c, body, step: None }
            }
            StmtKind::For { init, cond, step, body } => {
                self.push_scope();
                let mut outer = Block::default();
                if let Some(init) = init {
                    self.check_stmt(init, &mut outer.stmts);
                }
                let c = match cond {
                    Some(c) => self.check_cond(c),
                    None => Expr::new(ExprKind::Bool(true), Ty::Bool, s.span),
                };
                let step = step.as_ref().map(|e| self.check_expr(e, None));
                self.ctx().loops += 1;
                let body = self.stmt_block(body);
                self.ctx().loops -= 1;
                self.pop_scope();
                outer.stmts.push(Stmt::While { cond: c, body, step });
                Stmt::Block(outer)
            }
            StmtKind::ForOf { mutable, binding, iter, body } => {
                let it = self.check_expr(iter, None);
                let elem = match &it.ty {
                    Ty::Array(e) | Ty::Inline(e, _) => (**e).clone(),
                    Ty::Error => Ty::Error,
                    other => {
                        let shown = self.show(other);
                        let help = if matches!(other, Ty::Str) {
                            "loop over `text.chars()` to get each character"
                        } else if self.prog().is_adt(
                            other,
                            self.prog()
                                .types
                                .iter()
                                .position(|t| t.name == "Map" && self.prog().files[t.file].path == "std/prelude"),
                        ) {
                            "loop over `map.keys()` or `map.values()`"
                        } else {
                            "`for ... of` works on arrays"
                        };
                        self.err_help(iter.span, format!("cannot loop over a value of type `{shown}`"), help);
                        Ty::Error
                    }
                };
                let root = match &it.kind {
                    ExprKind::Read(p) => Some(p.root),
                    _ => None,
                };
                self.push_scope();
                let local = self.new_local(&binding.name, elem, *mutable);
                self.bind(&binding.name, Binding::Local(local));
                if let Some(r) = root {
                    self.ctx().iterating.push((r, iter.span));
                }
                self.ctx().loops += 1;
                let body = self.stmt_block(body);
                self.ctx().loops -= 1;
                if root.is_some() {
                    self.ctx().iterating.pop();
                }
                self.pop_scope();
                Stmt::ForOf { local, iter: it, body }
            }
            StmtKind::Break | StmtKind::Continue => {
                if self.ctx().loops == 0 {
                    let word = if matches!(s.kind, StmtKind::Break) { "break" } else { "continue" };
                    self.err(s.span, format!("`{word}` must be inside a loop"));
                }
                if matches!(s.kind, StmtKind::Break) { Stmt::Break } else { Stmt::Continue }
            }
            StmtKind::Throw(e) => {
                let Some(t) = self.ctx().throws.clone() else {
                    let v = self.check_expr(e, None);
                    let shown = self.show(&v.ty);
                    if self.ctx().is_lambda {
                        self.err(s.span, "a lambda cannot throw an error");
                    } else {
                        self.err_help(
                            s.span,
                            "this function cannot throw an error",
                            format!("add `throws {shown}` after the return type"),
                        );
                    }
                    out.push(Stmt::Throw(v));
                    return;
                };
                Stmt::Throw(self.check_as(e, &t))
            }
            StmtKind::Block(b) => Stmt::Block(self.check_block(b, false, None)),
            StmtKind::Unsafe(b) => {
                self.unsafe_depth += 1;
                let b = self.check_block(b, false, None);
                self.unsafe_depth -= 1;
                Stmt::Block(b)
            }
        };
        out.push(stmt);
    }

    /// The body of `if`, `while` and `for`, which can be one statement or a block.
    fn stmt_block(&mut self, s: &ast::Stmt) -> Block {
        match &s.kind {
            StmtKind::Block(b) => self.check_block(b, false, None),
            _ => {
                self.push_scope();
                let mut stmts = Vec::new();
                self.check_stmt(s, &mut stmts);
                self.pop_scope();
                Block { stmts, tail: None }
            }
        }
    }

    fn with_narrowing<R>(&mut self, n: Vec<(String, Binding)>, f: impl FnOnce(&mut Self) -> R) -> R {
        self.push_scope();
        for (name, b) in n {
            self.bind(&name, b);
        }
        let out = f(self);
        self.pop_scope();
        out
    }

    // Evaluate the initializer once. Fields are ordinary locals; calls to
    // methods all use the same hidden local, including `inout self` calls.
    fn destructure(&mut self, mutable: bool, names: &[ast::Ident], init: &ast::Expr, out: &mut Vec<Stmt>) {
        let value = self.check_expr(init, None);
        let ty = value.ty.clone();
        let receiver = self.new_local("$receiver", ty.clone(), mutable);
        out.push(Stmt::Let(receiver, value));
        let mut seen = HashSet::new();
        for id in names {
            let name = &id.name;
            if !seen.insert(name) {
                self.err(id.span, format!("duplicate binding `{name}`"));
                continue;
            }
            let binding = match self.prog().lookup_methods(&ty, name).as_slice() {
                [] => {
                    let field = self.member_of(self.read_local(receiver, id.span), id, id.span);
                    let local = self.new_local(name, field.ty.clone(), mutable);
                    out.push(Stmt::Let(local, field));
                    Binding::Local(local)
                }
                [(f, subst)] => {
                    let def = &self.prog().fns[*f];
                    if !def.has_self {
                        self.err(id.span, format!("`{name}` has no `self` parameter"));
                        continue;
                    }
                    if !mutable && def.params[0].mode == ParamMode::Inout {
                        self.err(id.span, format!("`{name}` changes its receiver; destructure with `let`"));
                    }
                    Binding::Method { receiver, function: *f, subst: subst.clone() }
                }
                _ => {
                    self.err(id.span, format!("more than one method `{name}` applies here"));
                    continue;
                }
            };
            self.bind(name, binding);
        }
    }

    fn check_let(&mut self, l: &ast::Let) -> Stmt {
        let declared = l.ty.as_ref().map(|t| self.resolve_ty(t));
        let Some(init) = &l.init else {
            self.err_help(
                l.name.span,
                format!("`{}` needs a starting value", l.name.name),
                format!(
                    "write `let {}: {} = ...`",
                    l.name.name,
                    declared.as_ref().map_or("int".into(), |t| self.show(t))
                ),
            );
            let local = self.new_local(&l.name.name, declared.unwrap_or(Ty::Error), l.mutable);
            self.bind(&l.name.name, Binding::Local(local));
            return Stmt::Let(local, Expr::error(l.span));
        };
        let (value, ty) = match &declared {
            Some(t) => (self.check_as(init, t), t.clone()),
            None => {
                let v = self.check_expr(init, None);
                let t = match &v.ty {
                    Ty::Null => {
                        self.err_help(
                            init.span,
                            format!("the type of `{}` is unknown", l.name.name),
                            format!("write the type, for example `let {}: string | null = null`", l.name.name),
                        );
                        Ty::Error
                    }
                    Ty::Void => {
                        self.err(init.span, "this expression has no value");
                        Ty::Error
                    }
                    Ty::Never => Ty::Error,
                    t => t.clone(),
                };
                (v, t)
            }
        };
        let local = self.new_local(&l.name.name, ty, l.mutable);
        self.bind(&l.name.name, Binding::Local(local));
        Stmt::Let(local, value)
    }

    fn check_return(&mut self, value: Option<&ast::Expr>, span: Span) -> Stmt {
        let ret = self.ctx().ret.clone();
        match (value, ret) {
            (None, Some(Ty::Void)) => Stmt::Return(None),
            (None, None) => {
                self.ctx().ret = Some(Ty::Void);
                Stmt::Return(None)
            }
            (None, Some(t)) => {
                if !t.is_error() {
                    let shown = self.show(&t);
                    self.err(span, format!("this function must return a value of type `{shown}`"));
                }
                Stmt::Return(None)
            }
            (Some(e), Some(Ty::Void)) => {
                let v = self.check_expr(e, None);
                if v.ty != Ty::Void && !v.ty.is_error() && v.ty != Ty::Never {
                    let shown = self.show(&v.ty);
                    if self.ctx().ret_implicit {
                        self.err_help(
                            e.span,
                            "this function has no return type, so it cannot return a value",
                            format!("add `: {shown}` after the parameter list"),
                        );
                    } else {
                        self.err(e.span, format!("this function returns `void`, but this value has type `{shown}`"));
                    }
                }
                Stmt::Return(Some(v))
            }
            (Some(e), Some(t)) => Stmt::Return(Some(self.check_as(e, &t))),
            (Some(e), None) => {
                let v = self.check_expr(e, None);
                self.ctx().ret = Some(v.ty.clone());
                Stmt::Return(Some(v))
            }
        }
    }

    fn check_cond(&mut self, e: &ast::Expr) -> Expr {
        self.check_as(e, &Ty::Bool)
    }

    /// The narrowed locals when a condition is true, and when it is false.
    #[allow(clippy::type_complexity)]
    fn narrowings(&mut self, cond: &ast::Expr) -> (Vec<(String, Binding)>, Vec<(String, Binding)>) {
        match &cond.kind {
            AK::Binary { op: op @ (BinaryOp::Eq | BinaryOp::Ne), lhs, rhs } => {
                let name = match (&lhs.kind, &rhs.kind) {
                    (AK::Ident(id), AK::Null) | (AK::Null, AK::Ident(id)) => &id.name,
                    _ => return (Vec::new(), Vec::new()),
                };
                let Some(b) = self.lookup(name) else { return (Vec::new(), Vec::new()) };
                let (local, ty) = match &b {
                    Binding::Method { .. } => return (Vec::new(), Vec::new()),
                    Binding::Local(l) => (*l, self.local(*l).ty.clone()),
                    Binding::Narrowed { local, ty } => (*local, ty.clone()),
                };
                if !self.prog().has_null(&ty) {
                    return (Vec::new(), Vec::new());
                }
                let not_null = vec![(name.clone(), Binding::Narrowed { local, ty: self.prog().without_null(&ty) })];
                if *op == BinaryOp::Ne { (not_null, Vec::new()) } else { (Vec::new(), not_null) }
            }
            AK::Binary { op: BinaryOp::And, lhs, rhs } => {
                let (mut t1, _) = self.narrowings(lhs);
                let (t2, _) = self.narrowings(rhs);
                t1.extend(t2);
                (t1, Vec::new())
            }
            AK::Binary { op: BinaryOp::Or, lhs, rhs } => {
                let (_, mut f1) = self.narrowings(lhs);
                let (_, f2) = self.narrowings(rhs);
                f1.extend(f2);
                (Vec::new(), f1)
            }
            AK::Unary { op: UnaryOp::Not, expr } => {
                let (t, f) = self.narrowings(expr);
                (f, t)
            }
            _ => (Vec::new(), Vec::new()),
        }
    }

    // ---------- Expressions ----------

    // Qualified names use the same checking and lowering as named imports.
    // A local binding with the same name still gets ordinary member lookup.
    fn qualified(&mut self, e: &ast::Expr) -> Option<ast::Ident> {
        let AK::Member { object, name, optional: false } = &e.kind else { return None };
        let AK::Ident(alias) = &object.kind else { return None };
        if !self.r.env.namespaces.contains(&(self.file, alias.name.clone())) || self.lookup(&alias.name).is_some() {
            return None;
        }
        Some(ast::Ident { name: format!("{}.{}", alias.name, name.name), span: e.span })
    }

    fn check_expr(&mut self, e: &ast::Expr, expected: Option<&Ty>) -> Expr {
        let allow_throw = std::mem::take(&mut self.allow_throw);
        let span = e.span;
        match &e.kind {
            AK::Int(v) => self.int_literal(*v as i128, expected, span),
            AK::Float(v) => {
                let t = match expected.map(|t| self.numeric_target(t)) {
                    Some(Some(t @ Ty::Float(_))) => t,
                    _ => FLOAT,
                };
                Expr::new(ExprKind::Float(*v), t, span)
            }
            AK::Str(s) => self.str_literal(s, expected, span),
            AK::Bool(b) => Expr::new(ExprKind::Bool(*b), Ty::Bool, span),
            AK::Null => Expr::unit(Ty::Null, span),
            AK::Template(segs) => {
                let mut parts = Vec::new();
                for seg in segs {
                    match seg {
                        ast::TemplateSegment::Text(t) => parts.push(Expr::new(ExprKind::Str(t.clone()), Ty::Str, span)),
                        ast::TemplateSegment::Expr(x) => {
                            let v = self.check_expr(x, None);
                            if v.ty == Ty::Void {
                                self.err(x.span, "this expression has no value to show");
                            }
                            parts.push(v);
                        }
                    }
                }
                Expr::new(ExprKind::Concat(parts), Ty::Str, span)
            }
            AK::SelfValue => match self.self_local() {
                Some(l) => self.read_local(l, span),
                None => {
                    self.err(span, "`self` is only available in methods");
                    Expr::error(span)
                }
            },
            AK::Ident(id) => self.check_ident(id, expected),
            AK::Array(items) => self.check_array(items, expected, span),
            AK::Object(fields) => self.check_object(fields, expected, span),
            AK::Unary { op, expr } => self.check_unary(*op, expr, expected, span),
            AK::Binary { op, lhs, rhs } => self.check_binary(*op, lhs, rhs, expected, span),
            AK::Assign { op, target, value } => self.check_assign(*op, target, value, span),
            AK::Ternary { cond, then, else_ } => {
                let c = self.check_cond(cond);
                let (when_true, when_false) = self.narrowings(cond);
                let a = self.with_narrowing(when_true, |c| c.check_expr(then, expected));
                let b = self.with_narrowing(when_false, |c| c.check_expr(else_, expected));
                let ty = match expected {
                    Some(t) => t.clone(),
                    None => self.join_types(&[a.ty.clone(), b.ty.clone()]),
                };
                let a = self.coerce(a, &ty);
                let b = self.coerce(b, &ty);
                Expr::new(ExprKind::If { cond: Box::new(c), then: Box::new(a), else_: Box::new(b) }, ty, span)
            }
            AK::Call { callee, args } => self.check_call(callee, args, expected, span, allow_throw),
            AK::Member { object, name, optional } => {
                if let Some(id) = self.qualified(e) {
                    self.check_ident(&id, expected)
                } else {
                    self.check_member(object, name, *optional, span)
                }
            }
            AK::Index { object, index } => self.check_index(object, index, span),
            AK::Lambda { params, body } => self.check_lambda(params, body, expected, None, span),
            AK::New { ty, args } => self.check_new(ty, args, expected, span),
            AK::Match { scrutinee, arms } => {
                let s = self.check_expr(scrutinee, None);
                self.check_arms(s, arms, expected, span, false)
            }
            AK::Catch { body, arms } => {
                self.allow_throw = true;
                let b = self.check_expr(body, None);
                self.allow_throw = false;
                let err_ty = match self.call_throws(&b) {
                    Some(t) => t,
                    None => {
                        if !b.ty.is_error() {
                            self.err_help(
                                body.span,
                                "`catch` needs a call to a function that can fail",
                                "a function that can fail has `throws` in its signature",
                            );
                        }
                        Ty::Error
                    }
                };
                let ok_ty = b.ty.clone();
                let scrut = Expr::unit(err_ty, body.span);
                let m = self.check_arms(scrut, arms, expected, span, true);
                // The value is the call's result, or the value of a handler.
                let target = match expected {
                    Some(t) => t.clone(),
                    None => self.join_types(&[ok_ty, m.ty.clone()]),
                };
                let ExprKind::Match { arms, .. } = m.kind else { return Expr::error(span) };
                let arms = arms
                    .into_iter()
                    .map(|a| Arm {
                        pat: a.pat,
                        body: if target == Ty::Void { a.body } else { self.coerce(a.body, &target) },
                    })
                    .collect();
                // Code generation converts the call's result to `target`, so the
                // call stays the direct child of `Catch`.
                let fits = b.ty == target
                    || b.ty == Ty::Never
                    || self.prog().leaf_types(&b.ty).iter().all(|l| self.prog().leaf_types(&target).contains(l));
                if !fits {
                    self.mismatch(body.span, &target, &b.ty.clone());
                }
                Expr::new(ExprKind::Catch { body: Box::new(b), arms }, target, span)
            }
            AK::Block(b) => {
                let block = self.check_block(b, true, expected);
                let ty = if block.diverges() && block.tail.is_none() {
                    Ty::Never
                } else {
                    block.tail.as_ref().map_or(Ty::Void, |t| t.ty.clone())
                };
                Expr::new(ExprKind::Block(block), ty, span)
            }
        }
    }

    fn text_of(&mut self, v: Expr) -> Expr {
        if v.ty == Ty::Str {
            return v;
        }
        let span = v.span;
        Expr::new(ExprKind::ToString(Box::new(v)), Ty::Str, span)
    }

    /// The type of the arms of `? :` and `match` when nothing else gives it.
    fn join_types(&self, types: &[Ty]) -> Ty {
        let real: Vec<&Ty> = types.iter().filter(|t| **t != Ty::Never).collect();
        if real.is_empty() {
            return Ty::Never;
        }
        if real.iter().all(|t| *t == real[0]) {
            return real[0].clone();
        }
        // A union that already holds every other type.
        for t in &real {
            let vs = self.prog().leaf_types(t);
            if real.iter().all(|o| self.prog().leaf_types(o).iter().all(|l| vs.contains(l))) {
                return (*t).clone();
            }
        }
        self.prog().union_of(real.into_iter().cloned().collect())
    }

    /// The number type that a literal takes when `t` is expected.
    fn numeric_target(&self, t: &Ty) -> Option<Ty> {
        if t.is_numeric() {
            return Some(t.clone());
        }
        let nums: Vec<Ty> = self.prog().variants(t)?.into_iter().filter(Ty::is_numeric).collect();
        if nums.len() == 1 { nums.into_iter().next() } else { None }
    }

    fn int_literal(&mut self, v: i128, expected: Option<&Ty>, span: Span) -> Expr {
        match expected.and_then(|t| self.numeric_target(t)) {
            Some(Ty::Float(f)) => Expr::new(ExprKind::Float(v as f64), Ty::Float(f), span),
            Some(Ty::Int(k)) => {
                let (lo, hi) = k.range();
                if v < lo || v > hi {
                    self.err(span, format!("{v} does not fit in `{}`, which holds {lo} to {hi}", k.name()));
                }
                Expr::new(ExprKind::Int(v), Ty::Int(k), span)
            }
            _ => Expr::new(ExprKind::Int(v), INT, span),
        }
    }

    fn str_literal(&mut self, s: &str, expected: Option<&Ty>, span: Span) -> Expr {
        let lit = Ty::Lit(s.to_string());
        if let Some(t) = expected {
            if *t == lit || self.prog().variants(t).is_some_and(|vs| vs.contains(&lit)) {
                return Expr::unit(lit, span);
            }
            if let Ty::Lit(want) = t {
                self.err(span, format!("expected \"{want}\", found \"{s}\""));
                return Expr::error(span);
            }
            if let Some(vs) = self.prog().variants(t)
                && !vs.contains(&Ty::Str)
                && vs.iter().any(|v| matches!(v, Ty::Lit(_)))
            {
                let options: Vec<String> =
                    vs.iter().filter(|v| matches!(v, Ty::Lit(_))).map(|v| self.show(v)).collect();
                self.err_help(
                    span,
                    format!("\"{s}\" is not a value of `{}`", self.show(t)),
                    format!("the values are {}", options.join(", ")),
                );
                return Expr::error(span);
            }
        }
        Expr::new(ExprKind::Str(s.to_string()), Ty::Str, span)
    }

    fn check_ident(&mut self, id: &ast::Ident, expected: Option<&Ty>) -> Expr {
        let span = id.span;
        if let Some(b) = self.lookup(&id.name) {
            return self.read_binding(&b, span);
        }
        let file = self.file;
        if crate::resolve::PACKAGE_NAMES.contains(&id.name.as_str()) && self.r.env.lookup(file, &id.name).is_none() {
            match self.r.package_module(file) {
                Ok(package) => {
                    let sym = self.r.env.own[package][&id.name].0;
                    self.r.env.imported[file].insert(id.name.clone(), sym);
                }
                Err(message) => {
                    self.err(span, message);
                    return Expr::error(span);
                }
            }
        }
        match self.r.env.lookup(file, &id.name) {
            Some(Sym::Const(c)) => {
                let ty = self.prog().consts[c].ty.clone();
                Expr::new(ExprKind::Const(c), ty, span)
            }
            Some(Sym::Fn(f)) => self.fn_value(f, expected, span),
            Some(Sym::Type(_)) | Some(Sym::Iface(_)) => {
                self.err_help(
                    span,
                    format!("`{}` is a type, not a value", id.name),
                    format!("to make a value, write an object literal `{{ ... }}` or `new {}(...)`", id.name),
                );
                Expr::error(span)
            }
            None => {
                if builtin_type(&id.name).is_some() {
                    self.err_help(
                        span,
                        format!("`{}` is a type, not a value", id.name),
                        format!("to convert a value, write `{}(value)`", id.name),
                    );
                } else {
                    let help = match id.name.as_str() {
                        "console" => Some("use `print(value)` from \"std/io\""),
                        "Math" => Some(
                            "import the functions from \"std/math\", for example `import { sqrt } from \"std/math\"`",
                        ),
                        "this" => Some("methods use `self`"),
                        "print" => Some("add `import { print } from \"std/io\"`"),
                        _ => None,
                    };
                    let msg = format!("unknown name `{}`", id.name);
                    match help {
                        Some(h) => self.err_help(span, msg, h),
                        None => self.err(span, msg),
                    }
                }
                Expr::error(span)
            }
        }
    }

    // The integer-only wrappers are ordinary Gale, but converting a pointer
    // to an int must not erase the unsafe boundary (even via a function value).
    fn unsafe_memory(&self, f: &FnDef) -> bool {
        self.prog().files[f.file].path == "std/memory" && !matches!(f.name.as_str(), "sizeOf" | "alignOf" | "bitCast")
    }

    /// When the callback explicitly returns the success/error union, lift
    /// `f` to `(args) => catch (f(args)) { e => e }`. Never discard errors
    /// or change the calling convention of a throwing function pointer.
    fn result_callback(&mut self, f: FnId, def: &FnDef, expected: &Ty, span: Span) -> Option<Expr> {
        let Ty::Fn(ft) = expected else { return None };
        let error = def.throws.as_ref()?;
        let variants = self.prog().variants(&ft.ret)?;
        if def.kind != FnKind::Gale
            || !def.generics.is_empty()
            || def.params.len() != ft.params.len()
            || def
                .params
                .iter()
                .zip(&ft.params)
                .any(|(p, (mode, ty))| p.mode != *mode || p.ty != *ty || matches!(p.ty, Ty::Ptr(_)))
            || variants.len() != 2
            || error == &def.ret
            || !variants.contains(error)
            || !variants.contains(&def.ret)
        {
            return None;
        }
        self.ctxs.push(FnCtx::default());
        let mut params = Vec::new();
        let mut args = Vec::new();
        for p in &def.params {
            let by_ref = p.mode == ParamMode::Inout;
            let local = self.new_local(&p.name, p.ty.clone(), by_ref);
            self.ctx().locals[local].by_ref = by_ref;
            params.push(local);
            args.push(if by_ref {
                Arg::Inout(Place { root: local, projs: Vec::new(), ty: p.ty.clone() })
            } else {
                Arg::Value(self.read_local(local, span))
            });
        }
        let err = self.new_local("$error", error.clone(), false);
        let arm = Arm { pat: Pat::Bind(err), body: self.coerce(self.read_local(err, span), &ft.ret) };
        let locals = self.ctxs.pop().unwrap().locals;
        self.derived.record(self.current_fn, f, &[], self.file, span);
        let callee = Callee::Fn { id: f, targs: vec![] };
        let call = Expr::new(ExprKind::Call { callee, args }, def.ret.clone(), span);
        let result = Expr::new(ExprKind::Catch { body: Box::new(call), arms: vec![arm] }, ft.ret.clone(), span);
        let block = Block { stmts: vec![Stmt::Return(Some(result))], tail: None };
        let id = self.r.prog.lambdas.len();
        self.r.prog.lambdas.push(LambdaDef {
            file: self.file,
            body: Body { locals, params, block },
            captures: vec![],
            ty: expected.clone(),
            span,
        });
        Some(Expr::new(ExprKind::Lambda(id), expected.clone(), span))
    }

    fn fn_value(&mut self, f: FnId, expected: Option<&Ty>, span: Span) -> Expr {
        let def = self.prog().fns[f].clone();
        if self.unsafe_memory(&def) {
            self.err(span, format!("`{}` must be called directly in `unsafe` code", def.name));
            return Expr::error(span);
        }
        if def.throws.is_some() {
            if let Some(t) = expected
                && let Some(callback) = self.result_callback(f, &def, t, span)
            {
                return callback;
            }
            self.err_help(
                span,
                format!("`{}` can throw an error, so it cannot be used as a value here", def.name),
                "use a callback returning the union of the result and error types, or handle the error with `catch`",
            );
            return Expr::error(span);
        }
        if !matches!(def.kind, FnKind::Gale) {
            self.err(span, format!("built-in function `{}` must be called; wrap it in a lambda to pass it", def.name));
            return Expr::error(span);
        }
        let params: Vec<(ParamMode, Ty)> = def.params.iter().map(|p| (p.mode, p.ty.clone())).collect();
        let pattern = types::fn_ty(params, def.ret.clone());
        let mut s = Subst::new();
        if let Some(t) = expected {
            unify(&pattern, t, &def.generics, &mut s);
        }
        if def.generics.iter().any(|g| !s.contains_key(g)) {
            self.err(span, format!("cannot tell which types to use for the generic function `{}` here", def.name));
            return Expr::error(span);
        }
        let targs: Vec<_> = def.generics.iter().map(|g| s[g].clone()).collect();
        self.derived.record(self.current_fn, f, &targs, self.file, span);
        Expr::new(ExprKind::FnValue(Callee::Fn { id: f, targs }), pattern.subst(&s), span)
    }

    fn check_array(&mut self, items: &[ast::Expr], expected: Option<&Ty>, span: Span) -> Expr {
        let array = expected.and_then(|t| {
            let mut arrays = self.prog().leaf_types(t).into_iter().filter(|v| v.array_element().is_some());
            let first = arrays.next()?;
            arrays.next().is_none().then_some(first)
        });
        if let Some(array) = array {
            if let Ty::Inline(_, n) = &array
                && items.len() != *n as usize
            {
                self.err(span, format!("inline array needs {n} elements, found {}", items.len()));
            }
            let elem = array.array_element().unwrap();
            let out = items.iter().map(|v| self.check_as(v, elem)).collect();
            return Expr::new(ExprKind::Array(out), array, span);
        }
        // Without a type annotation, a literal is still a heap vector.
        let Some((first, rest)) = items.split_first() else {
            self.err_help(
                span,
                "cannot tell the element type of `[]`",
                "write the type, for example `let xs: int[] = []`",
            );
            return Expr::error(span);
        };
        let first = self.check_expr(first, None);
        let elem = first.ty.clone();
        let mut out = vec![first];
        out.extend(rest.iter().map(|item| self.check_as(item, &elem)));
        Expr::new(ExprKind::Array(out), Ty::Array(Box::new(elem)), span)
    }

    fn check_object(&mut self, fields: &[ast::ObjField], expected: Option<&Ty>, span: Span) -> Expr {
        let names: Vec<&str> = fields.iter().map(|f| f.name.name.as_str()).collect();
        for (i, f) in fields.iter().enumerate() {
            if names[..i].contains(&f.name.name.as_str()) {
                self.err(f.name.span, format!("field `{}` appears twice", f.name.name));
            }
        }
        let target = expected.and_then(|t| self.object_target(t, fields, span));
        let Some(target) = target else {
            if let Some(t) = expected
                && !t.is_error()
                && self.prog().fields(t).is_none()
                && self.prog().variants(t).is_none()
            {
                // Not an object type. Check the fields anyway, then report the mismatch.
                let shown = self.show(t);
                for f in fields {
                    if let Some(v) = &f.value {
                        self.check_expr(v, None);
                    }
                }
                self.err(span, format!("expected `{shown}`, found an object"));
                return Expr::error(span);
            }
            if expected.is_some_and(|t| self.prog().variants(t).is_some()) {
                return Expr::error(span);
            }
            // No expected type: an anonymous object type.
            let mut typed = Vec::new();
            for f in fields {
                let v = self.field_value(f, None);
                typed.push((f.name.name.clone(), v));
            }
            typed.sort_by(|a, b| a.0.cmp(&b.0));
            let t = types::object(typed.iter().map(|(n, v)| (n.clone(), v.ty.clone())).collect());
            return Expr::new(ExprKind::Struct(typed.into_iter().map(|f| f.1).collect()), t, span);
        };
        let tfields = self.prog().fields(&target).unwrap_or_default();
        let mut values: Vec<Option<Expr>> = vec![None; tfields.len()];
        for f in fields {
            match tfields.iter().position(|(n, _)| *n == f.name.name) {
                Some(i) => {
                    let want = tfields[i].1.clone();
                    let v = self.field_value(f, Some(&want));
                    values[i] = Some(self.coerce(v, &want));
                }
                None => {
                    let shown = self.show(&target);
                    self.err(f.name.span, format!("`{shown}` has no field `{}`", f.name.name));
                }
            }
        }
        let mut out = Vec::new();
        let mut missing = Vec::new();
        for (i, v) in values.into_iter().enumerate() {
            match v {
                Some(v) => out.push(v),
                None => {
                    // Fields with a string literal type need no value.
                    if let Ty::Lit(_) = &tfields[i].1 {
                        out.push(Expr::unit(tfields[i].1.clone(), span));
                    } else {
                        missing.push(format!("`{}`", tfields[i].0));
                        out.push(Expr::error(span));
                    }
                }
            }
        }
        if !missing.is_empty() {
            let shown = self.show(&target);
            self.err(span, format!("missing field(s) {} of `{shown}`", missing.join(", ")));
        }
        Expr::new(ExprKind::Struct(out), target, span)
    }

    fn field_value(&mut self, f: &ast::ObjField, expected: Option<&Ty>) -> Expr {
        match &f.value {
            Some(v) => self.check_expr(v, expected),
            None => self.check_ident(&f.name, expected),
        }
    }

    /// The struct type that an object literal builds, given the expected type.
    fn object_target(&mut self, t: &Ty, fields: &[ast::ObjField], span: Span) -> Option<Ty> {
        if self.prog().fields(t).is_some() {
            return Some(t.clone());
        }
        let vs = self.prog().variants(t)?;
        let names: HashSet<&str> = fields.iter().map(|f| f.name.name.as_str()).collect();
        let candidates: Vec<Ty> = vs
            .iter()
            .filter(|v| {
                self.prog().fields(v).is_some_and(|fs| {
                    let fnames: HashSet<&str> = fs.iter().map(|f| f.0.as_str()).collect();
                    names.iter().all(|n| fnames.contains(n))
                        && fs.iter().all(|(n, ft)| names.contains(n.as_str()) || matches!(ft, Ty::Lit(_)))
                })
            })
            .cloned()
            .collect();
        // Pick by a string literal field, such as `kind: "circle"`.
        let by_tag: Vec<Ty> = candidates
            .iter()
            .filter(|v| {
                let fs = self.prog().fields(v).unwrap_or_default();
                fields.iter().all(|f| match (&f.value, fs.iter().find(|x| x.0 == f.name.name)) {
                    (Some(ast::Expr { kind: AK::Str(s), .. }), Some((_, Ty::Lit(l)))) => s == l,
                    (_, Some((_, Ty::Lit(_)))) => false,
                    _ => true,
                })
            })
            .cloned()
            .collect();
        match by_tag.as_slice() {
            [one] => Some(one.clone()),
            [] => {
                let shown = self.show(t);
                let list: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
                self.err(span, format!("no case of `{shown}` has exactly the fields {}", list.join(", ")));
                None
            }
            _ => {
                let shown = self.show(t);
                self.err_help(
                    span,
                    format!("this object matches more than one case of `{shown}`"),
                    "add the field that tells the cases apart, such as `kind`",
                );
                None
            }
        }
    }

    fn check_unary(&mut self, op: UnaryOp, expr: &ast::Expr, expected: Option<&Ty>, span: Span) -> Expr {
        match op {
            UnaryOp::Not => {
                let v = self.check_as(expr, &Ty::Bool);
                Expr::new(ExprKind::Unary(UnOp::Not, Box::new(v)), Ty::Bool, span)
            }
            UnaryOp::Neg => {
                if let AK::Int(v) = expr.kind {
                    return self.int_literal(-(v as i128), expected, span);
                }
                if let AK::Float(v) = expr.kind {
                    return self.check_expr(&ast::Expr { kind: AK::Float(-v), span }, expected);
                }
                let v = self.check_expr(expr, expected);
                match &v.ty {
                    Ty::Int(k) if !k.signed() => {
                        let shown = self.show(&v.ty);
                        self.err(span, format!("cannot negate a value of the unsigned type `{shown}`"));
                    }
                    Ty::Int(_) | Ty::Float(_) | Ty::Error => {}
                    other => {
                        let shown = self.show(other);
                        self.err(span, format!("cannot negate a value of type `{shown}`"));
                    }
                }
                let t = v.ty.clone();
                Expr::new(ExprKind::Unary(UnOp::Neg, Box::new(v)), t, span)
            }
            UnaryOp::Ref => {
                self.err_help(
                    span,
                    "`&` can only mark an argument for an `inout` parameter",
                    "remove the `&`. Values are copied, so no reference is needed",
                );
                self.check_expr(expr, expected)
            }
            UnaryOp::Try => {
                if !matches!(expr.kind, AK::Call { .. }) {
                    self.err(span, "`try` needs a call to a function that can fail");
                    return self.check_expr(expr, expected);
                }
                self.allow_throw = true;
                let v = self.check_expr(expr, expected);
                self.allow_throw = false;
                let Some(err) = self.call_throws(&v) else {
                    if !v.ty.is_error() {
                        self.err(span, "this call cannot fail, so it needs no `try`");
                    }
                    return v;
                };
                match self.ctx().throws.clone() {
                    None => {
                        let shown = self.show(&err);
                        if self.ctx().is_lambda {
                            self.err(span, "`try` cannot pass an error out of a lambda; use `catch`");
                        } else {
                            self.err_help(
                                span,
                                "`try` passes the error to the caller, but this function cannot throw",
                                format!("add `throws {shown}` after the return type, or handle the error with `catch`"),
                            );
                        }
                    }
                    Some(t) => {
                        let fits = self.prog().leaf_types(&err).iter().all(|l| self.prog().leaf_types(&t).contains(l));
                        if !fits {
                            let (a, b) = (self.show(&err), self.show(&t));
                            self.err_help(
                                span,
                                format!("this call can throw `{a}`, but the function only throws `{b}`"),
                                format!("add it to the signature: `throws {b} | {a}`"),
                            );
                        }
                    }
                }
                let t = v.ty.clone();
                Expr::new(ExprKind::Try(Box::new(v)), t, span)
            }
            UnaryOp::Await => {
                self.err(span, "`await` is not supported yet; use `spawn` and a `Channel` from \"std/task\"");
                Expr::error(span)
            }
        }
    }

    /// The error type of a call, if it calls a function that can fail.
    fn call_throws(&self, e: &Expr) -> Option<Ty> {
        let ExprKind::Call { callee: Callee::Fn { id, targs }, .. } = &e.kind else { return None };
        let f = &self.prog().fns[*id];
        let s: Subst = f.generics.iter().copied().zip(targs.iter().cloned()).collect();
        f.throws.as_ref().map(|t| t.subst(&s))
    }

    fn is_literal(e: &ast::Expr) -> bool {
        match &e.kind {
            AK::Int(_) | AK::Float(_) | AK::Str(_) | AK::Null => true,
            AK::Unary { op: UnaryOp::Neg, expr } => Self::is_literal(expr),
            _ => false,
        }
    }

    /// Checks two operands that must have one type. A literal takes the type of the other side.
    fn check_pair(&mut self, lhs: &ast::Expr, rhs: &ast::Expr, expected: Option<&Ty>) -> (Expr, Expr) {
        if Self::is_literal(lhs) && !Self::is_literal(rhs) {
            let b = self.check_expr(rhs, expected);
            let bt = b.ty.clone();
            let a = self.check_expr(lhs, Some(&bt));
            let a = self.unify_operands_left(a, &bt);
            (a, b)
        } else {
            let a = self.check_expr(lhs, expected);
            let at = a.ty.clone();
            let b = self.check_expr(rhs, Some(&at));
            let b = self.unify_operands_left(b, &at);
            (a, b)
        }
    }

    fn unify_operands_left(&mut self, e: Expr, other: &Ty) -> Expr {
        if e.ty == *other || other.is_error() {
            return e;
        }
        match self.try_coerce(e, other) {
            Ok(e) => e,
            Err(e) => e,
        }
    }

    fn check_binary(
        &mut self,
        op: BinaryOp,
        lhs: &ast::Expr,
        rhs: &ast::Expr,
        expected: Option<&Ty>,
        span: Span,
    ) -> Expr {
        let bop = match op {
            BinaryOp::Add => BinOp::Add,
            BinaryOp::Sub => BinOp::Sub,
            BinaryOp::Mul => BinOp::Mul,
            BinaryOp::Div => BinOp::Div,
            BinaryOp::Rem => BinOp::Rem,
            BinaryOp::Eq => BinOp::Eq,
            BinaryOp::Ne => BinOp::Ne,
            BinaryOp::Lt => BinOp::Lt,
            BinaryOp::Le => BinOp::Le,
            BinaryOp::Gt => BinOp::Gt,
            BinaryOp::Ge => BinOp::Ge,
            BinaryOp::And => BinOp::And,
            BinaryOp::Or => BinOp::Or,
            BinaryOp::BitAnd => BinOp::BitAnd,
            BinaryOp::BitOr => BinOp::BitOr,
            BinaryOp::Coalesce => return self.check_coalesce(lhs, rhs, expected, span),
        };
        match bop {
            BinOp::And | BinOp::Or => {
                let a = self.check_as(lhs, &Ty::Bool);
                let (when_true, when_false) = self.narrowings(lhs);
                let n = if bop == BinOp::And { when_true } else { when_false };
                let b = self.with_narrowing(n, |c| c.check_as(rhs, &Ty::Bool));
                Expr::new(ExprKind::Binary(bop, Box::new(a), Box::new(b)), Ty::Bool, span)
            }
            BinOp::Eq | BinOp::Ne => {
                // `x == null` checks the variant.
                let null_side = match (&lhs.kind, &rhs.kind) {
                    (_, AK::Null) => Some(lhs),
                    (AK::Null, _) => Some(rhs),
                    _ => None,
                };
                if let Some(other) = null_side {
                    let v = self.check_expr(other, None);
                    let Some(i) = self.variant_index(&v.ty, &Ty::Null) else {
                        if !v.ty.is_error() {
                            let shown = self.show(&v.ty);
                            self.err(span, format!("a value of type `{shown}` is never `null`"));
                        }
                        return Expr::error(span);
                    };
                    let test = Expr::new(ExprKind::IsVariant { value: Box::new(v), variant: i }, Ty::Bool, span);
                    return if bop == BinOp::Eq {
                        test
                    } else {
                        Expr::new(ExprKind::Unary(UnOp::Not, Box::new(test)), Ty::Bool, span)
                    };
                }
                let (a, b) = self.check_pair(lhs, rhs, None);
                if a.ty != b.ty && !a.ty.is_error() && !b.ty.is_error() {
                    let (x, y) = (self.show(&a.ty), self.show(&b.ty));
                    self.err(span, format!("cannot compare `{x}` with `{y}`"));
                    return Expr::error(span);
                }
                if !self.prog().satisfies(&a.ty, &Bound::Eq) {
                    let shown = self.show(&a.ty);
                    self.err(span, format!("values of type `{shown}` cannot be compared with `==`"));
                }
                Expr::new(ExprKind::Binary(bop, Box::new(a), Box::new(b)), Ty::Bool, span)
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let (a, b) = self.check_pair(lhs, rhs, None);
                self.require_same(&a, &b, span, "compare");
                if !self.prog().satisfies(&a.ty, &Bound::Ord) {
                    let shown = self.show(&a.ty);
                    let help = if matches!(a.ty, Ty::Param(_)) {
                        format!("add the bound `{shown}: Ord`")
                    } else {
                        "only numbers and strings have an order".into()
                    };
                    self.err_help(span, format!("values of type `{shown}` cannot be ordered with `<`"), help);
                }
                Expr::new(ExprKind::Binary(bop, Box::new(a), Box::new(b)), Ty::Bool, span)
            }
            BinOp::BitAnd | BinOp::BitOr => {
                let (a, b) = self.check_pair(lhs, rhs, expected);
                self.require_same(&a, &b, span, "combine");
                if !matches!(a.ty, Ty::Int(_) | Ty::Error) {
                    let shown = self.show(&a.ty);
                    let word = if bop == BinOp::BitAnd { "`&&`" } else { "`||`" };
                    self.err_help(
                        span,
                        format!("bit operators need whole numbers, found `{shown}`"),
                        format!("for a logical operation, use {word}"),
                    );
                }
                let t = a.ty.clone();
                Expr::new(ExprKind::Binary(bop, Box::new(a), Box::new(b)), t, span)
            }
            _ => {
                let (a, b) = self.check_pair(lhs, rhs, expected);
                let t = a.ty.clone();
                if bop == BinOp::Add && t == Ty::Str {
                    if b.ty != Ty::Str && !b.ty.is_error() {
                        let shown = self.show(&b.ty);
                        self.err_help(
                            span,
                            format!("cannot add `{shown}` to a string"),
                            "use a template string: `${a}${b}`",
                        );
                    }
                    return Expr::new(ExprKind::Binary(bop, Box::new(a), Box::new(b)), Ty::Str, span);
                }
                self.require_same(&a, &b, span, "combine");
                if !t.is_numeric() && !t.is_error() {
                    let shown = self.show(&t);
                    self.err(span, format!("arithmetic needs numbers, found `{shown}`"));
                }
                Expr::new(ExprKind::Binary(bop, Box::new(a), Box::new(b)), t, span)
            }
        }
    }

    fn require_same(&mut self, a: &Expr, b: &Expr, span: Span, verb: &str) {
        if a.ty != b.ty && !a.ty.is_error() && !b.ty.is_error() {
            let (x, y) = (self.show(&a.ty), self.show(&b.ty));
            let help = if a.ty.is_numeric() && b.ty.is_numeric() {
                format!("Gale never mixes number types on its own. Convert one side, for example `{x}(value)`")
            } else {
                "both sides must have the same type".into()
            };
            self.err_help(span, format!("cannot {verb} `{x}` and `{y}`"), help);
        }
    }

    fn check_coalesce(&mut self, lhs: &ast::Expr, rhs: &ast::Expr, expected: Option<&Ty>, span: Span) -> Expr {
        let a = self.check_expr(lhs, None);
        if a.ty.is_error() {
            return a;
        }
        if !self.prog().has_null(&a.ty) {
            let shown = self.show(&a.ty);
            self.err_help(span, format!("a value of type `{shown}` is never `null`"), "remove `??` and the fallback");
            return a;
        }
        let inner = self.prog().without_null(&a.ty);
        let target = match expected {
            Some(t) if self.prog().leaf_types(&inner).iter().all(|l| self.prog().leaf_types(t).contains(l)) => {
                t.clone()
            }
            _ => inner.clone(),
        };
        let b = self.check_as(rhs, &target);
        Expr::new(ExprKind::Coalesce(Box::new(a), Box::new(b)), target, span)
    }

    // ---------- Places ----------

    /// Reads an expression as a place: a local, or a path through fields and
    /// indexes. Returns `None` for other expressions. If `write` is true,
    /// the place must be changeable, and errors explain why not.
    fn as_place(&mut self, e: &ast::Expr, write: bool) -> Option<Place> {
        match &e.kind {
            AK::Ident(id) => {
                let b = self.lookup(&id.name)?;
                match b {
                    Binding::Local(l) => {
                        if write {
                            self.check_writable(l, &id.name, e.span);
                        }
                        Some(Place { root: l, projs: Vec::new(), ty: self.local(l).ty.clone() })
                    }
                    Binding::Method { .. } => {
                        if write {
                            self.err(e.span, format!("`{}` is a bound method, not a variable", id.name));
                        }
                        None
                    }
                    Binding::Narrowed { .. } => {
                        if write {
                            self.err_help(
                                e.span,
                                format!("`{}` cannot change here, because a null check narrowed its type", id.name),
                                "change it outside the `if`, or copy it into a new `let` variable",
                            );
                        }
                        None
                    }
                }
            }
            AK::SelfValue => {
                let l = self.self_local()?;
                if write {
                    self.check_writable(l, "self", e.span);
                }
                Some(Place { root: l, projs: Vec::new(), ty: self.local(l).ty.clone() })
            }
            AK::Member { object, name, optional: false } => {
                let mut p = self.as_place(object, write)?;
                if let Some(sh) = self.prog().known.shared
                    && self.prog().is_adt(&p.ty, Some(sh))
                {
                    if write {
                        self.err_help(
                            e.span,
                            "a `Shared` value cannot change",
                            "put a `Mutex` inside it: `Shared<Mutex<T>>`",
                        );
                    }
                    return None;
                }
                let fields = self.prog().fields(&p.ty).unwrap_or_default();
                let Some(i) = fields.iter().position(|f| f.0 == name.name) else {
                    // Computed properties such as an inline array's `length`
                    // may be read, but are not assignable or inout places.
                    if write {
                        self.err(name.span, format!("`{}.{}` cannot be assigned to", self.show(&p.ty), name.name));
                    }
                    return None;
                };
                p.projs.push(Proj::Field(i));
                p.ty = fields[i].1.clone();
                Some(p)
            }
            AK::Index { object, index } => {
                let mut p = self.as_place(object, write)?;
                match p.ty.clone() {
                    Ty::Array(elem) | Ty::Inline(elem, _) => {
                        let i = self.check_as(index, &INT);
                        p.projs.push(Proj::Index(Box::new(i)));
                        p.ty = *elem;
                        Some(p)
                    }
                    Ty::Adt(id, args) if Some(id) == self.prog().known.pool => {
                        let handle = Ty::Adt(self.prog().known.handle?, args.clone());
                        let h = self.check_as(index, &handle);
                        p.projs.push(Proj::PoolSlot(Box::new(h)));
                        p.ty = args[0].clone();
                        Some(p)
                    }
                    Ty::Str if write => {
                        self.err_help(
                            e.span,
                            "strings cannot change",
                            "build a new string, for example with `slice` and `+`",
                        );
                        None
                    }
                    other if write => {
                        self.err(e.span, format!("a value of type `{}` cannot be indexed", self.show(&other)));
                        None
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn check_writable(&mut self, l: LocalId, name: &str, span: Span) {
        let local = self.local(l).clone();
        let level = self.ctxs.len() - 1;
        if self.ctxs[level].captured.contains(&l) {
            self.err_help(
                span,
                format!("a lambda gets a copy of `{name}`, so it cannot change `{name}`"),
                "return the new value from the lambda, or pass the value as an `inout` parameter",
            );
            return;
        }
        if !local.mutable {
            let is_param =
                self.ctxs[level].scopes[0].get(name).is_some_and(|b| matches!(b, Binding::Local(x) if *x == l))
                    || self.ctxs[level].self_local == Some(l);
            if name == "self" {
                self.err_help(
                    span,
                    "`self` cannot change in this method",
                    "write `inout self` in the parameter list to let the method change it",
                );
            } else if is_param {
                self.err_help(
                    span,
                    format!("parameter `{name}` cannot change"),
                    format!("mark it `inout {name}` to change the caller's value, or copy it with `let`"),
                );
            } else {
                self.err_help(
                    span,
                    format!("`{name}` is a `const` and cannot change"),
                    format!("declare it with `let {name}` instead"),
                );
            }
            return;
        }
        if let Some((_, loop_span)) = self.ctxs[level].iterating.iter().find(|(r, _)| *r == l).cloned() {
            let (line, _) = self.prog().line_col(self.file, loop_span.start);
            self.err_help(
                span,
                format!("`{name}` cannot change while the `for` loop on line {line} reads it"),
                "collect the changes in a new array, then assign it after the loop",
            );
        }
    }

    fn check_assign(&mut self, op: AssignOp, target: &ast::Expr, value: &ast::Expr, span: Span) -> Expr {
        let Some(place) = self.as_place(target, true) else {
            // Errors for locals were reported in `as_place`.
            let reported = self.place_error_reported(target);
            if !reported {
                self.err(target.span, "this cannot be assigned to");
            }
            self.check_expr(value, None);
            return Expr::unit(Ty::Void, span);
        };
        let pt = place.ty.clone();
        let bop = match op {
            AssignOp::Assign => None,
            AssignOp::Add => Some(BinOp::Add),
            AssignOp::Sub => Some(BinOp::Sub),
            AssignOp::Mul => Some(BinOp::Mul),
            AssignOp::Div => Some(BinOp::Div),
            AssignOp::Rem => Some(BinOp::Rem),
        };
        let v = self.check_as(value, &pt);
        if let Some(b) = bop {
            let ok = pt.is_numeric() || pt.is_error() || (b == BinOp::Add && pt == Ty::Str);
            if !ok {
                let shown = self.show(&pt);
                self.err(span, format!("cannot use arithmetic on `{shown}`"));
            }
        }
        Expr::new(ExprKind::Assign { place, op: bop, value: Box::new(v) }, Ty::Void, span)
    }

    /// True if `as_place` already explained why the target cannot change.
    fn place_error_reported(&mut self, e: &ast::Expr) -> bool {
        match &e.kind {
            AK::Ident(id) => self.lookup(&id.name).is_some(),
            AK::SelfValue => true,
            AK::Member { object, .. } | AK::Index { object, .. } => {
                matches!(object.kind, AK::Ident(_) | AK::SelfValue | AK::Member { .. } | AK::Index { .. })
                    && self.place_error_reported(object)
            }
            _ => false,
        }
    }

    // ---------- Members ----------

    fn check_member(&mut self, object: &ast::Expr, name: &ast::Ident, optional: bool, span: Span) -> Expr {
        if optional {
            let obj = self.check_expr(object, None);
            return self.with_non_null(obj, span, |c, inner| c.member_of(inner, name, span));
        }
        let whole = ast::Expr {
            kind: AK::Member { object: Box::new(object.clone()), name: name.clone(), optional: false },
            span,
        };
        if let Some(p) = self.as_place(&whole, false) {
            let t = p.ty.clone();
            return Expr::new(ExprKind::Read(p), t, span);
        }
        let obj = self.check_expr(object, None);
        self.member_of(obj, name, span)
    }

    fn member_of(&mut self, obj: Expr, name: &ast::Ident, span: Span) -> Expr {
        if obj.ty.is_error() {
            return Expr::error(span);
        }
        if name.name == "length" && matches!(obj.ty, Ty::Array(_) | Ty::Inline(..) | Ty::Str) {
            return Expr::new(ExprKind::Len(Box::new(obj)), INT, span);
        }
        if let Some(sh) = self.prog().known.shared
            && self.prog().is_adt(&obj.ty, Some(sh))
        {
            let Ty::Adt(_, args) = &obj.ty else { unreachable!() };
            let inner_ty = args[0].clone();
            let inner = Expr::new(ExprKind::SharedGet(Box::new(obj)), inner_ty, span);
            return self.member_of(inner, name, span);
        }
        if let Some(fields) = self.prog().fields(&obj.ty)
            && let Some(i) = fields.iter().position(|f| f.0 == name.name)
        {
            return Expr::new(ExprKind::Field(Box::new(obj), i), fields[i].1.clone(), span);
        }
        let shown = self.show(&obj.ty);
        if self.prog().has_null(&obj.ty) {
            let inner = self.prog().without_null(&obj.ty);
            if self.prog().fields(&inner).is_some_and(|f| f.iter().any(|x| x.0 == name.name)) {
                self.err_help(
                    name.span,
                    format!("the value can be `null`, so `{}` is not available", name.name),
                    format!("check for null first with `if (x != null)`, or write `?.{}`", name.name),
                );
                return Expr::error(span);
            }
        }
        if !self.prog().lookup_methods(&obj.ty, &name.name).is_empty() {
            self.err_help(name.span, format!("`{}` is a method", name.name), format!("call it: `.{}()`", name.name));
            return Expr::error(span);
        }
        if let Some(vs) = self.prog().variants(&obj.ty)
            && vs.iter().all(|v| self.prog().fields(v).is_some_and(|f| f.iter().any(|x| x.0 == name.name)))
        {
            self.err_help(
                name.span,
                format!("`{shown}` is a union, so `.{}` needs a `match` first", name.name),
                "use `match (value) { ... }` to handle each case",
            );
            return Expr::error(span);
        }
        self.err(name.span, format!("`{shown}` has no field `{}`", name.name));
        Expr::error(span)
    }

    /// Runs `f` on the value without `null`, and gives `null` if the value is
    /// `null`. This implements `a?.b` and `a?.m()`.
    fn with_non_null(&mut self, obj: Expr, span: Span, f: impl FnOnce(&mut Self, Expr) -> Expr) -> Expr {
        if obj.ty.is_error() {
            return obj;
        }
        let Some(null_idx) = self.variant_index(&obj.ty, &Ty::Null) else {
            let shown = self.show(&obj.ty);
            self.err_help(span, format!("a value of type `{shown}` is never `null`"), "use `.` instead of `?.`");
            return f(self, obj);
        };
        let inner_ty = self.prog().without_null(&obj.ty);
        let tmp = self.new_local("value", obj.ty.clone(), false);
        let read = self.read_local(tmp, span);
        let narrowed = Expr::new(ExprKind::Narrow(Box::new(read)), inner_ty, span);
        let value = f(self, narrowed);
        if value.ty.is_error() {
            return value;
        }
        let result_ty = self.prog().union_of(vec![value.ty.clone(), Ty::Null]);
        let some = self.coerce(value, &result_ty);
        let none = self.coerce(Expr::unit(Ty::Null, span), &result_ty);
        let arms = vec![
            Arm { pat: Pat::Variant(null_idx, Box::new(Pat::Wild)), body: none },
            Arm { pat: Pat::Bind(tmp), body: some },
        ];
        Expr::new(ExprKind::Match { scrutinee: Box::new(obj), arms }, result_ty, span)
    }

    fn check_index(&mut self, object: &ast::Expr, index: &ast::Expr, span: Span) -> Expr {
        let whole =
            ast::Expr { kind: AK::Index { object: Box::new(object.clone()), index: Box::new(index.clone()) }, span };
        if let Some(p) = self.as_place(&whole, false) {
            let t = p.ty.clone();
            return Expr::new(ExprKind::Read(p), t, span);
        }
        let obj = self.check_expr(object, None);
        match obj.ty.clone() {
            Ty::Array(elem) | Ty::Inline(elem, _) => {
                let i = self.check_as(index, &INT);
                Expr::new(ExprKind::Index(Box::new(obj), Box::new(i)), *elem, span)
            }
            Ty::Error => Expr::error(span),
            Ty::Str => {
                self.err_help(span, "strings cannot be indexed with `[ ]`", "use `text.charAt(i)` or `text.byteAt(i)`");
                Expr::error(span)
            }
            Ty::Adt(id, _) if Some(id) == self.prog().known.pool => {
                self.err_help(
                    span,
                    "a pool can only be indexed through a variable",
                    "store the pool in a variable first, or use `pool.get(handle)`",
                );
                Expr::error(span)
            }
            other => {
                let shown = self.show(&other);
                let help =
                    if shown.starts_with("Map<") { "use `map.get(key)`" } else { "only arrays and pools have `[ ]`" };
                self.err_help(span, format!("a value of type `{shown}` cannot be indexed"), help);
                Expr::error(span)
            }
        }
    }

    // ---------- Calls ----------

    fn check_call(
        &mut self,
        callee: &ast::Expr,
        arguments: &ast::CallArgs,
        expected: Option<&Ty>,
        span: Span,
        allow_throw: bool,
    ) -> Expr {
        let args = &arguments.values;
        let qualified = self.qualified(callee).map(AK::Ident);
        let call = match qualified.as_ref().unwrap_or(&callee.kind) {
            AK::Ident(id) => match self.lookup(&id.name) {
                None => {
                    if let Some(t) = builtin_type(&id.name) {
                        if !arguments.type_args.is_empty() {
                            self.err(span, format!("`{}` takes no type arguments", id.name));
                        }
                        return self.check_conversion(t, &id.name, args, span);
                    }
                    match self.r.env.lookup(self.file, &id.name) {
                        Some(Sym::Fn(f)) => self.call_fn(f, Subst::new(), None, arguments, expected, span),
                        Some(Sym::Type(_)) => {
                            self.err_help(
                                callee.span,
                                format!("`{}` is a type, not a function", id.name),
                                format!("write `new {}(...)`, or an object literal `{{ ... }}`", id.name),
                            );
                            self.check_args_only(args);
                            Expr::error(span)
                        }
                        _ => {
                            let value = self.check_ident(id, None);
                            self.call_value(value, arguments, span)
                        }
                    }
                }
                Some(Binding::Method { receiver, function, subst }) => {
                    let arg = if self.prog().fns[function].params[0].mode == ParamMode::Inout {
                        self.check_writable(receiver, &id.name, id.span);
                        Arg::Inout(Place { root: receiver, projs: Vec::new(), ty: self.local(receiver).ty.clone() })
                    } else {
                        Arg::Value(self.read_local(receiver, id.span))
                    };
                    self.call_fn(function, subst, Some(arg), arguments, expected, span)
                }
                Some(b) => {
                    let value = self.read_binding(&b, id.span);
                    self.call_value(value, arguments, span)
                }
            },
            AK::Member { object, name, optional } => {
                // `Type.function(...)` calls a function without `self`.
                let receiver = self.qualified(object).map(AK::Ident);
                if let AK::Ident(tid) = receiver.as_ref().unwrap_or(&object.kind)
                    && self.lookup(&tid.name).is_none()
                    && let Some(Sym::Type(type_id)) = self.r.env.lookup(self.file, &tid.name)
                {
                    self.call_static(type_id, name, arguments, expected, span)
                } else if *optional {
                    let obj = self.check_expr(object, None);
                    self.with_non_null(obj, span, |c, inner| c.call_method_on_value(inner, name, arguments, None, span))
                } else {
                    self.call_method(object, name, arguments, expected, span)
                }
            }
            _ => {
                let f = self.check_expr(callee, None);
                self.call_value(f, arguments, span)
            }
        };
        if let Some(err) = self.call_throws(&call)
            && !allow_throw
        {
            let shown = self.show(&err);
            self.err_help(
                span,
                format!("this call can fail with `{shown}`"),
                "write `try` before it to pass the error on, or handle it with `catch (...) { ... }`",
            );
        }
        call
    }

    fn check_args_only(&mut self, args: &[ast::Expr]) {
        for a in args {
            self.check_expr(a, None);
        }
    }

    fn check_conversion(&mut self, target: Ty, name: &str, args: &[ast::Expr], span: Span) -> Expr {
        if args.len() != 1 {
            self.err(span, format!("`{name}(...)` takes one value"));
            self.check_args_only(args);
            return Expr::error(span);
        }
        let v = self.check_expr(&args[0], None);
        if v.ty.is_error() {
            return Expr::error(span);
        }
        match &target {
            Ty::Str => self.text_of(v),
            t if t.is_numeric() => {
                if !v.ty.is_numeric() {
                    let shown = self.show(&v.ty);
                    let help = if v.ty == Ty::Str {
                        "to read a number from text, use `parseInt(text)` or `parseFloat(text)`"
                    } else {
                        "only numbers convert to numbers"
                    };
                    self.err_help(span, format!("cannot convert `{shown}` to `{name}`"), help);
                    return Expr::error(span);
                }
                Expr::new(ExprKind::Cast(Box::new(v)), target, span)
            }
            _ => {
                self.err(span, format!("`{name}(...)` is not a conversion"));
                Expr::error(span)
            }
        }
    }

    fn call_value(&mut self, f: Expr, arguments: &ast::CallArgs, span: Span) -> Expr {
        let args = &arguments.values;
        let Ty::Fn(ft) = f.ty.clone() else {
            if !f.ty.is_error() {
                let shown = self.show(&f.ty);
                self.err(span, format!("a value of type `{shown}` cannot be called"));
            }
            self.check_args_only(args);
            return Expr::error(span);
        };
        if !arguments.type_args.is_empty() {
            self.err(span, "a function value takes no type arguments");
        }
        let params: Vec<(ParamMode, Ty)> = ft.params.clone();
        let (args, _) = self.check_args(&params, &[], Subst::new(), args, span, None);
        Expr::new(ExprKind::Call { callee: Callee::Value(Box::new(f)), args }, ft.ret.clone(), span)
    }

    fn call_fn(
        &mut self,
        f: FnId,
        mut pre: Subst,
        receiver: Option<Arg>,
        args: &ast::CallArgs,
        expected: Option<&Ty>,
        span: Span,
    ) -> Expr {
        if !args.type_args.is_empty() {
            // An instance method's receiver already fixes its `impl` parameters.
            // Explicit arguments fill the remaining slots, in declaration order.
            let def = &self.prog().fns[f];
            let params: Vec<_> = def.generics.iter().copied().filter(|g| !pre.contains_key(g)).collect();
            if params.len() != args.type_args.len() {
                let name = &def.name;
                let msg = if params.is_empty() {
                    format!("`{name}` takes no type arguments")
                } else {
                    format!("`{name}` needs {} type argument(s), found {}", params.len(), args.type_args.len())
                };
                self.err(span, msg);
                self.check_args_only(&args.values);
                return Expr::error(span);
            }
            for (g, ty) in params.into_iter().zip(&args.type_args) {
                pre.insert(g, self.resolve_ty(ty));
            }
        }
        self.call_with_subst(f, pre, receiver, &args.values, expected, span)
    }

    fn call_with_subst(
        &mut self,
        f: FnId,
        pre: Subst,
        receiver: Option<Arg>,
        args: &[ast::Expr],
        expected: Option<&Ty>,
        span: Span,
    ) -> Expr {
        let def = self.prog().fns[f].clone();
        let mut params: Vec<(ParamMode, Ty)> = def.params.iter().map(|p| (p.mode, p.ty.clone())).collect();
        if receiver.is_some() {
            params.remove(0);
        }
        let (mut out_args, s) = self.check_args(&params, &def.generics, pre, args, span, Some((&def.ret, expected)));
        if let Some(r) = receiver {
            out_args.insert(0, r);
        }
        self.check_exclusive(&out_args, span);
        let targs: Vec<Ty> = def.generics.iter().map(|g| s.get(g).cloned().unwrap_or(Ty::Error)).collect();
        let ret = def.ret.subst(&s);
        if self.unsafe_depth == 0 {
            let what = if def.kind == FnKind::ExternC {
                Some(format!("calling the C function `{}`", def.name))
            } else if def.params.iter().any(|p| matches!(p.ty, Ty::Ptr(_))) || matches!(def.ret, Ty::Ptr(_)) {
                Some(format!("calling `{}`, which uses raw pointers,", def.name))
            } else if self.unsafe_memory(&def) {
                Some(format!("calling `{}`", def.name))
            } else {
                None
            };
            if let Some(what) = what {
                self.err_help(
                    span,
                    format!("{what} is only allowed in `unsafe` code"),
                    "put the call in an `unsafe { }` block",
                );
            }
        }
        if let FnKind::Intrinsic(key) = &def.kind {
            self.check_memory_intrinsic(key, &targs, &out_args, span);
            if crate::derive::handles(key) {
                if targs.iter().any(Ty::has_error) || out_args.len() != def.params.len() {
                    return Expr::error(span);
                }
                if targs.iter().any(Ty::has_params) {
                    self.derived.deferred = true;
                    self.derived.record(self.current_fn, f, &targs, self.file, span);
                    return Expr::new(
                        ExprKind::Call { callee: Callee::Fn { id: f, targs }, args: out_args },
                        ret,
                        span,
                    );
                }
                return match self.derived.lower(self.r, key, &targs, out_args, ret, span) {
                    Ok(expr) => expr,
                    Err(message) => {
                        self.err_help(
                            span,
                            message,
                            "use a concrete data type, or pass a custom Codec<T> for a different representation",
                        );
                        Expr::error(span)
                    }
                };
            }
        }
        if def.kind == FnKind::Gale {
            self.derived.record(self.current_fn, f, &targs, self.file, span);
        }
        Expr::new(ExprKind::Call { callee: Callee::Fn { id: f, targs }, args: out_args }, ret, span)
    }

    /// These checks are stricter than the generic signatures express. In
    /// particular even `unsafe` code cannot request a managed bit cast, or
    /// pass a closure where the backends require a native symbol.
    fn check_memory_intrinsic(&mut self, key: &str, targs: &[Ty], args: &[Arg], span: Span) {
        match (key, targs, args) {
            ("zeroed", [ty], []) if !ty.has_error() => {
                if !matches!(ty, Ty::Inline(..)) && !matches!(ty, Ty::Adt(id, _) if self.prog().types[*id].c_layout) {
                    self.err(span, "`zeroed` requires an inline array or an `extern \"C\"` struct");
                }
            }
            ("bitCast", [from, to], [_]) if !from.has_error() && !to.has_error() => {
                // All bit patterns must be valid. Exclude bool, pointers,
                // managed values and aggregates with possible padding.
                let width = |ty: &Ty| match ty {
                    Ty::Int(k) => Some(k.bits()),
                    Ty::Float(types::FloatTy::F32) => Some(32),
                    Ty::Float(types::FloatTy::F64) => Some(64),
                    _ => None,
                };
                if width(from).is_none() || width(from) != width(to) {
                    self.err(span, "`bitCast` requires equal-width integer or floating-point types");
                }
            }
            ("functionAddress", _, [Arg::Value(e)]) if !e.ty.has_error() => {
                // The direct native ABI and C agree for word arguments.
                // No environment, inout, aggregate or hidden result.
                let word = |ty: &Ty| matches!(ty, Ty::Ptr(_)) || matches!(ty, Ty::Int(k) if k.bits() == 64);
                let supported = match &e.kind {
                    ExprKind::FnValue(Callee::Fn { id, .. }) => {
                        let target = &self.prog().fns[*id];
                        target.generics.is_empty()
                            && target.params.len() <= 8
                            && target.params.iter().all(|p| p.mode == ParamMode::Value && word(&p.ty))
                            && (word(&target.ret) || matches!(target.ret, Ty::Void | Ty::Int(types::IntTy::I32)))
                    }
                    _ => false,
                };
                if !supported {
                    self.err(span, "`functionAddress` requires a named non-generic Gale function taking up to eight word arguments and returning void, i32 or a word");
                }
            }
            _ => {}
        }
    }

    fn call_static(
        &mut self,
        type_id: usize,
        name: &ast::Ident,
        arguments: &ast::CallArgs,
        expected: Option<&Ty>,
        span: Span,
    ) -> Expr {
        let args = &arguments.values;
        let found: Vec<FnId> = self
            .prog()
            .impls
            .iter()
            .filter(|imp| matches!(imp.target, Ty::Adt(t, _) if t == type_id))
            .flat_map(|imp| imp.methods.iter().copied())
            .filter(|&m| self.prog().fns[m].name == name.name)
            .collect();
        let tname = self.prog().types[type_id].name.clone();
        match found.as_slice() {
            [f] => {
                if self.prog().fns[*f].has_self {
                    self.err_help(
                        name.span,
                        format!("`{tname}.{}` is a method", name.name),
                        format!("call it on a value: `value.{}(...)`", name.name),
                    );
                    self.check_args_only(args);
                    return Expr::error(span);
                }
                self.call_fn(*f, Subst::new(), None, arguments, expected, span)
            }
            [] => {
                self.err(name.span, format!("`{tname}` has no function `{}`", name.name));
                self.check_args_only(args);
                Expr::error(span)
            }
            _ => {
                self.err(name.span, format!("`{tname}.{}` is declared more than once", name.name));
                Expr::error(span)
            }
        }
    }

    fn check_new(&mut self, t: &ast::TypeExpr, args: &[ast::Expr], expected: Option<&Ty>, span: Span) -> Expr {
        let ast::TypeKind::Named { name, args: targs } = &t.kind else {
            self.err(t.span, "`new` needs a type name");
            return Expr::error(span);
        };
        let Some(Sym::Type(id)) = self.r.env.lookup(self.file, &name.name) else {
            let target = self.resolve_ty(t);
            if !target.is_error() {
                let shown = self.show(&target);
                self.err_help(
                    t.span,
                    format!("`new` cannot make a `{shown}`"),
                    "write the value directly, for example `[]` or `{ ... }`",
                );
            }
            self.check_args_only(args);
            return Expr::error(span);
        };
        let ctor: Vec<FnId> = self
            .prog()
            .impls
            .iter()
            .filter(|imp| matches!(imp.target, Ty::Adt(x, _) if x == id))
            .flat_map(|imp| imp.methods.iter().copied())
            .filter(|&m| self.prog().fns[m].name == "constructor" && !self.prog().fns[m].has_self)
            .collect();
        let Some(&f) = ctor.first() else {
            let tname = self.prog().types[id].name.clone();
            self.err_help(t.span, format!("`{tname}` has no constructor"), format!("write an object literal such as `const v: {tname} = {{ ... }}`, or add `function constructor(...): {tname}` to its `impl` block"));
            self.check_args_only(args);
            return Expr::error(span);
        };
        let mut pre = Subst::new();
        let want_generics = self.prog().types[id].generics.len();
        if !targs.is_empty() {
            if targs.len() != want_generics {
                let tname = self.prog().types[id].name.clone();
                self.err(t.span, format!("`{tname}` needs {want_generics} type argument(s), found {}", targs.len()));
                return Expr::error(span);
            }
            let given: Vec<Ty> = targs.iter().map(|a| self.resolve_ty(a)).collect();
            let def = self.prog().fns[f].clone();
            unify(&def.ret, &Ty::Adt(id, given), &def.generics, &mut pre);
        }
        self.call_with_subst(f, pre, None, args, expected, span)
    }

    fn call_method(
        &mut self,
        object: &ast::Expr,
        name: &ast::Ident,
        arguments: &ast::CallArgs,
        expected: Option<&Ty>,
        span: Span,
    ) -> Expr {
        let args = &arguments.values;
        // Look at the receiver as a place first, so `inout self` methods can change it.
        let place = self.as_place(object, false);
        let recv = match &place {
            Some(p) => Expr::new(ExprKind::Read(p.clone()), p.ty.clone(), object.span),
            None => self.check_expr(object, None),
        };
        if recv.ty.is_error() {
            self.check_args_only(args);
            return Expr::error(span);
        }
        let methods = self.prog().lookup_methods(&recv.ty, &name.name);
        if let [(f, s)] = methods.as_slice() {
            let (f, s) = (*f, s.clone());
            let def = self.prog().fns[f].clone();
            if !def.has_self {
                let shown = self.show(&recv.ty);
                self.err_help(
                    name.span,
                    format!("`{}` has no `self` parameter", name.name),
                    format!("call it as `{shown}.{}(...)`", name.name),
                );
                return Expr::error(span);
            }
            let receiver = if def.params[0].mode == ParamMode::Inout {
                match self.as_place(object, true) {
                    Some(p) => Arg::Inout(p),
                    None => {
                        if place.is_none() && !self.place_error_reported(object) {
                            self.err_help(
                                object.span,
                                format!("`{}` changes its value, so it needs a variable", name.name),
                                "store the value in a `let` variable first",
                            );
                        }
                        Arg::Value(recv)
                    }
                }
            } else {
                Arg::Value(recv)
            };
            return self.call_fn(f, s, Some(receiver), arguments, expected, span);
        }
        if methods.len() > 1 {
            self.err(name.span, format!("more than one method `{}` applies here", name.name));
            return Expr::error(span);
        }
        self.call_method_on_value(recv, name, arguments, expected, span)
    }

    /// A method call where the receiver is not a place.
    fn call_method_on_value(
        &mut self,
        recv: Expr,
        name: &ast::Ident,
        arguments: &ast::CallArgs,
        expected: Option<&Ty>,
        span: Span,
    ) -> Expr {
        let args = &arguments.values;
        if recv.ty.is_error() {
            return Expr::error(span);
        }
        let methods = self.prog().lookup_methods(&recv.ty, &name.name);
        if let [(f, s)] = methods.as_slice() {
            let (f, s) = (*f, s.clone());
            let def = &self.prog().fns[f];
            if !def.has_self {
                self.err(name.span, format!("`{}` has no `self` parameter", name.name));
                return Expr::error(span);
            }
            if def.params[0].mode == ParamMode::Inout {
                self.err_help(
                    name.span,
                    format!("`{}` changes its value, so it needs a variable", name.name),
                    "store the value in a `let` variable first",
                );
            }
            return self.call_fn(f, s, Some(Arg::Value(recv)), arguments, expected, span);
        }
        // A field that holds a function.
        if let Some(fields) = self.prog().fields(&recv.ty)
            && let Some(i) = fields.iter().position(|f| f.0 == name.name)
        {
            let fty = fields[i].1.clone();
            let field = Expr::new(ExprKind::Field(Box::new(recv), i), fty, span);
            return self.call_value(field, arguments, span);
        }
        // Methods of the value inside a `Shared`.
        if let Some(sh) = self.prog().known.shared
            && let Ty::Adt(id, targs) = &recv.ty
            && *id == sh
        {
            let inner = Expr::new(ExprKind::SharedGet(Box::new(recv.clone())), targs[0].clone(), span);
            if !self.prog().lookup_methods(&targs[0], &name.name).is_empty() {
                return self.call_method_on_value(inner, name, arguments, expected, span);
            }
        }
        // A method from an interface bound.
        if let Ty::Param(g) = recv.ty.clone() {
            let bounds = self.prog().generics[g].bounds.clone();
            for b in &bounds {
                let Bound::Iface(iface, iargs) = b else { continue };
                let idef = self.prog().ifaces[*iface].clone();
                let Some(m) = idef.methods.iter().find(|m| m.name == name.name) else { continue };
                if !arguments.type_args.is_empty() {
                    self.err(name.span, format!("`{}` takes no type arguments", name.name));
                }
                let s: Subst = idef.generics.iter().copied().zip(iargs.iter().cloned()).collect();
                let params: Vec<(ParamMode, Ty)> = m.params.iter().map(|(md, t)| (*md, t.subst(&s))).collect();
                if m.self_mode == ParamMode::Inout {
                    self.err(name.span, format!("`{}` changes its value, so it needs a variable", name.name));
                }
                let (mut out_args, _) = self.check_args(&params, &[], Subst::new(), args, span, None);
                out_args.insert(0, Arg::Value(recv.clone()));
                if let Some(owner) = self.current_fn {
                    self.derived.interface(owner, recv.ty.clone(), name.name.clone());
                }
                let callee =
                    Callee::Interface { self_ty: recv.ty.clone(), name: name.name.clone(), method_targs: Vec::new() };
                return Expr::new(ExprKind::Call { callee, args: out_args }, m.ret.subst(&s), span);
            }
            let gname = self.prog().generics[g].name.clone();
            self.err_help(
                name.span,
                format!("`{gname}` has no method `{}`", name.name),
                format!("add an interface bound that has the method, as in `<{gname}: Shape>`"),
            );
            self.check_args_only(args);
            return Expr::error(span);
        }
        let shown = self.show(&recv.ty);
        if self.prog().has_null(&recv.ty)
            && !self.prog().lookup_methods(&self.prog().without_null(&recv.ty), &name.name).is_empty()
        {
            self.err_help(
                name.span,
                format!("the value can be `null`, so `{}` is not available", name.name),
                format!("check for null first, or write `?.{}(...)`", name.name),
            );
        } else {
            let help = match (name.name.as_str(), &recv.ty) {
                ("toString", _) => Some("use `string(value)` or a template string".to_string()),
                ("length", Ty::Array(_) | Ty::Inline(..) | Ty::Str) => {
                    Some("`length` is a property: write `.length` without `()`".to_string())
                }
                ("forEach" | "map" | "filter", Ty::Str) => {
                    Some("call `.chars()` first to get an array of characters".to_string())
                }
                _ => None,
            };
            let msg = format!("`{shown}` has no method `{}`", name.name);
            match help {
                Some(h) => self.err_help(name.span, msg, h),
                None => self.err(name.span, msg),
            }
        }
        self.check_args_only(args);
        Expr::error(span)
    }

    /// Checks arguments against parameters and infers generic parameters.
    /// `ret` gives the return type and the expected type, which can also
    /// decide a generic parameter.
    fn check_args(
        &mut self,
        params: &[(ParamMode, Ty)],
        generics: &[GenericId],
        mut s: Subst,
        args: &[ast::Expr],
        span: Span,
        ret: Option<(&Ty, Option<&Ty>)>,
    ) -> (Vec<Arg>, Subst) {
        if args.len() != params.len() {
            self.err(span, format!("expected {} argument(s), found {}", params.len(), args.len()));
            self.check_args_only(args);
            return (Vec::new(), s);
        }
        let unbound = |t: &Ty, s: &Subst| {
            let mut found = false;
            t.walk(&mut |x| {
                if let Ty::Param(g) = x
                    && generics.contains(g)
                    && !s.contains_key(g)
                {
                    found = true;
                }
            });
            found
        };
        // The expected result type can decide a generic parameter early, as in
        // `let xs: Channel<int> = new Channel()`.
        if let Some((r, Some(want))) = ret
            && unbound(r, &s)
            && self.prog().variants(want).is_none()
        {
            let mut trial = s.clone();
            if unify(r, want, generics, &mut trial) {
                s = trial;
            }
        }
        let mut done: Vec<Option<Arg>> = vec![None; args.len()];
        // First pass: everything except lambdas whose parameter types are still open.
        for (i, (a, (mode, pt))) in args.iter().zip(params).enumerate() {
            let is_open_lambda = matches!(a.kind, AK::Lambda { .. })
                && match pt {
                    Ty::Fn(ft) => ft.params.iter().any(|(_, t)| unbound(t, &s)) || unbound(&ft.ret, &s),
                    _ => false,
                };
            if is_open_lambda {
                continue;
            }
            done[i] = Some(self.check_arg(a, *mode, pt, generics, &mut s, &unbound));
        }
        // Second pass: lambdas, now that more parameters are known.
        for (i, (a, (mode, pt))) in args.iter().zip(params).enumerate() {
            if done[i].is_some() {
                continue;
            }
            let want = pt.subst(&s);
            let Ty::Fn(ft) = &want else { continue };
            let ret_hint = if unbound(&ft.ret, &s) { None } else { Some(ft.ret.clone()) };
            let AK::Lambda { params: lp, body } = &a.kind else { continue };
            if ft.params.iter().any(|(_, t)| unbound(t, &s)) {
                self.err_help(
                    a.span,
                    "cannot tell the parameter types of this lambda",
                    "write the types, for example `(x: int) => x + 1`",
                );
                done[i] = Some(Arg::Value(Expr::error(a.span)));
                continue;
            }
            let lam = self.check_lambda(lp, body, Some(&want), Some(ret_hint), a.span);
            if !unify(pt, &lam.ty, generics, &mut s) {
                let (w, f) = (self.show(&want), self.show(&lam.ty));
                self.err(a.span, format!("expected `{w}`, found `{f}`"));
            }
            let _ = mode;
            done[i] = Some(Arg::Value(lam));
        }
        if let Some((r, Some(want))) = ret
            && unbound(r, &s)
        {
            unify(r, want, generics, &mut s);
        }
        for g in generics {
            if !s.contains_key(g) {
                let name = self.prog().generics[*g].name.clone();
                self.err_help(
                    span,
                    format!("cannot tell which type to use for `{name}`"),
                    "write the type arguments explicitly, as in `f<int>(...)`, or add a type annotation",
                );
                s.insert(*g, Ty::Error);
            }
        }
        // Bounds.
        for g in generics {
            let t = s[g].clone();
            for b in self.prog().generics[*g].bounds.clone() {
                if !self.prog().satisfies(&t, &b) {
                    let shown = self.show(&t);
                    let why = match &b {
                        Bound::Iface(i, args) => {
                            let iname = self.prog().ifaces[*i].name.clone();
                            match self.prog().missing_method(&t, *i, args) {
                                Some(m) => format!(
                                    "`{shown}` does not match the interface `{iname}`: it has no method `{m}` with the same signature"
                                ),
                                None => format!("`{shown}` does not match the interface `{iname}`"),
                            }
                        }
                        Bound::Ord => format!("`{shown}` has no order. Only numbers and strings can be ordered"),
                        Bound::Eq | Bound::Hash => format!("values of `{shown}` cannot be compared with `==`"),
                        Bound::Copy => String::new(),
                    };
                    self.err(span, why);
                }
            }
        }
        // Convert each argument to its final parameter type.
        let out = done
            .into_iter()
            .zip(params)
            .map(|(a, (_, pt))| match a {
                Some(Arg::Value(e)) => {
                    let want = pt.subst(&s);
                    Arg::Value(self.coerce(e, &want))
                }
                Some(other) => other,
                None => Arg::Value(Expr::error(span)),
            })
            .collect();
        (out, s)
    }

    fn check_arg(
        &mut self,
        a: &ast::Expr,
        mode: ParamMode,
        pt: &Ty,
        generics: &[GenericId],
        s: &mut Subst,
        unbound: &dyn Fn(&Ty, &Subst) -> bool,
    ) -> Arg {
        let is_ref = matches!(a.kind, AK::Unary { op: UnaryOp::Ref, .. });
        if mode == ParamMode::Inout {
            let AK::Unary { op: UnaryOp::Ref, expr } = &a.kind else {
                self.err_help(
                    a.span,
                    "this parameter is `inout`, so the call must show that the value can change",
                    "write `&` before the variable, for example `f(&items)`",
                );
                return Arg::Value(self.check_expr(a, None));
            };
            let Some(p) = self.as_place(expr, true) else {
                if !self.place_error_reported(expr) {
                    self.err(expr.span, "`&` needs a variable, a field or an array element");
                }
                return Arg::Value(Expr::error(a.span));
            };
            let want = pt.subst(s);
            if unbound(&want, s) {
                unify(pt, &p.ty, generics, s);
            } else if want != p.ty && !p.ty.is_error() {
                let (w, f) = (self.show(&want), self.show(&p.ty));
                self.err_help(
                    a.span,
                    format!("expected `{w}`, found `{f}`"),
                    "an `inout` argument must have exactly the parameter's type",
                );
            }
            return Arg::Inout(p);
        }
        if is_ref {
            self.err_help(
                a.span,
                "this parameter is not `inout`, so the argument takes no `&`",
                "remove the `&`. The function gets its own copy",
            );
            let AK::Unary { expr, .. } = &a.kind else { unreachable!() };
            return Arg::Value(self.check_expr(expr, None));
        }
        let want = pt.subst(s);
        if !unbound(&want, s) {
            return Arg::Value(self.check_expr(a, Some(&want)));
        }
        let v = self.check_expr(a, None);
        if !unify(pt, &v.ty, generics, s) {
            let mut trial = s.clone();
            let ok = self.prog().variants(&v.ty).is_some() || unify(pt, &v.ty, generics, &mut trial);
            if !ok {
                let (w, f) = (self.show(&want), self.show(&v.ty));
                self.err(a.span, format!("expected `{w}`, found `{f}`"));
            }
        }
        Arg::Value(v)
    }

    /// Rejects two `inout` uses of one variable in one call.
    fn check_exclusive(&mut self, args: &[Arg], span: Span) {
        let mut seen: Vec<LocalId> = Vec::new();
        for a in args {
            if let Arg::Inout(p) = a {
                if seen.contains(&p.root) {
                    let name = self.local(p.root).name.clone();
                    self.err_help(
                        span,
                        format!("`{name}` is used as `inout` twice in one call"),
                        "a function can change a value through only one `inout` parameter at a time",
                    );
                }
                seen.push(p.root);
            }
        }
    }

    // ---------- Lambdas ----------

    /// `ret_hint` is `Some(None)` when the caller knows the return type is
    /// still open, so the body decides it.
    fn check_lambda(
        &mut self,
        params: &[ast::Param],
        body: &ast::LambdaBody,
        expected: Option<&Ty>,
        ret_hint: Option<Option<Ty>>,
        span: Span,
    ) -> Expr {
        let exp_fn = match expected {
            Some(Ty::Fn(ft)) => Some(ft.clone()),
            _ => None,
        };
        if let Some(ft) = &exp_fn
            && ft.params.len() != params.len()
        {
            self.err(span, format!("expected a lambda with {} parameter(s), found {}", ft.params.len(), params.len()));
        }
        let mut ctx = FnCtx { scopes: vec![HashMap::new()], is_lambda: true, ..Default::default() };
        let mut param_tys = Vec::new();
        let mut param_ids = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let from_expected = exp_fn.as_ref().and_then(|ft| ft.params.get(i).cloned());
            let declared = p.ty.as_ref().map(|t| self.resolve_ty(t));
            let ty = match (&declared, &from_expected) {
                (Some(d), Some((_, e))) => {
                    if d != e && !e.is_error() {
                        let (a, b) = (self.show(e), self.show(d));
                        self.err(p.span, format!("expected a parameter of type `{a}`, found `{b}`"));
                    }
                    d.clone()
                }
                (Some(d), None) => d.clone(),
                (None, Some((_, e))) => e.clone(),
                (None, None) => {
                    self.err_help(
                        p.span,
                        format!("cannot tell the type of parameter `{}`", p.name.name),
                        format!("write it, for example `({}: int) => ...`", p.name.name),
                    );
                    Ty::Error
                }
            };
            if let Some((m, _)) = &from_expected
                && *m != p.mode
            {
                let want = if *m == ParamMode::Inout { "`inout`" } else { "not `inout`" };
                self.err(p.span, format!("this parameter must be {want}"));
            }
            let l = ctx.locals.len();
            ctx.locals.push(Local {
                name: p.name.name.clone(),
                ty: ty.clone(),
                mutable: p.mode == ParamMode::Inout,
                by_ref: p.mode == ParamMode::Inout,
            });
            ctx.scopes[0].insert(p.name.name.clone(), Binding::Local(l));
            param_ids.push(l);
            param_tys.push((p.mode, ty));
        }
        let known_ret = match ret_hint {
            Some(h) => h,
            None => exp_fn.as_ref().map(|ft| ft.ret.clone()),
        };
        ctx.ret = known_ret.clone();
        // Lambda bodies see the enclosing function's names.
        self.ctxs.push(ctx);
        let loops = 0;
        let (block, ret) = match body {
            ast::LambdaBody::Expr(e) => {
                let v = match &known_ret {
                    Some(Ty::Void) => self.check_expr(e, None),
                    Some(t) => self.check_as(e, t),
                    None => self.check_expr(e, None),
                };
                let ret = known_ret.clone().unwrap_or_else(|| v.ty.clone());
                let block = if ret == Ty::Void {
                    Block { stmts: vec![Stmt::Expr(v)], tail: None }
                } else {
                    Block { stmts: vec![Stmt::Return(Some(v))], tail: None }
                };
                (block, ret)
            }
            ast::LambdaBody::Block(b) => {
                let _ = loops;
                let block = self.check_block(b, false, None);
                let ret = self.ctx().ret.clone().unwrap_or(Ty::Void);
                if ret != Ty::Void && !block.diverges() && !ret.is_error() {
                    let shown = self.show(&ret);
                    self.err(span, format!("this lambda must return a value of type `{shown}` on every path"));
                }
                (block, ret)
            }
        };
        let ctx = self.ctxs.pop().unwrap();
        let fty = types::fn_ty(param_tys, ret);
        let id = self.r.prog.lambdas.len();
        self.r.prog.lambdas.push(LambdaDef {
            file: self.file,
            body: Body { locals: ctx.locals, params: param_ids, block },
            captures: ctx.captures,
            ty: fty.clone(),
            span,
        });
        Expr::new(ExprKind::Lambda(id), fty, span)
    }

    // ---------- Match ----------

    fn check_arms(
        &mut self,
        scrut: Expr,
        arms: &[ast::MatchArm],
        expected: Option<&Ty>,
        span: Span,
        is_catch: bool,
    ) -> Expr {
        let sty = scrut.ty.clone();
        let mut out = Vec::new();
        let mut covers = Vec::new();
        for arm in arms {
            self.push_scope();
            let (pat, cover) = self.check_pat(&arm.pattern, &sty);
            let body = match &arm.body.kind {
                AK::Block(b) => {
                    let block = self.check_block(b, true, expected);
                    let ty = if block.diverges() && block.tail.is_none() {
                        Ty::Never
                    } else {
                        block.tail.as_ref().map_or(Ty::Void, |t| t.ty.clone())
                    };
                    Expr::new(ExprKind::Block(block), ty, arm.body.span)
                }
                _ => self.check_expr(&arm.body, expected),
            };
            self.pop_scope();
            covers.push(cover);
            out.push(Arm { pat, body });
        }
        if !sty.is_error() {
            self.check_coverage(&sty, &covers, span, is_catch);
        }
        let ty = match expected {
            Some(t) => t.clone(),
            None => {
                let tys: Vec<Ty> = out.iter().map(|a| a.body.ty.clone()).collect();
                self.join_types(&tys)
            }
        };
        let arms = out
            .into_iter()
            .map(|a| {
                let body = if ty == Ty::Void { a.body } else { self.coerce(a.body, &ty) };
                Arm { pat: a.pat, body }
            })
            .collect();
        Expr::new(ExprKind::Match { scrutinee: Box::new(scrut), arms }, ty, span)
    }

    fn check_coverage(&mut self, t: &Ty, covers: &[Cover], span: Span, is_catch: bool) {
        if covers.contains(&Cover::All) {
            return;
        }
        let mut seen: HashSet<usize> = HashSet::new();
        for c in covers {
            if let Cover::Some(s) = c {
                seen.extend(s);
            }
        }
        let missing: Vec<String> = if *t == Ty::Bool {
            [(0, "true"), (1, "false")].iter().filter(|(i, _)| !seen.contains(i)).map(|(_, n)| n.to_string()).collect()
        } else if let Some(vs) = self.prog().variants(t) {
            vs.iter().enumerate().filter(|(i, _)| !seen.contains(i)).map(|(_, v)| self.case_name(v)).collect()
        } else {
            vec!["values not matched by the cases above".into()]
        };
        if missing.is_empty() {
            return;
        }
        let what = if is_catch { "`catch` does not handle every error" } else { "`match` does not cover every case" };
        self.err_help(
            span,
            format!("{what}. Missing: {}", missing.join(", ")),
            "add a case for each, or a final `_ => ...`",
        );
    }

    /// A short name for a union variant in messages.
    fn case_name(&self, v: &Ty) -> String {
        if let Some(fields) = self.prog().fields(v)
            && matches!(v, Ty::Object(_))
        {
            let tags: Vec<String> = fields
                .iter()
                .filter(|f| matches!(f.1, Ty::Lit(_)))
                .map(|(n, t)| format!("{n}: {}", self.show(t)))
                .collect();
            if !tags.is_empty() {
                return format!("{{ {} }}", tags.join(", "));
            }
        }
        self.show(v)
    }

    fn check_pat(&mut self, p: &ast::Pattern, t: &Ty) -> (Pat, Cover) {
        match &p.kind {
            PatternKind::Wildcard => (Pat::Wild, Cover::All),
            PatternKind::Binding(id) => {
                let l = self.new_local(&id.name, t.clone(), false);
                self.bind(&id.name, Binding::Local(l));
                (Pat::Bind(l), Cover::All)
            }
            PatternKind::Literal(e) => self.check_literal_pat(e, t),
            PatternKind::Object(fields) => {
                if t.is_error() {
                    return (Pat::Wild, Cover::Partial);
                }
                if self.prog().fields(t).is_some() {
                    return self.check_struct_pat(fields, t, p.span);
                }
                let Some(vs) = self.prog().variants(t) else {
                    let shown = self.show(t);
                    self.err(p.span, format!("an object pattern cannot match `{shown}`"));
                    return (Pat::Wild, Cover::Partial);
                };
                let cands: Vec<usize> = vs
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| {
                        let Some(vf) = self.prog().fields(v) else { return false };
                        fields.iter().all(|f| match vf.iter().find(|x| x.0 == f.name.name) {
                            None => false,
                            Some((_, ft)) => match (&f.pattern, ft) {
                                (
                                    Some(ast::Pattern {
                                        kind: PatternKind::Literal(ast::Expr { kind: AK::Str(s), .. }),
                                        ..
                                    }),
                                    Ty::Lit(l),
                                ) => s == l,
                                (_, Ty::Lit(_)) => {
                                    f.pattern.is_none()
                                        || matches!(
                                            f.pattern.as_ref().map(|p| &p.kind),
                                            Some(PatternKind::Wildcard | PatternKind::Binding(_))
                                        )
                                }
                                _ => true,
                            },
                        })
                    })
                    .map(|(i, _)| i)
                    .collect();
                match cands.as_slice() {
                    [i] => {
                        let v = vs[*i].clone();
                        let (inner, cover) = self.check_struct_pat(fields, &v, p.span);
                        let c = if cover == Cover::All { Cover::Some(HashSet::from([*i])) } else { Cover::Partial };
                        (Pat::Variant(*i, Box::new(inner)), c)
                    }
                    [] => {
                        let shown = self.show(t);
                        self.err(p.span, format!("no case of `{shown}` matches this pattern"));
                        (Pat::Wild, Cover::Partial)
                    }
                    _ => {
                        let shown = self.show(t);
                        self.err_help(
                            p.span,
                            format!("this pattern matches more than one case of `{shown}`"),
                            "add the field that tells the cases apart, such as `kind: \"circle\"`",
                        );
                        (Pat::Wild, Cover::Partial)
                    }
                }
            }
            PatternKind::Typed { inner, ty } => {
                let want = self.resolve_ty(ty);
                if want.is_error() || t.is_error() {
                    return (Pat::Wild, Cover::Partial);
                }
                if want == *t {
                    return self.check_pat(inner, t);
                }
                match self.variant_index(t, &want) {
                    Some(i) => {
                        let (ip, cover) = self.check_pat(inner, &want);
                        let c = if cover == Cover::All { Cover::Some(HashSet::from([i])) } else { Cover::Partial };
                        (Pat::Variant(i, Box::new(ip)), c)
                    }
                    None => {
                        let (a, b) = (self.show(&want), self.show(t));
                        self.err(ty.span, format!("`{a}` is not one of the cases of `{b}`"));
                        (Pat::Wild, Cover::Partial)
                    }
                }
            }
        }
    }

    fn check_struct_pat(&mut self, fields: &[ast::FieldPattern], t: &Ty, span: Span) -> (Pat, Cover) {
        let tf = self.prog().fields(t).unwrap_or_default();
        let mut pats = Vec::new();
        let mut all = true;
        for f in fields {
            let Some(i) = tf.iter().position(|x| x.0 == f.name.name) else {
                let shown = self.show(t);
                self.err(f.name.span, format!("`{shown}` has no field `{}`", f.name.name));
                all = false;
                continue;
            };
            let ft = tf[i].1.clone();
            let (pat, cover) = match &f.pattern {
                Some(p) => self.check_pat(p, &ft),
                None => {
                    let l = self.new_local(&f.name.name, ft.clone(), false);
                    self.bind(&f.name.name, Binding::Local(l));
                    (Pat::Bind(l), Cover::All)
                }
            };
            let covers_all = match &cover {
                Cover::All => true,
                Cover::Some(s) => {
                    self.prog().variants(&ft).is_some_and(|vs| vs.len() == s.len()) || (ft == Ty::Bool && s.len() == 2)
                }
                Cover::Partial => false,
            };
            if !covers_all {
                all = false;
            }
            pats.push((i, pat));
        }
        let _ = span;
        (Pat::Struct(pats), if all { Cover::All } else { Cover::Partial })
    }

    fn check_literal_pat(&mut self, e: &ast::Expr, t: &Ty) -> (Pat, Cover) {
        if t.is_error() {
            return (Pat::Wild, Cover::Partial);
        }
        let shown = self.show(t);
        match &e.kind {
            AK::Null => match self.variant_index(t, &Ty::Null) {
                Some(i) => (Pat::Variant(i, Box::new(Pat::Wild)), Cover::Some(HashSet::from([i]))),
                None => {
                    self.err(e.span, format!("a value of type `{shown}` is never `null`"));
                    (Pat::Wild, Cover::Partial)
                }
            },
            AK::Str(s) => {
                let lit = Ty::Lit(s.clone());
                if *t == lit {
                    return (Pat::Wild, Cover::All);
                }
                if let Some(i) = self.variant_index(t, &lit) {
                    return (Pat::Variant(i, Box::new(Pat::Wild)), Cover::Some(HashSet::from([i])));
                }
                if *t == Ty::Str {
                    return (Pat::Str(s.clone()), Cover::Partial);
                }
                if let Some(i) = self.variant_index(t, &Ty::Str) {
                    return (Pat::Variant(i, Box::new(Pat::Str(s.clone()))), Cover::Partial);
                }
                self.err(e.span, format!("\"{s}\" cannot match a value of type `{shown}`"));
                (Pat::Wild, Cover::Partial)
            }
            AK::Bool(b) => {
                if *t == Ty::Bool {
                    return (Pat::Bool(*b), Cover::Some(HashSet::from([if *b { 0 } else { 1 }])));
                }
                if let Some(i) = self.variant_index(t, &Ty::Bool) {
                    return (Pat::Variant(i, Box::new(Pat::Bool(*b))), Cover::Partial);
                }
                self.err(e.span, format!("`{b}` cannot match a value of type `{shown}`"));
                (Pat::Wild, Cover::Partial)
            }
            AK::Int(_) | AK::Float(_) | AK::Unary { op: UnaryOp::Neg, .. } => {
                let target = self.numeric_target(t);
                let v = self.check_expr(e, target.as_ref());
                let pat = match v.kind {
                    ExprKind::Int(n) => Pat::Int(n),
                    ExprKind::Float(f) => Pat::Float(f),
                    _ => return (Pat::Wild, Cover::Partial),
                };
                if v.ty == *t {
                    return (pat, Cover::Partial);
                }
                if let Some(i) = self.variant_index(t, &v.ty) {
                    return (Pat::Variant(i, Box::new(pat)), Cover::Partial);
                }
                let found = self.show(&v.ty);
                self.err(e.span, format!("a `{found}` cannot match a value of type `{shown}`"));
                (Pat::Wild, Cover::Partial)
            }
            _ => {
                self.err(e.span, "this pattern is not supported");
                (Pat::Wild, Cover::Partial)
            }
        }
    }
}
