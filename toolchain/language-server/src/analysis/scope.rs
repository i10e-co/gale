//! Collects every name a file declares, with the range where it is visible
//! and its declared or guessed type.

use syntax::ast::*;
use syntax::token::Span;

use super::types::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefKind {
    Function,
    Type,
    Interface,
    Const,
    Import,
    Variable,
    Parameter,
}

#[derive(Debug, Clone)]
pub struct Def {
    pub name: String,
    pub kind: DefKind,
    pub name_span: Span,
    /// The part of the file where the name can be used.
    pub visible: Span,
    /// The declared type, a guessed type, or the return type of a function.
    pub ty: Option<TypeExpr>,
    pub detail: String,
    pub doc: Option<String>,
}

impl Def {
    pub fn visible_at(&self, offset: u32) -> bool {
        self.visible.start <= offset && offset <= self.visible.end
    }
}

/// The innermost definition of `name` that is visible at `offset`.
pub fn lookup<'d>(defs: &'d [Def], name: &str, offset: u32) -> Option<&'d Def> {
    // Inner scopes are collected after outer ones, so search from the end.
    defs.iter().rev().find(|d| d.name == name && d.visible_at(offset))
}

pub(super) fn module_api(path: &str) -> Option<&'static check::reference::ModuleApi> {
    static API: std::sync::OnceLock<Option<check::reference::Snapshot>> = std::sync::OnceLock::new();
    if !path.starts_with("std/") && !path.starts_with("gale/") {
        return None;
    }
    let api = API.get_or_init(|| check::reference::standard().ok()).as_ref()?;
    api.modules.iter().chain(&api.packages).find(|m| m.path == path)
}

pub fn collect(src: &str, module: &Module) -> Vec<Def> {
    let mut c = Collector { src, module, defs: Vec::new(), file: Span::new(0, src.len()) };
    c.top_level();
    for item in &module.items {
        match item {
            Item::Function(f) => c.function(f, None),
            Item::Impl(imp) => {
                for m in &imp.methods {
                    c.function(m, Some(&imp.target));
                }
            }
            _ => {}
        }
    }
    c.defs
}

struct Collector<'a> {
    src: &'a str,
    module: &'a Module,
    defs: Vec<Def>,
    file: Span,
}

fn let_detail(mutable: bool, name: &str, ty: Option<&TypeExpr>) -> String {
    let keyword = if mutable { "let" } else { "const" };
    match ty {
        Some(t) => format!("{keyword} {name}: {}", type_to_string(t)),
        None => format!("{keyword} {name}"),
    }
}

impl<'a> Collector<'a> {
    fn add(&mut self, def: Def) {
        self.defs.push(def);
    }

