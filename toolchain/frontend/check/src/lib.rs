//! Name resolution and type checking for Gale.
//!
//! `check` loads a program from its entry file, resolves every import,
//! checks every function, and returns the typed program in `typed` form
//! together with all errors.

mod bodies;
mod derive;
pub mod program;
pub mod project;
pub mod reference;
mod resolve;
pub mod tools;
pub mod typed;
pub mod types;

use program::TypeDefKind;
use std::path::Path;
use syntax::ast::ParamMode;
use types::{INT, IntTy, Ty};

pub use program::{FileDiagnostic, Program};
pub use resolve::{Loader, STD, normalize, public_module};

enum Entry {
    Program,
    Object,
    NoRuntime,
}

/// Checks the program that starts at `entry`. `loader` reads source files.
pub fn check(entry: &Path, loader: Loader) -> Program {
    check_with(entry, loader, Entry::Program, false)
}

/// Checks native exports without requiring an entry point. `no_std` disables
/// the implicit prelude, not explicit imports of standard library modules.
pub fn check_object(entry: &Path, loader: Loader, no_std: bool) -> Program {
    check_with(entry, loader, Entry::Object, no_std)
}

/// Like `check_object`, but require the platform's native `main`.
pub fn check_no_runtime(entry: &Path, loader: Loader, no_std: bool) -> Program {
    check_with(entry, loader, Entry::NoRuntime, no_std)
}

fn check_with(entry: &Path, loader: Loader, mode: Entry, no_std: bool) -> Program {
    let mut prog = Program::default();
    let mut resolver = resolve::Resolver::load(&mut prog, entry, loader, no_std);
    let mut checker = bodies::Checker::new(&mut resolver);
    checker.check_all();
    match mode {
        Entry::Program => checker.check_main(),
        Entry::Object | Entry::NoRuntime => check_exports(&mut resolver, matches!(mode, Entry::NoRuntime)),
    }
    resolver.check_native_layouts();
    prog.diagnostics.sort_by_key(|d| (d.file, d.diag.span.start));
    prog.diagnostics
        .dedup_by(|a, b| a.file == b.file && a.diag.span == b.diag.span && a.diag.message == b.diag.message);
    prog
}

/// C entry points have no hidden result, error or `inout` parameters.
/// Gale strings, arrays and opaque handles cross the boundary as pointers.
fn scalar(prog: &Program, ty: &Ty) -> bool {
    match ty {
        Ty::Int(_) | Ty::Float(_) | Ty::Bool | Ty::Ptr(_) | Ty::Str | Ty::Array(_) | Ty::Error => true,
        Ty::Adt(id, _) => matches!(prog.types[*id].kind, TypeDefKind::Opaque),
        _ => false,
    }
}

fn check_exports(r: &mut resolve::Resolver, require_main: bool) {
    let mut has_main = false;
    for id in r.prog.native_exports().collect::<Vec<_>>() {
        let f = &r.prog.fns[id];
        let span = f.name_span;
        if require_main && Some(id) == r.prog.main {
            let i32_ty = Ty::Int(IntTy::I32);
            let args_ok = match f.params.as_slice() {
                [] => true,
                [argc, argv] => {
                    argc.ty == i32_ty
                        && argv.ty == INT
                        && argc.mode == ParamMode::Value
                        && argv.mode == ParamMode::Value
                }
                _ => false,
            };
            has_main = args_ok && f.ret == i32_ty && f.throws.is_none();
            continue;
        }
        if f.throws.is_some() {
            r.error(0, span, format!("native export `{}` cannot throw", f.name));
        } else if f.params.iter().any(|p| p.mode != ParamMode::Value || !scalar(r.prog, &p.ty))
            || !(matches!(f.ret, Ty::Void | Ty::Never) || scalar(r.prog, &f.ret))
        {
            r.error(
                0,
                span,
                format!(
                    "native export `{}` requires scalar C ABI parameters by value and a scalar or void result",
                    f.name
                ),
            );
        }
    }
    if require_main && !has_main && (r.prog.main.is_some() || !r.prog.has_errors()) {
        let span = r.prog.main.map(|id| r.prog.fns[id].name_span).unwrap_or_default();
        r.error(0, span, "`--no-runtime` requires `export function main(): i32` or `export function main(argc: i32, argv: int): i32` without `throws`");
    }
}

/// Reads files from disk.
pub fn read_from_disk(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}
