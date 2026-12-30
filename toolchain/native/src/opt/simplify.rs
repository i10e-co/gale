//! Local cleanups: constant folding, copy propagation, dead code removal,
//! unreachable blocks, trivial block parameters and block merging.

use std::collections::{HashMap, HashSet};

use super::cfg::Cfg;
use super::mem2reg::apply_subst;
use crate::mir::*;

pub fn run(f: &mut Func) {
    for _ in 0..4 {
        let mut changed = false;
        changed |= fold(f);
        changed |= fold_branches(f);
        changed |= devirtualize(f);
        if std::env::var("GALE_NO_THREAD").is_err() {
            changed |= thread(f);
            changed |= thread_cmp(f);
        }
        changed |= remove_unreachable(f);
        changed |= trivial_params(f);
        changed |= dead_params(f);
        changed |= merge_blocks(f);
        changed |= dce(f);
        if !changed {
            break;
        }
    }
}

fn consts(f: &Func) -> HashMap<V, i64> {
    let mut c = HashMap::new();
    for b in &f.blocks {
        for i in &b.insts {
            if let Inst::Iconst { d, v } = i {
                c.insert(*d, *v);
            }
        }
    }
    c
}

pub fn eval_bin(op: IOp, a: i64, b: i64) -> Option<i64> {
    Some(match op {
        IOp::Add => a.wrapping_add(b),
        IOp::Sub => a.wrapping_sub(b),
        IOp::Mul => a.wrapping_mul(b),
        IOp::SDiv => {
            if b == 0 || (a == i64::MIN && b == -1) {
                return None;
            }
            a / b
        }
        IOp::UDiv => {
            if b == 0 {
                return None;
            }
            ((a as u64) / (b as u64)) as i64
        }
        IOp::SRem => {
            if b == 0 || (a == i64::MIN && b == -1) {
                return None;
            }
            a % b
        }
        IOp::URem => {
            if b == 0 {
                return None;
            }
            ((a as u64) % (b as u64)) as i64
        }
        IOp::And => a & b,
        IOp::Or => a | b,
        IOp::Xor => a ^ b,
        IOp::Shl => a.wrapping_shl(b as u32),
        IOp::LShr => ((a as u64).wrapping_shr(b as u32)) as i64,
        IOp::AShr => a.wrapping_shr(b as u32),
        IOp::MulHS => ((a as i128 * b as i128) >> 64) as i64,
        IOp::MulHU => ((a as u64 as u128 * b as u64 as u128) >> 64) as i64,
    })
}

/// The result of a checked operation, or `None` if it overflows.
pub fn eval_checked(op: IOp, a: i64, b: i64, ty: IntTy) -> Option<i64> {
    let (a, b) = (a as i128, b as i128);
    let r = match op {
        IOp::Add => a + b,
        IOp::Sub => a - b,
        _ => a.checked_mul(b)?,
    };
    let (lo, hi) =
        if ty.signed { (-(1i128 << (ty.bits - 1)), (1i128 << (ty.bits - 1)) - 1) } else { (0, (1i128 << ty.bits) - 1) };
    if r < lo || r > hi {
        return None;
    }
    Some(r as i64)
}

