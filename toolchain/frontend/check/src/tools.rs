//! Local read-only tool API. No project loader, shell or network access.
use crate::reference::{Snapshot, Symbol, digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize, Serialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Params {
    pub code: Option<String>,
    pub module: Option<String>,
    pub name: Option<String>,
    pub query: Option<String>,
    pub target: Option<String>,
    pub compiler_version: Option<String>,
    pub snapshot_id: Option<String>,
    pub limit: Option<usize>,
    pub cursor: Option<String>,
}
#[derive(Deserialize, Serialize)]
#[serde(tag = "operation", content = "params")]
pub enum Request {
    #[serde(rename = "capabilities")]
    Capabilities(Params),
    #[serde(rename = "modules.list")]
    Modules(Params),
    #[serde(rename = "symbols.get")]
    Get(Params),
    #[serde(rename = "symbols.search")]
    Search(Params),
    #[serde(rename = "diagnostics.explain")]
    Explain(Params),
    #[serde(rename = "docs.check")]
    Check(Params),
    #[serde(rename = "docs.snapshot")]
    Snapshot(Params),
}
#[derive(Serialize)]
#[serde(untagged)]
pub enum ResultData<'a> {
    Capabilities { operations: Vec<Value> },
    Modules { items: Vec<ModuleSummary<'a>>, cursor: Option<String> },
    Symbols { items: Vec<&'a Symbol>, cursor: Option<String> },
    Check { modules: usize, symbols: usize, undocumented: Vec<&'a str> },
    Explanation { code: &'static str, category: &'static str, message: &'static str, suggestion: &'static str },
    Snapshot(&'a Snapshot),
}
#[derive(Serialize)]
pub struct ModuleSummary<'a> {
    path: &'a str,
    imports: &'a [String],
    symbols: usize,
}
#[derive(Serialize, Debug)]
pub struct Failure {
    pub code: &'static str,
    pub message: &'static str,
    pub details: Value,
}
fn error(code: &'static str, message: &'static str) -> Failure {
    Failure { code, message, details: json!({}) }
}

fn page<T>(all: Vec<T>, p: &Params, snapshot: &Snapshot, operation: &str) -> Result<(Vec<T>, Option<String>), Failure> {
    let limit = p.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(error("invalid_params", "limit must be 1 through 200"));
    }
    let key = serde_json::to_string(&(&snapshot.snapshot_id, operation, &p.module, &p.name, &p.query)).unwrap();
    let cursor = |n: usize| format!("{n:x}.{}", digest(format!("{key}:{n}").as_bytes()));
    let start = match &p.cursor {
        None => 0,
        Some(c) => c
            .split_once('.')
            .and_then(|(n, _)| usize::from_str_radix(n, 16).ok())
            .filter(|&n| n < all.len() && cursor(n) == *c)
            .ok_or_else(|| error("stale_cursor", "cursor does not match this snapshot and query"))?,
    };
    let next = (start + limit < all.len()).then(|| cursor(start + limit));
    Ok((all.into_iter().skip(start).take(limit).collect(), next))
}

pub const COMPILER_ERROR: &str = "gale.compiler.error";

// Only explain documented codes. Never guess an application's private meaning
// from a prefix, a diagnostic string or the contents of a rejected value.
const EXPLANATIONS: &[(&str, &str, &str, &str)] = &[
    (
        COMPILER_ERROR,
        "compiler",
        "The source failed a compiler check.",
        "Inspect the primary source range and any attached help. Recheck after editing.",
    ),
    (
        "schema.invalid",
        "validation",
        "A value did not satisfy its schema or refinement.",
        "Inspect the ordered issue path and expected type.",
    ),
    (
        "schema.malformed",
        "validation",
        "The input is not a valid JSON document.",
        "Check quoting, delimiters and the end of the document.",
    ),
    (
        "schema.range",
        "validation",
        "A number cannot be represented at this boundary.",
        "Check the destination's numeric bounds and JavaScript safe-integer range.",
    ),
    ("schema.missing", "validation", "A required field is absent.", "Include the field even if its type accepts null."),
    (
        "schema.null",
        "validation",
        "The supplied null is not allowed here.",
        "Supply a non-null value or review the contract's nullability.",
    ),
    (
        "schema.unknown",
        "validation",
        "An unexpected or duplicate field was supplied.",
        "Compare the object's keys with the declared fields.",
    ),
    (
        "schema.limit",
        "validation",
        "Validation exceeded an input or traversal limit.",
        "Reduce nesting, collection size or payload length.",
    ),
    (
        "schema.unsupported",
        "validation",
        "The schema cannot be represented by this validator.",
        "Check the dialect, supported keywords and local references.",
    ),
];
const OPERATIONS: [(&str, &str); 7] = [
    ("diagnostics.explain", "explanation"),
    ("capabilities", "operations"),
    ("modules.list", "modulePage"),
    ("symbols.get", "symbolPage"),
    ("symbols.search", "symbolPage"),
    ("docs.check", "report"),
    ("docs.snapshot", "snapshot"),
];

// JSON Schema 2020-12. Responses remain open to additive fields.
pub fn object(properties: Value) -> Value {
    let keys = properties.as_object().unwrap().keys().collect::<Vec<_>>();
    json!({"type":"object","required":keys,"properties":properties})
}
pub fn array(items: Value) -> Value {
    json!({"type":"array","items":items})
}
pub fn envelope(result: Value) -> Value {
    let text = json!({"type":"string"});
    let failure = object(json!({"code":text,"message":text,"details":{"type":"object"}}));
    json!({"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","required":["id","apiVersion"],
        "properties":{"id":{"type":["string","null"]},"apiVersion":{"type":["integer","null"]},"compilerVersion":text,"snapshotId":text,"target":text,"result":result,"error":failure},
        "oneOf":[{"required":["result"]},{"required":["error"]}]})
}
fn schema(result: &str) -> Value {
    let text = json!({"type":"string"});
    let optional = json!({"type":["string","null"]});
    let count = json!({"type":"integer","minimum":0});
    let parameter = object(
        json!({"name":text,"ty":text,"nullable":{"type":"boolean"},"inout":{"type":"boolean"},"receiver":{"type":"boolean"}}),
    );
    let source = object(json!({"path":text,"start":count,"end":count,"line":count}));
    let symbol = object(
        json!({"id":text,"module":text,"name":text,"kind":text,"owner":optional,"signature":text,"fingerprint":text,"doc":optional,"source":{"anyOf":[source,{"type":"null"}]},
        "parameters":array(parameter),"generics":array(object(json!({"name":text,"constraints":array(text.clone())}))),"nullable":{"type":["boolean","null"]},"related":array(text.clone()),"result":optional,"throws":optional,"intrinsic":optional,
        "examples":array(object(json!({"id":text,"source":text,"stdout":text})))}),
    );
    let module = |symbols: Value| object(json!({"path":text,"imports":array(text.clone()),"symbols":symbols}));
    let page = |items: Value| object(json!({"items":array(items),"cursor":optional}));
    envelope(match result {
        "snapshot" => object(
            json!({"compilerVersion":text,"revision":optional,"target":text,"snapshotId":text,"builtins":module(array(symbol.clone())),"packages":array(module(array(symbol.clone()))),"modules":array(module(array(symbol)))}),
        ),
        "modulePage" => page(module(count)),
        "symbolPage" => page(symbol),
        "report" => object(json!({"modules":count,"symbols":count,"undocumented":array(text.clone())})),
        "explanation" => object(json!({"code":text,"category":text,"message":text,"suggestion":text})),
        "operations" => object(
            json!({"operations":array(object(json!({"operation":text,"risk":text,"params":{"type":"object"},"result":text,"response":{"type":"object"}})))}),
        ),
        _ => unreachable!(),
    })
}

fn capabilities() -> Vec<Value> {
    OPERATIONS.iter().map(|&(operation,result)| {
        let mut properties = json!({
            "target":{"type":"string"}, "compilerVersion":{"type":"string"}, "snapshotId":{"type":"string"}
        });
        if matches!(operation,"symbols.search"|"modules.list"|"symbols.get"|"docs.check") {
            properties["module"]=json!({"type":"string"});
        }
        if operation.starts_with("symbols.") { properties["name"]=json!({"type":"string"}); }
        if matches!(operation,"symbols.search"|"modules.list") {
            properties["cursor"]=json!({"type":"string"});
            properties["limit"]=json!({"type":"integer","minimum":1,"maximum":200});
            properties["query"]=json!({"type":"string"});
        }
        let required=match operation {
            "symbols.get"=>vec!["name"],
            "diagnostics.explain"=>{properties["code"]=json!({"type":"string"});vec!["code"]},
            _=>vec![],
        };
        json!({"operation":operation,"risk":"read","response":schema(result),"errors":["invalid_request","invalid_params","invalid_snapshot","version_mismatch","unsupported_target","not_found","ambiguous","stale_cursor"],"params":{"type":"object","properties":properties,"required":required},"result":result})
    }).collect()
}

// Bound spelling suggestions independently of the request byte limit.
fn distance(query: &str, name: &str) -> Option<usize> {
    if !(3..=96).contains(&query.len()) || query.len().abs_diff(name.len()) > 2 || !query.is_ascii() || !name.is_ascii()
    {
        return None;
    }
    let mut row: Vec<_> = (0..=name.len()).collect();
    for (i, a) in query.bytes().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, b) in name.bytes().enumerate() {
            let next = (row[j] + 1).min(row[j + 1] + 1).min(diagonal + usize::from(!a.eq_ignore_ascii_case(&b)));
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    let d = row[name.len()];
    (d <= if query.len() < 6 { 1 } else { 2 }).then_some(d)
}

impl Snapshot {
    pub fn execute(&self, r: Request) -> Result<ResultData<'_>, Failure> {
        use Request::*;
        let p = match &r {
            Explain(p) | Capabilities(p) | Modules(p) | Get(p) | Search(p) | Check(p) | Snapshot(p) => p,
        };
        if p.target.as_ref().is_some_and(|v| v != &self.target) {
            return Err(error("unsupported_target", "target is not installed"));
        }
        if p.compiler_version.as_ref().is_some_and(|v| v != &self.compiler_version)
            || p.snapshot_id.as_ref().is_some_and(|v| v != &self.snapshot_id)
        {
            return Err(error("version_mismatch", "requested compiler or snapshot is not installed"));
        }
        let modules = self.modules.iter().filter(|m| p.module.as_ref().is_none_or(|path| path == &m.path));
        let extras = std::iter::once(&self.builtins)
            .chain(&self.packages)
            .filter(|m| p.module.as_ref().is_none_or(|path| path == &m.path));
        if p.module.is_some() && modules.clone().next().is_none() && extras.clone().next().is_none() {
            let name = p.module.as_deref().unwrap_or_default();
            let candidates: Vec<_> =
                self.modules.iter().filter(|m| distance(name, &m.path).is_some()).take(8).map(|m| &m.path).collect();
            return Err(Failure {
                code: "not_found",
                message: "no matching public module",
                details: json!({"candidates":candidates}),
            });
        }
        let symbols = modules.clone().chain(extras).flat_map(|m| &m.symbols);
        let query = p.query.as_deref().unwrap_or("").to_lowercase();
        match r {
            Explain(_) => {
                let wanted = p
                    .code
                    .as_deref()
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| error("invalid_params", "code is required"))?;
                let &(code, category, message, suggestion) = EXPLANATIONS
                    .iter()
                    .find(|row| row.0 == wanted)
                    .ok_or_else(|| error("not_found", "unknown diagnostic code"))?;
                Ok(ResultData::Explanation { code, category, message, suggestion })
            }
            Capabilities(_) => Ok(ResultData::Capabilities { operations: capabilities() }),
            Snapshot(_) => Ok(ResultData::Snapshot(self)),
            Check(_) => {
                let undocumented = symbols.clone().filter(|s| s.doc.is_none()).map(|s| s.id.as_str()).collect();
                Ok(ResultData::Check { modules: modules.count(), symbols: symbols.count(), undocumented })
            }
            Modules(_) => {
                let all = modules
                    .filter(|m| m.path.to_lowercase().contains(&query))
                    .map(|m| ModuleSummary { path: &m.path, imports: &m.imports, symbols: m.symbols.len() })
                    .collect();
                let (items, cursor) = page(all, p, self, "modules.list")?;
                Ok(ResultData::Modules { items, cursor })
            }
            Get(_) | Search(_) => {
                let exact = matches!(r, Get(_));
                if exact && p.name.as_deref().is_none_or(str::is_empty) {
                    return Err(error("invalid_params", "name is required"));
                }
                let mut all: Vec<_> = symbols
                    .clone()
                    .filter(|s| {
                        if let Some(name) = &p.name
                            && name != &s.name
                            && name != &s.id
                        {
                            return false;
                        }
                        if exact || query.is_empty() {
                            return true;
                        }
                        let haystack =
                            format!("{} {} {}", s.id, s.signature, s.doc.as_deref().unwrap_or("")).to_lowercase();
                        query.split_whitespace().all(|word| haystack.contains(word))
                    })
                    .collect();
                if all.is_empty() && (exact || p.name.is_none()) {
                    let term = if exact { p.name.as_deref().unwrap() } else { &query };
                    let mut near: Vec<_> = symbols.filter_map(|s| distance(term, &s.name).map(|d| (d, s))).collect();
                    near.sort_by_key(|(d, _)| *d);
                    if exact {
                        let candidates: Vec<_> = near.iter().take(8).map(|(_, s)| &s.id).collect();
                        return Err(Failure {
                            code: "not_found",
                            message: "no matching public symbol",
                            details: json!({"candidates":candidates}),
                        });
                    }
                    all = near.into_iter().map(|(_, s)| s).collect();
                }
                if exact && all.len() > 1 {
                    return Err(Failure {
                        code: "ambiguous",
                        message: "select a canonical ID",
                        details: json!({"candidates":all.iter().take(200).map(|s|&s.id).collect::<Vec<_>>()}),
                    });
                }
                if !query.is_empty() {
                    all.sort_by_key(|s| s.name.to_lowercase() != query)
                }
                let (items, cursor) = page(all, p, self, if exact { "symbols.get" } else { "symbols.search" })?;
                Ok(ResultData::Symbols { items, cursor })
            }
        }
    }

    pub fn respond(&self, input: Value) -> Value {
        let mut response = json!({"apiVersion":input["apiVersion"],"id":input["id"],"compilerVersion":self.compiler_version,"snapshotId":self.snapshot_id,"target":self.target,"revision":self.revision});
        let result = (|| {
            if !input.is_object() || !input["apiVersion"].is_u64() {
                return Err(error("invalid_request", "expected an object with an integer apiVersion"));
            }
            if input["apiVersion"] != 1 {
                return Err(error("version_mismatch", "supported apiVersion is 1"));
            }
            if !input["id"].is_string() {
                return Err(error("invalid_request", "id must be a string"));
            }
            let operation =
                input["operation"].as_str().ok_or_else(|| error("invalid_request", "operation is required"))?;
            if !OPERATIONS.iter().any(|(name, _)| *name == operation) {
                return Err(error("unsupported", "unsupported operation"));
            }
            let params = input.get("params").cloned().unwrap_or_else(|| json!({}));
            let request = serde_json::from_value(json!({"operation":operation,"params":params}))
                .map_err(|_| error("invalid_params", "invalid parameter types"))?;
            self.execute(request)
        })();
        match result {
            Ok(data) => response["result"] = json!(data),
            Err(e) => response["error"] = json!(e),
        }
        response
    }
}

/// Compiler diagnostics are not runtime faults. Do not infer edits from prose.
pub fn diagnostics(program: &crate::Program) -> Value {
    let items: Vec<_> = program
        .diagnostics
        .iter()
        .map(|d| {
            let source = &program.files[d.file];
            let related:Vec<_>=d.diag.related.iter().map(|span|json!({"path":source.path,"start":span.start,"end":span.end})).collect();
            let edits:Vec<_>=d.diag.replacement.iter().map(|text|json!({"path":source.path,"start":d.diag.span.start,"end":d.diag.span.end,"text":text})).collect();
            json!({"code":COMPILER_ERROR,"severity":"error","message":d.diag.message,"help":d.diag.help,
            "source":{"path":source.path,"start":d.diag.span.start,"end":d.diag.span.end},"related":related,"edits":edits})
        })
        .collect();
    json!({"apiVersion":1,"id":"check","result":{"diagnostics":items}})
}
