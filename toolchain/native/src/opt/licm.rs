//! Moves loop-invariant work to the block before the loop.
//!
//! Three kinds of instructions move:
//! - Pure instructions whose operands do not change in the loop.
//! - Loads from an area that nothing in the loop writes, at an address
//!   that is valid before the loop.
//! - The copy-on-write test of an array, when nothing in the loop can copy
//!   or replace the array. After the first test, the array stays unique,
//!   so later tests in the loop always pass. Only Gale knows this.

use std::collections::{HashMap, HashSet};

use super::cfg::{self, Cfg};
use crate::mir::*;

pub fn run(f: &mut Func) -> bool {
    let mut changed = false;
    // Loops change shape when a preheader is added, so recompute each time.
    let mut done: HashSet<BlockId> = HashSet::new();
    loop {
        let cfg = Cfg::new(f);
        let loops = cfg::loops(&cfg);
        let Some(l) = loops.into_iter().find(|l| !done.contains(&l.header)) else { break };
        done.insert(l.header);
        let pre = preheader(f, &cfg, l.header, &l.blocks);
        changed |= hoist(f, &l.blocks, pre);
    }
    changed
}

/// The single block before the loop that jumps to its header. Adds one if
/// needed.
fn preheader(f: &mut Func, cfg: &Cfg, header: BlockId, body: &HashSet<BlockId>) -> BlockId {
    let outside: Vec<BlockId> = cfg.preds[header as usize].iter().copied().filter(|p| !body.contains(p)).collect();
    if let [p] = outside.as_slice()
        && matches!(f.blocks[*p as usize].term, Term::Jump(t, _) if t == header)
    {
        return *p;
    }
    let pre = f.new_block();
    let params: Vec<V> = f.blocks[header as usize]
        .params
        .iter()
        .map(|p| f.vcls[*p as usize])
        .collect::<Vec<_>>()
        .into_iter()
        .map(|c| f.new_value(c))
        .collect();
    f.blocks[pre as usize].params = params.clone();
    f.blocks[pre as usize].term = Term::Jump(header, params);
    for p in outside {
        f.blocks[p as usize].term.map_succs(&mut |s| if s == header { pre } else { s });
    }
    pre
}

