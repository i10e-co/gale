//! Makes a copy of a function for a closure argument that is known when
//! the program compiles.
//!
//! A closure is a function pointer and an environment, in a slot of the
//! caller. When the caller fills that slot once, with a function symbol and
//! a constant environment, the copy of the callee fills its own slot the
//! same way. Then the call through the pointer becomes a direct call, and
//! the inliner can copy the closure body into the loop that calls it.
//! `sortBy` with a lambda is the common case.

use std::collections::HashMap;

use crate::mir::*;

/// A known closure: the function symbol and a constant environment.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Known {
    sym: String,
    env: i64,
}

/// The known closure behind `v` in `f`, if `v` is the address of a slot
/// that holds one and nothing else writes.
fn known_closure(f: &Func, v: V) -> Option<Known> {
    let defs: HashMap<V, &Inst> =
        f.blocks.iter().flat_map(|b| &b.insts).filter_map(|i| i.def().map(|d| (d, i))).collect();
    let Inst::SlotAddr { slot, .. } = defs.get(&v)? else { return None };
    let (mut sym, mut env) = (None, None);
    for b in &f.blocks {
        for i in &b.insts {
            match i {
                Inst::Store { area: Area::Slot(s), addr, off, v: val, .. } if s == slot => {
                    if *addr != v {
                        return None;
                    }
                    match (off, defs.get(val)) {
                        (0, Some(Inst::Global { sym: g, .. })) if sym.is_none() => sym = Some(g.clone()),
                        (8, Some(Inst::Iconst { v: e, .. })) if env.is_none() => env = Some(*e),
                        _ => return None,
                    }
                }
                Inst::MemCopy { dst_area: Area::Slot(s), .. } if s == slot => return None,
                Inst::Unique { area: Area::Slot(s), .. } if s == slot => return None,
                Inst::Call { effect, .. } if effect.writes(Area::Slot(*slot)) => return None,
                _ => {}
            }
        }
    }
    Some(Known { sym: sym?, env: env? })
}

pub fn run(m: &mut Module) -> bool {
    let index: HashMap<String, usize> = m.funcs.iter().enumerate().map(|(i, f)| (f.name.clone(), i)).collect();
    let mut made: HashMap<(String, usize, Known), String> = HashMap::new();
    let mut new_funcs: Vec<Func> = Vec::new();
    let mut changed = false;
    for fi in 0..m.funcs.len() {
        let mut rewrites: Vec<(usize, usize, String)> = Vec::new();
        for (bi, b) in m.funcs[fi].blocks.iter().enumerate() {
            for (ii, i) in b.insts.iter().enumerate() {
                let Inst::Call { f: Target::Direct(g), args, .. } = i else { continue };
                let Some(&gi) = index.get(g) else { continue };
                let callee = &m.funcs[gi];
                if callee.name == m.funcs[fi].name || args.len() != callee.params.len() {
                    continue;
                }
                // The first closure argument that is known. The callee must
                // only read it: closure parameters are borrowed.
                let Some((k, known)) = args.iter().enumerate().find_map(|(k, a)| {
                    if callee.inout_params.contains(&(k as u32)) {
                        return None;
                    }
                    known_closure(&m.funcs[fi], *a).map(|c| (k, c))
                }) else {
                    continue;
                };
                if !reads_closure(callee, callee.params[k]) {
                    continue;
                }
                let key = (g.clone(), k, known.clone());
                let name = match made.get(&key) {
                    Some(n) => n.clone(),
                    None => {
                        let n = format!("{}__{}", g, known.sym.trim_start_matches("_g_"));
                        new_funcs.push(clone_with(callee, k, &known, &n));
                        made.insert(key, n.clone());
                        n
                    }
                };
                rewrites.push((bi, ii, name));
            }
        }
        for (bi, ii, name) in rewrites {
            if let Inst::Call { f: t, .. } = &mut m.funcs[fi].blocks[bi].insts[ii] {
                *t = Target::Direct(name);
                changed = true;
            }
        }
    }
    m.funcs.extend(new_funcs);
    changed
}

/// Whether the function only loads the closure's two words through `p`.
fn reads_closure(f: &Func, p: V) -> bool {
    let mut any = false;
    for b in &f.blocks {
        for i in &b.insts {
            match i {
                Inst::Load { addr, off: 0 | 8, ty: Mem::I64, .. } if *addr == p => any = true,
                other => {
                    if other.uses().contains(&p) {
                        return false;
                    }
                }
            }
        }
        if b.term.uses().contains(&p) {
            return false;
        }
    }
    any
}

/// A copy of `f` that reads the closure from its own constant slot.
fn clone_with(f: &Func, k: usize, known: &Known, name: &str) -> Func {
    let mut g = f.clone();
    g.name = name.to_string();
    g.exported = false;
    let slot = g.slots.len() as SlotId;
    g.slots.push(Slot { size: 16, align: 8 });
    let (a, fp, env) = (g.new_value(Cls::I), g.new_value(Cls::I), g.new_value(Cls::I));
    let p = g.params[k];
    for b in &mut g.blocks {
        for i in &mut b.insts {
            if let Inst::Load { addr, area, .. } = i
                && *addr == p
            {
                *addr = a;
                *area = Area::Slot(slot);
            }
        }
    }
    let mut pre = vec![
        Inst::SlotAddr { d: a, slot },
        Inst::Global { d: fp, sym: known.sym.clone() },
        Inst::Iconst { d: env, v: known.env },
        Inst::Store { ty: Mem::I64, addr: a, off: 0, v: fp, area: Area::Slot(slot) },
        Inst::Store { ty: Mem::I64, addr: a, off: 8, v: env, area: Area::Slot(slot) },
    ];
    pre.append(&mut g.blocks[0].insts);
    g.blocks[0].insts = pre;
    g
}
