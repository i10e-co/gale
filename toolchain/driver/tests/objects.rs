//! Exercise the public C boundary without optional system libraries.
use std::{fs, path::Path, process::Command};

#[test]
fn default_backend_emits_its_own_sidecar() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("main.gl"), "export function main(): void {}").unwrap();
    let (flag, file) = if cfg!(feature = "llvm") { ("--emit-llvm", "app.ll") } else { ("--emit-asm", "app.s") };
    success(glc(dir, &["build", "main.gl", "-o", "app", flag]));
    assert!(dir.join(file).is_file());
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    for name in ["gust", "native"] {
        success(glc(dir, &["build", "main.gl", "--backend", name, "--emit-asm", "-o", name]));
        assert!(dir.join(name).with_extension("s").is_file());
    }
}

#[cfg(not(feature = "llvm"))]
#[test]
fn disabled_llvm_options_explain_how_to_rebuild() {
    for flags in [&["--backend", "llvm"][..], &["--emit-llvm"]] {
        let result = Command::new(env!("CARGO_BIN_EXE_glc")).args(["build", "unused.gl"]).args(flags).output().unwrap();
        assert_eq!(result.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&result.stderr).contains("--features llvm"));
    }
}

#[test]
fn external_objects_borrow_arguments_on_both_backends() {
    let dir = std::env::temp_dir().join(format!("gale-objects-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let header = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../interop/c");
    fs::write(
        dir.join("echo.c"),
        r#"#include "gale.h"
Str *take_first(Arr *items) {
    Str *value = ((Str **)items->data)[0];
    return gale_str_new(value->bytes, value->len);
}
"#,
    )
    .unwrap();
    fs::write(
        dir.join("main.gl"),
        r#"extern "C" { function take_first(items: string[]): string }
export function main(): void {
  for (let i = 0; i < 1000; i++) {
    const value = "item-" + string(i)
    unsafe { assert(take_first([value]) == value) }
  }
}
"#,
    )
    .unwrap();
    let cc = Command::new("cc")
        .current_dir(&dir)
        .arg("-I")
        .arg(header)
        .args(["-c", "echo.c", "-o", "copy object.o"])
        .status()
        .unwrap();
    assert!(cc.success());
    let compiler = env!("CARGO_BIN_EXE_glc");
    let object = dir.join("copy object.o");
    let original = fs::read(&object).unwrap();
    let collision = Command::new(compiler)
        .current_dir(&dir)
        .args(["build", "main.gl", "--link-object", "copy object.o", "-o", "copy object"])
        .output()
        .unwrap();
    assert!(!collision.status.success());
    assert_eq!(fs::read(&object).unwrap(), original);
    for backend in backends() {
        let result = Command::new(compiler)
            .current_dir(&dir)
            .env("GALE_LEAKCHECK", "1")
            .args(["run", "main.gl", "--link-object", "copy object.o", "--backend", backend, "--release"])
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&result.stderr);
        assert!(result.status.success(), "{backend}: {errors}");
        assert!(errors.lines().any(|line| line == "live allocations: 0"), "{backend}: {errors}");
    }
    fs::remove_dir_all(dir).unwrap();
}

fn backends() -> impl Iterator<Item = &'static str> {
    [
        "native",
        #[cfg(feature = "llvm")]
        "llvm",
    ]
    .into_iter()
    .filter(|b| *b != "native" || cfg!(all(target_os = "macos", target_arch = "aarch64")))
}

fn glc(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_glc")).current_dir(dir).args(args).output().unwrap()
}

fn success(result: std::process::Output) -> String {
    assert!(result.status.success(), "{:?}: {}", result.status, String::from_utf8_lossy(&result.stderr));
    String::from_utf8(result.stdout).unwrap()
}

