//! Runs the parser over every `.gl` file in the repository.
//!
//! - `docs/examples/` and `tests/syntax/accept/` must parse with no errors.
//! - Each file in `tests/syntax/reject/` starts with `// error: <text>`, and the
//!   parser must report an error whose message contains `<text>`.

use std::fs;
use std::path::{Path, PathBuf};

use syntax::parse;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn gl_files(dir: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(repo_root().join(dir))
        .unwrap_or_else(|e| panic!("cannot read {dir}: {e}"))
        .map(|entry| entry.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "gl"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no .gl files in {dir}");
    files
}

#[test]
fn examples_and_pass_cases_parse() {
    let mut failures = Vec::new();
    for path in gl_files("docs/examples").into_iter().chain(gl_files("tests/syntax/accept")) {
        let src = fs::read_to_string(&path).unwrap();
        let (_, diags) = parse(&src);
        let name = path.file_name().unwrap().to_string_lossy();
        for d in diags {
            failures.push(d.render(&name, &src));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n\n"));
}

#[test]
fn fail_cases_report_the_expected_error() {
    let mut failures = Vec::new();
    for path in gl_files("tests/syntax/reject") {
        let src = fs::read_to_string(&path).unwrap();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let Some(expected) = src.lines().next().and_then(|l| l.strip_prefix("// error: ")) else {
            failures.push(format!("{name}: first line must be `// error: <expected message>`"));
            continue;
        };
        let (_, diags) = parse(&src);
        if !diags.iter().any(|d| d.message.contains(expected.trim())) {
            let got: Vec<&str> = diags.iter().map(|d| d.message.as_str()).collect();
            failures.push(format!("{name}: expected an error containing {expected:?}, got {got:?}"));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
