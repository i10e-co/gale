//! Code generation for Gale through LLVM.
//!
//! Generate the functions reachable from the runtime entry shim or native
//! exports, optimize, write an object file and optionally link an executable.

mod dev;
mod functions;
mod generator;

use std::env;
use std::path::{Path, PathBuf};

use inkwell::OptimizationLevel;
use inkwell::context::Context;
use inkwell::passes::PassBuilderOptions;
use inkwell::targets::{CodeModel, FileType, InitializationConfig, RelocMode, Target, TargetMachine};

use check::Program;

#[path = "../../runtime.rs"]
mod runtime;

#[derive(Default)]
pub struct BuildOptions {
    pub output: PathBuf,
    pub objects: Vec<PathBuf>,
    pub runtime: Option<PathBuf>,
    pub release: bool,
    pub emit_llvm: bool,
    pub emit_object: bool,
    /// Build kit components for the architecture, not the release runner's CPU.
    pub baseline_cpu: bool,
}

/// Write the root file's native exports, without an entry shim or link step.
pub fn emit_object(prog: &Program, output: &Path, release: bool) -> Result<(), String> {
    build(prog, &BuildOptions { output: output.into(), release, emit_object: true, ..Default::default() })
}

// The distribution uses only the public, architecture-specific C API. It
// doesn't need llvm-sys's C wrappers around the host's development headers.
fn machine(release: bool, baseline_cpu: bool) -> Result<TargetMachine, String> {
    #[cfg(target_arch = "aarch64")]
    Target::initialize_aarch64(&InitializationConfig::default());
    #[cfg(target_arch = "x86_64")]
    Target::initialize_x86(&InitializationConfig::default());
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    Target::initialize_native(&InitializationConfig::default())?;
    let triple = if cfg!(target_os = "macos") {
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x86_64" };
        inkwell::targets::TargetTriple::create(&format!("{arch}-apple-macosx{}", runtime::deployment_target()))
    } else {
        TargetMachine::get_default_triple()
    };
    let target = Target::from_triple(&triple).map_err(|e| e.to_string())?;
    let level = if release { OptimizationLevel::Aggressive } else { OptimizationLevel::Less };
    // glc and the bundled runtime must also run on machines without the
    // builder's instruction extensions. User programs still target their host.
    let (cpu, features) = if baseline_cpu {
        let cpu = if cfg!(target_arch = "x86_64") { "x86-64" } else { "generic" };
        (cpu.to_owned(), String::new())
    } else {
        (TargetMachine::get_host_cpu_name().to_string(), TargetMachine::get_host_cpu_features().to_string())
    };
    target
        .create_target_machine(&triple, &cpu, &features, level, RelocMode::PIC, CodeModel::Default)
        .ok_or("LLVM cannot make code for this computer".into())
}

/// Assemble the native backend's output in memory. No host assembler or SDK.
#[cfg(feature = "portable")]
pub fn assemble(output: &Path, assembly: &str) -> Result<(), String> {
    let machine = machine(false, false)?;
    let ctx = Context::create();
    let module = ctx.create_module("gale");
    module.set_triple(&machine.get_triple());
    module.set_data_layout(&machine.get_target_data().get_data_layout());
    module.set_inline_assembly(assembly);
    machine.write_to_file(&module, FileType::Object, output).map_err(|e| e.to_string())
}

/// Builds a checked program, optionally stopping before the link step.
pub fn build(prog: &Program, opts: &BuildOptions) -> Result<(), String> {
    compile(prog, opts, false).map(|_| ())
}

/// Write a PIC application object with `gale_entry`, without linking. Key i
/// names the instance exported as `gale_dev_impl_{i}`. Before entry the host
/// must patch `gale_dev_root` with the address of its atomic table pointer.
pub fn dev_object(prog: &Program, output: &Path) -> Result<Vec<String>, String> {
    let opts = BuildOptions { output: output.into(), emit_object: true, ..Default::default() };
    compile(prog, &opts, true)
}