#[test]
fn standalone_entry_and_abi_diagnostics() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for source in [
        "export function other(): i32 { return 0 }",
        "function main(): i32 { return 0 }",
        "export function main(): void {}",
        "export function main(a: int, b: int): i32 { return 0 }",
        "export function main(inout a: i32, b: int): i32 { return 0 }",
        "export function main<T>(): i32 { return 0 }",
        "export function main(): i32 throws int { throw 2 }",
        r#"export extern "C" { function main(): i32 }"#,
    ] {
        fs::write(dir.join("m.gl"), source).unwrap();
        let result = glc(dir, &["check", "m.gl", "--no-runtime", "--no-std"]);
        let err = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(1), "{source}: {err}");
        assert!(err.contains("export function main(): i32"), "{source}: {err}");
    }
    for (source, want) in [
        ("export function bad(x: { a: int }): int { return 0 }", "scalar C ABI"),
        ("export function bad(): int | null { return null }", "scalar C ABI"),
        ("export function bad(inout n: int): void {}", "scalar C ABI"),
        ("export function bad(): void throws int { throw 2 }", "cannot throw"),
        (r#"extern "C" { function f(): void } export function bad(): void { f() }"#, "unsafe"),
        ("export function bad(): void { assert(true) }", "assert"),
    ] {
        fs::write(dir.join("m.gl"), source).unwrap();
        let result = glc(dir, &["check", "m.gl", "--emit-object", "--no-std"]);
        let err = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(1), "{source}: {err}");
        assert!(err.contains(want), "{source}: {err}");
    }
    success(glc(dir, &["check", "m.gl", "--emit-object"])); // prelude enabled
    let source = "export function main(): i32 { return 0 }";
    fs::write(dir.join("m.gl"), source).unwrap();
    let result = glc(dir, &["check", "m.gl"]);
    assert!(String::from_utf8_lossy(&result.stderr).contains("`main` must return `void`"));
    let result = glc(dir, &["check", "missing.gl", "--emit-object", "--no-std"]);
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("cannot read the file `missing.gl`"));
    for args in [
        &["run", "m.gl", "--emit-object"][..],
        &["check", "m.gl", "--no-std"],
        &["build", "m.gl", "--emit-object", "-o", "m.gl"],
        &["build", "m.gl", "--emit-object", "-o", "m.s", "--backend", "gust", "--emit-asm"],
    ] {
        assert!(!glc(dir, args).status.success(), "{args:?}");
    }
    assert_eq!(fs::read_to_string(dir.join("m.gl")).unwrap(), source);
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn native_sdk_queries_are_link_only_and_do_not_mask_assembler_errors() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(dir.join("hello.gl"), include_str!("../../../tests/standalone/hello.gl")).unwrap();
    let tool = |name: &str, script: &str| {
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    };
    let build = |mode: &str, backend: &str| {
        Command::new(env!("CARGO_BIN_EXE_glc"))
            .current_dir(dir)
            .env_remove("GALE_SANITIZE")
            .env("PATH", std::env::join_paths([dir, Path::new("/usr/bin"), Path::new("/bin")]).unwrap())
            .args(["build", "hello.gl", "--no-std", mode, "--backend", backend])
            .output()
            .unwrap()
    };
    tool("xcrun", ": > queried; echo 'SDK unavailable' >&2; exit 1");
    for backend in backends() {
        success(build("--emit-object", backend));
        assert!(!dir.join("queried").exists());

        let result = build("--no-runtime", backend);
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains("cannot locate the macOS SDK: SDK unavailable"));
        fs::remove_file(dir.join("queried")).unwrap();
    }

    tool("as", "exit 1");
    let result = build("--no-runtime", "native");
    assert!(!result.status.success());
    let err = String::from_utf8_lossy(&result.stderr);
    assert!(err.contains("the assembler rejected the generated code"), "{err}");
    assert!(!err.contains("SDK unavailable"), "{err}");
}

#[test]
fn standalone_hello_has_no_runtime_imports() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let path = dir.join("hello.gl");
    fs::write(&path, include_str!("../../../tests/standalone/hello.gl")).unwrap();
    let prog = check::check_object(&path, &check::read_from_disk, true);
    assert!(!prog.has_errors(), "{:?}", prog.diagnostics);
    assert_eq!(prog.files.len(), 2);
    assert_eq!(prog.files[1].path, "std/memory");
    success(glc(dir, &["check", "hello.gl", "--no-std", "--no-runtime"]));
    for backend in backends() {
        let object = dir.join("hello.o");
        match backend {
            "native" => native::emit_object(&prog, &object, true).unwrap(),
            #[cfg(feature = "llvm")]
            "llvm" => llvm::emit_object(&prog, &object, true).unwrap(),
            _ => unreachable!(),
        }
        let nm = success(Command::new("nm").arg("-g").arg(&object).output().unwrap());
        assert!(nm.contains("main") && nm.contains("write") && !nm.contains("gale_"), "{nm}");
        let original = fs::read(&object).unwrap();
        success(glc(dir, &["build", "hello.gl", "--no-runtime", "--no-std", "--backend", backend, "-o", "hello"]));
        assert_eq!(fs::read(&object).unwrap(), original);
        let output = Command::new(dir.join("hello")).env("GALE_LEAKCHECK", "1").output().unwrap();
        assert!(output.stderr.is_empty());
        assert_eq!(success(output), "Hello, Gale!\n");
    }
}

