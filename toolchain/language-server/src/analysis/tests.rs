//! Each test source marks the cursor with `<|>`.

use super::*;

fn at(marked: &str) -> (Analysis, u32) {
    let offset = marked.find("<|>").expect("test source needs a `<|>` cursor");
    let src = marked.replacen("<|>", "", 1);
    (Analysis::new(src), offset as u32)
}

fn labels(marked: &str) -> Vec<String> {
    let (a, offset) = at(marked);
    a.completions(offset).into_iter().map(|c| c.label).collect()
}

fn hover(marked: &str) -> String {
    let (a, offset) = at(marked);
    a.hover(offset).map(|h| h.detail).unwrap_or_else(|| panic!("no hover in {marked:?}"))
}

const POINT: &str = "\
// A point in 2D space.
type Point = { x: float, y: float }
impl Point {
  // Distance from the origin.
  function len(self): float { return 0.0 }
  function origin(): Point { return { x: 0, y: 0 } }
}
";

#[test]
fn inline_array_queries_preserve_length_and_do_not_suggest_resizing() {
    assert_eq!(labels("function f(a: u16[4]): void { a.<|> }"), ["length"]);
    assert!(hover("function f(a: u16[4]): void { <|>a.length }").contains("u16[4]"));
}

#[test]
fn member_completion_after_dot() {
    let got = labels(&format!("{POINT}function f(p: Point): void {{\n  p.<|>\n}}"));
    assert_eq!(got, ["x", "y", "len"]);
}

#[test]
fn member_completion_with_partial_word() {
    let got = labels(&format!("{POINT}function f(p: Point): void {{\n  p.le<|>\n}}"));
    assert!(got.contains(&"len".to_string()), "{got:?}");
}

#[test]
fn member_completion_through_a_chain() {
    let src = "type A = { b: B }\ntype B = { c: int[] }\nfunction f(a: A): void {\n  a.b.c.<|>\n}";
    assert_eq!(labels(src), ["length", "push", "pop"]);
}

#[test]
fn member_completion_on_self() {
    let got = labels("type P = { x: int }\nimpl P {\n  function g(self): int {\n    return self.<|>\n  }\n}");
    assert_eq!(got, ["x", "g"]);
}

#[test]
fn member_completion_on_nullable_value() {
    let got = labels("type U = { name: string }\nfunction f(u: U | null): void {\n  u?.<|>\n}");
    assert_eq!(got, ["name"]);
}

#[test]
fn scope_completion_shows_only_names_declared_before_the_cursor() {
    let got = labels("function f(a: int): void {\n  const b = 1\n  <|>\n  const c = 2\n}");
    for name in ["a", "b", "f", "int", "const"] {
        assert!(got.contains(&name.to_string()), "missing {name} in {got:?}");
    }
    assert!(!got.contains(&"c".to_string()));
    assert!(!got.iter().any(|l| l.contains("gale_hole")));
}

#[test]
fn no_completion_in_strings_or_comments() {
    assert!(labels("function f(): void {\n  const s = \"ab<|>c\"\n}").is_empty());
    assert!(labels("function f(): void {\n  // note <|>\n}").is_empty());
    assert!(!labels("function f(n: int): void {\n  const s = `${n<|>}`\n}").is_empty());
}

#[test]
fn hover_shows_inferred_variable_type() {
    assert_eq!(hover("function f(): void {\n  const n = 1\n  print(n<|>)\n}"), "const n: int");
    assert_eq!(hover("function f(): void {\n  let p = new Pool<Node>()\n  p<|>\n}"), "let p: Pool<Node>");
}

#[test]
fn hover_shows_type_from_function_return() {
    let src = format!("{POINT}function f(p: Point): void {{\n  const d = p.len()\n  d<|>\n}}");
    assert_eq!(hover(&src), "const d: float");
}

#[test]
fn hover_on_member_shows_doc_comment() {
    let (a, offset) = at(&format!("{POINT}function f(p: Point): void {{\n  p.len<|>()\n}}"));
    let h = a.hover(offset).unwrap();
    assert_eq!(h.detail, "function len(self): float");
    assert_eq!(h.doc.as_deref(), Some("Distance from the origin."));
}

