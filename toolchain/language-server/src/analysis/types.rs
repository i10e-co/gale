//! Light type helpers for the editor.
//!
//! Queries on incomplete source work from declared types, even when a
//! document does not yet type-check. Unknown results are `None`.

use syntax::ast::*;
use syntax::token::Span;

pub fn named(name: &str) -> TypeExpr {
    TypeExpr {
        kind: TypeKind::Named { name: Ident { name: name.into(), span: Span::default() }, args: Vec::new() },
        span: Span::default(),
    }
}

pub fn array_of(element: TypeExpr) -> TypeExpr {
    TypeExpr { kind: TypeKind::Array(Box::new(element)), span: Span::default() }
}

pub fn type_to_string(t: &TypeExpr) -> String {
    match &t.kind {
        TypeKind::Named { name, args } if args.is_empty() => name.name.clone(),
        TypeKind::Named { name, args } if name.name == "Inline" && args.len() == 2 => {
            format!("{}[{}]", type_to_string(&args[0]), type_to_string(&args[1]).trim_matches('"'))
        }
        TypeKind::Named { name, args } => {
            let args: Vec<String> = args.iter().map(type_to_string).collect();
            format!("{}<{}>", name.name, args.join(", "))
        }
        TypeKind::Array(inner) => match inner.kind {
            TypeKind::Union(_) => format!("({})[]", type_to_string(inner)),
            _ => format!("{}[]", type_to_string(inner)),
        },
        TypeKind::Union(alts) => alts.iter().map(type_to_string).collect::<Vec<_>>().join(" | "),
        TypeKind::Object(fields) if fields.is_empty() => "{}".into(),
        TypeKind::Object(fields) => {
            let fields: Vec<String> =
                fields.iter().map(|f| format!("{}: {}", f.name.name, type_to_string(&f.ty))).collect();
            format!("{{ {} }}", fields.join(", "))
        }
        TypeKind::StrLit(s) => format!("{s:?}"),
        TypeKind::Null => "null".into(),
        TypeKind::Pointer(inner) => format!("*{}", type_to_string(inner)),
        TypeKind::Function { params, ret } => {
            let params: Vec<String> = params
                .iter()
                .map(|p| {
                    let mode = if p.mode == syntax::ast::ParamMode::Inout { "inout " } else { "" };
                    match &p.name {
                        Some(n) => format!("{mode}{}: {}", n.name, type_to_string(&p.ty)),
                        None => format!("{mode}{}", type_to_string(&p.ty)),
                    }
                })
                .collect();
            format!("({}) => {}", params.join(", "), type_to_string(ret))
        }
    }
}

/// `User | null` becomes `User`.
pub fn strip_null(t: &TypeExpr) -> TypeExpr {
    let TypeKind::Union(alts) = &t.kind else { return t.clone() };
    let mut rest: Vec<TypeExpr> = alts.iter().filter(|a| !matches!(a.kind, TypeKind::Null)).cloned().collect();
    if rest.len() == 1 {
        return rest.remove(0);
    }
    TypeExpr { kind: TypeKind::Union(rest), span: t.span }
}

/// The element type of an array, for `for (const x of xs)` and `xs[i]`.
pub fn element_type(module: &Module, t: &TypeExpr) -> Option<TypeExpr> {
    match resolve_alias(module, &strip_null(t)).kind {
        TypeKind::Array(inner) => Some(*inner),
        TypeKind::Named { name, args } if name.name == "Inline" => args.into_iter().next(),
        _ => None,
    }
}

/// Replaces a name such as `Json` with the type it stands for.
/// Generic types are left as they are.
pub fn resolve_alias(module: &Module, t: &TypeExpr) -> TypeExpr {
    let mut current = t.clone();
    for _ in 0..8 {
        let TypeKind::Named { name, args } = &current.kind else { break };
        if !args.is_empty() {
            break;
        }
        let decl = module.items.iter().find_map(|item| match item {
            Item::Type(d) if d.name.name == name.name && d.generics.is_empty() => Some(d),
            _ => None,
        });
        match decl {
            Some(d) => current = d.ty.clone(),
            None => break,
        }
    }
    current
}

