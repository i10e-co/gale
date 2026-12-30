//! All declarations of a checked program, and questions about types
//! that the checker and code generation both ask.

use std::collections::HashSet;

use syntax::Diagnostic;
use syntax::ast::{self, ParamMode};
use syntax::token::Span;

use crate::typed::{Body, ConstId, Expr, FnId, LambdaDef};
use crate::types::{self, FloatTy, GenericId, IntTy, Subst, Ty, TypeId};

pub type FileId = usize;
pub type IfaceId = usize;
pub type ImplId = usize;

#[derive(Debug, Clone)]
pub struct SourceFile {
    /// A file path, or `std/<name>` for a standard library module.
    pub path: String,
    pub src: String,
    pub module: ast::Module,
    pub is_std: bool,
}

#[derive(Debug, Clone)]
pub struct FileDiagnostic {
    pub file: FileId,
    pub diag: Diagnostic,
}

#[derive(Debug, Clone)]
pub enum TypeDefKind {
    /// Fields in declaration order. This order is the memory layout.
    Struct(Vec<(String, Ty)>),
    Union(Vec<Ty>),
    Alias(Ty),
    /// A type that the compiler implements, such as `Channel<T>`.
    Opaque,
    /// Not resolved yet. Struct names can appear ahead of their fields.
    Pending,
    /// An alias being expanded, to reject recursive aliases.
    ResolvingAlias,
}

#[derive(Debug, Clone)]
pub struct TypeDef {
    pub name: String,
    pub file: FileId,
    pub generics: Vec<GenericId>,
    pub kind: TypeDefKind,
    pub c_layout: bool,
    pub span: Span,
    pub exported: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Bound {
    Iface(IfaceId, Vec<Ty>),
    /// `==` and `!=` work.
    Eq,
    /// `<`, `<=`, `>` and `>=` work.
    Ord,
    /// The value can be a `Map` key.
    Hash,
    /// Every Gale value can be copied. The bound is accepted for TypeScript
    /// and Rust habits, and has no effect.
    Copy,
}

#[derive(Debug, Clone)]
pub struct GenericDef {
    pub name: String,
    pub bounds: Vec<Bound>,
}

#[derive(Debug, Clone)]
pub struct IfaceMethod {
    pub name: String,
    pub self_mode: ParamMode,
    /// Parameters after `self`.
    pub params: Vec<(ParamMode, Ty)>,
    pub ret: Ty,
}

#[derive(Debug, Clone)]
pub struct IfaceDef {
    pub name: String,
    pub file: FileId,
    pub generics: Vec<GenericId>,
    pub methods: Vec<IfaceMethod>,
    pub exported: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FnKind {
    Gale,
    ExternC,
    /// Built into the compiler. The key names the operation, for example
    /// `print` or `array.push`.
    Intrinsic(String),
}

#[derive(Debug, Clone)]
pub struct ParamDef {
    pub name: String,
    pub mode: ParamMode,
    pub ty: Ty,
}

#[derive(Debug, Clone)]
pub struct FnDef {
    pub name: String,
    pub file: FileId,
    /// Generic parameters of the `impl` block first, then the function's own.
    pub generics: Vec<GenericId>,
    /// Includes `self` first for methods.
    pub params: Vec<ParamDef>,
    pub ret: Ty,
    pub throws: Option<Ty>,
    pub kind: FnKind,
    pub body: Option<Body>,
    pub span: Span,
    pub name_span: Span,
    pub has_self: bool,
    pub impl_id: Option<ImplId>,
    pub exported: bool,
}

#[derive(Debug, Clone)]
pub struct ImplDef {
    pub generics: Vec<GenericId>,
    pub target: Ty,
    pub methods: Vec<FnId>,
    pub file: FileId,
}

#[derive(Debug, Clone)]
pub struct ConstDef {
    pub name: String,
    pub file: FileId,
    pub ty: Ty,
    pub value: Expr,
    pub exported: bool,
}

#[derive(Debug, Default)]
pub struct Program {
    pub files: Vec<SourceFile>,
    pub types: Vec<TypeDef>,
    pub generics: Vec<GenericDef>,
    pub ifaces: Vec<IfaceDef>,
    pub fns: Vec<FnDef>,
    pub impls: Vec<ImplDef>,
    pub consts: Vec<ConstDef>,
    pub lambdas: Vec<LambdaDef>,
    pub diagnostics: Vec<FileDiagnostic>,
    /// `main` in the first file, if it exists.
    pub main: Option<FnId>,
    /// Built-in types that code generation treats in a special way.
    pub known: KnownTypes,
    /// Concrete implementations of derivation intrinsics used in generic code.
    pub(crate) derived: std::collections::HashMap<FnId, std::collections::HashMap<Vec<Ty>, FnId>>,
}

#[derive(Debug, Default, Clone)]
pub struct KnownTypes {
    pub pool: Option<TypeId>,
    pub handle: Option<TypeId>,
    pub shared: Option<TypeId>,
    pub mutex: Option<TypeId>,
    pub channel: Option<TypeId>,
}

impl Program {
    /// Redirect only deferred calls; ordinary intrinsics retain their type arguments.
    pub fn specialize_call(&self, id: FnId, args: Vec<Ty>) -> (FnId, Vec<Ty>) {
        match self.derived.get(&id).and_then(|m| m.get(&args)) {
            Some(&target) => (target, vec![]),
            None => (id, args),
        }
    }