    fn top_level(&mut self) {
        let src = self.src;
        for item in &self.module.items {
            match item {
                Item::Import(imp) => {
                    if let Some(alias) = &imp.namespace {
                        self.add(Def {
                            name: alias.name.clone(),
                            kind: DefKind::Import,
                            name_span: alias.span,
                            visible: self.file,
                            ty: None,
                            detail: format!("import {} from {:?}", alias.name, imp.path),
                            doc: None,
                        });
                        continue;
                    }
                    let module = module_api(&imp.path);
                    for name in &imp.names {
                        let symbol =
                            module.and_then(|m| m.symbols.iter().find(|s| s.owner.is_none() && s.name == name.name));
                        self.add(Def {
                            name: name.name.clone(),
                            kind: match symbol.map(|s| s.kind) {
                                Some("function") => DefKind::Function,
                                Some("type") => DefKind::Type,
                                Some("constant") => DefKind::Const,
                                Some("interface") => DefKind::Interface,
                                _ => DefKind::Import,
                            },
                            name_span: name.span,
                            visible: self.file,
                            ty: None,
                            detail: symbol.map_or_else(
                                || format!("import {{ {} }} from {:?}", name.name, imp.path),
                                |s| s.signature.clone(),
                            ),
                            doc: symbol.and_then(|s| s.doc.clone()),
                        });
                    }
                }
                Item::Const { decl, .. } => {
                    let ty = decl.ty.clone().or_else(|| decl.init.as_ref().and_then(|e| self.guess(e)));
                    self.add(Def {
                        name: decl.name.name.clone(),
                        kind: DefKind::Const,
                        name_span: decl.name.span,
                        visible: self.file,
                        detail: let_detail(false, &decl.name.name, ty.as_ref()),
                        ty,
                        doc: doc_comment(src, decl.span.start as usize),
                    });
                }
                Item::Function(f) => self.add_function(f),
                Item::Extern(ext) => {
                    for f in &ext.functions {
                        self.add_function(f);
                    }
                }
                Item::Type(d) => self.add(Def {
                    name: d.name.name.clone(),
                    kind: DefKind::Type,
                    name_span: d.name.span,
                    visible: self.file,
                    ty: None,
                    detail: declaration_text(src, d.span),
                    doc: doc_comment(src, d.span.start as usize),
                }),
                Item::Interface(i) => self.add(Def {
                    name: i.name.name.clone(),
                    kind: DefKind::Interface,
                    name_span: i.name.span,
                    visible: self.file,
                    ty: None,
                    detail: declaration_text(src, i.span),
                    doc: doc_comment(src, i.span.start as usize),
                }),
                Item::Impl(_) => {}
            }
        }
    }

    fn add_function(&mut self, f: &Function) {
        self.add(Def {
            name: f.name.name.clone(),
            kind: DefKind::Function,
            name_span: f.name.span,
            visible: self.file,
            ty: f.ret.clone(),
            detail: signature(self.src, f),
            doc: doc_comment(self.src, f.span.start as usize),
        });
    }

    fn function(&mut self, f: &Function, self_ty: Option<&TypeExpr>) {
        let Some(body) = &f.body else { return };
        for p in &f.params {
            let ty = if p.is_self { self_ty.cloned() } else { p.ty.clone() };
            self.add_param(p, ty, body.span);
        }
        self.block(body);
    }

    fn add_param(&mut self, p: &Param, ty: Option<TypeExpr>, visible: Span) {
        let inout = if p.mode == ParamMode::Inout { "inout " } else { "" };
        let ty_text = ty.as_ref().map(|t| format!(": {}", type_to_string(t))).unwrap_or_default();
        self.add(Def {
            name: p.name.name.clone(),
            kind: DefKind::Parameter,
            name_span: p.name.span,
            visible,
            detail: format!("(parameter) {inout}{}{ty_text}", p.name.name),
            ty,
            doc: None,
        });
    }

    fn add_variable(&mut self, mutable: bool, name: &Ident, ty: Option<TypeExpr>, visible: Span) {
        self.add(Def {
            name: name.name.clone(),
            kind: DefKind::Variable,
            name_span: name.span,
            visible,
            detail: let_detail(mutable, &name.name, ty.as_ref()),
            ty,
            doc: None,
        });
    }

    fn block(&mut self, b: &Block) {
        for s in &b.stmts {
            self.stmt(s, b.span.end);
        }
    }

