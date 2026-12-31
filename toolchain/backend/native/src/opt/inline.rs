//! Copies the body of small functions into their callers.
//!
//! After inlining, a struct that the caller passes by address becomes a
//! slot of the caller, and `mem2reg` can put its fields in registers.
//!
//! A callee reads its borrowed parameters with the area `Frozen`: nothing
//! writes them while the callee runs. That is not true in the caller, so
//! each memory access through a parameter gets the area of the caller's
//! slot. A call site where that slot is unknown stays a call.

use std::collections::HashMap;

use crate::mir::*;

/// The largest callee, in instructions, that the inliner copies.
const MAX_CALLEE: usize = 40;
/// The largest caller, in instructions, that the inliner grows.
const MAX_CALLER: usize = 4000;

fn size(f: &Func) -> usize {
    f.blocks.iter().map(|b| b.insts.len() + 1).sum()
}

/// Whether the function names one of its `inout` parameters as an area.
/// Those areas mean nothing in a caller.
fn uses_inout(f: &Func) -> bool {
    f.blocks.iter().flat_map(|b| &b.insts).any(|i| match i {
        Inst::Load { area, .. } | Inst::Store { area, .. } | Inst::Unique { area, .. } => {
            matches!(area, Area::Inout(_))
        }
        Inst::MemCopy { dst_area, .. } => matches!(dst_area, Area::Inout(_)),
        Inst::Call { effect, .. } => effect.areas.iter().any(|a| matches!(a, Area::Inout(_))),
        _ => false,
    })
}

fn calls_itself(f: &Func) -> bool {
    f.blocks.iter().flat_map(|b| &b.insts).any(|i| matches!(i, Inst::Call { f: Target::Direct(n), .. } if *n == f.name))
}

/// What an address in a function is based on.
#[derive(Clone, Copy, PartialEq)]
enum Base {
    Param(usize),
    Slot(SlotId),
}

fn bases(f: &Func) -> HashMap<V, Base> {
    let mut b: HashMap<V, Base> = HashMap::new();
    for (i, p) in f.params.iter().enumerate() {
        b.insert(*p, Base::Param(i));
    }
    // Definitions come before uses along every path, but not always in
    // block order, so repeat until nothing changes.
    let mut changed = true;
    while changed {
        changed = false;
        for blk in &f.blocks {
            for i in &blk.insts {
                let new = match i {
                    Inst::SlotAddr { d, slot } => Some((*d, Base::Slot(*slot))),
                    // An indexed address can still be part of an inline array
                    // borrowed from the caller. Remap its Frozen loads too.
                    Inst::Lea { d, addr, .. } => b.get(addr).map(|x| (*d, *x)),
                    _ => None,
                };
                if let Some((d, x)) = new
                    && b.get(&d) != Some(&x)
                {
                    b.insert(d, x);
                    changed = true;
                }
            }
        }
    }
    b
}

pub fn run(m: &mut Module) -> bool {
    let index: HashMap<String, usize> = m.funcs.iter().enumerate().map(|(i, f)| (f.name.clone(), i)).collect();
    let candidates: HashMap<String, Func> = m
        .funcs
        .iter()
        .filter(|f| size(f) <= MAX_CALLEE && !calls_itself(f) && !uses_inout(f) && f.inout_params.is_empty())
        .map(|f| (f.name.clone(), f.clone()))
        .collect();
    let mut any = false;
    for fi in 0..m.funcs.len() {
        let mut budget = MAX_CALLER.saturating_sub(size(&m.funcs[fi]));
        loop {
            let caller = &m.funcs[fi];
            let site = caller.blocks.iter().enumerate().find_map(|(bi, b)| {
                b.insts.iter().enumerate().find_map(|(ii, i)| match i {
                    Inst::Call { f: Target::Direct(n), .. } if *n != caller.name && index.contains_key(n) => {
                        let callee = candidates.get(n)?;
                        if size(callee) > budget || !can_inline(caller, i, callee) {
                            return None;
                        }
                        Some((bi, ii))
                    }
                    _ => None,
                })
            });
            let Some((bi, ii)) = site else { break };
            let Inst::Call { f: Target::Direct(n), .. } = &m.funcs[fi].blocks[bi].insts[ii] else { unreachable!() };
            let callee = candidates[n].clone();
            budget = budget.saturating_sub(size(&callee));
            inline_at(&mut m.funcs[fi], bi, ii, &callee);
            any = true;
        }
    }
    any
}