    pub fn has_errors(&self) -> bool {
        !self.diagnostics.is_empty()
    }

    /// Roots for standalone code generation. An import's `export` grants
    /// source visibility, not a second definition of its native symbol.
    pub fn native_exports(&self) -> impl Iterator<Item = FnId> + '_ {
        self.fns.iter().enumerate().filter_map(|(id, f)| {
            (f.file == 0
                && f.exported
                && f.impl_id.is_none()
                && f.generics.is_empty()
                && f.kind == FnKind::Gale
                && f.body.is_some())
            .then_some(id)
        })
    }

    pub fn display(&self, t: &Ty) -> String {
        let type_name = |id: TypeId| self.types[id].name.clone();
        let generic_name = |id: GenericId| self.generics[id].name.clone();
        types::Display { ty: t, type_name: &type_name, generic_name: &generic_name }.to_string()
    }

    /// The fields of a struct or object type, with type arguments applied.
    pub fn fields(&self, t: &Ty) -> Option<Vec<(String, Ty)>> {
        match t {
            Ty::Object(fields) => Some(fields.clone()),
            Ty::Adt(id, args) => match &self.types[*id].kind {
                TypeDefKind::Struct(fields) => {
                    let s = self.subst_for(*id, args);
                    Some(fields.iter().map(|(n, t)| (n.clone(), t.subst(&s))).collect())
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// The variants of a union type, with type arguments applied.
    pub fn variants(&self, t: &Ty) -> Option<Vec<Ty>> {
        match t {
            Ty::Union(vs) => Some(vs.clone()),
            Ty::Adt(id, args) => match &self.types[*id].kind {
                TypeDefKind::Union(vs) => {
                    let s = self.subst_for(*id, args);
                    Some(vs.iter().map(|t| t.subst(&s)).collect())
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// The variants of a value of this type: itself, or each variant of a union.
    pub fn leaf_types(&self, t: &Ty) -> Vec<Ty> {
        self.variants(t).unwrap_or_else(|| vec![t.clone()])
    }

    pub fn subst_for(&self, id: TypeId, args: &[Ty]) -> Subst {
        self.types[id].generics.iter().copied().zip(args.iter().cloned()).collect()
    }

    pub fn is_adt(&self, t: &Ty, id: Option<TypeId>) -> bool {
        matches!((t, id), (Ty::Adt(a, _), Some(b)) if *a == b)
    }

    /// Builds a union from parts. Nested unions are flattened, duplicates
    /// are removed, and a single type stays itself.
    pub fn union_of(&self, parts: Vec<Ty>) -> Ty {
        let mut flat: Vec<Ty> = Vec::new();
        for p in parts {
            if p == Ty::Never {
                continue;
            }
            for leaf in self.leaf_types(&p) {
                if !flat.contains(&leaf) {
                    flat.push(leaf);
                }
            }
        }
        if flat.iter().any(Ty::is_error) {
            return Ty::Error;
        }
        match flat.len() {
            0 => Ty::Never,
            1 => flat.pop().unwrap(),
            _ => {
                flat.sort_by(|a, b| (*a == Ty::Null).cmp(&(*b == Ty::Null)).then_with(|| a.cmp(b)));
                Ty::Union(flat)
            }
        }
    }

    /// The type without `null`. `User | null` becomes `User`.
    pub fn without_null(&self, t: &Ty) -> Ty {
        match self.variants(t) {
            // Substituting T in T | null may leave a union *payload*.
            // Narrowing must preserve its type rather than flattening it.
            Some(vs) if vs.len() == 2 && vs.contains(&Ty::Null) => vs[usize::from(vs[0] == Ty::Null)].clone(),
            Some(vs) => self.union_of(vs.into_iter().filter(|v| *v != Ty::Null).collect()),
            None => t.clone(),
        }
    }

    pub fn has_null(&self, t: &Ty) -> bool {
        self.variants(t).is_some_and(|vs| vs.contains(&Ty::Null))
    }

    /// Checks that `ty` meets a bound.
    pub fn satisfies(&self, t: &Ty, bound: &Bound) -> bool {
        if t.is_error() {
            return true;
        }
        if let Ty::Param(g) = t {
            return self.generics[*g].bounds.iter().any(|b| b == bound || bound == &Bound::Copy)
                || (bound == &Bound::Eq
                    && self.generics[*g].bounds.iter().any(|b| matches!(b, Bound::Ord | Bound::Hash)));
        }
        match bound {
            Bound::Copy => true,
            Bound::Eq | Bound::Hash => self.is_comparable(t),
            Bound::Ord => matches!(t, Ty::Int(_) | Ty::Float(_) | Ty::Str),
            Bound::Iface(iface, args) => self.missing_method(t, *iface, args).is_none(),
        }
    }

    /// Values of the type can be compared with `==`.
    pub fn is_comparable(&self, t: &Ty) -> bool {
        let mut ok = true;
        self.walk_value_types(t, &mut HashSet::new(), &mut |t| {
            if matches!(t, Ty::Fn(_) | Ty::Ptr(_)) {
                ok = false;
            }
            if let Ty::Adt(id, _) = t
                && matches!(self.types[*id].kind, TypeDefKind::Opaque)
            {
                ok = false;
            }
        });
        ok
    }

    /// Visits the type and every type stored inside it.
    pub fn walk_value_types(&self, t: &Ty, seen: &mut HashSet<Ty>, f: &mut impl FnMut(&Ty)) {
        if !seen.insert(t.clone()) {
            return;
        }
        f(t);
        match t {
            Ty::Array(e) | Ty::Inline(e, _) => self.walk_value_types(e, seen, f),
            Ty::Adt(..) | Ty::Object(_) | Ty::Union(_) => {
                for (_, ft) in self.fields(t).unwrap_or_default() {
                    self.walk_value_types(&ft, seen, f);
                }
                for v in self.variants(t).unwrap_or_default() {
                    self.walk_value_types(&v, seen, f);
                }
            }
            _ => {}
        }
    }

    /// The name of the first interface method that the type lacks, or that
    /// has another signature.
    pub fn missing_method(&self, t: &Ty, iface: IfaceId, args: &[Ty]) -> Option<String> {
        let def = &self.ifaces[iface];
        let s: Subst = def.generics.iter().copied().zip(args.iter().cloned()).collect();
        for m in &def.methods {
            let found = self.lookup_methods(t, &m.name);
            let ok = found.iter().any(|(fid, impl_subst)| {
                let f = &self.fns[*fid];
                if !f.has_self || f.params.len() != m.params.len() + 1 || f.params[0].mode != m.self_mode {
                    return false;
                }
                let params_ok = f.params[1..]
                    .iter()
                    .zip(&m.params)
                    .all(|(p, (mode, pt))| p.mode == *mode && p.ty.subst(impl_subst) == pt.subst(&s));
                params_ok && f.ret.subst(impl_subst) == m.ret.subst(&s)
            });
            if !ok {
                return Some(m.name.clone());
            }
        }
        None
    }

    /// Methods named `name` that apply to a value of type `t`. Each result
    /// gives the type arguments of the `impl` block's parameters.
    pub fn lookup_methods(&self, t: &Ty, name: &str) -> Vec<(FnId, Subst)> {
        let mut out = Vec::new();
        for imp in &self.impls {
            let mut s = Subst::new();
            if !unify(&imp.target, t, &imp.generics, &mut s) {
                continue;
            }
            let bounds_ok = imp
                .generics
                .iter()
                .all(|g| self.generics[*g].bounds.iter().all(|b| s.get(g).is_none_or(|t| self.satisfies(t, b))));
            if !bounds_ok {
                continue;
            }
            for &m in &imp.methods {
                if self.fns[m].name == name {
                    out.push((m, s.clone()));
                }
            }
        }
        out
    }

    pub fn fn_display(&self, id: FnId) -> String {
        let f = &self.fns[id];
        match f.impl_id {
            Some(i) => format!("{}.{}", self.display(&self.impls[i].target), f.name),
            None => f.name.clone(),
        }
    }

    pub fn const_value(&self, id: ConstId) -> &Expr {
        &self.consts[id].value
    }

    /// The line and column, from 1, of a byte offset in a file.
    pub fn line_col(&self, file: FileId, offset: u32) -> (usize, usize) {
        let src = &self.files[file].src;
        let before = &src[..(offset as usize).min(src.len())];
        let line = before.matches('\n').count() + 1;
        let col = before.rfind('\n').map_or(before.len(), |i| before.len() - i - 1) + 1;
        (line, col)
    }
}

/// Matches `pattern` against `actual`. Parameters listed in `vars` can take
/// any type, and their choices go into `s`. Returns false on a mismatch.
pub fn unify(pattern: &Ty, actual: &Ty, vars: &[GenericId], s: &mut Subst) -> bool {
    if actual.is_error() || pattern.is_error() {
        return true;
    }
    match (pattern, actual) {
        (Ty::Param(g), _) if vars.contains(g) => match s.get(g) {
            Some(bound) => bound == actual || bound.is_error() || *actual == Ty::Never,
            None => {
                if *actual != Ty::Never {
                    s.insert(*g, actual.clone());
                }
                true
            }
        },
        (Ty::Array(a), Ty::Array(b)) | (Ty::Ptr(a), Ty::Ptr(b)) => unify(a, b, vars, s),
        (Ty::Inline(a, n), Ty::Inline(b, m)) => n == m && unify(a, b, vars, s),
        (Ty::Adt(a, xs), Ty::Adt(b, ys)) => a == b && xs.iter().zip(ys).all(|(x, y)| unify(x, y, vars, s)),
        (Ty::Object(xs), Ty::Object(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys).all(|((n1, x), (n2, y))| n1 == n2 && unify(x, y, vars, s))
        }
        (Ty::Fn(a), Ty::Fn(b)) => {
            a.params.len() == b.params.len()
                && a.params.iter().zip(&b.params).all(|((m1, x), (m2, y))| m1 == m2 && unify(x, y, vars, s))
                && unify(&a.ret, &b.ret, vars, s)
        }
        (Ty::Union(ps), _) => {
            // `T | null` against `int | null` gives `T = int`. Against `int`, also `T = int`.
            let actual_parts: Vec<Ty> = match actual {
                Ty::Union(vs) => vs.clone(),
                other => vec![other.clone()],
            };
            let open: Vec<&Ty> = ps.iter().filter(|p| p.has_params()).collect();
            let rest: Vec<Ty> = actual_parts.into_iter().filter(|a| !ps.contains(a)).collect();
            match (open.as_slice(), rest.len()) {
                ([], 0) => true,
                ([], _) => false,
                ([_], 0) => true,
                ([one], 1) => unify(one, &rest[0], vars, s),
                ([one], _) => unify(one, &Ty::Union(rest), vars, s),
                _ => pattern == actual,
            }
        }
        _ => pattern == actual || *actual == Ty::Never,
    }
}

/// The built-in type names.
pub fn builtin_type(name: &str) -> Option<Ty> {
    Some(match name {
        "int" | "i64" => Ty::Int(IntTy::I64),
        "i8" => Ty::Int(IntTy::I8),
        "i16" => Ty::Int(IntTy::I16),
        "i32" => Ty::Int(IntTy::I32),
        "u8" => Ty::Int(IntTy::U8),
        "u16" => Ty::Int(IntTy::U16),
        "u32" => Ty::Int(IntTy::U32),
        "u64" => Ty::Int(IntTy::U64),
        "isize" => Ty::Int(IntTy::Isize),
        "usize" => Ty::Int(IntTy::Usize),
        "float" | "f64" => Ty::Float(FloatTy::F64),
        "f32" => Ty::Float(FloatTy::F32),
        "bool" => Ty::Bool,
        "string" => Ty::Str,
        "void" => Ty::Void,
        "never" => Ty::Never,
        _ => return None,
    })
}
