//! Removes overflow checks and bounds checks that can never fail.
//!
//! The pass finds a range of possible values for each integer value. It
//! learns from constants, from arithmetic, and from the comparisons that
//! branches test. For example, after `if (n < 2) return n`, the code knows
//! that `n >= 2`, so `n - 1` cannot overflow. In `for (i = 0; i < 1200;
//! i++)`, `i` stays in `[0, 1199]` in the body, so `i + 1` cannot overflow.
//!
//! The pass also remembers relations between two values. After a branch on
//! `i < a.length`, or after a bounds check of `i` against `a.length`, a
//! second bounds check of `i` against the same length is not needed.
//!
//! Loops need a fixed point. Block parameters start empty and grow. After
//! a few rounds, a range that still grows becomes the full range.

use std::collections::{HashMap, HashSet};

use super::cfg::Cfg;
use crate::mir::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct R {
    lo: i128,
    hi: i128,
}

const MIN: i128 = i64::MIN as i128;
const MAX: i128 = i64::MAX as i128;
const FULL: R = R { lo: MIN, hi: MAX };
const EMPTY: R = R { lo: 1, hi: 0 };

impl R {
    fn c(v: i128) -> R {
        R { lo: v, hi: v }
    }

    fn is_empty(self) -> bool {
        self.lo > self.hi
    }

    fn join(self, o: R) -> R {
        if self.is_empty() {
            return o;
        }
        if o.is_empty() {
            return self;
        }
        R { lo: self.lo.min(o.lo), hi: self.hi.max(o.hi) }
    }

    fn meet(self, o: R) -> R {
        R { lo: self.lo.max(o.lo), hi: self.hi.min(o.hi) }
    }

    /// The range, or the full range if it leaves the 64-bit values.
    fn fit(self) -> R {
        if self.is_empty() {
            return self;
        }
        if self.lo < MIN || self.hi > MAX { FULL } else { self }
    }
}

fn type_range(ty: IntTy) -> R {
    if ty.signed {
        R { lo: -(1i128 << (ty.bits - 1)), hi: (1i128 << (ty.bits - 1)) - 1 }
    } else if ty.bits >= 64 {
        // Unsigned 64-bit values do not fit the signed view of a register.
        FULL
    } else {
        R { lo: 0, hi: (1i128 << ty.bits) - 1 }
    }
}

/// The exact result range of `a op b`, with no overflow.
fn exact(op: IOp, a: R, b: R) -> Option<R> {
    if a.is_empty() || b.is_empty() {
        return Some(EMPTY);
    }
    Some(match op {
        IOp::Add => R { lo: a.lo + b.lo, hi: a.hi + b.hi },
        IOp::Sub => R { lo: a.lo - b.hi, hi: a.hi - b.lo },
        IOp::Mul => {
            let p = [a.lo * b.lo, a.lo * b.hi, a.hi * b.lo, a.hi * b.hi];
            R { lo: *p.iter().min()?, hi: *p.iter().max()? }
        }
        _ => return None,
    })
}

fn negate(cc: Cc) -> Cc {
    match cc {
        Cc::Eq => Cc::Ne,
        Cc::Ne => Cc::Eq,
        Cc::Slt => Cc::Sge,
        Cc::Sle => Cc::Sgt,
        Cc::Sgt => Cc::Sle,
        Cc::Sge => Cc::Slt,
        Cc::Ult => Cc::Uge,
        Cc::Ule => Cc::Ugt,
        Cc::Ugt => Cc::Ule,
        Cc::Uge => Cc::Ult,
    }
}

