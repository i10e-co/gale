//! The optimizer. Each pass rewrites one function, and the pass order is
//! fixed. `GALE_NO_OPT=1` turns every pass off, which helps to find a
//! pass that breaks a program.

// The passes change `f.blocks` while they walk it, so they loop over
// block indexes.
#![allow(clippy::needless_range_loop)]

pub mod cfg;
pub mod dup;
pub mod frozen;
pub mod gvn;
pub mod inline;
pub mod jam;
pub mod layout;
pub mod licm;
pub mod mem2reg;
pub mod range;
pub mod rotate;
pub mod sched;
pub mod simplify;
pub mod sink;
pub mod specialize;
pub mod strength;

use std::collections::HashSet;

use crate::mir::{Func, Inst, Module, Target};

/// Propagate raw effects *before* the first GVN/LICM pass. A Gale wrapper
/// may pass an integer address through any number of calls without `inout`.
/// Inlining later preserves the callee's barriers. Only indirect calls need
/// to be conservative when the actual target is unknown.
fn raw_effects(m: &mut Module) {
    let mut raw = HashSet::new();
    for f in &m.funcs {
        if f.blocks.iter().flat_map(|b| &b.insts).any(|i| matches!(i, Inst::Call { effect, .. } if effect.raw)) {
            raw.insert(f.name.clone());
        }
    }
    if raw.is_empty() {
        return;
    }
    loop {
        let before = raw.len();
        for f in &mut m.funcs {
            for i in f.blocks.iter_mut().flat_map(|b| &mut b.insts) {
                if let Inst::Call { f: target, effect, .. } = i
                    && !effect.raw
                    && (matches!(target, Target::Indirect(_))
                        || matches!(target, Target::Direct(name) if raw.contains(name)))
                {
                    effect.raw = true;
                    raw.insert(f.name.clone());
                }
            }
        }
        if before == raw.len() {
            break;
        }
    }
}

pub fn optimize(m: &mut Module, _release: bool) {
    if std::env::var("GALE_NO_OPT").is_ok() {
        return;
    }
    raw_effects(m);
    for f in &mut m.funcs {
        function(f);
    }
    if std::env::var("GALE_NO_SPEC").is_err() && specialize::run(m) {
        for f in &mut m.funcs {
            function(f);
        }
    }
    if std::env::var("GALE_NO_SELF").is_err() && inline::run_self(m) {
        for f in &mut m.funcs {
            function(f);
        }
    }
    // Inline twice: the first round makes some callers small enough to
    // inline in the second.
    for _ in 0..2 {
        if std::env::var("GALE_NO_INLINE").is_ok() || !inline::run(m) {
            break;
        }
        for f in &mut m.funcs {
            function(f);
        }
    }
    // After inlining: the inliner maps the areas of a callee's parameters
    // into the caller, and expects array areas there.
    if std::env::var("GALE_NO_FROZEN").is_err() {
        for f in &mut m.funcs {
            if frozen::run(f) {
                function(f);
            }
        }
    }
    if std::env::var("GALE_NO_JAM").is_err() {
        for f in &mut m.funcs {
            if jam::run(f) {
                function(f);
            }
        }
    }
}

fn function(f: &mut Func) {
    simplify::remove_unreachable(f);
    mem2reg::run(f);
    simplify::run(f);
    strength::run(f);
    simplify::run(f);
    gvn::run(f);
    simplify::run(f);
    // Twice: the first round can move a slot address that a uniqueness
    // test in the second round needs outside the loop.
    for _ in 0..2 {
        licm::run(f);
        gvn::run(f);
        simplify::run(f);
        mem2reg::run(f);
        simplify::run(f);
    }
    if std::env::var("GALE_NO_SINK").is_err() && sink::run(f) {
        simplify::run(f);
    }
    if std::env::var("GALE_NO_RANGE").is_err() && range::run(f) {
        simplify::run(f);
    }
    // Division by a constant becomes a multiply and shifts. Loop motion
    // then moves the new constants out of loops.
    strength::divs(f);
    licm::run(f);
    gvn::run(f);
    simplify::run(f);
    if std::env::var("GALE_NO_ROTATE").is_err() && rotate::run(f) {
        simplify::run(f);
    }
    if std::env::var("GALE_NO_DUP").is_err() && dup::run(f) {
        simplify::run(f);
        if range::run(f) {
            simplify::run(f);
        }
    }
    if std::env::var("GALE_NO_THREAD").is_err() {
        simplify::thread_parity(f);
    }
    if std::env::var("GALE_NO_LAYOUT").is_err() {
        layout::run(f);
    }
    if std::env::var("GALE_NO_SCHED").is_err() {
        sched::run(f);
    }
}
