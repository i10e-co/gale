//! Builds and runs every program in tests/run and docs/examples.
//!
//! A program's expected output is in its `// out: ` comments, one line
//! each. A program whose first line is `// panic: <text>` must stop with
//! exit code 101 and print that text.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn programs(dir: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(root().join(dir))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "gl"))
        .collect();
    out.sort();
    out
}

fn run(path: &Path, dir: &Path, backend: &str) -> (i32, String, String) {
    let exe = dir.join(path.file_stem().unwrap());
    let build = Command::new(env!("CARGO_BIN_EXE_galec"))
        .arg("build")
        .arg(path)
        .args(["--backend", backend])
        .arg("-o")
        .arg(&exe)
        .output()
        .unwrap();
    if !build.status.success() {
        return (-1, String::new(), String::from_utf8_lossy(&build.stderr).into_owned());
    }
    // Loopback fixtures must never be forwarded to a configured HTTP proxy.
    let out = Command::new(&exe)
        .current_dir(dir)
        .env("no_proxy", "127.0.0.1,localhost")
        .env("GALE_LEAKCHECK", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if out.status.success() {
        let reports: Vec<_> = stderr.lines().filter(|s| s.starts_with("live allocations: ")).collect();
        assert_eq!(reports, ["live allocations: 0"], "{} ({backend}): {stderr}", path.display());
    }
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), stderr)
}

#[test]
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn native_programs() {
    programs_print_their_expected_output("native");
}

#[test]
#[cfg(feature = "llvm")]
fn llvm_programs() {
    programs_print_their_expected_output("llvm");
}

fn programs_print_their_expected_output(backend: &str) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    fs::write(dir.join("app.json"), "{}").unwrap();
    let mut failures = Vec::new();
    for path in programs("tests/run") {
        let src = fs::read_to_string(&path).unwrap();
        let (code, stdout, stderr) = run(&path, dir, backend);
        let name = path.display();
        if let Some(want) = src.lines().next().and_then(|l| l.strip_prefix("// panic: ")) {
            if code != 101 || !stderr.contains(want) {
                failures.push(format!("{name}: expected a panic with `{want}`, got exit {code}:\n{stderr}"));
            }
            continue;
        }
        let want: Vec<&str> = src.lines().filter_map(|l| l.strip_prefix("// out: ")).collect();
        let got: Vec<&str> = stdout.lines().collect();
        if code != 0 || got != want {
            failures.push(format!(
                "{name}: exit {code}\nexpected:\n{}\ngot:\n{}\n{stderr}",
                want.join("\n"),
                got.join("\n")
            ));
        }
    }
    // The examples must build and run without errors.
    for path in programs("docs/examples") {
        let (code, _, stderr) = run(&path, dir, backend);
        if code != 0 {
            failures.push(format!("{}: exit {code}\n{stderr}", path.display()));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
