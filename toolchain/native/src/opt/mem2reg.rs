//! Promotes stack slots to SSA values.
//!
//! A slot qualifies when its address is used only by loads and stores at
//! constant offsets, and each offset always uses the same access type.
//! Then each offset of the slot becomes its own variable. A struct in a
//! slot thus becomes one register per field.

use std::collections::{HashMap, HashSet};

use super::cfg::{self, Cfg};
use crate::mir::*;

pub fn run(f: &mut Func) {
    cfg::split_edges(f);
    while addr_params(f) {}
    // Addresses inside slots: value -> (slot, offset).
    let mut addr: HashMap<V, (SlotId, i32)> = HashMap::new();
    let mut changed = true;
    while changed {
        changed = false;
        for b in &f.blocks {
            for i in &b.insts {
                match i {
                    Inst::SlotAddr { d, slot } => {
                        if addr.insert(*d, (*slot, 0)).is_none() {
                            changed = true;
                        }
                    }
                    Inst::Lea { d, addr: a, index: None, off, .. } => {
                        if let Some(&(s, o)) = addr.get(a)
                            && addr.insert(*d, (s, o + off)).is_none()
                        {
                            changed = true;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    if addr.is_empty() {
        return;
    }
    // Which slots escape, and the access type at each offset of the others.
    let mut escaped: HashSet<SlotId> = HashSet::new();
    let mut access: HashMap<(SlotId, i32), Mem> = HashMap::new();
    let mut bad: HashSet<SlotId> = HashSet::new();
    let note =
        |s: SlotId, off: i32, m: Mem, bad: &mut HashSet<SlotId>, access: &mut HashMap<(SlotId, i32), Mem>| match access
            .get(&(s, off))
        {
            Some(prev) if *prev != m => {
                bad.insert(s);
            }
            _ => {
                access.insert((s, off), m);
            }
        };
    for b in &f.blocks {
        for i in &b.insts {
            match i {
                Inst::Load { ty, addr: a, off, .. } => {
                    if let Some(&(s, o)) = addr.get(a) {
                        note(s, o + off, *ty, &mut bad, &mut access);
                    }
                }
                Inst::Store { ty, addr: a, off, v, .. } => {
                    if let Some(&(s, o)) = addr.get(a) {
                        note(s, o + off, *ty, &mut bad, &mut access);
                    }
                    if let Some(&(s, _)) = addr.get(v) {
                        escaped.insert(s);
                    }
                }
                Inst::Lea { addr: a, index: None, .. } | Inst::SlotAddr { d: a, .. } if addr.contains_key(a) => {}
                other => other.for_uses(&mut |u| {
                    if let Some(&(s, _)) = addr.get(&u) {
                        escaped.insert(s);
                    }
                }),
            }
        }
        for u in b.term.uses() {
            if let Some(&(s, _)) = addr.get(&u) {
                escaped.insert(s);
            }
        }
    }
    // Accesses that overlap at different offsets cannot be split.
    let mut by_slot: HashMap<SlotId, Vec<(i32, Mem)>> = HashMap::new();
    for (&(s, o), &m) in &access {
        by_slot.entry(s).or_default().push((o, m));
    }
    for (s, mut acc) in by_slot {
        acc.sort_by_key(|a| a.0);
        for w in acc.windows(2) {
            if w[0].0 + w[0].1.size() as i32 > w[1].0 {
                bad.insert(s);
            }
        }
    }
    let mut vars: HashMap<(SlotId, i32), usize> = HashMap::new();
    let mut var_mem: Vec<Mem> = Vec::new();
    let mut keys: Vec<_> = access.keys().copied().collect();
    keys.sort();
    for k in keys {
        if escaped.contains(&k.0) || bad.contains(&k.0) {
            continue;
        }
        vars.insert(k, var_mem.len());
        var_mem.push(access[&k]);
    }
    if vars.is_empty() {
        return;
    }
    promote(f, &addr, &vars, &var_mem);
}

fn promote(f: &mut Func, addr: &HashMap<V, (SlotId, i32)>, vars: &HashMap<(SlotId, i32), usize>, var_mem: &[Mem]) {
    let cfg = Cfg::new(f);
    let df = cfg.frontiers();
    let nvars = var_mem.len();
    let var_of =
        |a: V, off: i32| -> Option<usize> { addr.get(&a).and_then(|&(s, o)| vars.get(&(s, o + off)).copied()) };
    // Blocks that store each variable.
    let mut def_blocks: Vec<HashSet<BlockId>> = vec![HashSet::new(); nvars];
    for (bi, b) in f.blocks.iter().enumerate() {
        for i in &b.insts {
            if let Inst::Store { addr: a, off, .. } = i
                && let Some(v) = var_of(*a, *off)
            {
                def_blocks[v].insert(bi as BlockId);
            }
        }
    }
    // Block parameters at the iterated dominance frontier.
    let mut phis: Vec<Vec<(usize, V)>> = vec![Vec::new(); f.blocks.len()];
    for v in 0..nvars {
        let mut work: Vec<BlockId> = def_blocks[v].iter().copied().collect();
        let mut has: HashSet<BlockId> = HashSet::new();
        while let Some(b) = work.pop() {
            for &y in &df[b as usize] {
                if has.insert(y) {
                    let p = f.new_value(var_mem[v].cls());
                    phis[y as usize].push((v, p));
                    f.blocks[y as usize].params.push(p);
                    if !def_blocks[v].contains(&y) {
                        work.push(y);
                    }
                }
            }
        }
    }
    // Starting values for variables read before any store.
    let mut init = Vec::new();
    let mut entry_consts = Vec::new();
    for m in var_mem {
        let d = f.new_value(m.cls());
        if m.cls() == Cls::I {
            entry_consts.push(Inst::Iconst { d, v: 0 });
        } else {
            entry_consts.push(Inst::Fconst { d, bits: 0 });
        }
        init.push(d);
    }
    let mut ins = entry_consts;
    ins.append(&mut f.blocks[0].insts);
    f.blocks[0].insts = ins;

    // Rename, in dominator-tree order.
    let children = cfg.children();
    let mut subst: HashMap<V, V> = HashMap::new();
    let mut stack: Vec<(BlockId, Vec<V>)> = vec![(0, init)];
    while let Some((b, mut cur)) = stack.pop() {
        for &(v, p) in &phis[b as usize] {
            cur[v] = p;
        }
        let insts = std::mem::take(&mut f.blocks[b as usize].insts);
        let mut kept = Vec::with_capacity(insts.len());
        for i in insts {
            match &i {
                Inst::Load { d, addr: a, off, .. } => {
                    if let Some(v) = var_of(*a, *off) {
                        subst.insert(*d, cur[v]);
                        continue;
                    }
                }
                Inst::Store { addr: a, off, v: val, .. } => {
                    if let Some(v) = var_of(*a, *off) {
                        cur[v] = *val;
                        continue;
                    }
                }
                _ => {}
            }
            kept.push(i);
        }
        f.blocks[b as usize].insts = kept;
        for &s in &cfg.succs[b as usize] {
            for &(v, _) in &phis[s as usize] {
                cfg::push_edge_arg(f, b, s, cur[v]);
            }
        }
        for &c in &children[b as usize] {
            stack.push((c, cur.clone()));
        }
    }
    apply_subst(f, &subst);
}

/// Replaces uses by `subst`, following chains.
pub fn apply_subst(f: &mut Func, subst: &HashMap<V, V>) {
    if subst.is_empty() {
        return;
    }
    let resolve = |mut v: V| {
        let mut n = 0;
        while let Some(&w) = subst.get(&v) {
            if w == v || n > 1000 {
                break;
            }
            v = w;
            n += 1;
        }
        v
    };
    for b in &mut f.blocks {
        for i in &mut b.insts {
            i.map_uses(&mut |u| resolve(u));
        }
        b.term.map_uses(&mut |u| resolve(u));
    }
}

/// A block parameter that holds an address, where the block only loads
/// from it before anything writes memory, becomes the loaded values. Each
/// predecessor loads them. Then the slots behind the addresses no longer
/// escape through the jump, and they can become registers.
fn addr_params(f: &mut Func) -> bool {
    let mut uses: HashMap<V, usize> = HashMap::new();
    for b in &f.blocks {
        for i in &b.insts {
            i.for_uses(&mut |u| *uses.entry(u).or_default() += 1);
        }
        for u in b.term.uses() {
            *uses.entry(u).or_default() += 1;
        }
    }
    let mut slot_of: HashMap<V, SlotId> = HashMap::new();
    for b in &f.blocks {
        for i in &b.insts {
            match i {
                Inst::SlotAddr { d, slot } => {
                    slot_of.insert(*d, *slot);
                }
                Inst::Lea { d, addr, index: None, .. } => {
                    if let Some(&s) = slot_of.get(addr) {
                        slot_of.insert(*d, s);
                    }
                }
                _ => {}
            }
        }
    }
    let preds = f.preds();
    for sb in 1..f.blocks.len() {
        if preds[sb].is_empty()
            || !preds[sb].iter().all(|p| matches!(&f.blocks[*p as usize].term, Term::Jump(t, _) if *t as usize == sb))
        {
            continue;
        }
        for k in 0..f.blocks[sb].params.len() {
            let p = f.blocks[sb].params[k];
            // The loads of p, before any write to memory.
            let mut loads: Vec<(usize, V, Mem, i32, Area, bool)> = Vec::new();
            for (ii, i) in f.blocks[sb].insts.iter().enumerate() {
                match i {
                    Inst::Load { d, ty, addr, off, area, handle } if *addr == p => {
                        loads.push((ii, *d, *ty, *off, *area, *handle))
                    }
                    Inst::Store { .. }
                    | Inst::MemCopy { .. }
                    | Inst::Call { .. }
                    | Inst::Unique { .. }
                    | Inst::Release { .. } => break,
                    _ => {}
                }
            }
            if loads.is_empty() || uses.get(&p).copied().unwrap_or(0) != loads.len() {
                continue;
            }
            // One new parameter per load.
            let mut subst: HashMap<V, V> = HashMap::new();
            let mut new_params = Vec::new();
            for &(_, d, ty, _, _, _) in &loads {
                let np = f.new_value(ty.cls());
                new_params.push(np);
                subst.insert(d, np);
            }
            for &pr in &preds[sb] {
                let Term::Jump(_, args) = &f.blocks[pr as usize].term else { unreachable!() };
                let a = args[k];
                let mut vals = Vec::new();
                for &(_, _, ty, off, area, handle) in &loads {
                    let d = f.new_value(ty.cls());
                    let area = slot_of.get(&a).map_or(area, |s| Area::Slot(*s));
                    f.blocks[pr as usize].insts.push(Inst::Load { d, ty, addr: a, off, area, handle });
                    vals.push(d);
                }
                if let Term::Jump(_, args) = &mut f.blocks[pr as usize].term {
                    args.extend(vals);
                }
            }
            f.blocks[sb].params.extend(new_params);
            let drop: HashSet<usize> = loads.iter().map(|l| l.0).collect();
            let mut ii = 0;
            f.blocks[sb].insts.retain(|_| {
                ii += 1;
                !drop.contains(&(ii - 1))
            });
            apply_subst(f, &subst);
            return true;
        }
    }
    false
}
