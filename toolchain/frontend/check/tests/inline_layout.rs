use std::path::Path;

fn rejected(source: &str, no_std: bool, want: &str) {
    let p = check::check_object(Path::new("layout.gl"), &|_| Some(source.to_owned()), no_std);
    assert!(
        p.diagnostics.iter().any(|d| d.diag.message.contains(want)),
        "{source}: missing `{want}`: {:?}",
        p.diagnostics
    );
}

#[test]
fn layout_checks_apply_to_declarations_even_without_the_prelude() {
    for (source, want) in [
        ("type A = u8[0]", "positive integer literal"),
        ("type A = u8[-1]", "positive integer literal"),
        ("type A = u8[n]", "positive integer literal"),
        ("type A = i32[4294967296]", "positive integer literal"),
        ("type A = u64[1024][1024]", "cannot exceed"),
        ("type A = string[4]", "native layouts require"),
        ("type A = void[4]", "native layouts require"),
        ("type A<T> = T[4]", "native layouts require"),
        ("type A = A[1]", "refers to itself"),
        (r#"type A = extern "C" { items: A[1] }"#, "contains itself"),
        (r#"type A = extern "C" { items: u8[] }"#, "native layouts require"),
        (r#"type A = extern "C" { f: () => void }"#, "native layouts require"),
        (r#"type A = extern "C" { tag: int | null }"#, "native layouts require"),
        (r#"type A = extern "C" { inner: { x: u8 } }"#, "native layouts require"),
        (r#"type A = extern "C" {}"#, "nonempty"),
        (r#"type A = extern "C" int"#, "requires a struct"),
        (r#"type A<T> = extern "C" { x: T }"#, "non-generic"),
        (r#"type A = extern "packed" { x: u8 }"#, "supported native layout"),
        (r#"extern "C" { function f(a: u8[2]): void }"#, "by value"),
        (r#"type A = extern "C" { x: u8 }; extern "C" { function f(): A }"#, "by value"),
        ("export function f(a: u8[2]): void {}", "scalar C ABI"),
    ] {
        rejected(source, true, want);
    }
}

#[test]
fn inline_arrays_are_not_vectors_or_unchecked_memory() {
    for (body, want) in [
        ("let a: u8[2] = [1]", "needs 2 elements"),
        ("let a: u8[2] = [1, 2, 3]", "needs 2 elements"),
        ("let a: u8[2] = [1, 256]", "u8"),
        ("let a: u8[2] = [1, 2]; a[true] = 3", "expected `int`"),
        ("let a: u8[2] = [1, 2]; a.length = 1", "cannot be assigned to"),
        ("let a: u8[2] = [1, 2]; a[0][1] = 1", "cannot be indexed"),
        ("let a: u8[2] = [1, 2]; let b: u8[] = a", "expected `u8[]`"),
        ("let a: u8[2] = [1, 2]; let b: u8[3] = a", "expected `u8[3]`"),
        ("let a: u8[2] = [1, 2]; a.push(3)", "push"),
        ("const a: u8[2] = [1, 2]; a[1] = 3", "cannot change"),
        ("let a: u8[2] = [1, 2]; for (const x of a) a[0] = x", "cannot change"),
        ("let a = zeroed<u8[2]>()", "unsafe"),
        ("unsafe { let a = zeroed<string>() }", "`zeroed` requires"),
        ("unsafe { let a = zeroed<u8[]>() }", "`zeroed` requires"),
        ("unsafe { let a = zeroed<{ a: string }>() }", "`zeroed` requires"),
    ] {
        let src = format!(
            r#"import {{ zeroed }} from "std/memory"
function f(): void {{ {body} }}"#
        );
        rejected(&src, false, want);
    }
}
