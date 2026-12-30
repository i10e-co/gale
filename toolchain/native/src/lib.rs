//! Gust, Gale’s native code generator: from the typed program to an AArch64
//! executable or standalone object. Portable kits use LLVM as the assembler.
//!
//! The steps are lowering (`lower`), optimization (`opt`), and the
//! backend (`arm64`), which writes assembly for the system assembler `as`.

mod arm64;
mod helpers;
mod intrinsics;
mod layout;
mod lower;
pub mod mir;
mod opt;

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use check::Program;

#[path = "../../runtime.rs"]
mod runtime;

#[derive(Default)]
pub struct BuildOptions {
    pub output: PathBuf,
    pub objects: Vec<PathBuf>,
    pub runtime: Option<PathBuf>,
    pub release: bool,
    pub emit_asm: bool,
    pub emit_object: bool,
}

/// Write the root file's native exports, without an entry shim or link step.
pub fn emit_object(prog: &Program, output: &Path, release: bool) -> Result<(), String> {
    build(prog, &BuildOptions { output: output.into(), release, emit_object: true, ..Default::default() })
}

pub fn build(prog: &Program, opts: &BuildOptions) -> Result<(), String> {
    if !(cfg!(target_arch = "aarch64") && cfg!(target_os = "macos")) {
        return Err("the native code generator supports only macOS on Apple silicon; use `--backend llvm`".into());
    }
    if prog.has_errors() {
        return Err("cannot compile a program with errors".into());
    }
    let main = if opts.runtime.is_some() { Some(prog.main.ok_or("the program has no `main` function")?) } else { None };
    let mut module = lower::Lower::new(prog).run(main);
    opt::optimize(&mut module, opts.release);
    if env::var("GALE_DUMP_MIR").is_ok() {
        for f in &module.funcs {
            eprintln!("{f}");
        }
    }
    let strings = arm64::trap_strings(&module);
    module.data.extend(strings);
    let mut em = arm64::Emitter::new(&module, opts.runtime.is_none());
    em.module(&module);
    if opts.emit_asm {
        fs::write(opts.output.with_extension("s"), &em.out).map_err(|e| e.to_string())?;
    }
    runtime::build(prog, &opts.output, &opts.objects, opts.runtime.as_deref(), opts.emit_object, None, |obj| {
        assemble(obj, &em.out)
    })
}

fn assemble(obj: &Path, assembly: &str) -> Result<(), String> {
    #[cfg(feature = "portable")]
    if runtime::kit().is_some() {
        return llvm::assemble(obj, assembly);
    }
    // Feed the assembler directly so the standalone API never needs a
    // predictable scratch path next to its caller's output.
    let mut assembler = Command::new("as")
        .args(["-arch", "arm64"])
        .env("MACOSX_DEPLOYMENT_TARGET", runtime::deployment_target())
        .arg("-o")
        .arg(obj)
        .arg("-")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run the assembler `as`: {e}"))?;
    let write = assembler.stdin.take().unwrap().write_all(assembly.as_bytes());
    let status = assembler.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("internal compiler error: the assembler rejected the generated code".into());
    }
    write.map_err(|e| format!("cannot send assembly to `as`: {e}"))
}

/// Dev-only dispatch. Keep original symbol references (including stored
/// closure pointers) directed at tiny tail stubs. Only rename the definitions.
/// No cross-function optimization: inlining would bypass the patch boundary.
pub fn dev_object(prog: &Program, output: &Path) -> Result<Vec<String>, String> {
    use std::fmt::Write;
    if !cfg!(all(target_arch = "aarch64", target_os = "macos")) {
        return Err("the native backend requires Apple silicon; use --backend llvm".into());
    }
    let mut slots = Vec::new();
    let mut m = lower::Lower::new(prog).dev(prog.main.ok_or("missing main")?, &mut slots);
    let targets: std::collections::HashMap<_, _> = slots.iter().enumerate().map(|(i, (name, _))| (name, i)).collect();
    for f in &mut m.funcs {
        if let Some(i) = targets.get(&f.name) {
            f.name = format!("_gale_dev_impl_{i}");
            f.exported = true;
        }
    }
    let strings = arm64::trap_strings(&m);
    m.data.extend(strings);
    let mut em = arm64::Emitter::new(&m, false);
    em.module(&m);
    em.out.push_str("\n.data\n.globl _gale_dev_root\n.p2align 3\n_gale_dev_root: .quad 0\n.text\n");
    for (i, (name, _)) in slots.iter().enumerate() {
        // x16/x17 are ABI scratch registers. Preserve all arguments, the
        // hidden aggregate return pointer, stack arguments and link register.
        writeln!(em.out,".p2align 2\n{name}:\n adrp x16, _gale_dev_root@PAGE\n ldr x16, [x16, _gale_dev_root@PAGEOFF]\n ldar x16, [x16]").unwrap();
        if i >= 4096 {
            if i / 512 > 4095 {
                return Err("too many hot functions".into());
            }
            writeln!(em.out, " add x16, x16, #{}, lsl #12", i / 512).unwrap();
        }
        let index = if i < 4096 { i } else { i % 512 };
        writeln!(em.out, " ldr x17, [x16, #{}]\n br x17", index * 8).unwrap();
    }
    assemble(output, &em.out)?;
    Ok(slots.into_iter().map(|(_, key)| key).collect())
}
