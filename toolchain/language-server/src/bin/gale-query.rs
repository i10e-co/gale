//! One compiler query, with source text, optional path overrides and byte
//! offsets. The caller owns the documents, position encoding and presentation.
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use language_server::analysis::{Analysis, OutlineItem};
use serde::Deserialize;
use serde_json::{Value, json};
use syntax::token::Span;

#[derive(Deserialize)]
struct Input {
    text: String,
    path: Option<PathBuf>,
    #[serde(default)]
    files: HashMap<PathBuf, String>,
    #[serde(default)]
    offset: u32,
}

fn diagnostics(input: Input) -> Vec<syntax::Diagnostic> {
    let Some(path) = input.path else {
        return syntax::parse(&input.text).1;
    };
    let mut files: HashMap<_, _> = input.files.into_iter().map(|(p, text)| (check::normalize(&p), text)).collect();
    files.insert(check::normalize(&path), input.text);
    let load = |p: &Path| files.get(&check::normalize(p)).cloned().or_else(|| fs::read_to_string(p).ok());
    check::check(&path, &load).diagnostics.into_iter().filter(|d| d.file == 0).map(|d| d.diag).collect()
}

fn span(s: Span) -> [u32; 2] {
    [s.start, s.end]
}

fn outline(item: OutlineItem) -> Value {
    json!({
        "name": item.name, "kind": format!("{:?}", item.kind), "detail": item.detail,
        "span": span(item.span), "name_span": span(item.name_span),
        "children": item.children.into_iter().map(outline).collect::<Vec<_>>()
    })
}

fn query(op: &str, input: Input) -> Result<Value, &'static str> {
    if op == "inspection" {
        if input.text.len() > 65536 {
            return Err("inspection request too large");
        }
        let request: Value = serde_json::from_str(&input.text).map_err(|_| "invalid request")?;
        if !matches!(request["operation"].as_str(), Some("diagnostics.explain" | "logs.query" | "logs.follow")) {
            return Err("unsupported inspection");
        }
        let snapshot = check::reference::standard().map_err(|_| "invalid snapshot")?;
        return Ok(gale_observations::observations::respond(&snapshot, request));
    }
    if op == "diagnostics" {
        return Ok(Value::Array(
            diagnostics(input)
                .into_iter()
                .map(|d| json!({"code":check::tools::COMPILER_ERROR,"span": span(d.span), "message": d.message, "help": d.help}))
                .collect(),
        ));
    }
    let at = input.offset;
    if !input.text.is_char_boundary(at as usize) {
        return Err("expected a UTF-8 byte offset within the source");
    }
    let analysis = Analysis::new(input.text);
    Ok(match op {
        "completions" => Value::Array(
            analysis
                .completions(at)
                .into_iter()
                .map(|c| {
                    json!({
                        "label": c.label, "kind": format!("{:?}", c.kind),
                        "detail": c.detail, "doc": c.doc
                    })
                })
                .collect(),
        ),
        "hover" => {
            analysis.hover(at).map_or(Value::Null, |h| json!({"span": span(h.span), "detail": h.detail, "doc": h.doc}))
        }
        "definition" => json!(analysis.definition(at).map(span)),
        "outline" => Value::Array(analysis.outline().into_iter().map(outline).collect()),
        _ => return Err("unknown analysis query"),
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [op, source, destination] = args.as_slice() else {
        return Err("usage: gale-query <diagnostics|completions|hover|definition|outline> INPUT OUTPUT".into());
    };
    let input = serde_json::from_slice(&fs::read(source)?)?;
    let result = query(op.to_str().ok_or("invalid query name")?, input)?;
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(destination)?;
    file.write_all(&serde_json::to_vec(&result)?)?;
    Ok(())
}
