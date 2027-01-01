//! Loads every file of a program, connects imports, and resolves the
//! types in all declarations. Function bodies are checked later, in `check`.

use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};

use syntax::Diagnostic;
use syntax::ast::{self, Item, TypeExpr, TypeKind};
use syntax::token::Span;

use crate::program::*;
use crate::typed::{ConstId, Expr, ExprKind, FnId};
use crate::types::{self, GenericId, Ty, TypeId};

// Both the resolver and the language server use these embedded sources.
pub(crate) const PACKAGE_NAMES: [&str; 2] = ["packageName", "packageVersion"];

// Keep concrete source paths for diagnostics, incremental builds and linking.
// Only these public groups participate in name resolution for user imports.
macro_rules! std_modules {
    ($($name:literal => [$($part:literal),+]),* $(,)?) => {
        pub const STD: &[(&str, &str)] = &[
            ("std/prelude", include_str!("../../../../std/prelude.gl")),
            $($((concat!("std/", $part), include_str!(concat!("../../../../std/", $part, ".gl"))),)+)*
        ];
        pub fn public_module(source: &str) -> Option<&'static str> {
            match source {
                $($(concat!("std/", $part))|+ => Some(concat!("std/", $name)),)*
                _ => None,
            }
        }
    };
}

std_modules! {
    "math" => ["math"], "text" => ["bytes", "utf8"], "io" => ["io", "fs", "path"],
    "process" => ["process", "command"], "terminal" => ["terminal", "pty"], "time" => ["time"],
    "task" => ["task", "shared"], "json" => ["json", "codec"], "log" => ["log", "telemetry"],
    "net" => ["net"], "http" => ["http", "server", "assets"], "rpc" => ["rpc", "rpcClient", "rpcDocs"],
    "durable" => ["durable"], "memory" => ["memory"], "pool" => ["pool"],
}

pub const SQLITE: &str = "gale/sqlite";

// Index the actual exported names once. Importing just serve must not load
// the HTTP client (and its host TLS libraries), even though both are std/http.
type Exports = HashMap<&'static str, std::collections::BTreeMap<String, &'static str>>;
pub(crate) fn exports() -> &'static Exports {
    static INDEX: std::sync::OnceLock<Exports> = std::sync::OnceLock::new();
    INDEX.get_or_init(|| {
        let mut index = Exports::new();
        for &(path, source) in STD {
            let Some(group) = public_module(path) else { continue };
            let names = index.entry(group).or_default();
            let mut add = |name: ast::Ident| {
                assert!(names.insert(name.name, path).is_none(), "duplicate export in {group}");
            };
            for item in syntax::parse(source).0.items {
                match item {
                    Item::Const { exported: true, decl } => add(decl.name),
                    Item::Function(f) if f.exported => add(f.name),
                    Item::Type(t) if t.exported => add(t.name),
                    Item::Interface(i) if i.exported => add(i.name),
                    Item::Extern(e) if e.exported => {
                        for f in e.functions {
                            add(f.name);
                        }
                        for t in e.types {
                            add(t.name);
                        }
                    }
                    _ => {}
                }
            }
        }
        index
    })
}

/// Reads a source file. The language server gives the text of open
/// editors this way, and the compiler reads from disk.
pub type Loader<'a> = &'a dyn Fn(&Path) -> Option<String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sym {
    Type(TypeId),
    Fn(FnId),
    Const(ConstId),
    Iface(IfaceId),
}

/// The names that each file can see.
#[derive(Debug, Default)]
pub struct Env {
    /// Declarations of each file, and whether each is exported.
    pub own: Vec<HashMap<String, (Sym, bool)>>,
    /// Names each file imported.
    pub imported: Vec<HashMap<String, Sym>>,
    pub namespaces: std::collections::HashSet<(FileId, String)>,
    pub prelude: Option<FileId>,
}

impl Env {
    pub fn lookup(&self, file: FileId, name: &str) -> Option<Sym> {
        if let Some((s, _)) = self.own[file].get(name) {
            return Some(*s);
        }
        if let Some(s) = self.imported[file].get(name) {
            return Some(*s);
        }
        match self.own[self.prelude?].get(name) {
            Some((s, true)) => Some(*s),
            _ => None,
        }
    }
}

pub struct Resolver<'p> {
    pub prog: &'p mut Program,
    pub env: Env,
    /// Body syntax for each function and const, checked in a later pass.
    pub fn_syntax: HashMap<FnId, ast::Function>,
    pub const_syntax: Vec<(ConstId, ast::Let)>,
    /// Generic parameters visible in each function and impl.
    pub fn_scope: HashMap<FnId, Vec<(String, GenericId)>>,
    // Defer checking until forward-referenced structs have their fields.
    packages: HashMap<PathBuf, FileId>,
    inline_arrays: Vec<(FileId, Span, Ty)>,
}

/// Generic parameter names in scope while resolving a type.
pub type Scope = Vec<(String, GenericId)>;

impl<'p> Resolver<'p> {
    pub fn error(&mut self, file: FileId, span: Span, msg: impl Into<String>) {
        self.prog.diagnostics.push(FileDiagnostic { file, diag: Diagnostic::error(msg, span) });
    }