    /// `scope_end` is where the enclosing block ends. A `let` is visible
    /// from the end of its declaration to that point.
    fn stmt(&mut self, s: &Stmt, scope_end: u32) {
        match &s.kind {
            StmtKind::Destructure { mutable, names, init } => {
                self.expr(init);
                let members = self.guess(init).map(|t| members_of(self.module, self.src, &t)).unwrap_or_default();
                for name in names {
                    let ty = members.iter().find(|m| m.name == name.name).and_then(|m| m.ty.clone());
                    self.add_variable(*mutable, name, ty, Span { start: s.span.end, end: scope_end });
                }
            }
            StmtKind::Let(l) => {
                if let Some(e) = &l.init {
                    self.expr(e);
                }
                let ty = l.ty.clone().or_else(|| l.init.as_ref().and_then(|e| self.guess(e)));
                let visible = Span { start: l.span.end, end: scope_end };
                self.add_variable(l.mutable, &l.name, ty, visible);
            }
            StmtKind::Expr(e) | StmtKind::Throw(e) | StmtKind::Return(Some(e)) => self.expr(e),
            StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
            StmtKind::If { cond, then, else_ } => {
                self.expr(cond);
                self.stmt(then, then.span.end);
                if let Some(e) = else_ {
                    self.stmt(e, e.span.end);
                }
            }
            StmtKind::While { cond, body } => {
                self.expr(cond);
                self.stmt(body, body.span.end);
            }
            StmtKind::ForOf { mutable, binding, iter, body } => {
                self.expr(iter);
                let ty = self.guess(iter).and_then(|t| element_type(self.module, &t));
                self.add_variable(*mutable, binding, ty, body.span);
                self.stmt(body, body.span.end);
            }
            StmtKind::For { init, cond, step, body } => {
                if let Some(init) = init {
                    self.stmt(init, s.span.end);
                }
                for e in cond.iter().chain(step.iter()) {
                    self.expr(e);
                }
                self.stmt(body, body.span.end);
            }
            StmtKind::Block(b) | StmtKind::Unsafe(b) => self.block(b),
        }
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Template(segments) => {
                for seg in segments {
                    if let TemplateSegment::Expr(x) = seg {
                        self.expr(x);
                    }
                }
            }
            ExprKind::Array(items) => items.iter().for_each(|x| self.expr(x)),
            ExprKind::Object(fields) => fields.iter().filter_map(|f| f.value.as_ref()).for_each(|x| self.expr(x)),
            ExprKind::Unary { expr, .. } => self.expr(expr),
            ExprKind::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            ExprKind::Assign { target, value, .. } => {
                self.expr(target);
                self.expr(value);
            }
            ExprKind::Ternary { cond, then, else_ } => {
                self.expr(cond);
                self.expr(then);
                self.expr(else_);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                args.iter().for_each(|x| self.expr(x));
            }
            ExprKind::Member { object, .. } => self.expr(object),
            ExprKind::Index { object, index } => {
                self.expr(object);
                self.expr(index);
            }
            ExprKind::New { args, .. } => args.iter().for_each(|x| self.expr(x)),
            ExprKind::Lambda { params, body } => {
                for p in params {
                    self.add_param(p, p.ty.clone(), e.span);
                }
                match body {
                    LambdaBody::Expr(x) => self.expr(x),
                    LambdaBody::Block(b) => self.block(b),
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                let ty = self.guess(scrutinee);
                for arm in arms {
                    self.pattern(&arm.pattern, ty.as_ref(), arm.body.span);
                    self.expr(&arm.body);
                }
            }
            ExprKind::Catch { body, arms } => {
                self.expr(body);
                for arm in arms {
                    self.pattern(&arm.pattern, None, arm.body.span);
                    self.expr(&arm.body);
                }
            }
            ExprKind::Block(b) => self.block(b),
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Bool(_)
            | ExprKind::Null
            | ExprKind::SelfValue
            | ExprKind::Ident(_) => {}
        }
    }

    fn pattern(&mut self, p: &Pattern, ty: Option<&TypeExpr>, visible: Span) {
        match &p.kind {
            PatternKind::Binding(name) => self.add_variable(false, name, ty.cloned(), visible),
            PatternKind::Typed { inner, ty } => self.pattern(inner, Some(ty), visible),
            PatternKind::Object(fields) => {
                let narrowed = ty.map(|t| narrow_union(self.module, t, fields));
                for f in fields {
                    let field_ty = narrowed.as_ref().and_then(|t| {
                        members_of(self.module, self.src, t)
                            .into_iter()
                            .find(|m| m.name == f.name.name)
                            .and_then(|m| m.ty)
                    });
                    match &f.pattern {
                        None => self.add_variable(false, &f.name, field_ty, visible),
                        Some(sub) => self.pattern(sub, field_ty.as_ref(), visible),
                    }
                }
            }
            PatternKind::Wildcard | PatternKind::Literal(_) => {}
        }
    }

