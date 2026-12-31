//! Every example program must type check. Every file in tests/check/reject
//! must fail with the message on its first line.

use std::fs;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn gl_files(dir: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(root().join(dir))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "gl"))
        .collect();
    out.sort();
    out
}

fn errors(path: &Path) -> Vec<String> {
    let prog = check::check(path, &check::read_from_disk);
    prog.diagnostics
        .iter()
        .map(|d| {
            let f = &prog.files[d.file];
            d.diag.render(&f.path, &f.src)
        })
        .collect()
}

#[test]
fn examples_type_check() {
    let mut failures = Vec::new();
    for dir in ["docs/examples", "tests/run"] {
        for path in gl_files(dir) {
            let errs = errors(&path);
            if !errs.is_empty() {
                failures.push(format!("{}:\n{}", path.display(), errs.join("\n")));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn type_errors_are_reported() {
    let mut failures = Vec::new();
    for path in gl_files("tests/check/reject") {
        let src = fs::read_to_string(&path).unwrap();
        let want =
            src.lines().next().and_then(|l| l.strip_prefix("// error: ")).expect("first line must be `// error: ...`");
        let errs = errors(&path);
        if !errs.iter().any(|e| e.contains(want)) {
            failures.push(format!("{}: expected `{want}`, got:\n{}", path.display(), errs.join("\n")));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn explicit_calls_resolve_in_the_callers_scope_without_std() {
    use check::typed::{Callee, ExprKind};

    let main = r#"
        import { identity, empty } from "./helpers"
        type Box<T> = { value: T }
        function forward<T>(x: T): T { return identity<T>(x) }
        function sizeOf<T>(): int { return 7 }
        function bitCast<A, B>(x: A): B[] { return [] }
        const width = sizeOf<Box<Box<int[]>>>()
        const narrow = identity<u8>(255)
        const inferred = identity(42)
        function example(): void {
          const userDefined: string[] = bitCast<bool, string>(true)
          const nested: Box<int>[] = empty<Box<int>>()
          const inferredResult: string[] = empty()
          const text = `value=${forward<int>(width)}`
          const fn: (int) => int = identity<(int) => int>(x => x)
        }
    "#;
    let helpers = r#"
        export function identity<T>(x: T): T { return x }
        export function empty<T>(): T[] { return [] }
    "#;
    let load = |path: &Path| match path.to_str()? {
        "main.gl" => Some(main.to_owned()),
        "helpers.gl" => Some(helpers.to_owned()),
        _ => None,
    };
    let p = check::check_object(Path::new("main.gl"), &load, true);
    assert!(!p.has_errors(), "{:?}", p.diagnostics);
    assert_eq!(p.consts.len(), 3);
    for (c, want) in p.consts.iter().zip(["Box<Box<int[]>>", "u8", "int"]) {
        let ExprKind::Call { callee: Callee::Fn { targs, .. }, .. } = &c.value.kind else { panic!() };
        assert_eq!(targs.len(), 1);
        assert_eq!(p.display(&targs[0]), want);
    }
}

#[test]
fn method_type_arguments_do_not_replace_receiver_types() {
    let src = r#"
        type Box<T> = { value: T }
        impl<T> Box<T> {
          function make(x: T): Box<T> { return { value: x } }
          function choose<U>(self, x: T, y: U): U { return y }
        }
        function main(): void {
          const b = Box.make<int>(1)
          const s: string = b.choose<string>(2, "ok")
          const maybe: Box<int> | null = b
          const n: u8 | null = maybe?.choose<u8>(3, 4)
          const labels: string[] = [1, 2].map<string>(x => string(x))
          const ints: int[] = labels.map(x => x.length)
        }
    "#;
    let p = check::check(Path::new("main.gl"), &|_| Some(src.to_owned()));
    assert!(!p.has_errors(), "{:?}", p.diagnostics);
}

#[test]
fn explicit_calls_enforce_arity_types_bounds_and_safety() {
    let src = r#"
        function identity<T>(x: T): T { return x }
        function plain(): void {}
        function ordered<T: Ord>(): void {}
        function pair<A, B>(a: A, b: B): B { return b }
        function marker<T>(): void {}
        function update<T>(inout x: T): void {}
        function main(): void {
          identity<int, string>(1)
          pair<int>(1, 2)
          plain<int>()
          int<float>(1)
          identity<int>("wrong")
          const wrong: bool = identity<string>("ok")
          let n = 1
          update<u8>(&n)
          ordered<bool>()
          const text = `value=${identity<Missing>(1)}`
          const f = plain
          f<int>()
          [1, 2].map<int, string>((x: int) => string(x))
          marker<*u8>()
          marker()
        }
    "#;
    let p = check::check(Path::new("main.gl"), &|_| Some(src.to_owned()));
    for want in [
        "`identity` needs 1 type argument(s), found 2",
        "`pair` needs 2 type argument(s), found 1",
        "`plain` takes no type arguments",
        "`int` takes no type arguments",
        "expected `int`, found `string`",
        "expected `bool`, found `string`",
        "expected `u8`, found `int`",
        "`bool` has no order",
        "a function value takes no type arguments",
        "`map` needs 1 type argument(s), found 2",
        "raw pointers can only be used in `unsafe` code",
    ] {
        assert!(p.diagnostics.iter().any(|d| d.diag.message.contains(want)), "missing {want}: {:?}", p.diagnostics);
    }
    let missing = p.diagnostics.iter().find(|d| d.diag.message == "cannot tell which type to use for `T`").unwrap();
    assert!(missing.diag.help.as_deref().unwrap().contains("type arguments"));
    let unknown = p.diagnostics.iter().find(|d| d.diag.message == "unknown type `Missing`").unwrap();
    let span = unknown.diag.span;
    assert_eq!(&src[span.start as usize..span.end as usize], "Missing");
}

#[test]
fn integer_memory_apis_still_require_unsafe() {
    let src = r#"
        import { staticWord, atomicLoad, atomicStore, atomicAdd, atomicCAS, functionAddress, invoke,
                 loadInt, storeInt, loadByte, storeByte, bytesAddress } from "std/memory"
        function cb(arg: int): void {}
        export function main(): void {
          staticWord()
          atomicLoad(0)
          atomicStore(0, 1)
          atomicAdd(0, 1)
          atomicCAS(0, 1, 2)
          invoke(0, 1)
          functionAddress(cb)
          loadInt(0)
          storeInt(0, 1)
          loadByte(0)
          storeByte(0, 1)
          bytesAddress("str")
        }
    "#;
    let p = check::check(Path::new("main.gl"), &|_| Some(src.to_owned()));
    for name in [
        "staticWord",
        "atomicLoad",
        "atomicStore",
        "atomicAdd",
        "atomicCAS",
        "invoke",
        "functionAddress",
        "loadInt",
        "storeInt",
        "loadByte",
        "storeByte",
        "bytesAddress",
    ] {
        let want = format!("calling `{name}` is only allowed in `unsafe` code");
        assert!(p.diagnostics.iter().any(|d| d.diag.message == want), "missing {want}: {:?}", p.diagnostics);
    }
}

#[test]
fn memory_rejects_values_that_are_not_plain_bits_or_named_callbacks() {
    for (expr, want) in [
        ("bitCast<u8, bool>(1)", "`bitCast` requires equal-width"),
        ("bitCast<int, *u8>(0)", "`bitCast` requires equal-width"),
        ("bitCast<int, int[]>(0)", "`bitCast` requires equal-width"),
        ("bitCast<int, Record>(0)", "`bitCast` requires equal-width"),
        ("bitCast<int>(0)", "`bitCast` needs 2 type argument(s)"),
        ("functionAddress(f)", "`functionAddress` requires a named"),
        ("functionAddress((x: int) => {})", "`functionAddress` requires a named"),
        ("functionAddress(managed)", "`functionAddress` requires a named"),
        ("functionAddress(record)", "`functionAddress` requires a named"),
        ("addressOf(&fixed)", "cannot change"),
    ] {
        let src = format!(
            r#"
            import {{ bitCast, functionAddress, addressOf }} from "std/memory"
            type Record = {{ value: int }}
            function cb(x: int): void {{}}
            function managed(s: string): void {{}}
            function record(x: Record): void {{}}
            export function main(): void {{
              const f = cb
              const fixed = 1
              unsafe {{ {expr} }}
            }}
        "#
        );
        let p = check::check(Path::new("main.gl"), &|_| Some(src.clone()));
        assert!(p.diagnostics.iter().any(|d| d.diag.message.contains(want)), "{expr}: {:?}", p.diagnostics);
    }
}

#[test]
fn standard_library_sources_check_when_opened_directly() {
    let mut failures = Vec::new();
    for path in gl_files("std") {
        let errs = errors(&path);
        if !errs.is_empty() {
            failures.push(format!("{}:\n{}", path.display(), errs.join("\n")));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
