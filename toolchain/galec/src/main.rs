mod codecs;
mod dev;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use check::Program;
use syntax::{Diagnostic, lex, parse};

const USAGE: &str = "\
usage: galec <command> <file.gl> [options]

commands:
  dev     watch a project root and hot-replace compatible code (use glc dev)
  run     build and run the program. Use `--` only to pass a compiler option as an argument
  build   build an executable or object next to the source file, or at `-o <path>`
  check   report errors without building
  codecs  print JSON codec bindings for exported records (save beside the source)
  parse   print the syntax tree
  lex     print the tokens

options:
  -o <path>         where `build` writes the executable or object
  --emit-object     export native functions to a .o file; no main required (build/check)
  --no-runtime      use a native exported main returning i32; link no Gale runtime
  --no-std          omit the implicit prelude (with --emit-object or --no-runtime)
  --link-object <path>  link a precompiled .o file (repeatable, build/run only)
  --release         optimize the program (slower to build, faster to run)
  --backend <name>  `llvm` (default when enabled) or `gust` (Apple silicon macOS; alias `native`)
  --emit-llvm       with `--backend llvm`: also write the LLVM IR to <output>.ll
  --emit-asm        with `--backend gust`: also write the assembly to <output>.s";

struct Options {
    command: String,
    path: String,
    output: Option<PathBuf>,
    objects: Vec<PathBuf>,
    release: bool,
    emit_llvm: bool,
    emit_asm: bool,
    emit_object: bool,
    no_runtime: bool,
    no_std: bool,
    backend: String,
    program_args: Vec<String>,
}

fn parse_args() -> Result<Options, String> {
    let mut args = env::args().skip(1);
    let command = args.next().ok_or("")?;
    let mut opts = Options {
        command,
        path: String::new(),
        output: None,
        objects: Vec::new(),
        release: false,
        emit_llvm: false,
        emit_asm: false,
        emit_object: false,
        no_runtime: false,
        no_std: false,
        backend: if cfg!(feature = "llvm") { "llvm" } else { "native" }.into(),
        program_args: Vec::new(),
    };
    while let Some(a) = args.next() {
        match a.as_str() {
            "-o" => opts.output = Some(PathBuf::from(args.next().ok_or("`-o` needs a path")?)),
            "--link-object" if matches!(opts.command.as_str(), "run" | "build") => {
                let path = args.next().ok_or("`--link-object` needs a path")?;
                let object = fs::canonicalize(&path).map_err(|e| format!("cannot open object {path}: {e}"))?;
                if !object.is_file() || object.extension().is_none_or(|ext| ext != "o") {
                    return Err(format!("expected a regular .o file: {path}"));
                }
                opts.objects.push(object);
            }
            "--release" => opts.release = true,
            "--emit-llvm" => opts.emit_llvm = true,
            "--emit-asm" => opts.emit_asm = true,
            "--emit-object" => opts.emit_object = true,
            "--no-runtime" => opts.no_runtime = true,
            "--no-std" => opts.no_std = true,
            "--backend" => match args.next().as_deref() {
                Some("gust") => opts.backend = "native".into(),
                Some(b @ ("native" | "llvm")) => opts.backend = b.to_string(),
                _ => return Err("`--backend` needs `llvm` or `gust` (alias `native`)".into()),
            },
            "--" => {
                opts.program_args = args.collect();
                break;
            }
            _ if opts.path.is_empty() && !a.starts_with('-') => opts.path = a,
            _ if opts.command == "run" && !opts.path.is_empty() => {
                opts.program_args.push(a);
                opts.program_args.extend(args.by_ref());
                break;
            }
            other => return Err(format!("unknown option `{other}`")),
        }
    }
    if opts.path.is_empty() {
        return Err(String::new());
    }
    if opts.emit_object && !matches!(opts.command.as_str(), "build" | "check") {
        return Err("`--emit-object` is only valid with build or check".into());
    }
    if opts.emit_object && !opts.objects.is_empty() {
        return Err("`--emit-object` cannot be combined with `--link-object`".into());
    }
    if opts.no_runtime && !matches!(opts.command.as_str(), "build" | "run" | "check") {
        return Err("`--no-runtime` is only valid with build, run or check".into());
    }
    if opts.no_std && !(opts.emit_object || opts.no_runtime) {
        return Err("`--no-std` requires `--emit-object` or `--no-runtime`".into());
    }
    if !cfg!(feature = "llvm") && opts.command != "codecs" && (opts.backend == "llvm" || opts.emit_llvm) {
        return Err("LLVM support is disabled; rebuild with `cargo build --release --features llvm`".into());
    }
    if opts.emit_asm && opts.backend != "native" {
        return Err("`--emit-asm` requires `--backend gust`".into());
    }
    if opts.emit_llvm && opts.backend != "llvm" {
        return Err("`--emit-llvm` requires `--backend llvm`".into());
    }
    Ok(opts)
}