/// Narrows the ranges of `a` and `b`, given that `a cc b` holds.
fn refine(cc: Cc, a: R, b: R) -> (R, R) {
    match cc {
        Cc::Slt => (a.meet(R { lo: MIN, hi: b.hi - 1 }), b.meet(R { lo: a.lo + 1, hi: MAX })),
        Cc::Sle => (a.meet(R { lo: MIN, hi: b.hi }), b.meet(R { lo: a.lo, hi: MAX })),
        Cc::Sgt => {
            let (b2, a2) = refine(Cc::Slt, b, a);
            (a2, b2)
        }
        Cc::Sge => {
            let (b2, a2) = refine(Cc::Sle, b, a);
            (a2, b2)
        }
        Cc::Eq => (a.meet(b), b.meet(a)),
        Cc::Ne => {
            let trim = |x: R, y: R| {
                if y.lo == y.hi && x.lo == y.lo {
                    R { lo: x.lo + 1, hi: x.hi }
                } else if y.lo == y.hi && x.hi == y.lo {
                    R { lo: x.lo, hi: x.hi - 1 }
                } else {
                    x
                }
            };
            (trim(a, b), trim(b, a))
        }
        // An unsigned test against a value that is not negative works as
        // a signed test, and it also shows the other side is not negative.
        Cc::Ult if b.lo >= 0 => (a.meet(R { lo: 0, hi: b.hi - 1 }), b),
        Cc::Ule if b.lo >= 0 => (a.meet(R { lo: 0, hi: b.hi }), b),
        Cc::Ugt if a.lo >= 0 => {
            let (b2, a2) = refine(Cc::Ult, b, a);
            (a2, b2)
        }
        Cc::Uge if a.lo >= 0 => {
            let (b2, a2) = refine(Cc::Ule, b, a);
            (a2, b2)
        }
        _ => (a, b),
    }
}

/// A known relation `a < b`, signed or unsigned.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Less {
    a: V,
    b: V,
    signed: bool,
}

fn less_of(cc: Cc, a: V, b: V) -> Option<Less> {
    match cc {
        Cc::Slt => Some(Less { a, b, signed: true }),
        Cc::Sgt => Some(Less { a: b, b: a, signed: true }),
        Cc::Ult => Some(Less { a, b, signed: false }),
        Cc::Ugt => Some(Less { a: b, b: a, signed: false }),
        _ => None,
    }
}

struct State<'a> {
    f: &'a Func,
    defs: HashMap<V, Inst>,
    /// Ranges of block parameters, joined over all incoming edges.
    params: HashMap<V, R>,
    /// Block parameters of the function body (not function parameters).
    is_block_param: HashSet<V>,
    vals: HashMap<V, R>,
    over: HashMap<V, R>,
    facts: HashSet<Less>,
    /// Relations of block parameters that hold at block entry, from the
    /// previous round. Each one holds on every incoming edge.
    pfacts: HashMap<BlockId, HashSet<Less>>,
    /// The block that defines each value; function parameters are in block 0.
    def_block: HashMap<V, BlockId>,
    cfg: &'a Cfg,
}