fn hoist(f: &mut Func, body: &HashSet<BlockId>, pre: BlockId) -> bool {
    // Definitions inside the loop.
    let mut defined_in: HashSet<V> = HashSet::new();
    let mut def_inst: HashMap<V, Inst> = HashMap::new();
    for &b in body {
        let blk = &f.blocks[b as usize];
        defined_in.extend(blk.params.iter().copied());
        for i in &blk.insts {
            if let Some(d) = i.def() {
                defined_in.insert(d);
            }
        }
    }
    for blk in &f.blocks {
        for i in &blk.insts {
            if let Some(d) = i.def() {
                def_inst.insert(d, i.clone());
            }
        }
    }
    let params: HashSet<V> = f.params.iter().copied().collect();
    // What the loop writes.
    let mut writes: HashSet<Area> = HashSet::new();
    let mut calls_rc = false;
    let mut calls_heap = false;
    let mut calls_arrays = false;
    let mut uniques: Vec<V> = Vec::new();
    for &b in body {
        for i in &f.blocks[b as usize].insts {
            match i {
                Inst::Store { area, .. } => {
                    writes.insert(*area);
                }
                Inst::MemCopy { dst_area, .. } => {
                    writes.insert(*dst_area);
                }
                // An atomic or an unknown raw write is a barrier for every
                // mutable area, including the cell of a uniqueness check.
                Inst::Call { effect, .. } if effect.raw => return false,
                Inst::Call { effect, .. } => {
                    writes.extend(effect.areas.iter().copied());
                    calls_rc |= effect.rc;
                    calls_heap |= effect.heap;
                    calls_arrays |= effect.arrays;
                }
                Inst::Unique { cell, .. } => uniques.push(*cell),
                Inst::Retain { .. } | Inst::Release { .. } => calls_rc = true,
                _ => {}
            }
        }
    }
    // Copy-on-write tests that can move.
    let mut unique_cells: HashSet<V> = HashSet::new();
    for &cell in &uniques {
        if defined_in.contains(&cell) {
            continue;
        }
        let Some(cell_area) = unique_area(f, body, cell) else { continue };
        if writes.contains(&cell_area) {
            continue;
        }
        // The array pointer, loaded from the cell, must not escape in the
        // loop: no copy, no call argument, no store.
        let loaded: HashSet<V> = body
            .iter()
            .flat_map(|b| f.blocks[*b as usize].insts.iter())
            .filter_map(|i| match i {
                Inst::Load { d, addr, off: 0, .. } if *addr == cell => Some(*d),
                _ => None,
            })
            .collect();
        let escapes = body.iter().any(|b| {
            let blk = &f.blocks[*b as usize];
            blk.insts.iter().any(|i| match i {
                Inst::Load { .. } | Inst::IndexCheck { .. } | Inst::Lea { .. } | Inst::Cmp { .. } => false,
                Inst::Call { args, effect, .. } => {
                    args.iter().any(|a| loaded.contains(a) || *a == cell) || effect.areas.contains(&cell_area)
                }
                other => other.uses().iter().any(|u| loaded.contains(u)),
            }) || blk.term.uses().iter().any(|u| loaded.contains(u))
        });
        if !escapes {
            unique_cells.insert(cell);
        }
    }

    // A test that stays in the loop can replace the array in its cell.
    let mut staying_unique = false;
    for &b in body {
        for i in &f.blocks[b as usize].insts {
            if let Inst::Unique { cell, area } = i
                && !unique_cells.contains(cell)
            {
                writes.insert(*area);
                staying_unique = true;
            }
        }
    }
    let area_written = |a: Area| -> bool {
        match a {
            Area::Frozen => false,
            Area::RcCount => calls_rc || staying_unique,
            Area::Heap => calls_heap,
            Area::ArrLen | Area::ArrCap => calls_arrays || staying_unique || writes.contains(&a),
            Area::ArrData => calls_arrays || staying_unique || writes.contains(&Area::ArrData),
            Area::Slot(_) | Area::Inout(_) => writes.contains(&a),
        }
    };

    // Values that are valid pointers before the loop.
    let mut derefable: HashSet<V> = HashSet::new();
    let is_derefable = |v: V, derefable: &HashSet<V>, hoisted: &HashSet<V>| -> bool {
        if derefable.contains(&v) || params.contains(&v) {
            return true;
        }
        if !defined_in.contains(&v) && !hoisted.contains(&v) {
            // Defined before the loop by code that runs before the loop.
            return true;
        }
        match def_inst.get(&v) {
            Some(Inst::SlotAddr { .. }) => true,
            Some(Inst::Lea { addr, index: None, .. }) => derefable.contains(addr) || params.contains(addr),
            _ => false,
        }
    };

    let mut hoisted: HashSet<V> = HashSet::new();
    let mut moved: Vec<Inst> = Vec::new();
    // Uniqueness tests go first, so every hoisted load of the cell sees the
    // array's own buffer.
    let mut moved_unique: Vec<Inst> = Vec::new();
    let mut changed = true;
    let mut any = false;
    let mut order: Vec<BlockId> = body.iter().copied().collect();
    order.sort();
    while changed {
        changed = false;
        for &b in &order {
            let insts = std::mem::take(&mut f.blocks[b as usize].insts);
            let mut kept = Vec::with_capacity(insts.len());
            for i in insts {
                let invariant = i.uses().iter().all(|u| !defined_in.contains(u) || hoisted.contains(u));
                let ok = invariant
                    && match &i {
                        _ if i.is_pure() => true,
                        Inst::Load { addr, area, handle, d, .. } => {
                            let ok = !area_written(*area) && is_derefable(*addr, &derefable, &hoisted);
                            if ok && *handle {
                                derefable.insert(*d);
                            }
                            ok
                        }
                        Inst::Unique { cell, .. } => unique_cells.contains(cell),
                        _ => false,
                    };
                if ok {
                    if let Inst::Unique { cell, .. } = &i {
                        // One test before the loop covers every test of this cell.
                        if !moved_unique.iter().any(|m| matches!(m, Inst::Unique { cell: c, .. } if c == cell)) {
                            moved_unique.push(i.clone());
                        }
                    } else {
                        if let Some(d) = i.def() {
                            hoisted.insert(d);
                            if let Inst::Lea { addr, index: None, .. } = &i
                                && derefable.contains(addr)
                            {
                                derefable.insert(d);
                            }
                            if let Inst::SlotAddr { .. } = &i {
                                derefable.insert(d);
                            }
                        }
                        moved.push(i);
                    }
                    changed = true;
                    any = true;
                } else {
                    kept.push(i);
                }
            }
            f.blocks[b as usize].insts = kept;
        }
    }
    f.blocks[pre as usize].insts.extend(moved_unique);
    f.blocks[pre as usize].insts.extend(moved);
    any
}

fn unique_area(f: &Func, body: &HashSet<BlockId>, cell: V) -> Option<Area> {
    for &b in body {
        for i in &f.blocks[b as usize].insts {
            if let Inst::Unique { cell: c, area } = i
                && *c == cell
            {
                return Some(*area);
            }
        }
    }
    None
}