    /// A best-effort type for an expression.
    fn guess(&self, e: &Expr) -> Option<TypeExpr> {
        match &e.kind {
            ExprKind::Int(_) => Some(named("int")),
            ExprKind::Float(_) => Some(named("float")),
            ExprKind::Str(_) | ExprKind::Template(_) => Some(named("string")),
            ExprKind::Bool(_) => Some(named("bool")),
            ExprKind::New { ty, .. } => Some(ty.clone()),
            ExprKind::Array(items) => items.first().and_then(|x| self.guess(x)).map(array_of),
            ExprKind::Ident(id) => lookup(&self.defs, &id.name, id.span.start).and_then(|d| d.ty.clone()),
            ExprKind::SelfValue => lookup(&self.defs, "self", e.span.start).and_then(|d| d.ty.clone()),
            ExprKind::Unary { op: UnaryOp::Not, .. } => Some(named("bool")),
            ExprKind::Unary { expr, .. } => self.guess(expr),
            ExprKind::Binary { op, lhs, rhs } => match op {
                BinaryOp::Coalesce => self.guess(rhs),
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => self.guess(lhs),
                BinaryOp::BitOr | BinaryOp::BitAnd => self.guess(lhs),
                _ => Some(named("bool")),
            },
            ExprKind::Ternary { then, .. } => self.guess(then),
            ExprKind::Call { callee, .. } => match &callee.kind {
                ExprKind::Ident(id) => match lookup(&self.defs, &id.name, id.span.start) {
                    Some(d) if d.kind == DefKind::Function => d.ty.clone(),
                    Some(d) if d.kind == DefKind::Type => Some(named(&id.name)),
                    None if builtin_type_doc(&id.name).is_some() => Some(named(&id.name)),
                    _ => None,
                },
                ExprKind::Member { .. } => self.guess(callee),
                _ => None,
            },
            ExprKind::Member { object, name, .. } => {
                let object_ty = self.guess(object)?;
                members_of(self.module, self.src, &object_ty).into_iter().find(|m| m.name == name.name)?.ty
            }
            ExprKind::Index { object, .. } => element_type(self.module, &self.guess(object)?),
            _ => None,
        }
    }
}

/// In `match`, the pattern `{ kind: "bool", value }` only matches the
/// union members whose `kind` field is `"bool"`. This keeps only those
/// members, so `value` gets the right type.
fn narrow_union(module: &Module, ty: &TypeExpr, fields: &[FieldPattern]) -> TypeExpr {
    let resolved = resolve_alias(module, ty);
    let TypeKind::Union(alts) = &resolved.kind else { return resolved };
    let tags: Vec<(&str, &str)> = fields
        .iter()
        .filter_map(|f| match &f.pattern {
            Some(Pattern { kind: PatternKind::Literal(Expr { kind: ExprKind::Str(s), .. }), .. }) => {
                Some((f.name.name.as_str(), s.as_str()))
            }
            _ => None,
        })
        .collect();
    let matching: Vec<TypeExpr> = alts
        .iter()
        .filter(|alt| {
            let TypeKind::Object(alt_fields) = &resolve_alias(module, alt).kind else { return false };
            tags.iter().all(|(field, tag)| {
                alt_fields.iter().any(|af| af.name.name == *field && af.ty.kind == TypeKind::StrLit(tag.to_string()))
            })
        })
        .cloned()
        .collect();
    match matching.len() {
        0 => resolved,
        1 => matching.into_iter().next().unwrap(),
        _ => TypeExpr { kind: TypeKind::Union(matching), span: resolved.span },
    }
}