impl State<'_> {
    fn get(&self, v: V) -> R {
        if let Some(r) = self.over.get(&v) {
            return *r;
        }
        if let Some(r) = self.vals.get(&v) {
            return *r;
        }
        if self.is_block_param.contains(&v) {
            return self.params.get(&v).copied().unwrap_or(EMPTY);
        }
        FULL
    }

    fn transfer(&self, i: &Inst) -> Option<(V, R)> {
        // Code that no value reaches yet gives no values.
        if matches!(i, Inst::Bin { .. } | Inst::Checked { .. } | Inst::Copy { .. } | Inst::Conv { .. })
            && i.uses().iter().any(|u| self.f.vcls[*u as usize] == Cls::I && self.get(*u).is_empty())
        {
            return Some((i.def()?, EMPTY));
        }
        let r = match i {
            Inst::Iconst { d, v } => (*d, R::c(*v as i128)),
            Inst::Copy { d, s } => (*d, self.get(*s)),
            Inst::Bin { d, op, a, b } => {
                let (ra, rb) = (self.get(*a), self.get(*b));
                let r = match op {
                    IOp::Add | IOp::Sub | IOp::Mul => exact(*op, ra, rb).map_or(FULL, R::fit),
                    IOp::And if rb.lo >= 0 && rb.lo == rb.hi => R { lo: 0, hi: rb.hi },
                    IOp::And if ra.lo >= 0 && rb.lo >= 0 => R { lo: 0, hi: ra.hi.min(rb.hi) },
                    IOp::AShr if rb.lo == rb.hi && (0..64).contains(&rb.lo) && !ra.is_empty() => {
                        R { lo: ra.lo >> rb.lo, hi: ra.hi >> rb.lo }
                    }
                    IOp::LShr if rb.lo == rb.hi && (1..64).contains(&rb.lo) => {
                        if ra.lo >= 0 {
                            R { lo: ra.lo >> rb.lo, hi: ra.hi >> rb.lo }
                        } else {
                            R { lo: 0, hi: (u64::MAX >> rb.lo) as i128 }
                        }
                    }
                    IOp::SRem if rb.lo == rb.hi && rb.lo > 0 => {
                        if ra.lo >= 0 {
                            R { lo: 0, hi: (rb.lo - 1).min(ra.hi) }
                        } else {
                            R { lo: -(rb.lo - 1), hi: rb.lo - 1 }
                        }
                    }
                    IOp::SDiv if rb.lo == rb.hi && rb.lo > 0 && !ra.is_empty() => {
                        R { lo: ra.lo / rb.lo, hi: ra.hi / rb.lo }
                    }
                    IOp::URem if rb.lo == rb.hi && rb.lo > 0 => {
                        if ra.lo >= 0 {
                            R { lo: 0, hi: (rb.lo - 1).min(ra.hi) }
                        } else {
                            R { lo: 0, hi: rb.lo - 1 }
                        }
                    }
                    IOp::UDiv if rb.lo == rb.hi && rb.lo > 0 && !ra.is_empty() && ra.lo >= 0 => {
                        R { lo: ra.lo / rb.lo, hi: ra.hi / rb.lo }
                    }
                    IOp::UDiv if rb.lo == rb.hi && rb.lo > 1 => R { lo: 0, hi: u64::MAX as i128 / rb.lo },
                    _ => FULL,
                };
                (*d, r)
            }
            Inst::Checked { d, op, a, b, ty, .. } => {
                let t = type_range(*ty);
                if self.get(*a).is_empty() || self.get(*b).is_empty() {
                    return Some((*d, EMPTY));
                }
                let r = exact(*op, self.get(*a), self.get(*b)).map_or(t, |r| r.meet(t));
                // An empty result means the check always fails: keep the
                // type range so later code stays well formed.
                (*d, if r.is_empty() { t } else { r })
            }
            Inst::Cmp { d, .. } | Inst::FCmp { d, .. } => (*d, R { lo: 0, hi: 1 }),
            Inst::Load { d, ty, area, .. } => {
                let r = match ty {
                    Mem::U8 => R { lo: 0, hi: 255 },
                    Mem::S8 => R { lo: -128, hi: 127 },
                    Mem::U16 => R { lo: 0, hi: 65535 },
                    Mem::S16 => R { lo: -32768, hi: 32767 },
                    Mem::U32 => R { lo: 0, hi: u32::MAX as i128 },
                    Mem::S32 => R { lo: i32::MIN as i128, hi: i32::MAX as i128 },
                    _ if matches!(area, Area::ArrLen | Area::ArrCap) => R { lo: 0, hi: MAX },
                    _ => FULL,
                };
                (*d, r)
            }
            Inst::Conv { d, op: Conv::Zext(n), s } if *n < 64 => (
                *d,
                self.get(*s)
                    .meet(R { lo: 0, hi: (1i128 << n) - 1 })
                    .join(R::c(0))
                    .meet(R { lo: 0, hi: (1i128 << n) - 1 }),
            ),
            Inst::Select { d, a, b, .. } => (*d, self.get(*a).join(self.get(*b))),
            other => (other.def()?, FULL),
        };
        Some(r)
    }

    /// The range overrides and relations on the edge from `from` to `to`.
    fn edge(&self, from: BlockId, to: BlockId) -> (Vec<(V, R)>, Vec<Less>) {
        let Term::Br { c, t, f: fb, .. } = &self.f.blocks[from as usize].term else { return (vec![], vec![]) };
        if t == fb {
            return (vec![], vec![]);
        }
        let Some(Inst::Cmp { cc, a, b, .. }) = self.defs.get(c) else { return (vec![], vec![]) };
        let cc = if to == *t { *cc } else { negate(*cc) };
        let (ra, rb) = refine(cc, self.get(*a), self.get(*b));
        let mut facts = Vec::new();
        if let Some(l) = less_of(cc, *a, *b) {
            facts.push(l);
        }
        (vec![(*a, ra), (*b, rb)], facts)
    }
}

