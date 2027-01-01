//! Common build path for single files and projects.
mod bootstrap;
pub use gale_observations::{observations, trace};
pub mod otel;
use std::path::{Path, PathBuf};

/// Compile a sibling Cargo target with the exact host runtime from this build.
pub fn build_tool(name: &str, source: &str) {
    bootstrap::tool(name, source, Path::new(env!("GALE_TOOL_ARCHIVE")));
}

#[derive(Default)]
pub struct Build {
    pub output: PathBuf,
    pub objects: Vec<PathBuf>,
    pub release: bool,
    pub backend: String,
    pub emit_llvm: bool,
    pub emit_asm: bool,
    pub emit_object: bool,
    pub no_runtime: bool,
}

pub fn compile(prog: &check::Program, opts: Build) -> Result<(), String> {
    if !opts.emit_object && prog.main.is_none() {
        return Err("no main function; add `export function main(): void { ... }`".into());
    }
    // Stage intermediate and final products together. A build of `foo` must
    // not consume or unlink a previously emitted `foo.o` or `foo.s`.
    let parent = opts.output.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let private = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
    let output = private.path().join(if opts.emit_object { "module.o" } else { "module" });
    let runtime = if opts.emit_object || opts.no_runtime {
        None
    } else {
        // Never link a stale or user-supplied runtime from a shared cache.
        let archive = private.path().join("libgale.a");
        let bytes: &[u8] = match opts.backend.as_str() {
            #[cfg(feature = "llvm")]
            "llvm" => include_bytes!(env!("GALE_LLVM_ARCHIVE")),
            _ => include_bytes!(env!("GALE_ARCHIVE")),
        };
        std::fs::write(&archive, bytes).map_err(|e| format!("cannot prepare runtime: {e}"))?;
        Some(archive)
    };
    match opts.backend.as_str() {
        #[cfg(feature = "llvm")]
        "llvm" => llvm::build(
            prog,
            &llvm::BuildOptions {
                output: output.clone(),
                emit_object: opts.emit_object,
                objects: opts.objects,
                runtime,
                release: opts.release,
                emit_llvm: opts.emit_llvm,
                baseline_cpu: false,
            },
        ),
        #[cfg(not(feature = "llvm"))]
        "llvm" => Err("LLVM support is disabled; rebuild with `cargo build --release --features llvm`".into()),
        "native" => native::build(
            prog,
            &native::BuildOptions {
                output: output.clone(),
                emit_object: opts.emit_object,
                objects: opts.objects,
                runtime,
                release: opts.release,
                emit_asm: opts.emit_asm,
            },
        ),
        other => Err(format!("unknown backend `{other}`; expected native or llvm")),
    }?;
    let publish =
        |from: &Path, to: &Path| std::fs::rename(from, to).map_err(|e| format!("cannot write {}: {e}", to.display()));
    if opts.emit_asm && opts.backend == "native" {
        publish(&output.with_extension("s"), &opts.output.with_extension("s"))?;
    }
    if opts.emit_llvm && opts.backend == "llvm" {
        publish(&output.with_extension("ll"), &opts.output.with_extension("ll"))?;
    }
    publish(&output, &opts.output)
}