pub fn type_name(t: &TypeExpr) -> Option<&str> {
    match &t.kind {
        TypeKind::Named { name, .. } => Some(&name.name),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberKind {
    Field,
    Method,
}

#[derive(Debug, Clone)]
pub struct Member {
    pub name: String,
    pub kind: MemberKind,
    /// The field type, or the return type of a method.
    pub ty: Option<TypeExpr>,
    pub detail: String,
    pub name_span: Option<Span>,
    pub doc: Option<String>,
}

/// Fields and methods that can follow `value.` for a value of type `ty`.
pub fn members_of(module: &Module, src: &str, ty: &TypeExpr) -> Vec<Member> {
    let mut out = Vec::new();
    collect_members(module, src, &strip_null(ty), &mut out, 0);
    let mut seen = std::collections::HashSet::new();
    out.retain(|m| seen.insert(m.name.clone()));
    out
}

fn collect_members(module: &Module, src: &str, ty: &TypeExpr, out: &mut Vec<Member>, depth: u32) {
    if depth > 8 {
        return;
    }
    match &ty.kind {
        TypeKind::Union(alts) => {
            for alt in alts {
                collect_members(module, src, alt, out, depth + 1);
            }
        }
        TypeKind::Object(fields) => {
            for f in fields {
                out.push(Member {
                    name: f.name.name.clone(),
                    kind: MemberKind::Field,
                    ty: Some(f.ty.clone()),
                    detail: format!("(field) {}: {}", f.name.name, type_to_string(&f.ty)),
                    name_span: Some(f.name.span),
                    doc: doc_comment(src, f.name.span.start as usize),
                });
            }
        }
        TypeKind::Array(element) => out.extend(array_members(element)),
        TypeKind::Named { name, .. } => {
            if name.name == "string" || name.name == "Inline" {
                out.push(builtin_field("length", named("int")));
            }
            for item in &module.items {
                match item {
                    Item::Type(d) if d.name.name == name.name => {
                        collect_members(module, src, &d.ty, out, depth + 1);
                    }
                    Item::Impl(imp) if type_name(&imp.target) == Some(name.name.as_str()) => {
                        for m in imp.methods.iter().filter(|m| m.params.first().is_some_and(|p| p.is_self)) {
                            out.push(Member {
                                name: m.name.name.clone(),
                                kind: MemberKind::Method,
                                ty: m.ret.clone(),
                                detail: signature(src, m),
                                name_span: Some(m.name.span),
                                doc: doc_comment(src, m.span.start as usize),
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn builtin_field(name: &str, ty: TypeExpr) -> Member {
    Member {
        name: name.into(),
        kind: MemberKind::Field,
        detail: format!("(builtin) {name}: {}", type_to_string(&ty)),
        ty: Some(ty),
        name_span: None,
        doc: None,
    }
}

fn array_members(element: &TypeExpr) -> Vec<Member> {
    let el = type_to_string(element);
    let maybe = TypeExpr {
        kind: TypeKind::Union(vec![element.clone(), TypeExpr { kind: TypeKind::Null, span: Span::default() }]),
        span: Span::default(),
    };
    vec![
        builtin_field("length", named("int")),
        Member {
            name: "push".into(),
            kind: MemberKind::Method,
            ty: Some(named("void")),
            detail: format!("(builtin) push(item: {el}): void"),
            name_span: None,
            doc: Some("Adds an item to the end of the array.".into()),
        },
        Member {
            name: "pop".into(),
            kind: MemberKind::Method,
            ty: Some(maybe),
            detail: format!("(builtin) pop(): {el} | null"),
            name_span: None,
            doc: Some("Removes the last item and returns it, or `null` if the array is empty.".into()),
        },
    ]
}

/// The function header as written in the source, on one line:
/// `function scale(inout self, k: float): void`
pub fn signature(src: &str, f: &Function) -> String {
    let end = f.body.as_ref().map_or(f.span.end, |b| b.span.start) as usize;
    let text = src.get(f.span.start as usize..end).unwrap_or("");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Source text of a declaration, cut to 15 lines.
pub fn declaration_text(src: &str, span: Span) -> String {
    let text = src.get(span.start as usize..span.end as usize).unwrap_or("").trim();
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= 15 { text.to_string() } else { format!("{}\n  …", lines[..15].join("\n")) }
}

/// The `//` comment lines directly above the line that holds `offset`.
pub fn doc_comment(src: &str, offset: usize) -> Option<String> {
    let offset = offset.min(src.len());
    let mut end = src[..offset].rfind('\n').map_or(0, |i| i + 1);
    let mut lines = Vec::new();
    while end > 0 {
        let newline = end - 1;
        let start = src[..newline].rfind('\n').map_or(0, |i| i + 1);
        match src[start..newline].trim().strip_prefix("//") {
            Some(text) => {
                lines.push(text.trim().to_string());
                end = start;
            }
            None => break,
        }
    }
    if lines.is_empty() {
        return None;
    }
    lines.reverse();
    Some(lines.join("\n"))
}

pub const BUILTIN_TYPES: &[(&str, &str)] = &[
    ("int", "64-bit signed integer. The default integer type."),
    ("float", "64-bit floating-point number. The default float type."),
    ("bool", "`true` or `false`."),
    ("string", "UTF-8 text. Assignment gives you your own copy."),
    ("void", "No value. Used as the return type of a function that returns nothing."),
    ("i8", "8-bit signed integer."),
    ("i16", "16-bit signed integer."),
    ("i32", "32-bit signed integer."),
    ("i64", "64-bit signed integer. Same as `int`."),
    ("u8", "8-bit unsigned integer, often a byte."),
    ("u16", "16-bit unsigned integer."),
    ("u32", "32-bit unsigned integer."),
    ("u64", "64-bit unsigned integer."),
    ("usize", "Unsigned integer the size of a pointer. Used for sizes and indexes in `unsafe` code."),
    ("f32", "32-bit floating-point number."),
    ("f64", "64-bit floating-point number. Same as `float`."),
];

pub fn builtin_type_doc(name: &str) -> Option<&'static str> {
    BUILTIN_TYPES.iter().find(|(n, _)| *n == name).map(|(_, doc)| *doc)
}