fn fold(f: &mut Func) -> bool {
    let c = consts(f);
    let mut subst: HashMap<V, V> = HashMap::new();
    let mut changed = false;
    for b in &mut f.blocks {
        for i in &mut b.insts {
            let new = match i {
                Inst::Copy { d, s } => {
                    subst.insert(*d, *s);
                    None
                }
                Inst::Bin { d, op, a, b } => match (c.get(a), c.get(b)) {
                    (Some(x), Some(y)) => eval_bin(*op, *x, *y).map(|v| Inst::Iconst { d: *d, v }),
                    (_, Some(0))
                        if matches!(
                            op,
                            IOp::Add | IOp::Sub | IOp::Or | IOp::Xor | IOp::Shl | IOp::LShr | IOp::AShr
                        ) =>
                    {
                        subst.insert(*d, *a);
                        None
                    }
                    (Some(0), _) if matches!(op, IOp::Add | IOp::Or | IOp::Xor) => {
                        subst.insert(*d, *b);
                        None
                    }
                    (_, Some(0)) | (Some(0), _) if matches!(op, IOp::And | IOp::Mul | IOp::MulHS | IOp::MulHU) => {
                        Some(Inst::Iconst { d: *d, v: 0 })
                    }
                    (_, Some(1)) if matches!(op, IOp::Mul | IOp::SDiv | IOp::UDiv) => {
                        subst.insert(*d, *a);
                        None
                    }
                    _ => None,
                },
                Inst::Checked { d, op, a, b, ty, .. } => match (c.get(a), c.get(b)) {
                    (Some(x), Some(y)) => eval_checked(*op, *x, *y, *ty).map(|v| Inst::Iconst { d: *d, v }),
                    (_, Some(0)) if matches!(op, IOp::Add | IOp::Sub) => {
                        subst.insert(*d, *a);
                        None
                    }
                    (_, Some(1)) if *op == IOp::Mul => {
                        subst.insert(*d, *a);
                        None
                    }
                    _ => None,
                },
                Inst::Cmp { d, cc, a, b } => match (c.get(a), c.get(b)) {
                    (Some(x), Some(y)) => Some(Inst::Iconst { d: *d, v: cc.eval(*x, *y) as i64 }),
                    _ if a == b => Some(Inst::Iconst {
                        d: *d,
                        v: matches!(cc, Cc::Eq | Cc::Sle | Cc::Sge | Cc::Ule | Cc::Uge) as i64,
                    }),
                    _ => None,
                },
                Inst::Select { d, c: cond, a, b } => match c.get(cond) {
                    Some(0) => {
                        subst.insert(*d, *b);
                        None
                    }
                    Some(_) => {
                        subst.insert(*d, *a);
                        None
                    }
                    None if a == b => {
                        subst.insert(*d, *a);
                        None
                    }
                    None => None,
                },
                Inst::Lea { d, addr, index, scale, off } => {
                    let ci = index.and_then(|x| c.get(&x).copied());
                    match (index, ci) {
                        (None, _) if *off == 0 => {
                            subst.insert(*d, *addr);
                            None
                        }
                        // A constant index can be arbitrarily large, even when
                        // IndexCheck always traps. Only fold small byte offsets;
                        // otherwise keep full-width address arithmetic.
                        (Some(_), Some(k)) => k
                            .checked_mul(*scale as i64)
                            .and_then(|v| u16::try_from(v).ok())
                            .and_then(|v| off.checked_add(i32::from(v)))
                            .map(|off| Inst::Lea { d: *d, addr: *addr, index: None, scale: 1, off }),
                        _ => None,
                    }
                }
                Inst::Conv { d, op: Conv::Sext(n), s } => {
                    c.get(s).map(|x| Inst::Iconst { d: *d, v: (*x << (64 - *n as i64)) >> (64 - *n as i64) })
                }
                Inst::Conv { d, op: Conv::Zext(n), s } => {
                    c.get(s).map(|x| Inst::Iconst { d: *d, v: if *n >= 64 { *x } else { *x & ((1i64 << *n) - 1) } })
                }
                Inst::TrapIf { c: cond, .. } if c.get(cond) == Some(&0) => {
                    Some(Inst::Copy { d: u32::MAX, s: u32::MAX })
                }
                Inst::IndexCheck { i, len, .. } => match (c.get(i), c.get(len)) {
                    (Some(x), Some(y)) if (*x as u64) < (*y as u64) => Some(Inst::Copy { d: u32::MAX, s: u32::MAX }),
                    _ => None,
                },
                _ => None,
            };
            if let Some(n) = new {
                *i = n;
                changed = true;
            }
        }
        b.insts.retain(|i| !matches!(i, Inst::Copy { d: u32::MAX, .. }));
    }
    if !subst.is_empty() {
        changed = true;
        apply_subst(f, &subst);
        // Copies whose result is substituted are now dead.
        for b in &mut f.blocks {
            b.insts.retain(|i| !matches!(i, Inst::Copy { d, .. } if subst.contains_key(d)));
        }
    }
    changed
}

fn fold_branches(f: &mut Func) -> bool {
    let c = consts(f);
    let mut changed = false;
    for b in &mut f.blocks {
        let new = match &b.term {
            Term::Br { c: cond, t, targs, f: fb, fargs } => c
                .get(cond)
                .map(|x| if *x != 0 { Term::Jump(*t, targs.clone()) } else { Term::Jump(*fb, fargs.clone()) }),
            Term::Switch { v, cases, default } => {
                c.get(v).map(|x| Term::Jump(cases.iter().find(|cs| cs.0 == *x).map_or(*default, |cs| cs.1), vec![]))
            }
            _ => None,
        };
        if let Some(t) = new {
            b.term = t;
            changed = true;
        }
    }
    changed
}

