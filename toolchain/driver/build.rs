// Build the application runtime from source using this compiler. No installed
// compiler, prebuilt runtime, or shared application cache is a bootstrap input.
#[path = "src/bootstrap.rs"]
mod bootstrap;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn source(path: &Path) -> Option<String> {
    // Select one TLS implementation at compile time, never on handshake failure.
    if cfg!(target_os = "linux") && path.file_name()?.to_str()? == "http_stream.gl" {
        return check::read_from_disk(&path.with_file_name("http_linux_stream.gl"));
    }
    check::read_from_disk(path)
}

fn runtime(out: &Path, llvm: bool) -> PathBuf {
    let os = if cfg!(target_os = "macos") { "darwin" } else { "linux" };
    let dir = out.join(if llvm { "llvm" } else { "native" });
    fs::create_dir_all(&dir).unwrap();
    let archive = dir.join("libgale.a");
    let mut ar = Command::new("ar");
    ar.arg("crs").arg(&archive);
    for module in [os, "entry", "core", "values", "task", "fs", "terminal", "pty", "command", "net", "http"] {
        let path = PathBuf::from(format!("../../runtime/{module}.gl"));
        let prog = check::check_object(&path, &source, module == os || matches!(module, "entry" | "core"));
        // fs.gl reads the modern Darwin stat and dirent layouts. Intel Macs
        // keep the older layouts under the unsuffixed names. Only adjust the
        // runtime's imports, never symbols in a user's extern "C" block.
        #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
        let prog = {
            let mut prog = prog;
            if module == "fs" {
                for f in &mut prog.fns {
                    if f.kind == check::program::FnKind::ExternC
                        && matches!(f.name.as_str(), "stat" | "lstat" | "fstat" | "scandir")
                    {
                        f.name.push_str("$INODE64");
                    }
                }
            }
            prog
        };
        let object = dir.join(format!("{module}.o"));
        bootstrap::emit(&prog, &object, None, llvm);
        ar.arg(object);
    }
    // Rebuilding in place would keep removed members and stale ABI symbols.
    if archive.exists() {
        fs::remove_file(&archive).unwrap();
    }
    assert!(ar.status().expect("cannot run ar").success(), "runtime archive failed");
    archive
}

fn main() {
    assert_eq!(
        env::var("HOST").unwrap(),
        env::var("TARGET").unwrap(),
        "Gale backends currently generate host code only"
    );
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    compile_error!("Gale requires macOS or Linux");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=../../runtime");
    println!("cargo:rerun-if-changed=../../std");
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    if cfg!(feature = "portable") {
        let origin = if cfg!(target_os = "macos") { "@loader_path" } else { "$ORIGIN" };
        println!("cargo:rustc-link-arg-bin=glc=-Wl,-rpath,{origin}/lib");
    }
    // Bootstrap the tools with the same backend that glc selects by default.
    let archive = runtime(&out, bootstrap::USE_LLVM);
    println!("cargo:rustc-env=GALE_TOOL_ARCHIVE={}", archive.display());
    println!("cargo:rerun-if-changed=../../tools/glc/gale.toml");
    bootstrap::tool("glc", "../../tools/glc/src", &archive);
    #[cfg(feature = "llvm")]
    println!("cargo:rustc-env=GALE_LLVM_ARCHIVE={}", archive.display());
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let archive = if bootstrap::USE_LLVM { runtime(&out, false) } else { archive };
    println!("cargo:rustc-env=GALE_ARCHIVE={}", archive.display());
}