pub fn run(f: &mut Func) -> bool {
    let cfg = Cfg::new(f);
    let children = cfg.children();
    let preds = &cfg.preds;
    let mut defs = HashMap::new();
    let mut is_block_param = HashSet::new();
    for (bi, b) in f.blocks.iter().enumerate() {
        if bi != 0 {
            is_block_param.extend(b.params.iter().copied());
        }
        for i in &b.insts {
            if let Some(d) = i.def() {
                defs.insert(d, i.clone());
            }
        }
    }
    let mut def_block: HashMap<V, BlockId> = f.params.iter().map(|p| (*p, 0)).collect();
    for (bi, b) in f.blocks.iter().enumerate() {
        for v in b.params.iter().copied().chain(b.insts.iter().filter_map(|i| i.def())) {
            def_block.insert(v, bi as BlockId);
        }
    }
    let snapshot = f.clone();
    let mut st = State {
        f: &snapshot,
        defs,
        params: HashMap::new(),
        is_block_param,
        vals: HashMap::new(),
        over: HashMap::new(),
        facts: HashSet::new(),
        pfacts: HashMap::new(),
        def_block,
        cfg: &cfg,
    };

    // Constants of the function, and their neighbors: limits for widening.
    let mut thresholds: Vec<i128> = snapshot
        .blocks
        .iter()
        .flat_map(|b| &b.insts)
        .filter_map(|i| match i {
            Inst::Iconst { v, .. } => Some(*v as i128),
            _ => None,
        })
        .flat_map(|v| [v - 1, v, v + 1])
        .filter(|v| (MIN..=MAX).contains(v))
        .collect();
    thresholds.sort();
    thresholds.dedup();
    // Fixed point over block parameter ranges.
    for round in 0..20 {
        let (next, pf) = walk(&mut st, &children, preds, None);
        let pf_same = pf == st.pfacts;
        st.pfacts = pf;
        if next == st.params && pf_same {
            break;
        }
        // Ranges only grow, so the rounds reach a fixed point.
        let mut widened: HashMap<V, R> =
            next.iter().map(|(p, r)| (*p, r.join(st.params.get(p).copied().unwrap_or(EMPTY)))).collect();
        if widened == st.params && pf_same {
            break;
        }
        if round >= 3 {
            // Widen to the next constant of the function first, so a loop
            // bound stops the growth, and only then to the full range.
            for (p, r) in widened.iter_mut() {
                let old = st.params.get(p).copied().unwrap_or(EMPTY);
                if old.is_empty() {
                    continue;
                }
                if r.lo < old.lo {
                    r.lo = if round < 8 {
                        thresholds.iter().rev().copied().find(|t| *t <= r.lo).unwrap_or(MIN)
                    } else {
                        MIN
                    };
                }
                if r.hi > old.hi {
                    r.hi = if round < 8 { thresholds.iter().copied().find(|t| *t >= r.hi).unwrap_or(MAX) } else { MAX };
                }
            }
        }
        if std::env::var("GALE_DEBUG_RANGE").is_ok() {
            eprintln!(
                "{} round {round}: {:?}",
                snapshot.name,
                next.iter().map(|(k, v)| (*k, v.lo, v.hi)).collect::<Vec<_>>()
            );
        }
        if round == 19 {
            // No fixed point: give up on everything.
            return false;
        }
        st.params = widened;
    }
    let mut out = f.clone();
    let mut del = HashSet::new();
    walk(&mut st, &children, preds, Some((&mut out, &mut del)));
    for (bi, b) in out.blocks.iter_mut().enumerate() {
        let mut k = 0;
        b.insts.retain(|_| {
            k += 1;
            !del.contains(&(bi as BlockId, k - 1))
        });
    }
    let changed = out
        .blocks
        .iter()
        .zip(&f.blocks)
        .any(|(a, b)| a.insts.len() != b.insts.len() || format!("{:?}", a.insts) != format!("{:?}", b.insts));
    *f = out;
    changed
}

