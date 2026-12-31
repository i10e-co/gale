//! Loop rotation: moves the loop test from the top of the loop to the
//! bottom.
//!
//! Before, each round of the loop ends with a jump back to the header, and
//! the header tests the condition. After, each latch tests the condition
//! itself and branches back to the body. Each round then runs one branch
//! instead of two.
//!
//! The header keeps its test for the first round. Values of the header
//! that the body or the exit use become parameters of those blocks,
//! because two blocks now reach each of them.

use std::collections::{HashMap, HashSet};

use super::cfg::{self, Cfg};
use crate::mir::*;

/// The most instructions a header can have and still be copied.
const MAX_HEADER: usize = 6;

pub fn run(f: &mut Func) -> bool {
    let mut done: HashSet<BlockId> = HashSet::new();
    let mut any = false;
    loop {
        let cfg = Cfg::new(f);
        let loops = cfg::loops(&cfg);
        let Some(l) = loops.iter().find(|l| !done.contains(&l.header)) else { break };
        done.insert(l.header);
        if rotate(f, &cfg, l.header, &l.blocks) {
            any = true;
        }
    }
    any
}

fn negate(cc: Cc) -> Cc {
    match cc {
        Cc::Eq => Cc::Ne,
        Cc::Ne => Cc::Eq,
        Cc::Slt => Cc::Sge,
        Cc::Sle => Cc::Sgt,
        Cc::Sgt => Cc::Sle,
        Cc::Sge => Cc::Slt,
        Cc::Ult => Cc::Uge,
        Cc::Ule => Cc::Ugt,
        Cc::Ugt => Cc::Ule,
        Cc::Uge => Cc::Ult,
    }
}

fn rotate(f: &mut Func, cfg: &Cfg, h: BlockId, body: &HashSet<BlockId>) -> bool {
    let hb = &f.blocks[h as usize];
    if hb.insts.len() > MAX_HEADER || !hb.insts.iter().all(|i| i.is_pure()) {
        return false;
    }
    let Term::Br { c, t, targs, f: fl, fargs } = &hb.term else { return false };
    if !targs.is_empty() || !fargs.is_empty() || t == fl {
        return false;
    }
    let (c, t, fl) = (*c, *t, *fl);
    // One target stays in the loop, the other leaves it.
    let (inner, exit, inner_is_true) = match (body.contains(&t), body.contains(&fl)) {
        (true, false) => (t, fl, true),
        (false, true) => (fl, t, false),
        _ => return false,
    };
    if inner == h || exit == h || cfg.preds[inner as usize] != [h] || cfg.preds[exit as usize] != [h] {
        return false;
    }
    let latches: Vec<BlockId> = cfg.preds[h as usize].iter().copied().filter(|p| body.contains(p)).collect();
    if latches.is_empty()
        || !latches.iter().all(|l| matches!(&f.blocks[*l as usize].term, Term::Jump(to, _) if *to == h))
    {
        return false;
    }
    // A test that runs on the latch with the other target first must be
    // negated; only integer comparisons negate exactly.
    let cond_def = hb.insts.iter().find(|i| i.def() == Some(c)).cloned();
    if !inner_is_true && !matches!(cond_def, Some(Inst::Cmp { .. })) {
        return false;
    }

    // Header values used past the header.
    let mut defined: Vec<V> = hb.params.clone();
    defined.extend(hb.insts.iter().filter_map(|i| i.def()));
    let mut used_outside: Vec<V> = Vec::new();
    for v in &defined {
        let used = f.blocks.iter().enumerate().any(|(bi, b)| {
            bi != h as usize && (b.insts.iter().any(|i| i.uses().contains(v)) || b.term.uses().contains(v))
        });
        if used {
            used_outside.push(*v);
        }
    }
    if !inner_is_true && used_outside.contains(&c) {
        return false;
    }
    // Every such use must be under the body or under the exit.
    for (bi, b) in f.blocks.iter().enumerate() {
        if bi == h as usize {
            continue;
        }
        let uses = b.insts.iter().any(|i| i.uses().iter().any(|u| used_outside.contains(u)))
            || b.term.uses().iter().any(|u| used_outside.contains(u));
        if uses && !cfg.dominates(inner, bi as BlockId) && !cfg.dominates(exit, bi as BlockId) {
            return false;
        }
    }

    // New parameters of the body and the exit, and renaming under each.
    let mut in_map: HashMap<V, V> = HashMap::new();
    let mut ex_map: HashMap<V, V> = HashMap::new();
    for &v in &used_outside {
        let cls = f.vcls[v as usize];
        let a = f.new_value(cls);
        let b = f.new_value(cls);
        in_map.insert(v, a);
        ex_map.insert(v, b);
        f.blocks[inner as usize].params.push(a);
        f.blocks[exit as usize].params.push(b);
    }
    for bi in 0..f.blocks.len() {
        let map = if cfg.dominates(inner, bi as BlockId) {
            &in_map
        } else if cfg.dominates(exit, bi as BlockId) {
            &ex_map
        } else {
            continue;
        };
        let blk = &mut f.blocks[bi];
        for i in &mut blk.insts {
            i.map_uses(&mut |u| *map.get(&u).unwrap_or(&u));
        }
        blk.term.map_uses(&mut |u| *map.get(&u).unwrap_or(&u));
    }
    // The header passes its own values.
    let pass: Vec<V> = used_outside.clone();
    f.blocks[h as usize].term = if inner_is_true {
        Term::Br { c, t: inner, targs: pass.clone(), f: exit, fargs: pass }
    } else {
        Term::Br { c, t: exit, targs: pass.clone(), f: inner, fargs: pass }
    };

    // Each latch runs a copy of the header and branches itself.
    let header = f.blocks[h as usize].clone();
    for l in latches {
        let Term::Jump(_, args) = f.blocks[l as usize].term.clone() else { unreachable!() };
        let mut sub: HashMap<V, V> = header.params.iter().copied().zip(args.iter().copied()).collect();
        let mut copies = Vec::new();
        for i in &header.insts {
            let mut i = i.clone();
            i.map_uses(&mut |u| *sub.get(&u).unwrap_or(&u));
            if let Some(d) = i.def() {
                let nd = f.new_value(f.vcls[d as usize]);
                i.set_def(nd);
                sub.insert(d, nd);
            }
            copies.push(i);
        }
        let mut lc = sub[&c];
        if !inner_is_true {
            // Branch to the body on the true edge: negate the test.
            if let Some(Inst::Cmp { d, cc, .. }) = copies.iter_mut().find(|i| i.def() == Some(lc)) {
                *cc = negate(*cc);
                lc = *d;
            }
        }
        let vals: Vec<V> = used_outside.iter().map(|v| *sub.get(v).unwrap_or(v)).collect();
        f.blocks[l as usize].insts.extend(copies);
        f.blocks[l as usize].term = Term::Br { c: lc, t: inner, targs: vals.clone(), f: exit, fargs: vals };
    }
    true
}
