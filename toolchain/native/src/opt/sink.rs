//! Moves work down to the one path that needs it.
//!
//! An instruction whose uses are all on one side of a branch moves into
//! that side. Then the other path does not run it. A load moves only when
//! nothing after it in its block writes memory, so it reads the same value
//! in its new place.
//!
//! In a loop over tree nodes, this loads only the child that the search
//! follows, instead of every field of the node.

use std::collections::HashMap;

use super::cfg::Cfg;
use crate::mir::*;

fn writes_memory(i: &Inst) -> bool {
    matches!(
        i,
        Inst::Store { .. }
            | Inst::MemCopy { .. }
            | Inst::Call { .. }
            | Inst::Unique { .. }
            | Inst::Release { .. }
            | Inst::Retain { .. }
    )
}

pub fn run(f: &mut Func) -> bool {
    let mut any = false;
    for _ in 0..256 {
        if !round(f) {
            break;
        }
        any = true;
    }
    any
}

fn round(f: &mut Func) -> bool {
    let cfg = Cfg::new(f);
    // Where each value is used: blocks.
    let mut use_blocks: HashMap<V, Vec<BlockId>> = HashMap::new();
    for (bi, b) in f.blocks.iter().enumerate() {
        for i in &b.insts {
            i.for_uses(&mut |u| use_blocks.entry(u).or_default().push(bi as BlockId));
        }
        for u in b.term.uses() {
            use_blocks.entry(u).or_default().push(bi as BlockId);
        }
    }
    let mut changed = false;
    for b in 0..f.blocks.len() {
        let succs = f.blocks[b].term.succs();
        if succs.len() < 2 {
            continue;
        }
        // Successors this block alone reaches.
        let own: Vec<BlockId> = succs.iter().copied().filter(|s| cfg.preds[*s as usize] == [b as BlockId]).collect();
        if own.is_empty() {
            continue;
        }
        let insts = f.blocks[b].insts.clone();
        let mut moved: Vec<(usize, BlockId)> = Vec::new();
        // Walk backward: an instruction can move if its uses are all under
        // one successor, counting instructions that also move.
        let mut sunk_to: HashMap<V, BlockId> = HashMap::new();
        let mut write_after = false;
        for (k, i) in insts.iter().enumerate().rev() {
            let movable = i.is_pure() || (matches!(i, Inst::Load { .. }) && !write_after);
            if writes_memory(i) {
                write_after = true;
            }
            let Some(d) = i.def() else { continue };
            if !movable || f.blocks[b].term.uses().contains(&d) {
                continue;
            }
            let Some(ub) = use_blocks.get(&d) else { continue };
            // Uses inside this block must all be instructions that move to
            // the same place.
            let target = own
                .iter()
                .copied()
                .find(|s| ub.iter().all(|u| if *u as usize == b { false } else { cfg.dominates(*s, *u) }));
            let target = match target {
                Some(t) => Some(t),
                None => {
                    // Uses here are only moving instructions with one target.
                    let local_users: Vec<V> =
                        insts[k + 1..].iter().filter(|j| j.uses().contains(&d)).filter_map(|j| j.def()).collect();
                    let outside_ok = |s: BlockId| ub.iter().all(|u| *u as usize == b || cfg.dominates(s, *u));
                    let users_to: Vec<Option<BlockId>> = local_users.iter().map(|u| sunk_to.get(u).copied()).collect();
                    let all_local_are_moving = insts[k + 1..]
                        .iter()
                        .filter(|j| j.uses().contains(&d))
                        .all(|j| j.def().is_some_and(|x| sunk_to.contains_key(&x)));
                    match users_to.first() {
                        Some(Some(t))
                            if all_local_are_moving && users_to.iter().all(|x| *x == Some(*t)) && outside_ok(*t) =>
                        {
                            Some(*t)
                        }
                        _ => None,
                    }
                }
            };
            if let Some(t) = target {
                sunk_to.insert(d, t);
                moved.push((k, t));
            }
        }
        if moved.is_empty() {
            continue;
        }
        moved.sort();
        let mut per_target: HashMap<BlockId, Vec<Inst>> = HashMap::new();
        for &(k, t) in &moved {
            per_target.entry(t).or_default().push(insts[k].clone());
        }
        let gone: std::collections::HashSet<usize> = moved.iter().map(|m| m.0).collect();
        f.blocks[b].insts = insts.into_iter().enumerate().filter(|(k, _)| !gone.contains(k)).map(|(_, i)| i).collect();
        for (t, mut list) in per_target {
            list.append(&mut f.blocks[t as usize].insts);
            f.blocks[t as usize].insts = list;
        }
        changed = true;
        // Uses changed: start a new round.
        break;
    }
    changed
}