/// Walks the dominator tree. Returns the new parameter ranges. With `out`,
/// also rewrites the checks that cannot fail.
#[allow(clippy::type_complexity)]
fn walk(
    st: &mut State,
    children: &[Vec<BlockId>],
    preds: &[Vec<BlockId>],
    mut out: Option<(&mut Func, &mut HashSet<(BlockId, usize)>)>,
) -> (HashMap<V, R>, HashMap<BlockId, HashSet<Less>>) {
    st.vals.clear();
    st.over.clear();
    st.facts.clear();
    let mut next: HashMap<V, R> = HashMap::new();
    let mut next_pf: HashMap<BlockId, HashSet<Less>> = HashMap::new();
    enum Step {
        Enter(BlockId),
        Leave(Vec<(V, Option<R>)>, Vec<Less>),
    }
    let mut stack = vec![Step::Enter(0)];
    while let Some(step) = stack.pop() {
        match step {
            Step::Leave(undo, added) => {
                for (v, r) in undo.into_iter().rev() {
                    match r {
                        Some(r) => st.over.insert(v, r),
                        None => st.over.remove(&v),
                    };
                }
                for l in added {
                    st.facts.remove(&l);
                }
            }
            Step::Enter(b) => {
                let mut undo = Vec::new();
                let mut added = Vec::new();
                if let Some(pf) = st.pfacts.get(&b) {
                    for l in pf.clone() {
                        if st.facts.insert(l) {
                            added.push(l);
                        }
                        // `a < b` bounds `a` by the largest `b`.
                        if l.signed {
                            let hb = st.get(l.b).hi;
                            if hb > MIN {
                                let r = st.get(l.a).meet(R { lo: MIN, hi: hb - 1 });
                                undo.push((l.a, st.over.insert(l.a, r)));
                            }
                        }
                    }
                }
                if let [p] = preds[b as usize].as_slice() {
                    let (ov, facts) = st.edge(*p, b);
                    for (v, r) in ov {
                        undo.push((v, st.over.insert(v, r)));
                    }
                    for l in facts {
                        if st.facts.insert(l) {
                            added.push(l);
                        }
                    }
                }
                let blk = &st.f.blocks[b as usize];
                for (k, i) in blk.insts.iter().enumerate() {
                    if let Some((o, del)) = out.as_mut()
                        && rewrite(st, i, &mut o.blocks[b as usize].insts[k])
                    {
                        del.insert((b, k));
                    }
                    if let Some((d, r)) = st.transfer(i) {
                        st.vals.insert(d, r);
                    }
                    if let Inst::IndexCheck { i: ix, len, .. } = i {
                        // Past the check, `ix < len` holds as unsigned.
                        let l = Less { a: *ix, b: *len, signed: false };
                        if st.facts.insert(l) {
                            added.push(l);
                        }
                        let r = st.get(*ix).meet(R { lo: 0, hi: st.get(*len).hi - 1 });
                        undo.push((*ix, st.over.insert(*ix, r)));
                    }
                }
                // Incoming ranges of each successor's parameters.
                let succs = blk.term.succs();
                for s in succs {
                    let args: Vec<V> = match &blk.term {
                        Term::Jump(_, a) => a.clone(),
                        Term::Br { t, targs, fargs, f: fb, .. } => {
                            if s == *t && s != *fb {
                                targs.clone()
                            } else if s == *fb && s != *t {
                                fargs.clone()
                            } else {
                                // Both edges reach one block: join both.
                                let params = &st.f.blocks[s as usize].params;
                                for (k, p) in params.iter().enumerate() {
                                    let r = st.get(targs[k]).join(st.get(fargs[k]));
                                    let e = next.entry(*p).or_insert(EMPTY);
                                    *e = e.join(r);
                                }
                                next_pf.insert(s, HashSet::new());
                                continue;
                            }
                        }
                        _ => Vec::new(),
                    };
                    let (ov, efacts) = st.edge(b, s);
                    let params = &st.f.blocks[s as usize].params;
                    if !params.is_empty() {
                        // Relations of the arguments become relations of
                        // the parameters, when the other side is in scope.
                        let mut got: HashSet<Less> = HashSet::new();
                        for l in st.facts.iter().chain(&efacts) {
                            if params.contains(&l.b)
                                || !st.def_block.get(&l.b).is_some_and(|db| st.cfg.dominates(*db, s))
                            {
                                continue;
                            }
                            for (k, p) in params.iter().enumerate() {
                                if args.get(k) == Some(&l.a) {
                                    got.insert(Less { a: *p, b: l.b, signed: l.signed });
                                }
                            }
                        }
                        match next_pf.get_mut(&s) {
                            Some(e) => e.retain(|l| got.contains(l)),
                            None => {
                                next_pf.insert(s, got);
                            }
                        }
                    }
                    for (k, p) in params.iter().enumerate() {
                        let Some(&a) = args.get(k) else { continue };
                        let mut r = st.get(a);
                        for (v, rr) in &ov {
                            if *v == a {
                                r = r.meet(*rr);
                            }
                        }
                        let e = next.entry(*p).or_insert(EMPTY);
                        *e = e.join(r);
                    }
                }
                stack.push(Step::Leave(undo, added));
                for &c in children[b as usize].iter().rev() {
                    stack.push(Step::Enter(c));
                }
            }
        }
    }
    (next, next_pf)
}