/// Removes blocks that nothing reaches, and renumbers the rest.
pub fn remove_unreachable(f: &mut Func) -> bool {
    let cfg = Cfg::new(f);
    if cfg.rpo.len() == f.blocks.len() {
        return false;
    }
    let mut map: HashMap<BlockId, BlockId> = HashMap::new();
    let mut keep = Vec::new();
    for (i, b) in std::mem::take(&mut f.blocks).into_iter().enumerate() {
        if cfg.reachable(i as BlockId) {
            map.insert(i as BlockId, keep.len() as BlockId);
            keep.push(b);
        }
    }
    for b in &mut keep {
        b.term.map_succs(&mut |s| map[&s]);
    }
    f.blocks = keep;
    true
}

/// A block parameter whose arguments are all one value (or the parameter
/// itself) is that value.
fn trivial_params(f: &mut Func) -> bool {
    let cfg = Cfg::new(f);
    let mut subst: HashMap<V, V> = HashMap::new();
    let mut remove: Vec<(BlockId, usize)> = Vec::new();
    for b in 0..f.blocks.len() as BlockId {
        let params = f.blocks[b as usize].params.clone();
        if params.is_empty() || b == 0 {
            continue;
        }
        let preds = &cfg.preds[b as usize];
        for (pi, &p) in params.iter().enumerate() {
            let mut val: Option<V> = None;
            let mut trivial = true;
            for &pr in preds {
                let args = f.blocks[pr as usize].term.args_to(b);
                let Some(&a) = args.get(pi) else {
                    trivial = false;
                    break;
                };
                if a == p {
                    continue;
                }
                match val {
                    None => val = Some(a),
                    Some(x) if x == a => {}
                    _ => {
                        trivial = false;
                        break;
                    }
                }
            }
            if trivial && let Some(v) = val {
                subst.insert(p, v);
                remove.push((b, pi));
            }
        }
    }
    if remove.is_empty() {
        return false;
    }
    // Remove from the highest index down, so indexes stay valid.
    remove.sort_by_key(|r| std::cmp::Reverse(r.1));
    for &(b, pi) in &remove {
        f.blocks[b as usize].params.remove(pi);
        for pr in cfg.preds[b as usize].clone() {
            remove_edge_arg(f, pr, b, pi);
        }
    }
    apply_subst(f, &subst);
    true
}

fn remove_edge_arg(f: &mut Func, from: BlockId, to: BlockId, i: usize) {
    match &mut f.blocks[from as usize].term {
        Term::Jump(b, args) if *b == to => {
            args.remove(i);
        }
        Term::Br { t, targs, f: fb, fargs, .. } => {
            if *t == to {
                targs.remove(i);
            }
            if *fb == to {
                fargs.remove(i);
            }
        }
        _ => {}
    }
}

/// Merges a block into its only predecessor when that predecessor jumps
/// only to it.
fn merge_blocks(f: &mut Func) -> bool {
    let mut changed = false;
    loop {
        let cfg = Cfg::new(f);
        let mut done = true;
        for &b in &cfg.rpo {
            if b == 0 {
                continue;
            }
            let preds = &cfg.preds[b as usize];
            if preds.len() != 1 {
                continue;
            }
            let p = preds[0];
            if p == b {
                continue;
            }
            let Term::Jump(t, args) = f.blocks[p as usize].term.clone() else { continue };
            if t != b {
                continue;
            }
            let params = f.blocks[b as usize].params.clone();
            let subst: HashMap<V, V> = params.iter().copied().zip(args.iter().copied()).collect();
            let mut moved = std::mem::take(&mut f.blocks[b as usize].insts);
            let term = std::mem::replace(&mut f.blocks[b as usize].term, Term::Unreachable);
            f.blocks[b as usize].params.clear();
            f.blocks[p as usize].insts.append(&mut moved);
            f.blocks[p as usize].term = term;
            apply_subst(f, &subst);
            changed = true;
            done = false;
            break;
        }
        if done {
            break;
        }
    }
    if changed {
        remove_unreachable(f);
    }
    changed
}

