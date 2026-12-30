//! Value numbering. Pure instructions with the same operands give the same
//! value along the dominator tree. Inside a block, a load gives the value
//! of an earlier load or store at the same place, unless something in
//! between writes that area.

use std::collections::HashMap;

use super::cfg::Cfg;
use super::mem2reg::apply_subst;
use crate::mir::*;

#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    I(i64),
    F(u64),
    Bin(IOp, V, V),
    Checked(IOp, V, V, IntTy),
    Cmp(Cc, V, V),
    FBin(FOp, V, V),
    FNeg(V),
    FUnary(FUn, V),
    FCmp(FCc, V, V),
    Conv(Conv, V),
    Select(V, V, V),
    Lea(V, Option<V>, u32, i32),
    Slot(SlotId),
    Global(String),
    Index(V, V),
    Trap(V),
    /// A load of memory that never changes, valid along the dominator tree.
    Frozen(V, i32, Mem),
}

fn commutative(op: IOp) -> bool {
    matches!(op, IOp::Add | IOp::Mul | IOp::And | IOp::Or | IOp::Xor)
}

fn key(i: &Inst) -> Option<Key> {
    Some(match i {
        Inst::Iconst { v, .. } => Key::I(*v),
        Inst::Fconst { bits, .. } => Key::F(*bits),
        Inst::Bin { op, a, b, .. } => {
            let (a, b) = if commutative(*op) && a > b { (*b, *a) } else { (*a, *b) };
            Key::Bin(*op, a, b)
        }
        Inst::Checked { op, a, b, ty, .. } => {
            let (a, b) = if *op != IOp::Sub && a > b { (*b, *a) } else { (*a, *b) };
            Key::Checked(*op, a, b, *ty)
        }
        Inst::Cmp { cc, a, b, .. } => Key::Cmp(*cc, *a, *b),
        Inst::FBin { op, a, b, .. } => Key::FBin(*op, *a, *b),
        Inst::FNeg { s, .. } => Key::FNeg(*s),
        Inst::FUnary { op, s, .. } => Key::FUnary(*op, *s),
        Inst::FCmp { cc, a, b, .. } => Key::FCmp(*cc, *a, *b),
        Inst::Conv { op, s, .. } => Key::Conv(*op, *s),
        Inst::Select { c, a, b, .. } => Key::Select(*c, *a, *b),
        Inst::Lea { addr, index, scale, off, .. } => Key::Lea(*addr, *index, *scale, *off),
        Inst::SlotAddr { slot, .. } => Key::Slot(*slot),
        Inst::Global { sym, .. } => Key::Global(sym.clone()),
        Inst::IndexCheck { i, len, .. } => Key::Index(*i, *len),
        Inst::TrapIf { c, .. } => Key::Trap(*c),
        Inst::Load { addr, off, ty, area: Area::Frozen, .. } => Key::Frozen(*addr, *off, *ty),
        _ => return None,
    })
}

pub fn run(f: &mut Func) -> bool {
    let cfg = Cfg::new(f);
    let children = cfg.children();
    let mut subst: HashMap<V, V> = HashMap::new();
    let mut removed = false;
    // Scoped table: a stack of (key, previous value) to undo on the way out.
    let mut table: HashMap<Key, V> = HashMap::new();
    enum Step {
        Enter(BlockId),
        Leave(Vec<(Key, Option<V>)>),
    }
    let mut stack = vec![Step::Enter(0)];
    let resolve = |s: &HashMap<V, V>, v: V| {
        let mut v = v;
        while let Some(&w) = s.get(&v) {
            v = w;
        }
        v
    };
    while let Some(step) = stack.pop() {
        match step {
            Step::Leave(undo) => {
                for (k, prev) in undo.into_iter().rev() {
                    match prev {
                        Some(p) => table.insert(k, p),
                        None => table.remove(&k),
                    };
                }
            }
            Step::Enter(b) => {
                let mut undo = Vec::new();
                let mut loads: HashMap<(V, i32, Mem), (V, Area)> = HashMap::new();
                let insts = std::mem::take(&mut f.blocks[b as usize].insts);
                let mut kept = Vec::with_capacity(insts.len());
                for mut i in insts {
                    i.map_uses(&mut |u| resolve(&subst, u));
                    if let Some(k) = key(&i) {
                        if let Some(&prev) = table.get(&k) {
                            if let Some(d) = i.def() {
                                subst.insert(d, prev);
                            }
                            removed = true;
                            continue;
                        }
                        let val = i.def().unwrap_or(0);
                        undo.push((k.clone(), table.insert(k, val)));
                        kept.push(i);
                        continue;
                    }
                    match &i {
                        Inst::Load { d, ty, addr, off, area, .. } => {
                            if let Some(&(v, _)) = loads.get(&(*addr, *off, *ty)) {
                                subst.insert(*d, v);
                                removed = true;
                                continue;
                            }
                            loads.insert((*addr, *off, *ty), (*d, *area));
                        }
                        Inst::Store { ty, addr, off, v, area } => {
                            loads.retain(|_, (_, a)| a != area);
                            loads.insert((*addr, *off, *ty), (*v, *area));
                        }
                        Inst::MemCopy { dst_area, .. } => loads.retain(|_, (_, a)| a != dst_area),
                        Inst::Call { effect, .. } => loads.retain(|_, (_, a)| !effect.writes(*a)),
                        Inst::Unique { area, .. } => loads.retain(|_, (_, a)| {
                            a != area && !matches!(a, Area::ArrLen | Area::ArrCap | Area::ArrData | Area::RcCount)
                        }),
                        Inst::Retain { .. } | Inst::Release { .. } => loads.retain(|_, (_, a)| *a != Area::RcCount),
                        _ => {}
                    }
                    kept.push(i);
                }
                f.blocks[b as usize].insts = kept;
                f.blocks[b as usize].term.map_uses(&mut |u| resolve(&subst, u));
                stack.push(Step::Leave(undo));
                for &c in children[b as usize].iter().rev() {
                    stack.push(Step::Enter(c));
                }
            }
        }
    }
    apply_subst(f, &subst);
    removed
}
