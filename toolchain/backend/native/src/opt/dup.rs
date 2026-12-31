//! Tail duplication: copies a small block into each predecessor that jumps
//! to it.
//!
//! Each copy then knows the values that its own path brings. For example,
//! after `n = 3 * n + 1`, the copy of the loop test `n != 1` folds to true,
//! because the range pass knows that `n >= 4` on that path.
//!
//! A block qualifies only when the values it defines, and its parameters,
//! are used inside the block alone. Then the copies need no new joins.

use std::collections::HashMap;

use crate::mir::*;

/// The most instructions a block can have and still be copied.
const MAX_INSTS: usize = 4;

pub fn run(f: &mut Func) -> bool {
    let preds = f.preds();
    let mut any = false;
    for b in 1..f.blocks.len() {
        let blk = &f.blocks[b];
        if blk.insts.len() > MAX_INSTS
            || preds[b].len() < 2
            || matches!(blk.term, Term::Ret(_) | Term::Unreachable | Term::Switch { .. })
        {
            continue;
        }
        if blk.term.succs().contains(&(b as BlockId)) {
            continue;
        }
        // Values of this block, used only here.
        let mut own: Vec<V> = blk.params.clone();
        own.extend(blk.insts.iter().filter_map(|i| i.def()));
        let used_elsewhere = f.blocks.iter().enumerate().any(|(bi, other)| {
            bi != b
                && (other.insts.iter().any(|i| i.uses().iter().any(|u| own.contains(u)))
                    || other.term.uses().iter().any(|u| own.contains(u)))
        });
        if used_elsewhere {
            continue;
        }
        let template = f.blocks[b].clone();
        for &p in &preds[b] {
            if p as usize == b {
                continue;
            }
            let Term::Jump(to, args) = f.blocks[p as usize].term.clone() else { continue };
            if to as usize != b {
                continue;
            }
            let mut sub: HashMap<V, V> = template.params.iter().copied().zip(args.iter().copied()).collect();
            let mut copies = Vec::with_capacity(template.insts.len());
            for i in &template.insts {
                let mut i = i.clone();
                i.map_uses(&mut |u| *sub.get(&u).unwrap_or(&u));
                if let Some(d) = i.def() {
                    let nd = f.new_value(f.vcls[d as usize]);
                    i.set_def(nd);
                    sub.insert(d, nd);
                }
                copies.push(i);
            }
            let mut term = template.term.clone();
            term.map_uses(&mut |u| *sub.get(&u).unwrap_or(&u));
            f.blocks[p as usize].insts.extend(copies);
            f.blocks[p as usize].term = term;
            any = true;
        }
    }
    any
}
