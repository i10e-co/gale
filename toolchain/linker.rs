//! System linking for both code generators, with an optional runtime archive.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

// Match Rust's macOS aarch64 baseline unless the caller explicitly selects a target.
pub fn deployment_target() -> String {
    env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "11.0".into())
}

// Resolve only relative to the real compiler, never the user's project or
// PATH. Unpackaged Cargo builds continue to use the platform toolchain.
const LINKER: &str = "rustlib/host/bin/rust-lld";
const LINUX_LOADER: &str =
    if cfg!(target_arch = "aarch64") { "/lib/ld-linux-aarch64.so.1" } else { "/lib64/ld-linux-x86-64.so.2" };

pub fn kit() -> Option<PathBuf> {
    if !cfg!(feature = "portable") {
        return None;
    }
    // macOS may return the installation symlink, not the executable in the kit.
    let lib = env::current_exe().ok()?.canonicalize().ok()?.parent()?.join("lib");
    lib.join(LINKER).is_file().then_some(lib)
}

fn bundled_linker(lib: &Path) -> Command {
    let mut ld = Command::new(lib.join(LINKER));
    if cfg!(target_os = "macos") {
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x86_64" };
        let version = deployment_target();
        ld.args(["-flavor", "darwin", "-arch", arch, "-platform_version", "macos", &version, &version])
            .args(["-dead_strip", "-u", "_main", "-Z", "-syslibroot"])
            .arg(lib)
            .arg(lib.join("libSystem.tbd"));
    } else {
        ld.args(["-flavor", "gnu", "-pie", "--dynamic-linker", LINUX_LOADER, "--eh-frame-hdr"])
            .args(["-z", "relro", "-z", "now", "-u", "main", "--gc-sections", "--as-needed"])
            .arg(lib.join("Scrt1.o"));
        if cfg!(target_arch = "x86_64") {
            // A .bss-only segment must start on a page boundary under Rosetta.
            ld.args(["-z", "separate-loadable-segments"]);
        }
    }
    ld
}

