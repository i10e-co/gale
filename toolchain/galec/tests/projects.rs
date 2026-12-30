//! Exercise the installed CLI contract, including real source libraries and binaries.
use std::{fs, path::Path, process::Command};

fn glc(dir: &Path, args: &[&str], code: i32) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_glc")).current_dir(dir).args(args).output().unwrap();
    let stdout = String::from_utf8(result.stdout).unwrap();
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert_eq!(result.status.code(), Some(code), "glc {args:?}: {stdout}{stderr}");
    if code == 0 { stdout } else { format!("{stdout}{stderr}") }
}

#[test]
fn init_never_overwrites_an_existing_source_or_manifest() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::create_dir(dir.join("src")).unwrap();
    fs::write(dir.join("src/main.gl"), "keep me").unwrap();
    assert!(glc(dir, &["init", "--name", "demo"], 1).contains("refusing to overwrite"));
    assert_eq!(fs::read_to_string(dir.join("src/main.gl")).unwrap(), "keep me");
    assert!(!dir.join("gale.toml").exists());
    fs::write(dir.join(".gitignore"), "existing").unwrap();
    glc(dir, &["init", "--lib", "--name", "demo"], 0);
    glc(dir, &["init", "--lib", "--name", "another"], 1);
    assert_eq!(fs::read_to_string(dir.join(".gitignore")).unwrap(), "existing");
    assert!(glc(dir, &["check"], 0).contains("Checked demo 0.1.0"));
    assert!(glc(dir, &["run"], 1).contains("library"));
}

#[test]
fn manifest_errors_are_diagnostic_and_tasks_are_explicit_literal_argv() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    glc(dir, &["init", "demo"], 0);
    let project = dir.join("demo");
    let manifest = project.join("gale.toml");
    let base = fs::read_to_string(&manifest).unwrap();
    for (text, diagnostic) in [
        ("[package".to_string(), "gale.toml"),
        (base.replace("0.1.0", "bad"), "invalid package version"),
        (base.replace("src/main.gl", "../main.gl"), "relative .gl"),
        (base.clone() + "[tasks]\nbad=[]", "non-empty command"),
        (base.clone() + "[dependencies]\nnope={path='missing'}", "missing"),
        (base.clone() + "[dependenciez]", "unknown field"),
    ] {
        fs::write(&manifest, text).unwrap();
        let err = glc(&project, &["check"], 1);
        assert!(err.contains(diagnostic), "{err}");
    }
    fs::write(&manifest, base + "[tasks]\nshow = ['/bin/echo', 'arg']\nmark = ['/usr/bin/touch', 'seen']\n").unwrap();
    glc(dir, &["check", "--manifest-path", "demo/gale.toml"], 0);
    assert!(!project.join("seen").exists());
    assert_eq!(glc(&project, &["run", "show", "$HOME; *"], 0), "arg $HOME; *\n");
    glc(&project.join("src"), &["run", "mark"], 0);
    assert!(project.join("seen").exists());
    glc(&project, &["run", "unknown"], 1);
    glc(&project, &["build", "--backend", "typo"], 1);
    glc(&project, &["build", "-o", "src/main.gl"], 1);
    std::os::unix::fs::symlink(dir, project.join(".gale")).unwrap();
    assert!(glc(&project, &["build"], 1).contains("symlink"));
    assert!(!dir.join("debug").exists());
    glc(&project, &["check"], 0);
}