/// Removes pure instructions whose results are unused.
pub fn dce(f: &mut Func) -> bool {
    let mut changed = false;
    loop {
        let mut used: HashSet<V> = HashSet::new();
        for b in &f.blocks {
            for i in &b.insts {
                i.for_uses(&mut |u| {
                    used.insert(u);
                });
            }
            for u in b.term.uses() {
                used.insert(u);
            }
        }
        let mut removed = false;
        for b in &mut f.blocks {
            let before = b.insts.len();
            b.insts.retain(|i| {
                let dead = match i {
                    Inst::Load { d, .. } => !used.contains(d),
                    _ if i.is_pure() => i.def().is_some_and(|d| !used.contains(&d)),
                    _ => false,
                };
                !dead
            });
            removed |= b.insts.len() != before;
        }
        // Unused block parameters, when every edge into the block can drop the argument.
        if !removed {
            break;
        }
        changed = true;
    }
    changed
}

/// Jump threading. A block that only branches on one of its parameters
/// moves its branch into each predecessor that jumps to it. A predecessor
/// that passes a constant jumps straight to the right target. A
/// predecessor whose own branch condition is the argument knows its value
/// on each edge.
fn thread(f: &mut Func) -> bool {
    let c = consts(f);
    let preds = f.preds();
    let mut changed = false;
    // Values used outside the terminator of the block that defines them.
    let mut used_elsewhere: std::collections::HashSet<V> = std::collections::HashSet::new();
    for b in f.blocks.iter() {
        for i in &b.insts {
            i.for_uses(&mut |u| {
                used_elsewhere.insert(u);
            });
        }
        let own: Vec<V> = b.params.clone();
        for u in b.term.uses() {
            if !own.contains(&u) {
                used_elsewhere.insert(u);
            }
        }
    }
    for b in 0..f.blocks.len() {
        let blk = &f.blocks[b];
        if !blk.insts.is_empty() {
            continue;
        }
        // The targets can use the parameters directly, because this block
        // dominates them. After threading, nothing would define them.
        if blk.params.iter().any(|p| used_elsewhere.contains(p)) {
            continue;
        }
        let Term::Br { c: cond, t, targs, f: fb, fargs } = blk.term.clone() else { continue };
        let Some(k) = blk.params.iter().position(|p| *p == cond) else { continue };
        if t as usize == b || fb as usize == b {
            continue;
        }
        let params = blk.params.clone();
        let sub = |args: &[V], vs: &[V]| -> Vec<V> {
            vs.iter().map(|v| params.iter().position(|p| p == v).map_or(*v, |j| args[j])).collect()
        };
        // The target and arguments when the condition is known.
        let known = |args: &[V], val: bool| -> (BlockId, Vec<V>) {
            if val { (t, sub(args, &targs)) } else { (fb, sub(args, &fargs)) }
        };
        for &p in &preds[b] {
            if p as usize == b {
                continue;
            }
            let term = f.blocks[p as usize].term.clone();
            let new = match term {
                Term::Jump(to, args) if to as usize == b => {
                    let a = args[k];
                    match c.get(&a) {
                        Some(&v) => {
                            let (tb, ta) = known(&args, v != 0);
                            Term::Jump(tb, ta)
                        }
                        None => Term::Br { c: a, t, targs: sub(&args, &targs), f: fb, fargs: sub(&args, &fargs) },
                    }
                }
                Term::Br { c: pc, t: pt, targs: pta, f: pf, fargs: pfa } if pt != pf => {
                    let edge = |to: BlockId, args: Vec<V>, val_if_cond: bool| -> (BlockId, Vec<V>) {
                        if to as usize != b {
                            return (to, args);
                        }
                        let a = args[k];
                        if a == pc {
                            known(&args, val_if_cond)
                        } else if let Some(&v) = c.get(&a) {
                            known(&args, v != 0)
                        } else {
                            (to, args)
                        }
                    };
                    let (nt, nta) = edge(pt, pta.clone(), true);
                    let (nf, nfa) = edge(pf, pfa.clone(), false);
                    if nt == pt && nf == pf {
                        continue;
                    }
                    Term::Br { c: pc, t: nt, targs: nta, f: nf, fargs: nfa }
                }
                _ => continue,
            };
            f.blocks[p as usize].term = new;
            changed = true;
        }
    }
    changed
}

