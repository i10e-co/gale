//! Host objects for both runtime bootstrap and Cargo-distributed Gale tools.
use std::path::{Path, PathBuf};

pub const USE_LLVM: bool = cfg!(feature = "llvm");

#[cfg(not(any(feature = "llvm", all(target_os = "macos", target_arch = "aarch64"))))]
compile_error!("Gust-only builds require Apple silicon macOS; enable the default LLVM feature");

pub fn emit(prog: &check::Program, output: &Path, runtime: Option<PathBuf>, llvm: bool) {
    if prog.has_errors() {
        for d in &prog.diagnostics {
            let f = &prog.files[d.file];
            let line = f.src[..d.diag.span.start as usize].bytes().filter(|&b| b == b'\n').count() + 1;
            eprintln!("{}:{line}: {}", f.path, d.diag.message);
        }
        panic!("invalid Gale bootstrap source");
    }
    if llvm {
        #[cfg(feature = "llvm")]
        return llvm::build(
            prog,
            &llvm::BuildOptions {
                output: output.into(),
                runtime,
                release: true,
                baseline_cpu: cfg!(feature = "portable"),
                emit_object: true,
                ..Default::default()
            },
        )
        .expect("LLVM bootstrap compilation failed");
        #[cfg(not(feature = "llvm"))]
        panic!("LLVM support is disabled; enable --features llvm");
    }
    native::build(
        prog,
        &native::BuildOptions {
            output: output.into(),
            runtime,
            release: true,
            emit_object: true,
            ..Default::default()
        },
    )
    .expect("native bootstrap compilation failed");
}

// Only Cargo controls installation paths. The tool's main and every operation
// it performs are compiled as an ordinary Gale program, not a Rust wrapper.
pub fn tool(name: &str, source: &str, archive: &Path) {
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let object = out.join(format!("{name}.o"));
    println!("cargo:rerun-if-changed={source}");
    let prog = check::check(&Path::new(source).join("main.gl"), &check::read_from_disk);
    emit(&prog, &object, Some(archive.into()), USE_LLVM);
    println!("cargo:rustc-link-arg-bin={name}={}", object.display());
    println!("cargo:rustc-link-arg-bin={name}={}", archive.display());
    if cfg!(target_os = "linux") {
        // Select the input filter only for the two Gale binaries, not the
        // compiler, query helper, build scripts, tests or user programs.
        let filter = Path::new(env!("CARGO_MANIFEST_DIR")).join("linux-link");
        println!("cargo:rerun-if-changed={}/ld.bfd", filter.display());
        println!("cargo:rustc-link-arg-bin={name}=-fuse-ld=bfd");
        println!("cargo:rustc-link-arg-bin={name}=-B{}/", filter.display());
        // A driver that skips the filter must fail, not silently link libstd.
        println!("cargo:rustc-link-arg-bin={name}=-Wl,--gale-tool");
        for lib in ["-lm", "-ldl", "-lpthread", "-lc"] {
            println!("cargo:rustc-link-arg-bin={name}={lib}");
        }
    }
}