#[test]
fn imports_are_relative_to_the_declaring_package_and_check_versions_and_cycles() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    glc(dir, &["init", "demo"], 0);
    glc(dir, &["init", "lib-a", "--lib"], 0);
    glc(dir, &["init", "lib-b", "--lib"], 0);
    let app = dir.join("demo");
    let manifest = app.join("gale.toml");
    let base = fs::read_to_string(&manifest).unwrap();
    let main = app.join("src/main.gl");
    let code = fs::read_to_string(&main).unwrap().replace("./lib", "pkg/words");
    fs::write(&main, code).unwrap();
    assert!(glc(&app, &["check"], 1).contains("undeclared dependency `words`"));
    let deps =
        base + "[dependencies]\nwords = {path='../lib-a', version='^0.1'}\n" + "[tasks]\nsample = \"glc run -- abc\"\n";
    fs::write(&manifest, deps.replace("^0.1", "^2")).unwrap();
    assert!(glc(&app, &["check"], 1).contains("found 0.1.0"));
    fs::write(&manifest, deps).unwrap();
    let lib = dir.join("lib-a/gale.toml");
    fs::write(&lib, fs::read_to_string(&lib).unwrap() + "[dependencies]\ninner={path='../lib-b'}\n").unwrap();
    fs::write(
        dir.join("lib-a/src/lib.gl"),
        r#"import { phrase } from "pkg/inner"
export function greet(name: string): string { return phrase(name) }
"#,
    )
    .unwrap();
    fs::write(dir.join("lib-b/src/lib.gl"), "export function phrase(s: string): string { return s + s }\n").unwrap();
    glc(&app.join("src"), &["check"], 0);
    assert_eq!(check::normalize(Path::new("../../demo/src/./main.gl")), "../../demo/src/main.gl");
    let compiler = Command::new(env!("CARGO_BIN_EXE_galec"))
        .current_dir(dir.join("lib-a/src"))
        .args(["check", "../../demo/src/main.gl"])
        .output()
        .unwrap();
    assert!(compiler.status.success(), "{}", String::from_utf8_lossy(&compiler.stderr));
    assert_eq!(glc(&app, &["run", "--", "abc"], 0), "abcabc\n");
    assert_eq!(glc(&app, &["run", "sample"], 0), "abcabc\n");
    let lib = dir.join("lib-b/gale.toml");
    fs::write(&lib, fs::read_to_string(&lib).unwrap() + "[dependencies]\nouter={path='../lib-a'}\n").unwrap();
    assert!(glc(&app, &["check"], 1).contains("dependency cycle"));
}

#[test]
fn generated_app_runs_tests_propagates_exit_status_and_keeps_the_last_good_build() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    glc(dir, &["init", "app folder", "--name", "app"], 0);
    let app = dir.join("app folder");
    glc(&app, &["check"], 0);
    assert_eq!(glc(&app.join("src"), &["run", "--", "Ada B", "--help"], 0), "Hello, Ada B --help!\n");
    assert!(glc(&app, &["test"], 0).contains("1 passed, 0 failed"));
    // Restrict PATH to the platform linker tools. Neither backend needs Cargo
    // or rustc to build a project; only the LLVM path uses the cc driver.
    let commands: &[&str] = if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        &["as", "ld", "xcrun", "dirname", "realpath"]
    } else {
        &["cc", "ld"]
    };
    let tools = dir.join("tools");
    fs::create_dir(&tools).unwrap();
    for tool in commands {
        if let Some(path) = ["/usr/bin", "/bin"].map(|dir| Path::new(dir).join(tool)).into_iter().find(|p| p.is_file())
        {
            std::os::unix::fs::symlink(path, tools.join(tool)).unwrap();
        }
    }
    let build = Command::new(env!("CARGO_BIN_EXE_glc"))
        .current_dir(&app)
        .env("PATH", &tools)
        .args(["build", "--release"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));
    let exe = app.join(".gale/release/app");
    let output = Command::new(&exe).output().unwrap();
    assert_eq!(output.stdout, b"Hello, Gale!\n");
    let before = fs::read(&exe).unwrap();
    fs::write(app.join("src/main.gl"), "export function main(): void { unknown() }").unwrap();
    assert!(glc(&app, &["build", "--release"], 1).contains("unknown"));
    assert_eq!(before, fs::read(&exe).unwrap());
    fs::write(
        app.join("src/main.gl"),
        r#"import { exit } from "std/process"
import { print } from "std/io"
import { cwd } from "std/fs"
export function main(): void { print(cwd()); exit(23) }"#,
    )
    .unwrap();
    let out = glc(dir, &["run", "--manifest-path", "app folder/gale.toml"], 23);
    assert!(out.contains(&dir.canonicalize().unwrap().display().to_string()));
    fs::write(app.join("tests/fail.gl"), "export function main(): void { assert(false) }").unwrap();
    let failed = glc(&app, &["test"], 1);
    assert!(failed.contains("FAIL tests/fail.gl") && failed.contains("1 passed, 1 failed"));
}