/// Removes block parameters whose values nothing reads. A parameter that
/// only flows into other dead parameters is dead too.
fn dead_params(f: &mut Func) -> bool {
    let mut live: std::collections::HashSet<V> = std::collections::HashSet::new();
    for b in &f.blocks {
        for i in &b.insts {
            i.for_uses(&mut |u| {
                live.insert(u);
            });
        }
        match &b.term {
            Term::Br { c, .. } => {
                live.insert(*c);
            }
            Term::Switch { v, .. } => {
                live.insert(*v);
            }
            Term::Ret(Some(v)) => {
                live.insert(*v);
            }
            _ => {}
        }
    }
    let preds = f.preds();
    let edge_args = |f: &Func, from: BlockId, to: BlockId| -> Vec<Vec<V>> {
        match &f.blocks[from as usize].term {
            Term::Jump(b, a) if *b == to => vec![a.clone()],
            Term::Br { t, targs, f: fb, fargs, .. } => {
                let mut v = Vec::new();
                if *t == to {
                    v.push(targs.clone());
                }
                if *fb == to {
                    v.push(fargs.clone());
                }
                v
            }
            _ => Vec::new(),
        }
    };
    let mut changed = true;
    while changed {
        changed = false;
        for (bi, b) in f.blocks.iter().enumerate() {
            for (k, p) in b.params.iter().enumerate() {
                if !live.contains(p) {
                    continue;
                }
                for &pr in &preds[bi] {
                    for args in edge_args(f, pr, bi as BlockId) {
                        if let Some(a) = args.get(k)
                            && live.insert(*a)
                        {
                            changed = true;
                        }
                    }
                }
            }
        }
    }
    let mut any = false;
    for bi in 1..f.blocks.len() {
        // Edges with no argument lists (a switch) need every parameter.
        if preds[bi].iter().any(|p| matches!(f.blocks[*p as usize].term, Term::Switch { .. })) {
            continue;
        }
        for k in (0..f.blocks[bi].params.len()).rev() {
            if live.contains(&f.blocks[bi].params[k]) {
                continue;
            }
            f.blocks[bi].params.remove(k);
            for &pr in &preds[bi] {
                remove_edge_arg(f, pr, bi as BlockId, k);
            }
            any = true;
        }
    }
    any
}

/// A call through a function pointer that is a known symbol becomes a
/// direct call.
fn devirtualize(f: &mut Func) -> bool {
    let syms: HashMap<V, String> = f
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .filter_map(|i| match i {
            Inst::Global { d, sym } if sym.starts_with("_g_") => Some((*d, sym.clone())),
            _ => None,
        })
        .collect();
    let mut changed = false;
    for b in &mut f.blocks {
        for i in &mut b.insts {
            if let Inst::Call { f: t @ Target::Indirect(_), .. } = i
                && let Target::Indirect(p) = t
                && let Some(s) = syms.get(p)
            {
                *t = Target::Direct(s.clone());
                changed = true;
            }
        }
    }
    changed
}

