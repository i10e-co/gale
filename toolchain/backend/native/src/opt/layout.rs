//! Orders the blocks so that each block is followed by the successor it
//! most likely runs next. Then the backend can fall through instead of
//! jumping.
//!
//! The order follows chains. From each block, the chain continues to the
//! successor that stays deepest in loops. When a chain ends, the next chain
//! starts at the most recently seen successor that is not placed yet, so
//! the body of a loop stays together and its exit comes after it. Blocks
//! that end in a stop go last.

use super::cfg::{self, Cfg};
use crate::mir::*;

pub fn run(f: &mut Func) {
    let n = f.blocks.len();
    if n < 3 {
        return;
    }
    let cfg = Cfg::new(f);
    let mut depth = vec![0u32; n];
    for l in cfg::loops(&cfg) {
        for b in l.blocks {
            depth[b as usize] += 1;
        }
    }
    let reachable: Vec<bool> = (0..n).map(|b| b == 0 || !cfg.preds[b].is_empty()).collect();
    let cold = |b: usize| matches!(f.blocks[b].term, Term::Unreachable);
    let mut placed = vec![false; n];
    let mut order: Vec<usize> = Vec::with_capacity(n);
    let mut pending: Vec<usize> = Vec::new();
    let mut cur = Some(0usize);
    while let Some(b) = cur {
        placed[b] = true;
        order.push(b);
        let succs: Vec<usize> =
            f.blocks[b].term.succs().into_iter().map(|s| s as usize).filter(|s| !placed[*s]).collect();
        // Best successor: not cold, deepest, then with this block as its
        // only predecessor.
        let key = |s: usize| (!cold(s), depth[s], cfg.preds[s].len() == 1);
        // On a tie, the first successor wins: the true target, as in the source.
        let best = succs.iter().rev().copied().max_by_key(|s| key(*s));
        for &s in succs.iter().rev() {
            if Some(s) != best {
                pending.push(s);
            }
        }
        cur = best;
        if cur.is_none() {
            while let Some(p) = pending.pop() {
                if !placed[p] && !cold(p) {
                    cur = Some(p);
                    break;
                }
            }
        }
        if cur.is_none() {
            cur = (0..n)
                .find(|&x| !placed[x] && reachable[x] && !cold(x))
                .or_else(|| (0..n).find(|&x| !placed[x] && reachable[x]));
        }
    }
    // Unreachable blocks keep their place at the end.
    for (b, p) in placed.iter().enumerate() {
        if !p {
            order.push(b);
        }
    }
    let mut new_of = vec![0 as BlockId; n];
    for (new, &old) in order.iter().enumerate() {
        new_of[old] = new as BlockId;
    }
    let mut blocks: Vec<Option<Bb>> = std::mem::take(&mut f.blocks).into_iter().map(Some).collect();
    for &old in &order {
        let mut b = blocks[old].take().expect("each block once");
        b.term.map_succs(&mut |s| new_of[s as usize]);
        f.blocks.push(b);
    }
}
