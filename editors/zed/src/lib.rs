//! The Zed extension for Gale. Zed runs this code as WebAssembly to find
//! and start the `gale-lsp` language server.

use zed_extension_api::{self as zed, LanguageServerId, Result, settings::LspSettings};

const SERVER: &str = "gale-lsp";

struct Gale;

impl Gale {
    fn server_path(binary_path: Option<String>, worktree: &zed::Worktree) -> Result<String> {
        if let Some(path) = binary_path {
            return Ok(path);
        }
        if let Some(path) = worktree.which(SERVER) {
            return Ok(path);
        }
        let (os, arch) = zed::current_platform();
        let os = match os {
            zed::Os::Mac => "macos",
            zed::Os::Linux => "linux",
            _ => return Err("Gale requires macOS or Linux".into()),
        };
        let arch = match arch {
            zed::Architecture::Aarch64 => "arm64",
            zed::Architecture::X8664 => "x64",
            _ => return Err("Unsupported Gale architecture".into()),
        };
        let version = env!("CARGO_PKG_VERSION");
        let dir = format!("gale-{version}-{os}-{arch}");
        let server = format!("{dir}/gale-lsp");
        let query = format!("{dir}/gale-query");
        let complete = || [&server, &query].iter().all(|path| std::path::Path::new(path).is_file());
        if !complete() {
            let url =
                format!("https://github.com/i10e-co/gale/releases/download/v{version}/gale-lsp-{os}-{arch}.tar.gz");
            let staging = format!("{dir}.partial");
            if std::path::Path::new(&staging).exists() {
                std::fs::remove_dir_all(&staging).map_err(|e| e.to_string())?;
            }
            zed::download_file(&url, &staging, zed::DownloadedFileType::GzipTar).map_err(|e| {
                format!("Cannot download {url}: {e}. Set lsp.gale-lsp.binary.path to use a local build.")
            })?;
            for name in [SERVER, "gale-query"] {
                let path = format!("{staging}/{name}");
                if !std::path::Path::new(&path).is_file() {
                    return Err(format!("Missing {name} in {url}"));
                }
                zed::make_file_executable(&path)?;
            }
            if std::path::Path::new(&dir).exists() {
                std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
            }
            std::fs::rename(staging, &dir).map_err(|e| e.to_string())?;
        }
        Ok(server)
    }
}

impl zed::Extension for Gale {
    fn new() -> Self {
        Gale
    }

    fn language_server_command(&mut self, id: &LanguageServerId, worktree: &zed::Worktree) -> Result<zed::Command> {
        let binary = LspSettings::for_worktree(id.as_ref(), worktree).ok().and_then(|s| s.binary);
        let path = binary.as_ref().and_then(|b| b.path.clone());
        let args = binary.as_ref().and_then(|b| b.arguments.clone()).unwrap_or_default();
        let mut env = worktree.shell_env();
        if let Some(extra) = binary.and_then(|b| b.env) {
            env.extend(extra);
        }
        Ok(zed::Command { command: Self::server_path(path, worktree)?, args, env })
    }
}

zed::register_extension!(Gale);