/// The area, in the caller, of the memory behind an address. Block
/// parameters are followed through every incoming value, and all of them
/// must agree.
fn caller_area(caller: &Func, v: V) -> Option<Area> {
    let defs: HashMap<V, &Inst> =
        caller.blocks.iter().flat_map(|b| &b.insts).filter_map(|i| i.def().map(|d| (d, i))).collect();
    let mut incoming: HashMap<V, Vec<V>> = HashMap::new();
    for b in &caller.blocks {
        let mut add = |to: BlockId, args: &[V]| {
            for (p, a) in caller.blocks[to as usize].params.iter().zip(args) {
                incoming.entry(*p).or_default().push(*a);
            }
        };
        match &b.term {
            Term::Jump(t, a) => add(*t, a),
            Term::Br { t, targs, f, fargs, .. } => {
                add(*t, targs);
                add(*f, fargs);
            }
            _ => {}
        }
    }
    // Values whose length the caller reads: array handles.
    let arrays: std::collections::HashSet<V> = caller
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .filter_map(|i| match i {
            Inst::Load { addr, off: 8, area: Area::ArrLen, .. } => Some(*addr),
            _ => None,
        })
        .collect();
    let mut found: Option<Area> = None;
    let mut seen = std::collections::HashSet::new();
    let mut work = vec![v];
    while let Some(mut v) = work.pop() {
        if !seen.insert(v) {
            continue;
        }
        let area = loop {
            if let Some(i) = caller.params.iter().position(|p| *p == v) {
                // The area number counts only inout parameters, not values
                // (or a hidden return address) that precede them.
                break match caller.inout_params.iter().position(|&p| p == i as u32) {
                    Some(k) => Area::Inout(k as u32),
                    None => Area::Frozen,
                };
            }
            if let Some(ins) = incoming.get(&v) {
                work.extend(ins.iter().copied());
                break Area::Heap;
            }
            match defs.get(&v)? {
                Inst::SlotAddr { slot, .. } => break Area::Slot(*slot),
                Inst::Lea { addr, index: None, off, .. }
                    if *off == crate::layout::ARR_DATA && arrays.contains(addr) =>
                {
                    break Area::ArrData;
                }
                Inst::Lea { addr, .. } => v = *addr,
                // The buffer of an array: an element address.
                Inst::Load {
                    handle: true,
                    area: Area::Slot(_) | Area::Inout(_) | Area::Frozen | Area::ArrData,
                    ..
                } => break Area::ArrData,
                _ => return None,
            }
        };
        // `Heap` here only marks a block parameter, already followed.
        if area == Area::Heap {
            continue;
        }
        match found {
            None => found = Some(area),
            Some(a) if a == area => {}
            _ => return None,
        }
    }
    found
}

/// The caller's area behind each pointer argument, where the callee
/// accesses memory through it.
fn arg_slots(caller: &Func, call: &Inst, callee: &Func) -> Option<HashMap<usize, Area>> {
    let Inst::Call { args, .. } = call else { return None };
    if args.len() != callee.params.len() {
        return None;
    }
    let cb = bases(callee);
    let mut out = HashMap::new();
    for blk in &callee.blocks {
        for i in &blk.insts {
            let addr = match i {
                Inst::Load { addr, .. } => *addr,
                // The callee writes only its own slots and the result.
                Inst::Store { addr, .. } => *addr,
                Inst::MemCopy { .. } | Inst::Unique { .. } => {
                    // These name their areas too: allow them only on the
                    // callee's own slots.
                    let mut bad = false;
                    i.for_uses(&mut |u| bad |= matches!(cb.get(&u), Some(Base::Param(_))));
                    if bad {
                        return None;
                    }
                    continue;
                }
                _ => continue,
            };
            if let Some(Base::Param(p)) = cb.get(&addr) {
                let a = caller_area(caller, args[*p])?;
                // A store needs a slot of the caller: the result.
                if matches!(i, Inst::Store { .. }) && !matches!(a, Area::Slot(_)) {
                    return None;
                }
                out.insert(*p, a);
            }
        }
    }
    Some(out)
}

fn can_inline(caller: &Func, call: &Inst, callee: &Func) -> bool {
    arg_slots(caller, call, callee).is_some()
}