/// Rewrites `slot` in place. Returns true if the instruction must go.
fn rewrite(st: &State, i: &Inst, slot: &mut Inst) -> bool {
    match i {
        Inst::Bin { d, .. } | Inst::Checked { d, .. }
            if {
                let r = st.transfer(i).map_or(FULL, |x| x.1);
                !r.is_empty() && r.lo == r.hi
            } =>
        {
            let r = st.transfer(i).unwrap().1;
            *slot = Inst::Iconst { d: *d, v: r.lo as i64 };
        }
        // A dividend that is never negative divides by a power of 2 as an
        // unsigned number: one shift or one mask.
        Inst::Bin { d, op: op @ (IOp::SDiv | IOp::SRem), a, b }
            if {
                let (ra, rb) = (st.get(*a), st.get(*b));
                !ra.is_empty() && ra.lo >= 0 && rb.lo == rb.hi && rb.lo > 0 && (rb.lo as u64).is_power_of_two()
            } =>
        {
            let op = if *op == IOp::SDiv { IOp::UDiv } else { IOp::URem };
            *slot = Inst::Bin { d: *d, op, a: *a, b: *b };
        }
        Inst::Checked { d, op, a, b, ty, .. } => {
            if let Some(r) = exact(*op, st.get(*a), st.get(*b))
                && !r.is_empty()
                && (ty.signed || ty.bits < 64)
            {
                let t = type_range(*ty);
                if r.lo >= t.lo && r.hi <= t.hi {
                    *slot = Inst::Bin { d: *d, op: *op, a: *a, b: *b };
                }
            }
        }
        Inst::IndexCheck { i: ix, len, .. } => {
            let (ri, rl) = (st.get(*ix), st.get(*len));
            let by_range = !ri.is_empty() && !rl.is_empty() && ri.lo >= 0 && ri.hi < rl.lo;
            let by_fact = st.facts.contains(&Less { a: *ix, b: *len, signed: false })
                || (ri.lo >= 0 && st.facts.contains(&Less { a: *ix, b: *len, signed: true }));
            if by_range || by_fact {
                // A constant-true trap test: simplify removes it.
                return true;
            }
        }
        Inst::Cmp { d, cc, a, b } => {
            let (ra, rb) = (st.get(*a), st.get(*b));
            if ra.is_empty() || rb.is_empty() {
                return false;
            }
            let signed_known = |cc: Cc| -> Option<bool> {
                match cc {
                    Cc::Slt if ra.hi < rb.lo => Some(true),
                    Cc::Slt if ra.lo >= rb.hi => Some(false),
                    Cc::Sle if ra.hi <= rb.lo => Some(true),
                    Cc::Sle if ra.lo > rb.hi => Some(false),
                    Cc::Sgt if ra.lo > rb.hi => Some(true),
                    Cc::Sgt if ra.hi <= rb.lo => Some(false),
                    Cc::Sge if ra.lo >= rb.hi => Some(true),
                    Cc::Sge if ra.hi < rb.lo => Some(false),
                    Cc::Eq | Cc::Ne if ra.hi < rb.lo || rb.hi < ra.lo => Some(cc == Cc::Ne),
                    _ => None,
                }
            };
            if let Some(v) = signed_known(*cc) {
                *slot = Inst::Iconst { d: *d, v: v as i64 };
            }
        }
        _ => {}
    }
    false
}
