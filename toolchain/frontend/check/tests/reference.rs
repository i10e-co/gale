use check::{reference::standard, tools::Request};
use serde_json::{Value, json};

#[test]
fn contracts() {
    let snapshot = standard().unwrap();
    let cases: Vec<(Value, String)> =
        serde_json::from_str(include_str!("../../../../docs/reference/contracts.json")).unwrap();
    for (input, expected) in cases {
        let response = snapshot.respond(input.clone());
        for key in ["apiVersion", "id"] {
            assert_eq!(response[key], input[key]);
        }
        assert_ne!(response.get("result").is_some(), response.get("error").is_some());
        if let Some(error) = response.get("error") {
            assert_eq!(error["code"], expected)
        } else {
            let request: Request = serde_json::from_value(input).unwrap();
            assert_eq!(response["result"], json!(snapshot.execute(request).unwrap()));
            assert_eq!(response["result"]["items"][0]["id"], expected);
        }
    }
}

#[test]
fn pagination_is_bound_to_snapshot_and_query() {
    let snapshot = standard().unwrap();
    let mut request = json!({"apiVersion":1,"id":"page","operation":"modules.list","params":{"limit":1}});
    for m in &snapshot.modules {
        let page = snapshot.respond(request.clone());
        assert_eq!(page["result"]["items"][0]["path"], m.path);
        request["params"]["cursor"] = page["result"]["cursor"].clone();
        if !request["params"]["cursor"].is_null() {
            let mut changed = request.clone();
            changed["params"]["query"] = json!("std");
            assert_eq!(snapshot.respond(changed)["error"]["code"], "stale_cursor");
        }
    }
    assert!(request["params"]["cursor"].is_null());
}

// Enumerate syntax independently of the checked program. In particular, the
// TypeScript client template in rpcDocs contains lines starting with `export`.
#[test]
fn all_exports_are_indexed() {
    use std::collections::BTreeSet;
    use syntax::ast::{Item, TypeKind};
    let snapshot = standard().unwrap();
    for &(path, src) in check::STD {
        let public = check::public_module(path).unwrap_or("builtins");
        let module = snapshot.modules.iter().chain([&snapshot.builtins]).find(|m| m.path == public).unwrap();
        let symbols =
            || module.symbols.iter().filter(|s| s.source.as_ref().is_some_and(|src| src.path == format!("{path}.gl")));
        let mut exports = BTreeSet::new();
        let (ast, errors) = syntax::parse(src);
        assert!(errors.is_empty());
        let mut members = Vec::new();
        let methods = |imp: &syntax::ast::Impl| imp.methods.iter().map(|m| m.name.span.start).collect::<Vec<_>>();
        for item in ast.items {
            match item {
                Item::Const { exported: true, decl } => {
                    exports.insert(decl.name.name);
                }
                Item::Function(f) if f.exported => {
                    exports.insert(f.name.name);
                }
                Item::Interface(i) if i.exported => {
                    members.extend(i.methods.iter().map(|m| m.name.span.start));
                    exports.insert(i.name.name);
                }
                Item::Type(t) if t.exported => {
                    if let TypeKind::Object(fields) = t.ty.kind {
                        members.extend(fields.iter().map(|f| f.name.span.start));
                    }
                    exports.insert(t.name.name);
                }
                Item::Impl(i) => members.extend(methods(&i)),
                Item::Extern(e) if e.exported => {
                    members.extend(e.impls.iter().flat_map(methods));
                    exports.extend(e.types.into_iter().map(|t| t.name.name));
                    exports.extend(e.functions.into_iter().map(|f| f.name.name));
                }
                _ => {}
            }
        }
        for offset in &members {
            assert!(
                symbols().any(|s| s.owner.is_some()
                    && s.source.as_ref().is_some_and(|range| range.start <= *offset && *offset < range.end)),
                "{path} at {offset}"
            );
        }
        assert_eq!(members.len(), symbols().filter(|s| s.owner.is_some() && s.source.is_some()).count(), "{path}");
        assert_eq!(exports, symbols().filter(|s| s.owner.is_none()).map(|s| s.name.clone()).collect(), "{path}");
    }
}

#[test]
fn comments_and_type_metadata() {
    use check::reference::doc_comment;
    let fixture = "const x = 1 // trailing\n/// Summary\n/** More\n * detail */\n";
    assert_eq!(doc_comment(fixture, fixture.len()).as_deref(), Some("Summary\nMore\ndetail"));
    assert_eq!(doc_comment(&format!("{fixture}\n"), fixture.len() + 1), None);
    let snapshot = standard().unwrap();
    let symbols =
        || snapshot.modules.iter().chain([&snapshot.builtins]).chain(&snapshot.packages).flat_map(|m| &m.symbols);
    let sort = symbols().find(|s| s.name == "sort").unwrap();
    assert!(sort.parameters[0].inout && sort.parameters[0].receiver);
    assert!(sort.generics.iter().any(|g| g.constraints.contains(&"Ord".to_string())));
    assert!(symbols().any(|s| s.name == "readLine" && s.nullable == Some(true)));
    for s in symbols() {
        for id in &s.related {
            assert!(symbols().any(|t| t.id == *id && t.related.contains(&s.id)));
        }
    }
}

#[test]
fn public_imports_select_only_the_required_implementations() {
    let load = |src: &str| check::check_object(std::path::Path::new("app.gl"), &|_| Some(src.into()), false);
    for (source, required, excluded) in [
        ("import { serve, serveDirectory } from \"std/http\"", "std/server", "std/http"),
        (
            "import web from \"std/http\"\nfunction route(): web.Response { return web.response(200, \"text/plain\", \"ok\") }",
            "std/server",
            "std/http",
        ),
        ("import { join } from \"std/io\"", "std/path", "std/fs"),
        ("import { client, call } from \"std/rpc\"", "std/rpcClient", "std/rpcDocs"),
        ("import { open } from \"std/durable\"", "std/durable", "gale/sqlite"),
        ("import { args } from \"std/process\"", "std/process", "std/command"),
    ] {
        let p = load(source);
        assert!(!p.has_errors(), "{:?}", p.diagnostics);
        assert!(p.files.iter().any(|f| f.path == required));
        assert!(!p.files.iter().any(|f| f.path == excluded));
    }
    for path in [
        "std/server",
        "std/bytes",
        "std/codec",
        "std/package",
        "std/prelude",
        "std/reflect",
        "std/durable/adapters/sqlite",
    ] {
        assert!(load(&format!("import {{}} from \"{path}\"")).has_errors(), "{path}");
    }
}

#[test]
fn namespace_names_are_scoped_and_do_not_reexport_private_members() {
    let check = |src: &str| {
        check::check_object(
            std::path::Path::new("app.gl"),
            &|path| {
                Some(
                    if path.ends_with("values.gl") { "export const visible = 2\nconst hidden = 1" } else { src }.into(),
                )
            },
            false,
        )
    };
    let p = check(
        r#"import v from "./values"
function f(): int { return v.visible }
function g(v: { other: int }): int { return v.other }"#,
    );
    assert!(!p.has_errors(), "{:?}", p.diagnostics);
    for bad in ["v.hidden", "v.missing", "visible"] {
        let p = check(&format!("import v from \"./values\"\nfunction f(): int {{ return {bad} }}"));
        assert!(p.has_errors(), "{bad}");
    }
    assert!(check("import m from \"std/math\"\nimport m from \"std/io\"").has_errors());
}
