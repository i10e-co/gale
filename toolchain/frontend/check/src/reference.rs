//! Public declarations as checked by this compiler, before code generation.
use crate::{
    Program, STD,
    program::{Bound, FnKind, SourceFile, TypeDefKind},
    types::Ty,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use syntax::{ast::*, token::Span};

/// The function header as written in the source, on one line:
/// `function scale(inout self, k: float): void`
pub fn signature(src: &str, f: &Function) -> String {
    let end = f.body.as_ref().map_or(f.span.end, |b| b.span.start) as usize;
    let text = src.get(f.span.start as usize..end).unwrap_or("");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Contiguous standalone comments, as in tools/glc/src/doc.gl. A blank
/// line or trailing comment on a previous declaration ends the group.
pub fn doc_comment(src: &str, offset: usize) -> Option<String> {
    let before = src.get(..offset)?;
    let mut end = before.rfind('\n').map_or(0, |i| i + 1);
    let mut parts = Vec::new();
    while end > 0 {
        let newline = end - 1;
        let start = src[..newline].rfind('\n').map_or(0, |i| i + 1);
        let line = src[start..newline].trim();
        if let Some(text) = line.strip_prefix("///").or_else(|| line.strip_prefix("//")) {
            parts.push(text.trim().to_owned());
            end = start;
        } else if line.ends_with("*/") {
            let block = src[..newline].trim_end();
            let Some(open) = block.rfind("/*") else { break };
            let begin = block[..open].rfind('\n').map_or(0, |i| i + 1);
            if !block[begin..open].trim().is_empty() || open + 4 > block.len() {
                break;
            }
            let body = &block[open + 2..block.len() - 2];
            if body.contains("*/") {
                break;
            }
            parts.push(
                body.lines()
                    .map(|line| {
                        let line = line.trim();
                        line.strip_prefix('*').unwrap_or(line).trim()
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
                    .trim()
                    .to_owned(),
            );
            end = begin;
        } else {
            break;
        }
    }
    parts.reverse();
    let doc = parts.join("\n");
    (!doc.trim().is_empty()).then_some(doc)
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub compiler_version: String,
    pub revision: Option<&'static str>,
    pub target: String,
    pub snapshot_id: String,
    pub modules: Vec<ModuleApi>,
}
#[derive(Serialize, Debug)]
pub struct ModuleApi {
    pub path: String,
    pub imports: Vec<String>,
    pub symbols: Vec<Symbol>,
}
#[derive(Serialize, Debug)]
pub struct Source {
    pub path: String,
    pub start: u32,
    pub end: u32,
    pub line: usize,
}
#[derive(Serialize, Debug)]
pub struct Generic {
    pub name: String,
    pub constraints: Vec<String>,
}

fn generics(p: &Program, ids: &[usize]) -> Vec<Generic> {
    ids.iter()
        .map(|&id| {
            let g = &p.generics[id];
            let constraints = g
                .bounds
                .iter()
                .map(|b| match b {
                    Bound::Iface(i, args) => {
                        let name = &p.ifaces[*i].name;
                        if args.is_empty() {
                            name.clone()
                        } else {
                            format!("{name}<{}>", args.iter().map(|ty| p.display(ty)).collect::<Vec<_>>().join(", "))
                        }
                    }
                    Bound::Copy => "Copy".into(),
                    Bound::Eq => "Eq".into(),
                    Bound::Ord => "Ord".into(),
                    Bound::Hash => "Hash".into(),
                })
                .collect();
            Generic { name: g.name.clone(), constraints }
        })
        .collect()
}

#[derive(Serialize, Debug)]
pub struct Parameter {
    pub name: String,
    pub ty: String,
    pub inout: bool,
    pub receiver: bool,
    pub nullable: bool,
}
#[derive(Serialize, Debug)]
pub struct Symbol {
    pub id: String,
    pub module: String,
    pub kind: &'static str,
    pub owner: Option<String>,
    pub name: String,
    pub signature: String,
    pub fingerprint: String,
    pub doc: Option<String>,
    pub source: Option<Source>,
    pub parameters: Vec<Parameter>,
    pub generics: Vec<Generic>,
    pub nullable: Option<bool>,
    pub related: Vec<String>,
    pub result: Option<String>,
    pub throws: Option<String>,
    pub intrinsic: Option<String>,
    pub examples: Vec<Example>,
}

pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Serialize, Debug)]
pub struct Example {
    pub id: &'static str,
    pub source: &'static str,
    pub stdout: &'static str,
}

impl Symbol {
    fn new(module: &str, kind: &'static str, owner: Option<&str>, name: &str, signature: String) -> Self {
        let id = format!("{module}:{kind}:{}:{name}", owner.unwrap_or_default());
        Self {
            id,
            module: module.into(),
            kind,
            owner: owner.map(str::to_owned),
            name: name.into(),
            fingerprint: digest(signature.as_bytes()),
            signature,
            doc: None,
            source: None,
            parameters: vec![],
            generics: vec![],
            nullable: None,
            related: vec![],
            result: None,
            throws: None,
            intrinsic: None,
            examples: vec![],
        }
    }
}

fn text(src: &str, span: Span) -> String {
    // Field documentation belongs to the field, not the enclosing type's API fingerprint.
    src[span.start as usize..span.end as usize]
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(" ")
}

impl ModuleApi {
    fn extract(p: &Program, file: usize) -> Self {
        let SourceFile { path, src, module, .. } = &p.files[file];
        let functions: std::collections::HashMap<_, _> =
            module.items.iter().flat_map(functions).map(|f| (f.name.span.start, f)).collect();
        let mut symbols = vec![];
        let mut imports = vec![];
        let add = |kind, owner: &str, name: &Ident, span: Span, header: String| {
            let mut s = Symbol::new(path, kind, (!owner.is_empty()).then_some(owner), &name.name, header);
            s.source = Some(Source {
                path: format!("{path}.gl"),
                start: span.start,
                end: span.end,
                line: p.line_col(file, span.start).0,
            });
            if kind != "field" || src[..span.start as usize].rsplit('\n').next().unwrap().trim().is_empty() {
                s.doc = doc_comment(src, span.start as usize);
            }
            s
        };
        for item in &module.items {
            match item {
                Item::Import(i) => imports.push(i.path.clone()),
                Item::Type(t) if t.exported => {
                    let def = p.types.iter().find(|ty| ty.file == file && ty.name == t.name.name).unwrap();
                    let mut symbol = add("type", "", &t.name, t.span, text(src, t.span));
                    symbol.generics = generics(p, &def.generics);
                    symbols.push(symbol);
                    if let TypeKind::Object(fields) = &t.ty.kind {
                        for f in fields {
                            let span = f.name.span.to(f.ty.span);
                            let mut field = add("field", &t.name.name, &f.name, span, text(src, span));
                            if let TypeDefKind::Struct(fields) = &def.kind
                                && let Some((_, ty)) = fields.iter().find(|(name, _)| *name == f.name.name)
                            {
                                field.result = Some(p.display(ty));
                                field.nullable = Some(p.has_null(ty));
                            }
                            symbols.push(field);
                        }
                    }
                }
                Item::Interface(i) if i.exported => {
                    symbols.push(add("interface", "", &i.name, i.span, text(src, i.span)));
                    for m in &i.methods {
                        symbols.push(add("method", &i.name.name, &m.name, m.span, signature(src, m)))
                    }
                }
                Item::Const { exported: true, decl } => {
                    let c = p.consts.iter().find(|c| c.file == file && c.name == decl.name.name).unwrap();
                    symbols.push(add(
                        "constant",
                        "",
                        &decl.name,
                        decl.span,
                        format!("const {}: {}", c.name, p.display(&c.ty)),
                    ));
                }
                Item::Extern(e) if e.exported => {
                    for t in &e.types {
                        let mut symbol = add("type", "", &t.name, t.span, text(src, t.span));
                        if let Some(ty) = p.types.iter().find(|ty| ty.file == file && ty.name == t.name.name) {
                            symbol.generics = generics(p, &ty.generics);
                        }
                        symbols.push(symbol)
                    }
                }
                _ => {}
            }
        }
        for f in p.fns.iter().filter(|f| f.file == file) {
            let (kind, owner) = if let Some(i) = f.impl_id {
                let target = &p.impls[i].target;
                if matches!(target,Ty::Adt(id,_) if !p.types[*id].exported) {
                    continue;
                }
                ("method", p.display(target))
            } else if f.exported {
                ("function", String::new())
            } else {
                continue;
            };
            let throws = f.throws.as_ref().map(|ty| p.display(ty));
            let syntax = functions[&f.name_span.start];
            let mut s = add(kind, &owner, &syntax.name, f.span, signature(src, syntax));
            s.parameters = f
                .params
                .iter()
                .enumerate()
                .map(|(i, a)| Parameter {
                    name: a.name.clone(),
                    ty: p.display(&a.ty),
                    inout: a.mode == ParamMode::Inout,
                    receiver: i == 0 && f.has_self,
                    nullable: p.has_null(&a.ty),
                })
                .collect();
            match (path.as_str(), f.name.as_str()) {
                ("std/codec", "validate" | "codec") => s.examples.push(Example {
                    id: "validation",
                    source: include_str!("../../../../docs/reference/validation.gl"),
                    stdout: "schema.invalid [\"lines\",2,\"count\"]\n",
                }),
                ("std/io", "readFile" | "writeFile" | "print") => s.examples.push(Example {
                    id: "files",
                    source: include_str!("../../../../docs/reference/files.gl"),
                    stdout: "Hello\n",
                }),
                ("std/bytes", "fromByte" | "toBytes") | ("std/utf8", "encode" | "decodeAt") => {
                    s.examples.push(Example {
                        id: "scalars",
                        source: include_str!("../../../../docs/reference/scalars.gl"),
                        stdout: "2\n",
                    })
                }
                _ => {}
            }
            s.generics = generics(p, &f.generics);
            s.nullable = Some(p.has_null(&f.ret));
            s.result = Some(p.display(&f.ret));
            s.throws = throws;
            if let FnKind::Intrinsic(key) = &f.kind {
                s.intrinsic = Some(key.clone())
            }
            symbols.push(s);
        }
        // `member_of` and `index` in bodies.rs resolve these directly, without
        // declarations. A null source distinguishes them from written members.
        let builtins: &[(&str, &str, &str, &str, &str)] = match path.as_str() {
            "std/prelude" => &[
                ("T[]", "length", "length: int", "int", "Number of elements, not bytes."),
                ("T[N]", "length", "length: int", "int", "Fixed element count of an inline array."),
                ("string", "length", "length: int", "int", "Number of bytes, not Unicode scalar values."),
            ],
            "std/pool" => &[(
                "Pool<T>",
                "index",
                "[handle: Handle<T>]: T",
                "T",
                "Index by a live handle. A stale handle stops the program; use get for a nullable lookup.",
            )],
            _ => &[],
        };
        for &(owner, name, signature, result, doc) in builtins {
            let mut symbol = Symbol::new(path, "builtin", Some(owner), name, signature.to_owned());
            symbol.result = Some(result.to_owned());
            symbol.doc = Some(doc.to_owned());
            symbols.push(symbol);
        }
        symbols.sort_by(|a, b| a.id.cmp(&b.id));
        // Link members to their declaring type, and types back to their members.
        let owners: std::collections::BTreeMap<_, _> = symbols
            .iter()
            .enumerate()
            .filter(|(_, s)| matches!(s.kind, "type" | "interface"))
            .map(|(i, s)| (s.name.clone(), i))
            .collect();
        for i in 0..symbols.len() {
            if let Some(name) = symbols[i].owner.as_deref().and_then(|n| n.split('<').next())
                && let Some(&ty) = owners.get(name)
            {
                let (member_id, type_id) = (symbols[i].id.clone(), symbols[ty].id.clone());
                symbols[i].related.push(type_id);
                symbols[ty].related.push(member_id);
            }
        }
        imports.sort();
        imports.dedup();
        Self { path: path.clone(), imports, symbols }
    }
}

fn functions(item: &Item) -> Vec<&Function> {
    match item {
        Item::Function(f) => vec![f],
        Item::Impl(i) => i.methods.iter().collect(),
        Item::Extern(e) => e.functions.iter().chain(e.impls.iter().flat_map(|i| &i.methods)).collect(),
        _ => vec![],
    }
}

pub fn compiler_version() -> Result<String, String> {
    let project: crate::project::Project =
        toml::from_str(include_str!("../../../../tools/glc/gale.toml")).map_err(|e| e.to_string())?;
    Ok(project.package.version)
}

pub fn standard() -> Result<Snapshot, String> {
    // Load each module once, without importing any possibly conflicting names.
    let source = STD.iter().map(|(path, _)| format!("import {{}} from \"{path}\"\n")).collect::<String>();
    let p = crate::check_object(std::path::Path::new("catalog.gl"), &|_| Some(source.clone()), false);
    if let Some(d) = p.diagnostics.first() {
        return Err(format!("{}: {}", p.files[d.file].path, d.diag.message));
    }
    // Derivation can add private, compiler-generated SourceFiles marked is_std.
    // Only registry imports are independently addressable by users.
    let mut modules: Vec<_> = STD
        .iter()
        .map(|(path, _)| {
            let file = p
                .files
                .iter()
                .position(|f| f.path == *path)
                .ok_or_else(|| format!("missing registered module {path}"))?;
            Ok::<_, String>(ModuleApi::extract(&p, file))
        })
        .collect::<Result<_, _>>()?;
    let path = "std/package";
    let symbols = crate::resolve::PACKAGE_NAMES
        .iter()
        .map(|name| {
            let mut s = Symbol::new(path, "constant", None, name, format!("const {name}: string"));
            s.doc = Some("Resolved from the importing package's gale.toml at compile time.".into());
            s
        })
        .collect();
    modules.push(ModuleApi { path: path.into(), imports: vec![], symbols });
    modules.sort_by(|a, b| a.path.cmp(&b.path));
    for m in &modules {
        for pair in m.symbols.windows(2) {
            if pair[0].id == pair[1].id {
                return Err(format!("duplicate identity {}", pair[0].id));
            }
        }
    }
    let mut snapshot = Snapshot {
        compiler_version: compiler_version()?,
        revision: option_env!("GALE_REVISION"),
        target: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
        snapshot_id: String::new(),
        modules,
    };
    snapshot.snapshot_id = digest(&serde_json::to_vec(&snapshot).unwrap());
    Ok(snapshot)
}

#[test]
fn catalog() {
    let s = standard().unwrap();
    assert_eq!(s.modules.len(), STD.len() + 1);
}