#[test]
fn runtime_archives_match_just_the_freshly_compiled_gale_objects() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime");
    for file in fs::read_dir(&source).unwrap() {
        let file = file.unwrap();
        if file.file_type().unwrap().is_file() {
            let name = file.file_name();
            assert!(
                name == "gale.h" || file.path().extension().is_some_and(|e| e == "gl"),
                "foreign runtime source: {name:?}"
            );
        }
    }
    for archive in [
        env!("GALE_ARCHIVE"),
        #[cfg(feature = "llvm")]
        env!("GALE_LLVM_ARCHIVE"),
    ] {
        let dir = Path::new(archive).parent().unwrap();
        let listing = success(Command::new("ar").args(["t", archive]).output().unwrap());
        let members: Vec<_> = listing.lines().filter(|s| !s.starts_with("__.SYMDEF")).collect();
        let platform = if cfg!(target_os = "macos") { "darwin.o" } else { "linux.o" };
        assert_eq!(
            members,
            [
                platform,
                "entry.o",
                "core.o",
                "values.o",
                "task.o",
                "fs.o",
                "terminal.o",
                "pty.o",
                "command.o",
                "net.o",
                "http.o"
            ]
        );
        for name in members {
            assert!(source.join(name).with_extension("gl").is_file());
            let archived = Command::new("ar").args(["p", archive, name]).output().unwrap();
            let compiled = fs::read(dir.join(name)).unwrap();
            assert!(
                archived.status.success() && !compiled.is_empty() && archived.stdout == compiled,
                "unexpected or stale {name} in {archive}"
            );
        }
    }
}

#[test]
fn terminal_probe_does_not_pull_in_other_services() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("term.gl"),
        r#"import { isInteractive } from "std/terminal"
import { print } from "std/io"
export function main(): void { if (!isInteractive()) print("pipe") }
"#,
    )
    .unwrap();
    for backend in backends() {
        success(glc(dir, &["build", "term.gl", "--release", "--backend", backend, "-o", "term"]));
        let exe = dir.join("term");
        let symbols = success(Command::new("nm").arg(&exe).output().unwrap());
        for excluded in [
            "gale_tcp_",
            "gale_http_",
            "gale_command_",
            "gale_pty_",
            "gale_json_",
            "rust_eh_personality",
            "__rust_alloc",
            "curl_easy_",
        ] {
            assert!(!symbols.contains(excluded), "{backend}: unexpected {excluded}");
        }
        #[cfg(target_os = "macos")]
        {
            for excluded in ["gale_sb_f64", "gale_channel_new", "gale_spawn"] {
                assert!(!symbols.contains(excluded), "{backend}: failed to strip {excluded}");
            }
            let dependencies = success(Command::new("otool").arg("-L").arg(&exe).output().unwrap());
            assert_eq!(
                dependencies.lines().skip(1).map(|line| line.split_whitespace().next().unwrap()).collect::<Vec<_>>(),
                ["/usr/lib/libSystem.B.dylib"]
            );
        }
        let out = Command::new(exe).env("GALE_LEAKCHECK", "1").output().unwrap();
        assert_eq!(out.stderr, b"live allocations: 0\n");
        assert_eq!(success(out), "pipe\n");
    }
}