fn compile(prog: &Program, opts: &BuildOptions, dev: bool) -> Result<Vec<String>, String> {
    if prog.has_errors() {
        return Err("cannot compile a program with errors".into());
    }
    let machine = machine(opts.release, opts.baseline_cpu)?;
    let triple = machine.get_triple();

    let ctx = Context::create();
    // The generator borrows the program for the lifetime of the context.
    let prog: &Program = unsafe { &*(prog as *const Program) };
    let ctx_ref: &Context = unsafe { &*(&ctx as *const Context) };
    let app = dev || opts.runtime.is_some();
    let mut g = generator::Gen::new(ctx_ref, prog, machine.get_target_data(), !app);
    g.module.set_triple(&triple);
    g.module.set_data_layout(&machine.get_target_data().get_data_layout());
    let mut keys = Vec::new();
    let root = dev.then(|| g.dev_root());
    if app {
        g.gen_entry(prog.main.ok_or("the program has no `main` function")?);
    } else {
        // Reserve every public name before any body can call a runtime or
        // foreign function with that name.
        for id in prog.native_exports() {
            let f = g.instance(id, &[]);
            f.set_linkage(inkwell::module::Linkage::External);
            f.as_global_value().set_name(&prog.fns[id].name);
            g.native_attributes(id, |loc, attr| f.add_attribute(loc, attr));
        }
    }
    loop {
        if let Some((id, targs, f)) = g.queue.pop_front() {
            if let Some(root) = root
                && Some(id) != prog.main
                && !prog.files[prog.fns[id].file].is_std
            {
                let body = g.dev_stub(root, f, keys.len());
                keys.push(format!("fn:{id}:{targs:?}"));
                g.gen_fn(id, targs, body);
                body.set_linkage(inkwell::module::Linkage::External);
            } else {
                g.gen_fn(id, targs, f);
            }
            continue;
        }
        if let Some((id, subst, f, file)) = g.lambda_queue.pop_front() {
            if let Some(root) = root
                && !prog.files[file].is_std
            {
                let body = g.dev_stub(root, f, keys.len());
                let mut sorted: Vec<_> = subst.iter().collect();
                sorted.sort();
                keys.push(format!("lambda:{id}:{sorted:?}"));
                g.gen_lambda_body(id, subst, body, file);
                body.set_linkage(inkwell::module::Linkage::External);
            } else {
                g.gen_lambda_body(id, subst, f, file);
            }
            continue;
        }
        break;
    }

    if let Some(message) = g.abi_error.into_inner() {
        return Err(message);
    }
    let ll_path = opts.output.with_extension("ll");
    if let Err(e) = g.module.verify() {
        return Err(format!("internal compiler error: the generated code is not valid\n{}", e.to_string()));
    }
    // Sanitizer linkage is optional; it does not instrument the embedded archive.
    let sanitize = env::var("GALE_SANITIZE").ok().filter(|s| !s.is_empty());
    runtime::build(
        prog,
        &opts.output,
        &opts.objects,
        opts.runtime.as_deref(),
        opts.emit_object,
        sanitize.as_deref(),
        |obj| {
            let passes = if opts.release { "default<O3>" } else { "default<O1>" };
            g.module.run_passes(passes, &machine, PassBuilderOptions::create()).map_err(|e| e.to_string())?;
            // ELF linkers collect sections rather than individual symbols. Runtime
            // objects contain many independent exports; selecting one should not keep
            // its unrelated siblings alive. Mach-O already has per-symbol subsections.
            if cfg!(target_os = "linux") && opts.emit_object {
                for f in g.module.get_functions().filter(|f| f.count_basic_blocks() != 0) {
                    let section = format!(".text.{}", f.get_name().to_string_lossy());
                    f.as_global_value().set_section(Some(&section));
                }
            }
            if opts.emit_llvm {
                g.module.print_to_file(&ll_path).map_err(|e| e.to_string())?;
            }
            machine.write_to_file(&g.module, FileType::Object, obj).map_err(|e| e.to_string())
        },
    )?;
    Ok(keys)
}
