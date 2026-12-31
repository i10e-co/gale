//! Array memory behind a borrowed parameter cannot change.
//!
//! A function borrows each parameter that is not `inout`. The caller keeps
//! a reference to the value while the function runs, so the reference
//! count is at least 1 more than the function's own references. Any change
//! through a copy of the value first copies the array. A borrowed array,
//! and each array inside it, therefore keeps its length and its elements.
//!
//! This pass gives the area `Frozen` to each load of array memory that is
//! reached from a borrowed parameter. Then value numbering can merge the
//! loads across blocks, and loop motion can move them out of loops.
//!
//! The pass does nothing in a function that stores into that memory, or
//! gives an address inside it to a call. Such a function owns its
//! parameter, such as a generated copy function.

use std::collections::{HashMap, HashSet};

use crate::mir::*;

pub fn run(f: &mut Func) -> bool {
    // Handles of frozen arrays, and addresses inside them.
    let mut handles: HashSet<V> = f
        .params
        .iter()
        .enumerate()
        .filter(|(i, p)| !f.inout_params.contains(&(*i as u32)) && f.vcls[**p as usize] == Cls::I)
        .map(|(_, p)| *p)
        .collect();
    if handles.is_empty() {
        return false;
    }
    let mut addrs: HashSet<V> = HashSet::new();
    let defs: HashMap<V, Inst> =
        f.blocks.iter().flat_map(|b| &b.insts).filter_map(|i| i.def().map(|d| (d, i.clone()))).collect();
    // Grow both sets to a fixed point.
    loop {
        let before = handles.len() + addrs.len();
        for (d, i) in &defs {
            match i {
                Inst::Lea { addr, .. } if handles.contains(addr) || addrs.contains(addr) => {
                    addrs.insert(*d);
                }
                Inst::Load { handle: true, addr, area: Area::ArrData | Area::Frozen, .. }
                    if handles.contains(addr) || addrs.contains(addr) =>
                {
                    handles.insert(*d);
                }
                _ => {}
            }
        }
        if handles.len() + addrs.len() == before {
            break;
        }
    }
    let frozen = |v: &V| handles.contains(v) || addrs.contains(v);
    for b in &f.blocks {
        for i in &b.insts {
            let bad = match i {
                Inst::Store { addr, .. } => frozen(addr),
                Inst::MemCopy { dst, .. } => frozen(dst),
                Inst::Unique { cell, .. } => frozen(cell),
                Inst::Call { args, effect, .. } => effect.raw || args.iter().any(|a| addrs.contains(a)),
                _ => false,
            };
            if bad {
                return false;
            }
        }
    }
    let mut changed = false;
    for b in &mut f.blocks {
        for i in &mut b.insts {
            if let Inst::Load { addr, area, .. } = i
                && matches!(area, Area::ArrLen | Area::ArrData)
                && frozen(addr)
            {
                *area = Area::Frozen;
                changed = true;
            }
        }
    }
    changed
}