    pub fn error_help(&mut self, file: FileId, span: Span, msg: impl Into<String>, help: impl Into<String>) {
        self.prog.diagnostics.push(FileDiagnostic { file, diag: Diagnostic::error(msg, span).with_help(help) });
    }

    // ---------- Loading ----------

    /// Loads the entry file and everything it imports, directly or not.
    pub fn load(prog: &'p mut Program, entry: &Path, loader: Loader, no_std: bool) -> Resolver<'p> {
        let mut r = Resolver {
            prog,
            env: Env::default(),
            fn_syntax: HashMap::new(),
            const_syntax: Vec::new(),
            fn_scope: HashMap::new(),
            packages: HashMap::new(),
            inline_arrays: Vec::new(),
        };
        let mut by_path: HashMap<String, FileId> = HashMap::new();
        let mut imports = HashMap::new();
        // A standard library source file opened in an editor is checked as
        // that module, with the editor's text, not as a user file.
        let entry_path = normalize(entry);
        let std_entry = std_module_of(entry);
        let entry_key = std_entry.clone().unwrap_or(entry_path.clone());
        let mut queue = VecDeque::from([(entry_key, None::<(FileId, Span)>)]);
        if !no_std {
            queue.push_back(("std/prelude".to_string(), None));
        }
        while let Some((key, from)) = queue.pop_front() {
            if by_path.contains_key(&key) {
                continue;
            }
            let is_std = key.starts_with("std/") || key == SQLITE;
            let text = if std_entry.as_deref() == Some(key.as_str()) {
                loader(Path::new(&entry_path))
            } else if key == SQLITE {
                Some(include_str!("../../../../packages/sqlite/src/lib.gl").to_owned())
            } else if is_std {
                STD.iter().find(|(k, _)| *k == key).map(|(_, s)| s.to_string())
            } else {
                loader(Path::new(&key))
            };
            let src = match (text, from) {
                (Some(src), _) => src,
                (None, Some((file, span))) => {
                    let msg = if is_std {
                        format!("the standard library has no module `{key}`")
                    } else {
                        format!("cannot read the file `{key}`")
                    };
                    r.error(file, span, msg);
                    continue;
                }
                (None, None) => {
                    // Keep file 0 available for reporting even without a prelude.
                    r.error(0, Span::default(), format!("cannot read the file `{key}`"));
                    String::new()
                }
            };
            let id = r.prog.files.len();
            let (module, diags) = syntax::parse(&src);
            for d in diags {
                r.prog.diagnostics.push(FileDiagnostic { file: id, diag: d });
            }
            for item in &module.items {
                let Item::Import(imp) = item else { continue };
                // Library implementation files import their exact peers. Applications
                // and optional packages see only the public module registry.
                if imp.path.starts_with("std/") && !key.starts_with("std/") {
                    let Some(names) = exports().get(imp.path.as_str()) else {
                        r.error(id, imp.span, format!("the standard library has no module `{}`", imp.path));
                        continue;
                    };
                    for name in &imp.names {
                        if let Some(&part) = names.get(&name.name) {
                            imports.insert((id, name.span.start), part.to_owned());
                            queue.push_back((part.to_owned(), Some((id, name.span))));
                        } else if imp.namespace.is_none() {
                            // A candidate namespace reference may instead be a local
                            // variable's field. Check missing members at the use site.
                            r.error_help(
                                id,
                                name.span,
                                format!("\"{}\" has no export named `{}`", imp.path, name.name),
                                format!(
                                    "it exports {}",
                                    names.keys().map(|n| format!("`{n}`")).collect::<Vec<_>>().join(", ")
                                ),
                            );
                        }
                    }
                    continue;
                }
                let target = match import_key(&key, &imp.path) {
                    Ok(target) => target,
                    Err(e) => {
                        r.error(id, imp.span, e);
                        continue;
                    }
                };
                for name in &imp.names {
                    imports.insert((id, name.span.start), target.clone());
                }
                queue.push_back((target, Some((id, imp.span))));
            }
            r.prog.files.push(SourceFile { path: key.clone(), src, module, is_std });
            by_path.insert(key, id);
        }
        // The entry file is read first, so it is file 0.
        if !no_std {
            r.env.prelude = by_path.get("std/prelude").copied();
        }
        let n = r.prog.files.len();
        r.env.own = vec![HashMap::new(); n];
        r.env.imported = vec![HashMap::new(); n];
        r.collect();
        r.connect_imports(&by_path, &imports);
        r.resolve_type_bodies();
        r.resolve_signatures();
        r.check_recursive_types();
        r
    }

    // ---------- Collecting names ----------

    fn declare(&mut self, file: FileId, name: &ast::Ident, sym: Sym, exported: bool) {
        if self.env.own[file].contains_key(&name.name) || builtin_type(&name.name).is_some() || name.name == "Inline" {
            self.error(file, name.span, format!("`{}` is already declared", name.name));
            return;
        }
        self.env.own[file].insert(name.name.clone(), (sym, exported));
    }

    fn new_generics(&mut self, params: &[ast::GenericParam]) -> Scope {
        params
            .iter()
            .map(|p| {
                let id = self.prog.generics.len();
                self.prog.generics.push(GenericDef { name: p.name.name.clone(), bounds: Vec::new() });
                (p.name.name.clone(), id)
            })
            .collect()
    }

    fn collect(&mut self) {
        for file in 0..self.prog.files.len() {
            let items = self.prog.files[file].module.items.clone();
            for item in &items {
                match item {
                    Item::Import(_) => {}
                    Item::Type(t) => {
                        let scope = self.new_generics(&t.generics);
                        let id = self.prog.types.len();
                        self.prog.types.push(TypeDef {
                            name: t.name.name.clone(),
                            file,
                            generics: scope.iter().map(|g| g.1).collect(),
                            kind: TypeDefKind::Pending,
                            c_layout: t.c_layout,
                            span: t.name.span,
                            exported: t.exported,
                        });
                        self.declare(file, &t.name, Sym::Type(id), t.exported);
                    }
                    Item::Interface(i) => {
                        let scope = self.new_generics(&i.generics);
                        let id = self.prog.ifaces.len();
                        self.prog.ifaces.push(IfaceDef {
                            name: i.name.name.clone(),
                            file,
                            generics: scope.iter().map(|g| g.1).collect(),
                            methods: Vec::new(),
                            exported: i.exported,
                        });
                        self.declare(file, &i.name, Sym::Iface(id), i.exported);
                    }
                    Item::Function(f) => {
                        let id = self.add_fn(file, f, None, FnKind::Gale);
                        self.declare(file, &f.name, Sym::Fn(id), f.exported);
                    }
                    Item::Const { exported, decl } => {
                        let id = self.prog.consts.len();
                        self.prog.consts.push(ConstDef {
                            name: decl.name.name.clone(),
                            file,
                            ty: Ty::Error,
                            value: Expr::error(decl.span),
                            exported: *exported,
                        });
                        self.const_syntax.push((id, decl.clone()));
                        self.declare(file, &decl.name, Sym::Const(id), *exported);
                    }
                    Item::Extern(e) => {
                        let intrinsic = e.abi == "intrinsic";
                        if intrinsic && !self.prog.files[file].is_std {
                            self.error(file, e.span, "only the standard library can declare intrinsic functions");
                            continue;
                        }
                        if !intrinsic && e.abi != "C" {
                            self.error(file, e.span, format!("unknown ABI \"{}\"; the supported ABI is \"C\"", e.abi));
                            continue;
                        }
                        for t in &e.types {
                            let scope = self.new_generics(&t.generics);
                            let id = self.prog.types.len();
                            self.prog.types.push(TypeDef {
                                name: t.name.name.clone(),
                                file,
                                generics: scope.iter().map(|g| g.1).collect(),
                                kind: TypeDefKind::Opaque,
                                c_layout: false,
                                span: t.name.span,
                                exported: e.exported,
                            });
                            match t.name.name.as_str() {
                                "Shared" => self.prog.known.shared = Some(id),
                                "Mutex" => self.prog.known.mutex = Some(id),
                                "Channel" => self.prog.known.channel = Some(id),
                                _ => {}
                            }
                            self.declare(file, &t.name, Sym::Type(id), e.exported);
                        }
                        for f in &e.functions {
                            let kind = if intrinsic { FnKind::Intrinsic(f.name.name.clone()) } else { FnKind::ExternC };
                            let id = self.add_fn(file, f, None, kind);
                            self.prog.fns[id].exported = e.exported;
                            self.declare(file, &f.name, Sym::Fn(id), e.exported);
                        }
                    }
                    Item::Impl(_) => {}
                }
            }
        }
        // Known types declared in Gale source.
        for (id, t) in self.prog.types.iter().enumerate() {
            if self.prog.files[t.file].path == "std/pool" {
                match t.name.as_str() {
                    "Pool" => self.prog.known.pool = Some(id),
                    "Handle" => self.prog.known.handle = Some(id),
                    _ => {}
                }
            }
        }
    }

    pub(crate) fn add_fn(&mut self, file: FileId, f: &ast::Function, impl_id: Option<ImplId>, kind: FnKind) -> FnId {
        let id = self.prog.fns.len();
        self.prog.fns.push(FnDef {
            name: f.name.name.clone(),
            file,
            generics: Vec::new(),
            params: Vec::new(),
            ret: Ty::Void,
            throws: None,
            kind,
            body: None,
            span: f.span,
            name_span: f.name.span,
            has_self: f.params.first().is_some_and(|p| p.is_self),
            impl_id,
            exported: f.exported,
        });
        self.fn_syntax.insert(id, f.clone());
        id
    }

    pub fn package_module(&mut self, from: FileId) -> Result<FileId, String> {
        let project = crate::project::Project::find(import_dir(&self.prog.files[from].path))?;
        if let Some(&file) = self.packages.get(&project.root) {
            return Ok(file);
        }
        let file = self.prog.files.len();
        self.packages.insert(project.root, file);
        self.prog.files.push(SourceFile {
            path: "<package>".into(),
            src: String::new(),
            module: ast::Module { items: Vec::new() },
            is_std: true,
        });
        self.env.own.push(HashMap::new());
        self.env.imported.push(HashMap::new());
        let package = project.package;
        for (name, text) in PACKAGE_NAMES.into_iter().zip([package.name, package.version]) {
            let id = self.prog.consts.len();
            let value = Expr::new(ExprKind::Str(text), Ty::Str, Span::default());
            self.prog.consts.push(ConstDef { name: name.into(), file, ty: Ty::Str, value, exported: true });
            self.env.own[file].insert(name.into(), (Sym::Const(id), true));
        }
        Ok(file)
    }

    fn connect_imports(&mut self, by_path: &HashMap<String, FileId>, imports: &HashMap<(FileId, u32), String>) {
        for file in 0..self.prog.files.len() {
            let items = self.prog.files[file].module.items.clone();
            for item in &items {
                let Item::Import(imp) = item else { continue };
                if let Some(alias) = &imp.namespace {
                    let key = (file, alias.name.clone());
                    if self.env.lookup(file, &alias.name).is_some()
                        || builtin_type(&alias.name).is_some()
                        || !self.env.namespaces.insert(key)
                    {
                        self.error(file, alias.span, format!("`{}` is already declared in this file", alias.name));
                        continue;
                    }
                }
                for name in &imp.names {
                    let Some(&target) = imports.get(&(file, name.span.start)).and_then(|key| by_path.get(key)) else {
                        continue;
                    };
                    match self.env.own[target].get(&name.name) {
                        Some((sym, true)) => {
                            if let Some(alias) = &imp.namespace {
                                self.env.imported[file].insert(format!("{}.{}", alias.name, name.name), *sym);
                            } else if self.env.own[file].contains_key(&name.name)
                                || self.env.namespaces.contains(&(file, name.name.clone()))
                            {
                                self.error(
                                    file,
                                    name.span,
                                    format!("`{}` is already declared in this file", name.name),
                                );
                            } else {
                                self.env.imported[file].insert(name.name.clone(), *sym);
                            }
                        }
                        _ if imp.namespace.is_some() => continue,
                        Some((_, false)) => self.error_help(
                            file,
                            name.span,
                            format!("`{}` is not exported from \"{}\"", name.name, imp.path),
                            "add `export` before its declaration",
                        ),
                        None => {
                            let mut names: Vec<&String> =
                                self.env.own[target].iter().filter(|(_, (_, e))| *e).map(|(n, _)| n).collect();
                            names.sort();
                            let list: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
                            self.error_help(
                                file,
                                name.span,
                                format!("\"{}\" has no export named `{}`", imp.path, name.name),
                                format!(
                                    "it exports {}",
                                    if list.is_empty() { "nothing".into() } else { list.join(", ") }
                                ),
                            )
                        }
                    }
                }
            }
        }
    }

    // ---------- Resolving types ----------

    /// Resolves a type written in the source.
    pub fn resolve_ty(&mut self, file: FileId, scope: &Scope, t: &TypeExpr) -> Ty {
        match &t.kind {
            TypeKind::Named { name, args } if name.name == "Inline" => {
                let [element, count] = args.as_slice() else {
                    self.error(file, t.span, "an inline array needs an element type and a length, e.g. `u8[16]`");
                    return Ty::Error;
                };
                let n = match &count.kind {
                    TypeKind::StrLit(s) if s.bytes().all(|b| b.is_ascii_digit()) => s.parse::<u32>().ok(),
                    _ => None,
                };
                let Some(n) = n.filter(|n| *n > 0) else {
                    self.error(
                        file,
                        count.span,
                        "an inline array length must be a positive integer literal fitting in u32",
                    );
                    return Ty::Error;
                };
                let ty = Ty::Inline(Box::new(self.resolve_ty(file, scope, element)), n);
                self.inline_arrays.push((file, t.span, ty.clone()));
                ty
            }
            TypeKind::Named { name, args } => {
                if let Some((_, g)) = scope.iter().rev().find(|(n, _)| *n == name.name) {
                    if !args.is_empty() {
                        self.error(file, t.span, format!("type parameter `{}` takes no type arguments", name.name));
                    }
                    return Ty::Param(*g);
                }
                if let Some(b) = builtin_type(&name.name) {
                    if !args.is_empty() {
                        self.error(file, t.span, format!("`{}` takes no type arguments", name.name));
                    }
                    return b;
                }
                let resolved_args: Vec<Ty> = args.iter().map(|a| self.resolve_ty(file, scope, a)).collect();
                match self.env.lookup(file, &name.name) {
                    Some(Sym::Type(id)) => self.instantiate(file, id, resolved_args, t.span),
                    Some(Sym::Iface(_)) => {
                        self.error_help(
                            file,
                            t.span,
                            format!("`{}` is an interface, not a type", name.name),
                            format!(
                                "use it as a bound, as in `function f<T: {0}>(x: T)`. For values of several types, use a union",
                                name.name
                            ),
                        );
                        Ty::Error
                    }
                    Some(_) => {
                        self.error(file, t.span, format!("`{}` is not a type", name.name));
                        Ty::Error
                    }
                    None => {
                        let help = match name.name.as_str() {
                            "number" => Some("use `int` for whole numbers or `float` for decimals"),
                            "boolean" => Some("the type is called `bool`"),
                            "String" => Some("the type is called `string`"),
                            "Array" => Some("write `T[]`"),
                            "object" => Some("declare the fields with `type Name = { ... }`"),
                            _ => None,
                        };
                        let msg = format!("unknown type `{}`", name.name);
                        match help {
                            Some(h) => self.error_help(file, t.span, msg, h),
                            None => self.error(file, t.span, msg),
                        }
                        Ty::Error
                    }
                }
            }
            TypeKind::Array(e) => Ty::Array(Box::new(self.resolve_ty(file, scope, e))),
            TypeKind::Union(parts) => {
                let parts: Vec<Ty> = parts.iter().map(|p| self.resolve_ty(file, scope, p)).collect();
                self.prog.union_of(parts)
            }
            TypeKind::Object(fields) => {
                let mut out = Vec::new();
                for f in fields {
                    if let Some(first) = fields
                        .iter()
                        .find(|other| other.name.span.start < f.name.span.start && other.name.name == f.name.name)
                    {
                        let mut diag = Diagnostic::error(format!("field `{}` appears twice", f.name.name), f.name.span);
                        diag.related = Some(first.name.span);
                        self.prog.diagnostics.push(FileDiagnostic { file, diag });
                        continue;
                    }
                    out.push((f.name.name.clone(), self.resolve_ty(file, scope, &f.ty)));
                }
                types::object(out)
            }
            TypeKind::StrLit(s) => Ty::Lit(s.clone()),
            TypeKind::Null => Ty::Null,
            TypeKind::Pointer(inner) => Ty::Ptr(Box::new(self.resolve_ty(file, scope, inner))),
            TypeKind::Function { params, ret } => {
                let params = params.iter().map(|p| (p.mode, self.resolve_ty(file, scope, &p.ty))).collect();
                types::fn_ty(params, self.resolve_ty(file, scope, ret))
            }
        }
    }

    fn instantiate(&mut self, file: FileId, id: TypeId, args: Vec<Ty>, span: Span) -> Ty {
        let want = self.prog.types[id].generics.len();
        let name = self.prog.types[id].name.clone();
        if args.len() != want {
            if want == 0 {
                self.error(file, span, format!("`{name}` takes no type arguments"));
            } else {
                self.error(file, span, format!("`{name}` needs {want} type argument(s), found {}", args.len()));
            }
            return Ty::Error;
        }
        if let TypeDefKind::Pending = self.prog.types[id].kind {
            if !self.is_alias_syntax(id) {
                // A struct or union can refer to itself, for example through an array.
                return Ty::Adt(id, args);
            }
            self.resolve_type_body(id);
        }
        match &self.prog.types[id].kind {
            TypeDefKind::Alias(t) => {
                let s = self.prog.subst_for(id, &args);
                t.subst(&s)
            }
            TypeDefKind::Pending | TypeDefKind::ResolvingAlias => {
                self.error(file, span, format!("type `{name}` refers to itself without a struct or union"));
                Ty::Error
            }
            _ => Ty::Adt(id, args),
        }
    }

    fn type_syntax(&self, id: TypeId) -> Option<ast::TypeDecl> {
        let def = &self.prog.types[id];
        self.prog.files[def.file].module.items.iter().find_map(|i| match i {
            Item::Type(t) if t.name.span == def.span => Some(t.clone()),
            _ => None,
        })
    }

    fn is_alias_syntax(&self, id: TypeId) -> bool {
        self.type_syntax(id).is_some_and(|t| !matches!(t.ty.kind, TypeKind::Object(_) | TypeKind::Union(_)))
    }

    fn resolve_type_bodies(&mut self) {
        for id in 0..self.prog.types.len() {
            if matches!(self.prog.types[id].kind, TypeDefKind::Pending) {
                self.resolve_type_body(id);
            }
        }
    }

    fn type_scope(&self, id: TypeId) -> Scope {
        let def = &self.prog.types[id];
        def.generics.iter().map(|g| (self.prog.generics[*g].name.clone(), *g)).collect()
    }

    fn resolve_type_body(&mut self, id: TypeId) {
        let Some(decl) = self.type_syntax(id) else { return };
        let file = self.prog.types[id].file;
        let scope = self.type_scope(id);
        self.resolve_bounds(file, &scope, &decl.generics);
        let kind = match &decl.ty.kind {
            TypeKind::Object(fields) => {
                let mut out: Vec<(String, Ty)> = Vec::new();
                for f in fields {
                    if let Some(first) = fields
                        .iter()
                        .find(|other| other.name.span.start < f.name.span.start && other.name.name == f.name.name)
                    {
                        let mut diag = Diagnostic::error(format!("field `{}` appears twice", f.name.name), f.name.span);
                        diag.related = Some(first.name.span);
                        self.prog.diagnostics.push(FileDiagnostic { file, diag });
                        continue;
                    }
                    out.push((f.name.name.clone(), self.resolve_ty(file, &scope, &f.ty)));
                }
                TypeDefKind::Struct(out)
            }
            TypeKind::Union(parts) => {
                let mut variants: Vec<Ty> = Vec::new();
                for p in parts {
                    let t = self.resolve_ty(file, &scope, p);
                    for leaf in self.prog.leaf_types(&t) {
                        if leaf == Ty::Adt(id, self.prog.types[id].generics.iter().map(|g| Ty::Param(*g)).collect()) {
                            self.error(file, p.span, "a union cannot contain itself");
                        } else if variants.contains(&leaf) {
                            self.error(
                                file,
                                p.span,
                                format!("`{}` appears twice in the union", self.prog.display(&leaf)),
                            );
                        } else {
                            variants.push(leaf);
                        }
                    }
                }
                TypeDefKind::Union(variants)
            }
            _ => {
                self.prog.types[id].kind = TypeDefKind::ResolvingAlias;
                let t = self.resolve_ty(file, &scope, &decl.ty);
                TypeDefKind::Alias(t)
            }
        };
        self.prog.types[id].kind = kind;
    }

    /// Fills in the bounds of generic parameters, such as `T: Shape + Eq`.
    pub fn resolve_bounds(&mut self, file: FileId, scope: &Scope, params: &[ast::GenericParam]) {
        for p in params {
            let Some((_, gid)) = scope.iter().rev().find(|(n, _)| *n == p.name.name) else { continue };
            let gid = *gid;
            let mut bounds = Vec::new();
            for b in &p.bounds {
                let TypeKind::Named { name, args } = &b.kind else {
                    self.error(file, b.span, "a bound must be an interface");
                    continue;
                };
                let bound = match name.name.as_str() {
                    "Eq" => Some(Bound::Eq),
                    "Ord" => Some(Bound::Ord),
                    "Hash" => Some(Bound::Hash),
                    "Copy" | "Clone" => Some(Bound::Copy),
                    _ => match self.env.lookup(file, &name.name) {
                        Some(Sym::Iface(i)) => {
                            let args = args.iter().map(|a| self.resolve_ty(file, scope, a)).collect();
                            Some(Bound::Iface(i, args))
                        }
                        _ => {
                            self.error_help(
                                file,
                                b.span,
                                format!("`{}` is not an interface", name.name),
                                "the built-in bounds are `Eq`, `Ord`, `Hash` and `Copy`",
                            );
                            None
                        }
                    },
                };
                bounds.extend(bound);
            }
            self.prog.generics[gid].bounds = bounds;
        }
    }

    // ---------- Signatures ----------

    fn resolve_signatures(&mut self) {
        // Interfaces.
        for file in 0..self.prog.files.len() {
            let items = self.prog.files[file].module.items.clone();
            for item in &items {
                if let Item::Interface(i) = item {
                    let Some(Sym::Iface(id)) = self.env.own[file].get(&i.name.name).map(|s| s.0) else { continue };
                    let scope: Scope = self.prog.ifaces[id]
                        .generics
                        .iter()
                        .map(|g| (self.prog.generics[*g].name.clone(), *g))
                        .collect();
                    self.resolve_bounds(file, &scope, &i.generics);
                    let mut methods = Vec::new();
                    for m in &i.methods {
                        let Some(first) = m.params.first().filter(|p| p.is_self) else {
                            self.error(file, m.name.span, "an interface method needs `self` as its first parameter");
                            continue;
                        };
                        if !m.generics.is_empty() {
                            self.error(file, m.name.span, "interface methods cannot have type parameters yet");
                        }
                        let params = m.params[1..].iter().map(|p| (p.mode, self.param_ty(file, &scope, p))).collect();
                        let ret = m.ret.as_ref().map_or(Ty::Void, |t| self.resolve_ty(file, &scope, t));
                        methods.push(IfaceMethod { name: m.name.name.clone(), self_mode: first.mode, params, ret });
                    }
                    self.prog.ifaces[id].methods = methods;
                }
            }
        }

        // Impl blocks, with their methods.
        for file in 0..self.prog.files.len() {
            let items = self.prog.files[file].module.items.clone();
            for item in &items {
                match item {
                    Item::Impl(imp) => self.add_impl(file, imp, FnKind::Gale),
                    Item::Extern(e) if e.abi == "intrinsic" && self.prog.files[file].is_std => {
                        for imp in &e.impls {
                            self.add_impl(file, imp, FnKind::Intrinsic(String::new()));
                        }
                    }
                    _ => {}
                }
            }
        }

        self.resolve_functions(0);

        // Const types that are written out.
        for (id, decl) in self.const_syntax.clone() {
            if let Some(t) = &decl.ty {
                let file = self.prog.consts[id].file;
                self.prog.consts[id].ty = self.resolve_ty(file, &Vec::new(), t);
            }
        }

        // `main` in the entry file.
        if let Some((Sym::Fn(id), _)) = self.env.own.first().and_then(|m| m.get("main")) {
            self.prog.main = Some(*id);
        }
    }

    pub(crate) fn resolve_functions(&mut self, start: FnId) {
        for id in start..self.prog.fns.len() {
            let f = self.fn_syntax[&id].clone();
            let file = self.prog.fns[id].file;
            let mut scope: Scope = match self.prog.fns[id].impl_id {
                Some(i) => {
                    self.prog.impls[i].generics.iter().map(|g| (self.prog.generics[*g].name.clone(), *g)).collect()
                }
                None => Vec::new(),
            };
            let own = self.new_generics(&f.generics);
            scope.extend(own.iter().cloned());
            self.resolve_bounds(file, &scope, &f.generics);
            let mut params = Vec::new();
            for (i, p) in f.params.iter().enumerate() {
                if p.is_self {
                    match self.prog.fns[id].impl_id {
                        Some(imp) if i == 0 => {
                            params.push(ParamDef {
                                name: "self".into(),
                                mode: p.mode,
                                ty: self.prog.impls[imp].target.clone(),
                            });
                        }
                        Some(_) => self.error(file, p.span, "`self` must be the first parameter"),
                        None => self.error(file, p.span, "only methods in an `impl` block take `self`"),
                    }
                    continue;
                }
                if params.iter().any(|q: &ParamDef| q.name == p.name.name) {
                    self.error(file, p.name.span, format!("parameter `{}` appears twice", p.name.name));
                }
                params.push(ParamDef { name: p.name.name.clone(), mode: p.mode, ty: self.param_ty(file, &scope, p) });
            }
            // Without a return type, a function returns nothing, as in TypeScript.
            let ret = match &f.ret {
                Some(t) => self.resolve_ty(file, &scope, t),
                None => Ty::Void,
            };
            let throws = f.throws.as_ref().map(|t| self.resolve_ty(file, &scope, t));
            let mut generics: Vec<GenericId> = scope.iter().map(|g| g.1).collect();
            generics.dedup();
            let intrinsic_key = match (&self.prog.fns[id].kind, self.prog.fns[id].impl_id) {
                (FnKind::Intrinsic(_), Some(imp)) => {
                    let head = match &self.prog.impls[imp].target {
                        Ty::Array(_) => "array".to_string(),
                        Ty::Str => "string".to_string(),
                        Ty::Adt(t, _) => self.prog.types[*t].name.clone(),
                        other => self.prog.display(other),
                    };
                    Some(format!("{head}.{}", self.prog.fns[id].name))
                }
                _ => None,
            };
            if self.prog.fns[id].kind == FnKind::ExternC {
                if throws.is_some() {
                    self.error(file, f.name.span, "a C function cannot throw");
                }
                if params.iter().any(|p| p.mode == ast::ParamMode::Value && !crate::scalar(self.prog, &p.ty))
                    || !(matches!(ret, Ty::Void | Ty::Never) || crate::scalar(self.prog, &ret))
                {
                    self.error(
                        file,
                        f.name.span,
                        "C functions cannot pass or return aggregates by value; use a pointer instead",
                    );
                }
            }
            let def = &mut self.prog.fns[id];
            def.generics = generics;
            def.params = params;
            def.ret = ret;
            def.throws = throws;
            if let Some(key) = intrinsic_key {
                def.kind = FnKind::Intrinsic(key);
            }
            self.fn_scope.insert(id, scope);
        }
    }

    fn param_ty(&mut self, file: FileId, scope: &Scope, p: &ast::Param) -> Ty {
        match &p.ty {
            Some(t) => self.resolve_ty(file, scope, t),
            None => Ty::Error,
        }
    }

    fn add_impl(&mut self, file: FileId, imp: &ast::Impl, kind: FnKind) {
        let scope = self.new_generics(&imp.generics);
        self.resolve_bounds(file, &scope, &imp.generics);
        let target = self.resolve_ty(file, &scope, &imp.target);
        match &target {
            Ty::Adt(id, _)
                if matches!(self.prog.types[*id].kind, TypeDefKind::Opaque) && !self.prog.files[file].is_std =>
            {
                self.error(
                    file,
                    imp.target.span,
                    "methods of built-in types can only be added by the standard library",
                );
                return;
            }
            Ty::Adt(..) | Ty::Error => {}
            _ if self.prog.files[file].is_std => {}
            other => {
                let shown = self.prog.display(other);
                self.error_help(
                    file,
                    imp.target.span,
                    format!("cannot add methods to `{shown}`"),
                    "an `impl` block needs a type declared with `type Name = ...`",
                );
                return;
            }
        }
        let impl_id = self.prog.impls.len();
        self.prog.impls.push(ImplDef {
            generics: scope.iter().map(|g| g.1).collect(),
            target,
            methods: Vec::new(),
            file,
        });
        for m in &imp.methods {
            if self.prog.impls[impl_id].methods.iter().any(|&f| self.prog.fns[f].name == m.name.name) {
                self.error(file, m.name.span, format!("method `{}` appears twice", m.name.name));
                continue;
            }
            let id = self.add_fn(file, m, Some(impl_id), kind.clone());
            self.prog.impls[impl_id].methods.push(id);
        }
    }

    /// Only concrete plain data can be embedded in a native struct/array. Use
    /// checked C layout arithmetic here too: nested arrays can overflow a slot
    /// even when each individual count fits. Don't expand repeated elements.
    pub fn check_native_layouts(&mut self) {
        use std::alloc::Layout;
        // These are by-value stack slots, including copies and temporaries.
        const TOO_LARGE: &str = "native structs and inline arrays cannot exceed 65536 bytes";
        const NOT_PLAIN: &str =
            "native layouts require numbers, bool, raw pointers, inline arrays or `extern \"C\"` structs";
        type NativeLayout = Result<Layout, &'static str>;

        fn bounded(l: Layout) -> NativeLayout {
            if l.size() <= 65536 { Ok(l) } else { Err(TOO_LARGE) }
        }

        fn layout(prog: &Program, ty: &Ty, cache: &mut HashMap<TypeId, NativeLayout>) -> NativeLayout {
            match ty {
                Ty::Int(k) => {
                    let bytes = (k.bits() / 8) as usize;
                    Ok(Layout::from_size_align(bytes, bytes).unwrap())
                }
                Ty::Float(types::FloatTy::F32) => Ok(Layout::new::<f32>()),
                Ty::Float(types::FloatTy::F64) | Ty::Ptr(_) => Ok(Layout::new::<u64>()),
                Ty::Bool => Ok(Layout::new::<u8>()),
                Ty::Inline(elem, n) => {
                    let e = layout(prog, elem, cache)?;
                    let size = e.size().checked_mul(*n as usize).ok_or(TOO_LARGE)?;
                    bounded(Layout::from_size_align(size, e.align()).map_err(|_| TOO_LARGE)?)
                }
                Ty::Adt(id, _) if prog.types[*id].c_layout => {
                    if let Some(result) = cache.get(id) {
                        return *result;
                    }
                    let def = &prog.types[*id];
                    let TypeDefKind::Struct(fields) = &def.kind else {
                        return Err("a native layout requires a struct");
                    };
                    if fields.is_empty() || !def.generics.is_empty() {
                        return Err("a native layout requires a nonempty, non-generic struct");
                    }
                    cache.insert(*id, Err("recursive native layout"));
                    let record = fields
                        .iter()
                        .try_fold(Layout::new::<()>(), |record, (_, t)| {
                            let field = layout(prog, t, cache)?;
                            record.extend(field).map(|(l, _)| l).map_err(|_| TOO_LARGE)
                        })
                        .and_then(|l| bounded(l.pad_to_align()));
                    cache.insert(*id, record);
                    record
                }
                _ => Err(NOT_PLAIN),
            }
        }

        let mut cache = HashMap::new();
        for id in 0..self.prog.types.len() {
            let def = &self.prog.types[id];
            if def.c_layout
                && let Err(msg) = layout(self.prog, &Ty::Adt(id, vec![]), &mut cache)
            {
                self.error(def.file, def.span, msg);
            }
        }
        for (file, span, ty) in std::mem::take(&mut self.inline_arrays) {
            if let Err(msg) = layout(self.prog, &ty, &mut cache) {
                self.error(file, span, msg);
            }
        }
    }

    /// Finds structs and unions that contain themselves directly. Such a
    /// value would need infinite memory.
    fn check_recursive_types(&mut self) {
        for id in 0..self.prog.types.len() {
            if !matches!(self.prog.types[id].kind, TypeDefKind::Struct(_) | TypeDefKind::Union(_)) {
                continue;
            }
            let start: Vec<Ty> = match &self.prog.types[id].kind {
                TypeDefKind::Struct(fields) => fields.iter().map(|f| f.1.clone()).collect(),
                TypeDefKind::Union(vs) => vs.clone(),
                _ => continue,
            };
            let mut stack = start;
            let mut seen = Vec::new();
            let mut found = false;
            while let Some(t) = stack.pop() {
                match &t {
                    Ty::Inline(elem, _) => stack.push((**elem).clone()),
                    Ty::Adt(other, _) if *other == id => {
                        found = true;
                        break;
                    }
                    Ty::Adt(..) | Ty::Object(_) | Ty::Union(_) => {
                        if seen.contains(&t) {
                            continue;
                        }
                        seen.push(t.clone());
                        stack.extend(self.prog.fields(&t).unwrap_or_default().into_iter().map(|f| f.1));
                        stack.extend(self.prog.variants(&t).unwrap_or_default());
                    }
                    _ => {}
                }
            }
            if found {
                let def = &self.prog.types[id];
                let (file, span, name) = (def.file, def.span, def.name.clone());
                self.error_help(
                    file,
                    span,
                    format!("type `{name}` contains itself, so its size has no limit"),
                    format!("store the inner values in an array (`{name}[]`), or use `Handle<{name}>` with a `Pool`"),
                );
            }
        }
    }
}

/// `std/io` for a file at `.../std/io.gl` whose name is a standard library
/// module. The compiler's own sources of the standard library are such files.
fn std_module_of(path: &Path) -> Option<String> {
    if path.extension()? != "gl" {
        return None;
    }
    let module = path.with_extension("");
    STD.iter().find(|(key, _)| module.ends_with(key)).map(|(key, _)| key.to_string())
}

fn import_dir(from: &str) -> &Path {
    Path::new(from).parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

/// Packages are looked up from the importing file, including transitive imports.
fn import_key(from: &str, path: &str) -> Result<String, String> {
    if path.starts_with("std/") || path == SQLITE {
        return Ok(path.to_string());
    }
    let base = import_dir(from);
    if let Some(name) = path.strip_prefix("pkg/") {
        let project = crate::project::Project::find(base)?;
        return Ok(normalize(&project.dependency(name)?.entry()));
    }
    let mut p = base.join(path);
    if p.extension().is_none() {
        p.set_extension("gl");
    }
    Ok(normalize(&p))
}

/// Removes `.` and `..` from a path, without touching the file system.
pub fn normalize(p: &Path) -> String {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.has_root() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out.to_string_lossy().into_owned()
}