fn main() -> ExitCode {
    if env::args_os().nth(1).is_some_and(|a| a == "__dev_host") {
        return dev::host();
    }
    let opts = match parse_args() {
        Ok(o) => o,
        Err(msg) => {
            if !msg.is_empty() {
                eprintln!("error: {msg}\n");
            }
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let path = opts.path.as_str();
    match opts.command.as_str() {
        "dev" if opts.release || opts.output.is_some() || opts.emit_asm || opts.emit_llvm => {
            eprintln!("error: dev supports only --backend and -- ARGS");
            ExitCode::FAILURE
        }
        "dev" => dev::run(opts),
        "codecs" => {
            let prog = check(&opts);
            if prog.has_errors() {
                return report_program(&prog);
            }
            match codecs::generate(Path::new(path), &prog.files[0].module) {
                Ok(bindings) => {
                    print!("{bindings}");
                    ExitCode::SUCCESS
                }
                Err(message) => {
                    eprintln!("error: {path}: {message}");
                    ExitCode::FAILURE
                }
            }
        }
        "check" => {
            let prog = check(&opts);
            if prog.diagnostics.is_empty() {
                println!("ok: {path}");
            }
            report_program(&prog)
        }
        "build" | "run" => {
            let prog = check(&opts);
            if prog.has_errors() {
                return report_program(&prog);
            }
            if !opts.emit_object && prog.main.is_none() {
                eprintln!(
                    "error: {path} has no `main` function\n  = help: add `export function main(): void {{ ... }}`"
                );
                return ExitCode::FAILURE;
            }
            let exe = opts.output.clone().unwrap_or_else(|| {
                if opts.emit_object {
                    Path::new(path).with_extension("o")
                } else {
                    default_output(path, opts.command == "run")
                }
            });
            if let Err(e) = validate_output(&opts, &prog, &exe) {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
            let result = galec::compile(
                &prog,
                galec::Build {
                    output: exe.clone(),
                    objects: opts.objects,
                    release: opts.release,
                    backend: opts.backend,
                    emit_llvm: opts.emit_llvm,
                    emit_asm: opts.emit_asm,
                    emit_object: opts.emit_object,
                    no_runtime: opts.no_runtime,
                },
            );
            if let Err(e) = result {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
            if opts.command == "build" {
                println!("built {}", exe.display());
                return ExitCode::SUCCESS;
            }
            let status = Command::new(&exe).args(&opts.program_args).status();
            match status {
                Ok(s) => match s.code() {
                    Some(c) => ExitCode::from(c.clamp(0, 255) as u8),
                    None => ExitCode::FAILURE,
                },
                Err(e) => {
                    eprintln!("error: cannot run {}: {e}", exe.display());
                    ExitCode::FAILURE
                }
            }
        }
        "parse" | "lex" => {
            let src = match fs::read_to_string(path) {
                Ok(src) => src,
                Err(e) => {
                    eprintln!("error: cannot read {path}: {e}");
                    return ExitCode::from(2);
                }
            };
            if opts.command == "parse" {
                let (module, diags) = parse(&src);
                if diags.is_empty() {
                    println!("{module:#?}");
                }
                report(&diags, path, &src)
            } else {
                let (tokens, diags) = lex(&src);
                for t in &tokens {
                    let newline = if t.newline_before { "  (new line)" } else { "" };
                    println!("{:?}  {:?}{newline}", t.span, t.kind);
                }
                report(&diags, path, &src)
            }
        }
        other => {
            eprintln!("unknown command `{other}`\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn check(opts: &Options) -> Program {
    let path = Path::new(&opts.path);
    if opts.emit_object {
        check::check_object(path, &check::read_from_disk, opts.no_std)
    } else if opts.no_runtime {
        check::check_no_runtime(path, &check::read_from_disk, opts.no_std)
    } else {
        check::check(path, &check::read_from_disk)
    }
}

fn validate_output(opts: &Options, prog: &Program, output: &Path) -> Result<(), String> {
    // Preserve the existing --link-object collision diagnostic, including
    // names which used to be scratch paths beside the executable.
    for path in [output.to_owned(), output.with_extension("o"), output.with_extension("s"), output.with_extension("ll")]
    {
        if !opts.objects.is_empty() && path.canonicalize().is_ok_and(|p| opts.objects.contains(&p)) {
            return Err(format!("build output would overwrite an input object: {}", path.display()));
        }
    }
    let sidecar = match opts.backend.as_str() {
        "native" if opts.emit_asm => Some(output.with_extension("s")),
        "llvm" if opts.emit_llvm => Some(output.with_extension("ll")),
        _ => None,
    };
    if sidecar.as_ref().is_some_and(|p| p.as_os_str().eq_ignore_ascii_case(output.as_os_str())) {
        return Err(format!("build outputs would collide at {}", output.display()));
    }
    for path in std::iter::once(output).chain(sidecar.as_deref()) {
        if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gl") || ext.eq_ignore_ascii_case("toml"))
            || path.canonicalize().is_ok_and(|p| {
                prog.files
                    .iter()
                    .filter(|f| !f.is_std)
                    .any(|f| Path::new(&f.path).canonicalize().is_ok_and(|src| src == p))
            })
        {
            return Err(format!("refusing to overwrite source or manifest: {}", path.display()));
        }
    }
    Ok(())
}

/// `run` builds into a temporary folder. `build` writes next to the source.
fn default_output(path: &str, temporary: bool) -> PathBuf {
    let stem = Path::new(path).file_stem().map_or("main".into(), |s| s.to_string_lossy().into_owned());
    if temporary {
        let dir = env::temp_dir().join("gale-run");
        let _ = fs::create_dir_all(&dir);
        dir.join(stem)
    } else {
        Path::new(path).with_file_name(stem)
    }
}

fn report_program(prog: &Program) -> ExitCode {
    for d in &prog.diagnostics {
        let file = &prog.files[d.file];
        eprintln!("{}\n", d.diag.render(&file.path, &file.src));
    }
    summary(prog.diagnostics.len())
}

fn report(diags: &[Diagnostic], path: &str, src: &str) -> ExitCode {
    for d in diags {
        eprintln!("{}\n", d.render(path, src));
    }
    summary(diags.len())
}

fn summary(n: usize) -> ExitCode {
    match n {
        0 => ExitCode::SUCCESS,
        1 => {
            eprintln!("1 error");
            ExitCode::FAILURE
        }
        n => {
            eprintln!("{n} errors");
            ExitCode::FAILURE
        }
    }
}