fn inline_at(f: &mut Func, bi: usize, ii: usize, callee: &Func) {
    let call = f.blocks[bi].insts[ii].clone();
    let slots_of_args = arg_slots(f, &call, callee).expect("checked by can_inline");
    let Inst::Call { d, args, .. } = call else { unreachable!() };
    let cb = bases(callee);

    // Values.
    let mut vmap: Vec<V> = Vec::with_capacity(callee.vcls.len());
    for (v, c) in callee.vcls.iter().enumerate() {
        match callee.params.iter().position(|p| *p == v as V) {
            Some(k) => vmap.push(args[k]),
            None => vmap.push(f.new_value(*c)),
        }
    }
    // Slots, traps and source locations.
    let slot_base = f.slots.len() as SlotId;
    f.slots.extend(callee.slots.iter().copied());
    let trap_base = f.traps.len() as u32;
    f.traps.extend(callee.traps.iter().cloned());
    let loc_base = f.locs.len() as u32;
    f.locs.extend(callee.locs.iter().cloned());
    // Blocks: the callee's blocks, then the rest of the call's block.
    let block_base = f.blocks.len() as BlockId;
    for _ in &callee.blocks {
        f.new_block();
    }
    let cont = f.new_block();
    let rest: Vec<Inst> = f.blocks[bi].insts.split_off(ii + 1);
    f.blocks[bi].insts.pop();
    let term = std::mem::replace(&mut f.blocks[bi].term, Term::Jump(block_base, Vec::new()));
    f.blocks[cont as usize].insts = rest;
    f.blocks[cont as usize].term = term;
    if let Some(d) = d {
        f.blocks[cont as usize].params.push(d);
    }

    let area_of = |addr: V, area: Area| -> Area {
        match (cb.get(&addr), area) {
            // A vector's backing store remains separate from the slot that
            // holds its handle, even if an indexed address uses the parameter.
            (_, Area::ArrData | Area::ArrLen | Area::ArrCap) => area,
            (Some(Base::Param(p)), _) => match slots_of_args.get(p) {
                Some(a) => *a,
                None => area,
            },
            (_, Area::Slot(s)) => Area::Slot(s + slot_base),
            _ => area,
        }
    };
    for (k, blk) in callee.blocks.iter().enumerate() {
        let nb = (block_base + k as BlockId) as usize;
        f.blocks[nb].params = blk.params.iter().map(|p| vmap[*p as usize]).collect();
        let mut insts = Vec::with_capacity(blk.insts.len());
        for i in &blk.insts {
            let mut i = i.clone();
            match &mut i {
                Inst::Load { addr, area, .. } | Inst::Store { addr, area, .. } => *area = area_of(*addr, *area),
                Inst::SlotAddr { slot, .. } => *slot += slot_base,
                Inst::Checked { trap, .. } | Inst::TrapIf { trap, .. } => *trap += trap_base,
                Inst::IndexCheck { loc, .. } => *loc += loc_base,
                Inst::MemCopy { dst_area: Area::Slot(s), .. } | Inst::Unique { area: Area::Slot(s), .. } => {
                    *s += slot_base
                }
                _ => {}
            }
            remap_other_areas(&mut i, slot_base);
            i.map_uses(&mut |u| vmap[u as usize]);
            if let Some(old) = i.def() {
                i.set_def(vmap[old as usize]);
            }
            insts.push(i);
        }
        f.blocks[nb].insts = insts;
        let mut t = blk.term.clone();
        t.map_uses(&mut |u| vmap[u as usize]);
        t.map_succs(&mut |s| s + block_base);
        f.blocks[nb].term = match t {
            Term::Ret(r) => Term::Jump(cont, r.into_iter().collect()),
            other => other,
        };
    }
}

/// Areas held in places other than loads and stores: the effects of calls.
fn remap_other_areas(i: &mut Inst, slot_base: SlotId) {
    if let Inst::Call { effect, .. } = i {
        for a in &mut effect.areas {
            if let Area::Slot(s) = a {
                *s += slot_base;
            }
        }
    }
}

/// Inlines a small self-recursive function into itself, one level deep.
/// Half of the calls go away, and each copy can fold with its caller.
pub fn run_self(m: &mut Module) -> bool {
    let mut any = false;
    for f in &mut m.funcs {
        if !calls_itself(f) || size(f) > 30 || uses_inout(f) || !f.inout_params.is_empty() {
            continue;
        }
        let snapshot = f.clone();
        let mut sites: Vec<(usize, usize)> = Vec::new();
        for (bi, b) in f.blocks.iter().enumerate() {
            for (ii, i) in b.insts.iter().enumerate() {
                if matches!(i, Inst::Call { f: Target::Direct(n), .. } if *n == f.name) && can_inline(f, i, &snapshot) {
                    sites.push((bi, ii));
                }
            }
        }
        if sites.is_empty() || sites.len() > 2 {
            continue;
        }
        // Later sites first, so the earlier positions stay valid.
        sites.sort_by(|a, b| b.cmp(a));
        for (bi, ii) in sites {
            inline_at(f, bi, ii, &snapshot);
        }
        any = true;
    }
    any
}