#[test]
fn link_standalone_library_to_c() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("dep.gl"),
        "export function imported(x: int): int { return x + 2 }\nexport function unused(): void {}\n",
    )
    .unwrap();
    fs::write(
        dir.join("lib.gl"),
        r#"
import { imported } from "./dep"
extern "C" { type Handle }
function helper(x: int): int { return imported(x) }
export function identity<T>(x: T): T { return x }
export function g_helper(x: int): int { return helper(identity(x)) }
export function widen(x: i32): int { return int(x) }
export function narrow(): i8 { return -3 }
export function flip(x: bool): bool { return !x }
export function twice(x: f32): f32 { return x + x }
export function scale(x: float, y: int): float { return x * float(y) }
export function bytes(s: string): int { return s.length }
export function data(): string { return "abc" }
export function raw(p: *u8): *u8 { return p }
export function opaque(h: Handle): int { return 27 }
export function packed(a:int,b:int,c:int,d:int,e:int,f:int,g:int,h:int,i:u8,j:i16,k:i32):int { return int(j) + int(k) }
export function floats(a:float,b:float,c:float,d:float,e:float,f:float,g:float,h:float,i:f32,j:f32):f32 { return j }
"#,
    )
    .unwrap();
    fs::write(
        dir.join("client.c"),
        r#"
#include <stdint.h>
#include <stdbool.h>
#include <string.h>
typedef struct { int64_t rc, len; char data[]; } Str;
int64_t g_helper(int64_t), widen(int32_t), bytes(const Str *), opaque(void *);
int8_t narrow(void);
bool flip(bool);
float twice(float), floats(double,double,double,double,double,double,double,double,float,float);
double scale(double, int64_t);
const Str *data(void);
unsigned char *raw(unsigned char *);
int64_t packed(int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,int64_t,uint8_t,int16_t,int32_t);
int main(void) {
    unsigned char value = 0;
    const Str *s = data();
    if (g_helper(40) != 42 || widen(-9) != -9 || flip(true) || !flip(false)) return 1;
    if (narrow() != -3) return 5;
    if (twice(1.5f) != 3 || scale(1.25, 4) != 5) return 2;
    if (bytes(s) != 3 || memcmp(s->data, "abc", 3) || raw(&value) != &value || opaque(&value) != 27) return 3;
    if (packed(1,2,3,4,5,6,7,8,9,-121,2) != -119 || floats(1,2,3,4,5,6,7,8,9,11) != 11) return 4;
    return 0;
}
"#,
    )
    .unwrap();
    fs::write(
        dir.join("use.gl"),
        r#"
extern "C" { function g_helper(x: int): int }
export function main(): i32 {
  unsafe { return i32(g_helper(40)) }
}
"#,
    )
    .unwrap();
    success(glc(dir, &["check", "lib.gl", "--emit-object", "--no-std"]));
    for backend in backends() {
        success(glc(dir, &["build", "lib.gl", "--emit-object", "--backend", backend, "--no-std"]));
        let original = fs::read(dir.join("lib.o")).unwrap();
        assert!(!glc(dir, &["build", "lib.gl", "--emit-object", "--link-object", "lib.o"]).status.success());
        success(glc(
            dir,
            &["build", "use.gl", "--no-runtime", "--backend", backend, "--link-object", "lib.o", "-o", "use-lib"],
        ));
        assert_eq!(Command::new(dir.join("use-lib")).status().unwrap().code(), Some(42));
        assert_eq!(fs::read(dir.join("lib.o")).unwrap(), original);
        let symbols = success(Command::new("nm").current_dir(dir).args(["-g", "lib.o"]).output().unwrap());
        for hidden in ["imported", "unused", "identity", "gale_entry", "main", "gale_panic"] {
            assert!(!symbols.contains(hidden), "{backend}: {symbols}");
        }
        success(Command::new("cc").current_dir(dir).args(["client.c", "lib.o", "-o", "client"]).output().unwrap());
        success(Command::new(dir.join("client")).output().unwrap());
    }
}

#[test]
fn native_main_and_runtime_symbols_share_one_abi() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("app.gl"),
        r#"
extern "C" { function _exit(code: i32): never }
export function main(argc: i32, argv: int): i32 {
  if (argv == 0) return 1
  if (argc == 2) return argc + 2147483647
  return argc
}
export function gale_panic(message: int, location: int): void {
  if (message != 0 && location != 0) { unsafe { _exit(75) } }
}
export function unused_native_export(): int { return 12 }
"#,
    )
    .unwrap();
    success(glc(dir, &["check", "app.gl", "--no-runtime"]));
    for backend in backends() {
        success(glc(dir, &["build", "app.gl", "--no-runtime", "--release", "--backend", backend, "-o", "app"]));
        let app = dir.join("app");
        let symbols = success(Command::new("nm").arg("-g").arg(&app).output().unwrap());
        assert!(symbols.contains("unused_native_export"), "{backend}: {symbols}");
        assert_eq!(Command::new(&app).args(["a", "b"]).status().unwrap().code(), Some(3));
        assert_eq!(Command::new(&app).arg("overflow").status().unwrap().code(), Some(75));
    }
}

#[cfg(feature = "llvm")]
#[test]
fn reject_incompatible_llvm_symbol_without_crashing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::write(
        dir.join("bad.gl"),
        "export function add(a: int, b: int): int { return a+b }\nexport function gale_panic(): void {}\n",
    )
    .unwrap();
    let result = glc(dir, &["build", "bad.gl", "--emit-object", "--backend", "llvm"]);
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("incompatible native signatures for `gale_panic`"));
    assert!(!dir.join("bad.o").exists());
}
