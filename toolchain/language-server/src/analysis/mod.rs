//! Syntax and name resolution for compiler queries on incomplete source.
//! Called by gale-query; no dependency on a particular editor or protocol.
//!
//! Every function here takes byte offsets into the source text. The
//! language server converts editor positions to offsets.

pub mod scope;
pub mod types;

use syntax::ast::*;
use syntax::token::{Keyword, Punct, Span, TemplatePart, Token, TokenKind};
use syntax::{Diagnostic, lex, parse};

use scope::{Def, DefKind};
use types::*;

/// Placeholder that completion inserts at the cursor, so that half-typed
/// code such as `p.` still parses.
const HOLE: &str = "__gale_hole__";

const KEYWORDS: &[&str] = &[
    "as",
    "async",
    "await",
    "break",
    "catch",
    "const",
    "continue",
    "else",
    "export",
    "extern",
    "false",
    "for",
    "from",
    "function",
    "if",
    "impl",
    "import",
    "inout",
    "interface",
    "let",
    "match",
    "new",
    "null",
    "of",
    "return",
    "self",
    "throw",
    "throws",
    "true",
    "try",
    "type",
    "unsafe",
    "while",
];

/// Everything the editor needs to know about one file.
pub struct Analysis {
    pub src: String,
    pub module: Module,
    pub diagnostics: Vec<Diagnostic>,
    pub defs: Vec<Def>,
    tokens: Vec<Token>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionKind {
    Function,
    Method,
    Field,
    Variable,
    Constant,
    Type,
    Interface,
    Module,
    Keyword,
}

#[derive(Debug, Clone)]
pub struct CompletionItem {
    pub label: String,
    pub kind: CompletionKind,
    pub detail: Option<String>,
    pub doc: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HoverInfo {
    /// Code to show, for example `const n: int`.
    pub detail: String,
    /// Markdown text from the comment above the declaration.
    pub doc: Option<String>,
    /// The word under the cursor.
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutlineKind {
    Function,
    Method,
    Type,
    Field,
    Interface,
    Impl,
    Constant,
    Extern,
}

#[derive(Debug, Clone)]
pub struct OutlineItem {
    pub name: String,
    pub kind: OutlineKind,
    pub detail: Option<String>,
    pub span: Span,
    pub name_span: Span,
    pub children: Vec<OutlineItem>,
}

struct Resolved {
    detail: String,
    doc: Option<String>,
    target: Option<Span>,
    span: Span,
}

fn word_of(t: &Token) -> Option<&str> {
    match &t.kind {
        TokenKind::Ident(n) => Some(n),
        TokenKind::Kw(Keyword::SelfValue) => Some("self"),
        _ => None,
    }
}

fn is_dot(t: &Token) -> bool {
    matches!(t.kind, TokenKind::Punct(Punct::Dot | Punct::QuestionDot))
}

impl Analysis {
    pub fn new(src: impl Into<String>) -> Self {
        let src = src.into();
        let (module, diagnostics) = parse(&src);
        let defs = scope::collect(&src, &module);
        let (tokens, _) = lex(&src);
        Analysis { src, module, diagnostics, defs, tokens }
    }

    // ---------- Hover and go-to-definition ----------

    pub fn hover(&self, offset: u32) -> Option<HoverInfo> {
        let r = self.resolve(offset)?;
        Some(HoverInfo { detail: r.detail, doc: r.doc, span: r.span })
    }

    /// The span of the declaration name for the word at `offset`.
    pub fn definition(&self, offset: u32) -> Option<Span> {
        self.resolve(offset)?.target
    }

    /// Index of the name token at `offset`. A cursor just after a word
    /// still counts as on the word.
    fn word_token_at(&self, offset: u32) -> Option<usize> {
        let inside = self.tokens.iter().position(|t| t.span.start <= offset && offset < t.span.end);
        let touching = || self.tokens.iter().position(|t| t.span.end == offset);
        let i = inside.filter(|&i| word_of(&self.tokens[i]).is_some()).or_else(touching)?;
        word_of(&self.tokens[i]).map(|_| i)
    }

    fn namespace_at(&self, dot: usize) -> Option<&'static check::reference::ModuleApi> {
        let token = self.tokens.get(dot.checked_sub(1)?)?;
        let def = scope::lookup(&self.defs, word_of(token)?, token.span.start)?;
        if def.kind != DefKind::Import {
            return None;
        }
        self.module.items.iter().find_map(|item| {
            let Item::Import(imp) = item else { return None };
            if imp.namespace.as_ref()?.span != def.name_span {
                return None;
            }
            scope::module_api(&imp.path)
        })
    }

    fn resolve(&self, offset: u32) -> Option<Resolved> {
        let i = self.word_token_at(offset)?;
        let tok = &self.tokens[i];
        let name = word_of(tok)?;

        if i > 0 && is_dot(&self.tokens[i - 1]) {
            if let Some(module) = self.namespace_at(i - 1) {
                let symbol = module.symbols.iter().find(|s| s.owner.is_none() && s.name == name)?;
                return Some(Resolved {
                    detail: symbol.signature.clone(),
                    doc: symbol.doc.clone(),
                    target: None,
                    span: tok.span,
                });
            }
            let ty = self.receiver_type(i - 1)?;
            let m = members_of(&self.module, &self.src, &ty).into_iter().find(|m| m.name == name)?;
            return Some(Resolved { detail: m.detail, doc: m.doc, target: m.name_span, span: tok.span });
        }

        let def = self
            .defs
            .iter()
            .find(|d| d.name_span == tok.span)
            .or_else(|| scope::lookup(&self.defs, name, tok.span.start));
        if let Some(d) = def {
            return Some(Resolved {
                detail: d.detail.clone(),
                doc: d.doc.clone(),
                target: Some(d.name_span),
                span: tok.span,
            });
        }

        if let Some(m) = self.member_declaration_at(tok.span) {
            return Some(Resolved { detail: m.detail, doc: m.doc, target: m.name_span, span: tok.span });
        }

        let doc = builtin_type_doc(name)?;
        Some(Resolved { detail: format!("type {name}"), doc: Some(doc.into()), target: None, span: tok.span })
    }

    /// Hover on the name of a field or method where it is declared.
    fn member_declaration_at(&self, span: Span) -> Option<Member> {
        for item in &self.module.items {
            let ty = match item {
                Item::Type(d) => named(&d.name.name),
                Item::Impl(imp) => imp.target.clone(),
                _ => continue,
            };
            if let Some(m) = members_of(&self.module, &self.src, &ty).into_iter().find(|m| m.name_span == Some(span)) {
                return Some(m);
            }
        }
        None
    }

    /// The type of the value before the `.` at token index `dot`.
    /// Handles chains such as `a.b().c[0].`
    fn receiver_type(&self, dot: usize) -> Option<TypeExpr> {
        enum Step {
            Name(String, u32),
            Call,
            Index,
        }
        let mut steps = Vec::new();
        let mut j = dot.checked_sub(1)?;
        loop {
            let t = &self.tokens[j];
            match &t.kind {
                TokenKind::Punct(close @ (Punct::RParen | Punct::RBracket)) => {
                    let (open, step) = if *close == Punct::RParen {
                        (Punct::LParen, Step::Call)
                    } else {
                        (Punct::LBracket, Step::Index)
                    };
                    let mut depth = 0;
                    loop {
                        match self.tokens[j].kind {
                            TokenKind::Punct(p) if p == *close => depth += 1,
                            TokenKind::Punct(p) if p == open => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        j = j.checked_sub(1)?;
                    }
                    steps.push(step);
                    j = j.checked_sub(1)?;
                }
                _ => {
                    let name = word_of(t)?;
                    steps.push(Step::Name(name.to_string(), t.span.start));
                    if j >= 2 && is_dot(&self.tokens[j - 1]) {
                        j -= 2;
                    } else {
                        break;
                    }
                }
            }
        }
        steps.reverse();

        let mut steps = steps.into_iter();
        let Some(Step::Name(base, at)) = steps.next() else { return None };
        let mut ty = scope::lookup(&self.defs, &base, at)?.ty.clone()?;
        for step in steps {
            ty = match step {
                // A method's member type is already its return type.
                Step::Call => ty,
                Step::Index => element_type(&self.module, &ty)?,
                Step::Name(name, _) => {
                    members_of(&self.module, &self.src, &ty).into_iter().find(|m| m.name == name)?.ty?
                }
            };
        }
        Some(ty)
    }

    // ---------- Completion ----------

    pub fn completions(&self, offset: u32) -> Vec<CompletionItem> {
        if self.in_string_or_comment(offset) {
            return Vec::new();
        }

        // The token before the word that is being typed.
        let mut before = self.tokens.iter().rposition(|t| t.span.end <= offset && t.kind != TokenKind::Eof);
        if let Some(i) = before {
            let t = &self.tokens[i];
            let is_word = matches!(t.kind, TokenKind::Ident(_) | TokenKind::Kw(_));
            if is_word && t.span.end == offset {
                before = i.checked_sub(1);
            }
        }

        // Insert a placeholder at the cursor so half-typed code parses.
        let at = offset as usize;
        let patched = Analysis::new(format!("{}{HOLE}{}", &self.src[..at], &self.src[at..]));
        let base = if patched.diagnostics.len() <= self.diagnostics.len() { &patched } else { self };

        if let Some(i) = before.filter(|&i| is_dot(&self.tokens[i])) {
            if let Some(module) = base.namespace_at(i) {
                return module
                    .symbols
                    .iter()
                    .filter(|s| s.owner.is_none())
                    .map(|s| CompletionItem {
                        label: s.name.clone(),
                        kind: match s.kind {
                            "function" => CompletionKind::Function,
                            "constant" => CompletionKind::Constant,
                            "interface" => CompletionKind::Interface,
                            _ => CompletionKind::Type,
                        },
                        detail: Some(s.signature.clone()),
                        doc: s.doc.clone(),
                    })
                    .collect();
            }
            let Some(ty) = base.receiver_type(i) else { return Vec::new() };
            return members_of(&base.module, &base.src, &ty)
                .into_iter()
                .map(|m| CompletionItem {
                    label: m.name,
                    kind: if m.kind == MemberKind::Field { CompletionKind::Field } else { CompletionKind::Method },
                    detail: Some(m.detail),
                    doc: m.doc,
                })
                .collect();
        }

        let mut items = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for d in base.defs.iter().rev().filter(|d| d.visible_at(offset)) {
            if d.name.starts_with("__gale") || !seen.insert(d.name.clone()) {
                continue;
            }
            let kind = match d.kind {
                DefKind::Function => CompletionKind::Function,
                DefKind::Type => CompletionKind::Type,
                DefKind::Interface => CompletionKind::Interface,
                DefKind::Const => CompletionKind::Constant,
                DefKind::Import => CompletionKind::Module,
                DefKind::Variable | DefKind::Parameter => CompletionKind::Variable,
            };
            items.push(CompletionItem {
                label: d.name.clone(),
                kind,
                detail: Some(d.detail.clone()),
                doc: d.doc.clone(),
            });
        }
        for (name, doc) in BUILTIN_TYPES {
            if seen.insert(name.to_string()) {
                items.push(CompletionItem {
                    label: name.to_string(),
                    kind: CompletionKind::Type,
                    detail: Some(format!("type {name}")),
                    doc: Some(doc.to_string()),
                });
            }
        }
        for kw in KEYWORDS {
            items.push(CompletionItem {
                label: kw.to_string(),
                kind: CompletionKind::Keyword,
                detail: None,
                doc: None,
            });
        }
        items
    }

    fn in_string_or_comment(&self, offset: u32) -> bool {
        for t in &self.tokens {
            if !(t.span.start < offset && offset < t.span.end) {
                continue;
            }
            match &t.kind {
                TokenKind::Str(_) => return true,
                TokenKind::Template(parts) => {
                    let in_code = parts
                        .iter()
                        .any(|p| matches!(p, TemplatePart::Expr(s) if s.start <= offset && offset <= s.end));
                    return !in_code;
                }
                _ => {}
            }
        }
        // Comments are not tokens. Look at the text between the previous
        // token and the cursor.
        let gap_start = self
            .tokens
            .iter()
            .rev()
            .find(|t| t.span.end <= offset && t.kind != TokenKind::Eof)
            .map_or(0, |t| t.span.end as usize);
        let gap = &self.src[gap_start..offset as usize];
        let line = gap.rsplit('\n').next().unwrap_or("");
        line.contains("//") || gap.rfind("/*").is_some_and(|open| !gap[open..].contains("*/"))
    }

    // ---------- Outline ----------

    pub fn outline(&self) -> Vec<OutlineItem> {
        let src = self.src.as_str();
        let function = |f: &Function, kind| OutlineItem {
            name: f.name.name.clone(),
            kind,
            detail: Some(signature(src, f)),
            span: f.span,
            name_span: f.name.span,
            children: Vec::new(),
        };
        let mut out = Vec::new();
        for item in &self.module.items {
            match item {
                Item::Function(f) => out.push(function(f, OutlineKind::Function)),
                Item::Type(d) => {
                    let children = match &d.ty.kind {
                        TypeKind::Object(fields) => fields
                            .iter()
                            .map(|f| OutlineItem {
                                name: f.name.name.clone(),
                                kind: OutlineKind::Field,
                                detail: Some(type_to_string(&f.ty)),
                                span: f.name.span.to(f.ty.span),
                                name_span: f.name.span,
                                children: Vec::new(),
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    out.push(OutlineItem {
                        name: d.name.name.clone(),
                        kind: OutlineKind::Type,
                        detail: None,
                        span: d.span,
                        name_span: d.name.span,
                        children,
                    });
                }
                Item::Interface(i) => out.push(OutlineItem {
                    name: i.name.name.clone(),
                    kind: OutlineKind::Interface,
                    detail: None,
                    span: i.span,
                    name_span: i.name.span,
                    children: i.methods.iter().map(|m| function(m, OutlineKind::Method)).collect(),
                }),
                Item::Impl(imp) => out.push(OutlineItem {
                    name: format!("impl {}", type_to_string(&imp.target)),
                    kind: OutlineKind::Impl,
                    detail: None,
                    span: imp.span,
                    name_span: imp.target.span,
                    children: imp.methods.iter().map(|m| function(m, OutlineKind::Method)).collect(),
                }),
                Item::Const { decl, .. } => out.push(OutlineItem {
                    name: decl.name.name.clone(),
                    kind: OutlineKind::Constant,
                    detail: decl.ty.as_ref().map(type_to_string),
                    span: decl.span,
                    name_span: decl.name.span,
                    children: Vec::new(),
                }),
                Item::Extern(ext) => out.push(OutlineItem {
                    name: format!("extern {:?}", ext.abi),
                    kind: OutlineKind::Extern,
                    detail: None,
                    span: ext.span,
                    name_span: Span { start: ext.span.start, end: ext.span.start + 6 },
                    children: ext.functions.iter().map(|f| function(f, OutlineKind::Function)).collect(),
                }),
                Item::Import(_) => {}
            }
        }
        out
    }
}

#[cfg(test)]
mod tests;