/// An arm of a parity test can feed a value of known opposite parity
/// back to the same test. Pass the updated loop variables straight to the
/// other arm in that case. Only the test is skipped, never a checked op.
pub fn thread_parity(f: &mut Func) {
    if f.blocks.len() < 4 {
        return;
    }
    let constants = consts(f);
    for h in 1..f.blocks.len() {
        let header = &f.blocks[h];
        let [Inst::Bin { d: bit, op: IOp::And, a: x, b: mask }, Inst::Cmp { d, cc, a, b }] = header.insts.as_slice()
        else {
            continue;
        };
        let Term::Br { c, t, f: no, .. } = &header.term else { continue };
        if a != bit || d != c || constants.get(mask) != Some(&1) || constants.get(b) != Some(&0) || t == no {
            continue;
        }
        let (even, odd) = match cc {
            Cc::Eq => (*t, *no),
            Cc::Ne => (*no, *t),
            _ => continue,
        };
        let Some(k) = header.params.iter().position(|p| p == x) else { continue };
        let preds = f.preds();
        if [even, odd]
            .iter()
            .any(|&arm| preds[arm as usize] != [h as BlockId] || !f.blocks[arm as usize].params.is_empty())
        {
            continue;
        }
        // Only the two arms may directly read header parameters. In
        // particular, exits must receive updated values via edge arguments.
        if f.blocks.iter().enumerate().any(|(idx, bb)| {
            if idx == h {
                return false;
            }
            let outside = idx != even as usize && idx != odd as usize;
            let escapes = |u| u == *bit || u == *d || (outside && header.params.contains(&u));
            bb.term.uses().into_iter().any(escapes) || bb.insts.iter().any(|i| i.uses().into_iter().any(escapes))
        }) {
            continue;
        }
        for (src, dest, low) in [(even, odd, 0), (odd, even, 1)] {
            let block = &f.blocks[src as usize];
            let Term::Jump(to, args) = &block.term else { continue };
            if *to as usize != h {
                continue;
            }
            let mut bits = HashMap::from([(*x, low)]);
            for inst in &block.insts {
                let (Inst::Bin { d, op, a, b } | Inst::Checked { d, op, a, b, .. }) = inst else { continue };
                if !matches!(op, IOp::Add | IOp::Sub | IOp::Mul | IOp::And | IOp::Or | IOp::Xor) {
                    continue;
                }
                let bit_of = |v| bits.get(v).or_else(|| constants.get(v)).map(|n| n & 1);
                if let (Some(lhs), Some(rhs)) = (bit_of(a), bit_of(b)) {
                    bits.insert(*d, eval_bin(*op, lhs, rhs).unwrap() & 1);
                }
            }
            if bits.get(&args[k]) != Some(&(1 - low)) {
                continue;
            }
            let args = args.clone();
            let params = f.blocks[h].params.clone();
            let mut rename = HashMap::new();
            for &v in &params {
                let p = f.new_value(f.vcls[v as usize]);
                f.blocks[dest as usize].params.push(p);
                rename.insert(v, p);
            }
            let arm = &mut f.blocks[dest as usize];
            let mut map = |v| *rename.get(&v).unwrap_or(&v);
            for i in &mut arm.insts {
                i.map_uses(&mut map);
            }
            arm.term.map_uses(&mut map);
            let Term::Br { t, targs, fargs, .. } = &mut f.blocks[h].term else { unreachable!() };
            *if *t == dest { targs } else { fargs } = params;
            f.blocks[src as usize].term = Term::Jump(dest, args);
            break;
        }
    }
}

/// Jump threading through a block that compares one of its parameters
/// with a constant and branches on the result. A predecessor that passes
/// a constant jumps straight to the target that the comparison picks.
fn thread_cmp(f: &mut Func) -> bool {
    let c = consts(f);
    let preds = f.preds();
    let mut changed = false;
    for b in 0..f.blocks.len() {
        let blk = &f.blocks[b];
        let [Inst::Cmp { d, cc, a, b: rhs }] = blk.insts.as_slice() else { continue };
        let Term::Br { c: cond, t, targs, f: fb, fargs } = blk.term.clone() else { continue };
        if cond != *d || t as usize == b || fb as usize == b {
            continue;
        }
        let (d, cc, a, rhs) = (*d, *cc, *a, *rhs);
        let Some(&rv) = c.get(&rhs) else { continue };
        let Some(k) = blk.params.iter().position(|p| *p == a) else { continue };
        // The comparison result and the parameters must not be used past
        // this block: threading skips the block.
        let params = blk.params.clone();
        let outside = |v: V| -> bool {
            f.blocks.iter().enumerate().any(|(bi, bb)| {
                bi != b && (bb.insts.iter().any(|i| i.uses().contains(&v)) || bb.term.uses().contains(&v))
            })
        };
        if outside(d) || params.iter().any(|p| outside(*p)) {
            continue;
        }
        let sub = |args: &[V], vs: &[V]| -> Vec<V> {
            vs.iter().map(|v| params.iter().position(|p| p == v).map_or(*v, |j| args[j])).collect()
        };
        for &p in &preds[b] {
            if p as usize == b {
                continue;
            }
            let Term::Jump(to, args) = f.blocks[p as usize].term.clone() else { continue };
            if to as usize != b {
                continue;
            }
            let Some(&av) = c.get(&args[k]) else { continue };
            let taken = cc.eval(av, rv);
            if targs.contains(&d) || fargs.contains(&d) {
                continue;
            }
            f.blocks[p as usize].term =
                if taken { Term::Jump(t, sub(&args, &targs)) } else { Term::Jump(fb, sub(&args, &fargs)) };
            changed = true;
        }
    }
    changed
}
