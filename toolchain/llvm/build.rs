use std::{env, fs, path::Path, process::Command};

fn main() {
    if !cfg!(feature = "portable") {
        return;
    }
    // Release kits ship the Rust distribution's LLVM and matching LLD. Use
    // that exact C ABI at bootstrap too, never a second copy from the host.
    let rustc = env::var_os("RUSTC").unwrap();
    let output = |args: &[&str]| {
        let result = Command::new(&rustc).args(args).output().unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout).unwrap()
    };
    assert!(
        output(&["-vV"]).lines().any(|s| s.starts_with("LLVM version: 23.1.")),
        "Gale distribution builds require Rust with LLVM 23.1"
    );
    let lib = Path::new(output(&["--print", "sysroot"]).trim()).join("lib");
    let name = if cfg!(target_os = "macos") {
        "LLVM".to_owned()
    } else {
        // On Linux libLLVM-23-rust-<version>.so is a linker script pointing
        // to the versioned shared object that the packager copies.
        fs::read_dir(&lib)
            .unwrap()
            .filter_map(|e| e.unwrap().file_name().into_string().ok())
            .find(|n| n.starts_with("libLLVM-23-rust-") && n.ends_with(".so"))
            .expect("missing rustc LLVM linker script")
            .trim_start_matches("lib")
            .trim_end_matches(".so")
            .to_owned()
    };
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=dylib={name}");
}