fn sdk(option: &str) -> Result<String, String> {
    let out = Command::new("xcrun")
        .args(["--sdk", "macosx", option])
        .output()
        .map_err(|e| format!("cannot find macOS developer tools: {e}"))?;
    if !out.status.success() {
        return Err(format!("cannot locate the macOS SDK: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Produce an object, overlapping macOS SDK discovery with assembly or LLVM
/// optimization. Object-only builds (including bootstrap) need no linker.
pub fn build(
    prog: &check::Program,
    output: &Path,
    objects: &[PathBuf],
    archive: Option<&Path>,
    emit_object: bool,
    sanitize: Option<&str>,
    emit: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    if emit_object {
        return emit(output);
    }
    let obj = output.with_extension("o");
    let bundled = kit().filter(|_| sanitize.is_none());
    let mut link = if let Some(lib) = &bundled {
        emit(&obj)?;
        bundled_linker(lib)
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) && sanitize.is_none() {
        // Keep the SDK lookup local to this build. Reap the worker even on
        // failure, and report code generation errors before linker errors.
        let (version, path) = std::thread::scope(|scope| {
            let query = || -> Result<_, String> { Ok((sdk("--show-sdk-version")?, sdk("--show-sdk-path")?)) };
            let worker = std::thread::Builder::new().spawn_scoped(scope, query);
            emit(&obj)?;
            match worker {
                Ok(handle) => handle.join().map_err(|_| "SDK lookup failed".to_owned())?,
                Err(_) => query(),
            }
        })?;
        // Let ld consume the active SDK's stub libraries directly, without a C compiler driver.
        let mut ld = Command::new("ld");
        ld.args(["-arch", "arm64", "-platform_version", "macos"])
            .arg(deployment_target())
            .arg(version)
            .arg("-syslibroot")
            .arg(path)
            .args(["-dead_strip", "-u", "_main", "-lSystem"]);
        ld
    } else {
        emit(&obj)?;
        // The host driver supplies platform startup objects and sanitizer libraries.
        let mut driver = Command::new("cc");
        if let Some(s) = sanitize {
            driver.arg(format!("-fsanitize={s}"));
        }
        if cfg!(target_os = "macos") {
            driver.args(["-Wl,-u,_main", "-Wl,-dead_strip"]);
        } else {
            driver.args(["-Wl,-u,main", "-Wl,--gc-sections", "-Wl,--as-needed"]);
        }
        driver
    };
    let http = prog.files.iter().any(|f| f.is_std && f.path == "std/http");
    // A native executable has the same public roots as its standalone
    // object. Keep uncalled exports alive across the linker's dead stripping.
    if archive.is_none() {
        for id in prog.native_exports().filter(|&id| Some(id) != prog.main) {
            let name = &prog.fns[id].name;
            let symbol = if cfg!(target_os = "macos") { format!("_{name}") } else { name.clone() };
            link.arg("-u").arg(symbol);
        }
    }
    link.arg(&obj).args(objects).arg("-o").arg(output);
    if let Some(archive) = archive {
        link.arg(archive);
    }
    if prog.files.iter().any(|f| f.is_std && f.path == "std/durable/adapters/sqlite") {
        if cfg!(target_os = "macos") {
            if let Some(lib) = &bundled {
                link.arg(lib.join("sqlite3.tbd"));
            } else {
                link.arg("-lsqlite3");
            }
        } else {
            link.arg("-l:libsqlite3.so.0");
        }
    }
    if let Some(lib) = &bundled {
        if cfg!(target_os = "macos") {
            if http {
                link.arg(lib.join("Security.tbd")).arg(lib.join("CoreFoundation.tbd"));
            }
        } else {
            // Use runtime sonames, not development symlinks. Since glibc
            // 2.34, libc also provides pthread and dl.
            let triple = if cfg!(target_arch = "aarch64") { "aarch64-linux-gnu" } else { "x86_64-linux-gnu" };
            let dirs = [
                Path::new("/lib").join(triple),
                Path::new("/usr/lib").join(triple),
                PathBuf::from("/lib64"),
                PathBuf::from("/usr/lib64"),
                PathBuf::from("/lib"),
                PathBuf::from("/usr/lib"),
            ];
            for dir in &dirs {
                link.arg("-L").arg(dir);
            }
            if http {
                // Prefer the OS libraries so security updates apply to existing
                // apps. On minimal systems, link the kit's static pair instead.
                if let Some(dir) =
                    dirs.iter().find(|dir| dir.join("libssl.so.3").is_file() && dir.join("libcrypto.so.3").is_file())
                {
                    link.arg(dir.join("libssl.so.3")).arg(dir.join("libcrypto.so.3"));
                } else {
                    link.arg(lib.join("libssl.a")).arg(lib.join("libcrypto.a"));
                    // Some OpenSSL builds enable compression. zlib is already
                    // required by LLD; ship Zstandard only for builds using it.
                    if lib.join("libzstd.a").is_file() {
                        link.arg(lib.join("libzstd.a"));
                    }
                    link.arg("-l:libz.so.1");
                }
            }
            link.args(["-l:libm.so.6", "-l:libc.so.6"]).arg(lib.join("libc_nonshared.a")).arg(LINUX_LOADER);
            if cfg!(target_arch = "aarch64") {
                // Arm atomics used by static libraries have out-of-line helpers.
                link.arg(lib.join("libgcc.a"));
            }
        }
    } else if cfg!(target_os = "macos") {
        if http {
            link.args(["-framework", "Security", "-framework", "CoreFoundation"]);
        }
    } else {
        if http {
            link.args(["-lssl", "-lcrypto"]);
        }
        if archive.is_some() {
            link.args(["-ldl", "-lrt", "-lutil", "-lpthread"]);
        }
        link.arg("-lm");
    }
    let result = link.status();
    let _ = fs::remove_file(obj);
    let status = result.map_err(|e| format!("cannot run linker {:?}: {e}", link.get_program()))?;
    if !status.success() {
        return Err(if http && bundled.is_none() && !cfg!(target_os = "macos") {
            "linking failed (std/http requires system OpenSSL libssl and libcrypto)"
        } else {
            "linking failed"
        }
        .into());
    }
    Ok(())
}