#[test]
fn hover_on_for_of_binding_uses_element_type() {
    assert_eq!(hover("function f(xs: int[]): void {\n  for (const x of xs) print(x<|>)\n}"), "const x: int");
}

#[test]
fn hover_narrows_tagged_union_in_match() {
    let src = "\
type J =
  | { kind: \"bool\", value: bool }
  | { kind: \"number\", value: float }
function f(j: J): string {
  return match (j) {
    { kind: \"bool\", value } => \"b\",
    { kind: \"number\", value<|> } => \"n\",
  }
}";
    assert_eq!(hover(src), "const value: float");
}

#[test]
fn hover_on_builtin_type() {
    assert_eq!(hover("function f(n: int<|>): void {}"), "type int");
}

#[test]
fn definition_of_function_call() {
    let (a, offset) = at("function target(): void {}\nfunction f(): void {\n  targ<|>et()\n}");
    let span = a.definition(offset).unwrap();
    assert_eq!(&a.src[span.start as usize..span.end as usize], "target");
    assert_eq!(span.start, 9);
}

#[test]
fn definition_prefers_the_innermost_name() {
    let (a, offset) = at("function f(x: int): void {\n  {\n    const x = 2\n    x<|>\n  }\n}");
    let span = a.definition(offset).unwrap();
    assert_eq!(a.src[..span.start as usize].lines().count(), 3);
}

#[test]
fn definition_of_field() {
    let (a, offset) = at(&format!("{POINT}function f(p: Point): float {{\n  return p.y<|>\n}}"));
    let span = a.definition(offset).unwrap();
    assert_eq!(span, Span::new(POINT.find("y:").unwrap(), POINT.find("y:").unwrap() + 1));
}

#[test]
fn outline_has_types_fields_and_methods() {
    let a = Analysis::new(POINT);
    let items = a.outline();
    assert_eq!(items[0].name, "Point");
    assert_eq!(items[0].children.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["x", "y"]);
    assert_eq!(items[1].name, "impl Point");
    assert_eq!(items[1].children.len(), 2);
}

#[test]
fn examples_analyze_without_panicking() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples");
    analyze_examples(&dir);
}

fn analyze_examples(dir: &std::path::Path) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        let path = entry.path();
        if kind.is_dir() {
            analyze_examples(&path);
        }
        if !kind.is_file() || path.extension().is_none_or(|ext| ext != "gl") {
            continue;
        }
        let src = std::fs::read_to_string(path).unwrap();
        let a = Analysis::new(src.clone());
        // Ask for completion and hover at every character boundary.
        for (offset, _) in src.char_indices() {
            a.completions(offset as u32);
            a.hover(offset as u32);
            a.definition(offset as u32);
        }
        a.outline();
    }
}

#[test]
fn imported_reference_matches_snapshot_in_incomplete_source() {
    let (analysis, offset) = at("import { readFile } from \"std/io\"\nfunction f(): void { readF<|>ile( }");
    let snapshot = check::reference::standard().unwrap();
    let symbol =
        snapshot.modules.iter().flat_map(|m| &m.symbols).find(|s| s.id == "std/io:function::readFile").unwrap();
    let hover = analysis.hover(offset).unwrap();
    assert_eq!(hover.detail, symbol.signature);
    assert_eq!(hover.doc, symbol.doc);
    let item = analysis.completions(offset).into_iter().find(|c| c.label == "readFile").unwrap();
    assert_eq!(item.detail.as_ref(), Some(&symbol.signature));
    assert_eq!(item.doc, symbol.doc);
}

#[test]
fn namespace_members_come_from_the_compiler() {
    let names = labels(
        r#"import math from "std/math"
function f(): void { math.<|> }"#,
    );
    assert!(names.iter().any(|n| n == "hypot"));
    assert!(names.iter().any(|n| n == "PI"));
    assert_eq!(
        hover(
            r#"import math from "std/math"
function f(): void { math.hy<|>pot(3.0, 4.0) }"#
        ),
        "function hypot(x: float, y: float): float"
    );
}
