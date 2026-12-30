//! Unroll and jam: runs two rounds of an outer loop side by side.
//!
//! In a loop nest such as
//!
//! ```text
//! for (px = 0; px < n; px++) {
//!     pre        // no side effects
//!     inner loop // no side effects
//!     post       // anything
//! }
//! ```
//!
//! each inner loop often waits for one long chain of floating-point
//! results. Round A (`px`) and round B (`px + 1`) have separate chains. This
//! pass runs the pre part and the inner loop of A and B in one loop, so the
//! processor works on both chains at once. When one inner loop ends, the
//! other one continues alone. Then the post part of A runs, and then the
//! post part of B.
//!
//! The pre part and the inner loop must have no effect besides their
//! results and their checks. They may only read memory that never changes
//! (`Frozen`). Then running B's part early changes nothing that the program
//! can see, with one exception: a failed check. A check of A fails at the
//! same point as before, because no work of B has an effect. If a check of
//! B fails, the code drops B's work, finishes A alone, and runs the rest of
//! the loop in its original form. That code then fails at the same check,
//! with the same message.
//!
//! The original loop stays. It runs the last round when the number of
//! rounds is odd, and the rest of the loop after such a failed check.

use std::collections::{HashMap, HashSet};

use super::cfg::{self, Cfg, Loop};
use crate::mir::*;

/// The most instructions in the part of a round that runs side by side.
const MAX_SPEC: usize = 48;

struct Plan {
    h: BlockId,
    lt: BlockId,
    e: BlockId,
    pre: BlockId,
    x: BlockId,
    /// Blocks of the pre part and the inner loop. `h` is first.
    s: Vec<BlockId>,
    /// The other blocks of the loop. `x` is first.
    post: Vec<BlockId>,
    ivpos: usize,
    step: i64,
    cc: Cc,
    n: V,
    iv_left: bool,
}

pub fn run(f: &mut Func) -> bool {
    let cfg = Cfg::new(f);
    let loops = cfg::loops(&cfg);
    for lo in &loops {
        if let Some(plan) = analyze(f, &cfg, &loops, lo) {
            transform(f, &cfg, plan);
            return true;
        }
    }
    false
}

fn analyze(f: &Func, cfg: &Cfg, loops: &[Loop], lo: &Loop) -> Option<Plan> {
    let h = lo.header;
    let body = &lo.blocks;
    let preds = &cfg.preds[h as usize];
    if preds.len() != 2 || h == 0 {
        return None;
    }
    let (pre, lt) = match (body.contains(&preds[0]), body.contains(&preds[1])) {
        (false, true) => (preds[0], preds[1]),
        (true, false) => (preds[1], preds[0]),
        _ => return None,
    };
    let Term::Br { c, t, targs, f: e, .. } = &f.blocks[lt as usize].term else { return None };
    let e = *e;
    if *t != h || body.contains(&e) {
        return None;
    }
    // Code after the loop that reads values of the loop needs them through
    // parameters of the exit, which only works if the latch is its only
    // predecessor.
    if cfg.preds[e as usize] != [lt] {
        let mut defined: HashSet<V> = HashSet::new();
        for &b in body {
            defined.extend(f.blocks[b as usize].params.iter().copied());
            defined.extend(f.blocks[b as usize].insts.iter().filter_map(|i| i.def()));
        }
        let read_outside =
            f.blocks.iter().enumerate().filter(|(bi, _)| !body.contains(&(*bi as BlockId))).any(|(_, b)| {
                b.insts.iter().any(|i| i.uses().iter().any(|u| defined.contains(u)))
                    || b.term.uses().iter().any(|u| defined.contains(u))
            });
        if read_outside {
            return None;
        }
    }
    // The loop leaves only through its latch.
    for &b in body {
        for s in f.blocks[b as usize].term.succs() {
            if !body.contains(&s) && !(b == lt && s == e) {
                return None;
            }
        }
    }
    let def_of = |v: V| -> Option<(BlockId, &Inst)> {
        f.blocks
            .iter()
            .enumerate()
            .find_map(|(bi, b)| b.insts.iter().find(|i| i.def() == Some(v)).map(|i| (bi as BlockId, i)))
    };
    // The latch: `iv1 = iv + step; c = iv1 cc n`.
    let (_, Inst::Cmp { cc, a, b, .. }) = def_of(*c)? else { return None };
    let outside = |v: V| -> bool { f.params.contains(&v) || def_of(v).is_some_and(|(db, _)| !body.contains(&db)) };
    let (iv1, n, iv_left) = if outside(*b) {
        (*a, *b, true)
    } else if outside(*a) {
        (*b, *a, false)
    } else {
        return None;
    };
    let (_, Inst::Bin { op: IOp::Add, a: iv, b: stepv, .. }) = def_of(iv1)? else { return None };
    let (_, Inst::Iconst { v: step, .. }) = def_of(*stepv)? else { return None };
    let ivpos = f.blocks[h as usize].params.iter().position(|p| p == iv)?;
    if targs.get(ivpos) != Some(&iv1) {
        return None;
    }
    // The one inner loop at the top level of this loop.
    let inner: Vec<&Loop> = loops.iter().filter(|l| l.header != h && l.blocks.is_subset(body)).collect();
    let tops: Vec<&Loop> = inner
        .iter()
        .filter(|l| !inner.iter().any(|m| m.header != l.header && l.blocks.is_subset(&m.blocks)))
        .copied()
        .collect();
    let [li] = tops.as_slice() else { return None };
    let mut x = None;
    for &b in &li.blocks {
        for s in f.blocks[b as usize].term.succs() {
            if !li.blocks.contains(&s) {
                if x.is_some_and(|x| x != s) {
                    return None;
                }
                x = Some(s);
            }
        }
    }
    let x = x?;
    if x == h || !body.contains(&x) {
        return None;
    }
    // S: the blocks from `h` up to `x`.
    let mut s_set: HashSet<BlockId> = HashSet::from([h]);
    let mut s_list = vec![h];
    let mut i = 0;
    while i < s_list.len() {
        let b = s_list[i];
        i += 1;
        for s in f.blocks[b as usize].term.succs() {
            if s == x {
                continue;
            }
            if s == h || !body.contains(&s) {
                return None;
            }
            if s_set.insert(s) {
                s_list.push(s);
            }
        }
    }
    if s_set.contains(&lt) || !li.blocks.is_subset(&s_set) {
        return None;
    }
    if cfg.preds[x as usize].iter().any(|p| !s_set.contains(p)) {
        return None;
    }
    let mut post: Vec<BlockId> = vec![x];
    post.extend(cfg.rpo.iter().copied().filter(|b| body.contains(b) && !s_set.contains(b) && *b != x));
    for &p in &post {
        if !cfg.dominates(x, p) {
            return None;
        }
        for s in f.blocks[p as usize].term.succs() {
            if s_set.contains(&s) && !(p == lt && s == h) {
                return None;
            }
        }
    }
    // S reads no header parameter but the counter, and has no effects.
    let hparams = &f.blocks[h as usize].params;
    let mut count = 0;
    for &b in &s_list {
        let blk = &f.blocks[b as usize];
        if !matches!(blk.term, Term::Jump(..) | Term::Br { .. }) {
            return None;
        }
        let mut uses = blk.term.uses();
        for i in &blk.insts {
            count += 1;
            let ok = i.is_pure()
                || matches!(i, Inst::Load { area: Area::Frozen, .. } | Inst::IndexCheck { .. } | Inst::TrapIf { .. });
            if !ok {
                return None;
            }
            uses.extend(i.uses());
        }
        if uses.iter().any(|u| hparams.contains(u) && *u != *iv) {
            return None;
        }
    }
    if count > MAX_SPEC {
        return None;
    }
    Some(Plan { h, lt, e, pre, x, s: s_list, post, ivpos, step: *step, cc: *cc, n, iv_left })
}

/// Copies `insts` with fresh definitions. `map` renames uses and receives
/// the new definitions.
fn copy_insts(f: &mut Func, insts: &[Inst], map: &mut HashMap<V, V>) -> Vec<Inst> {
    insts
        .iter()
        .map(|i| {
            let mut i = i.clone();
            i.map_uses(&mut |u| *map.get(&u).unwrap_or(&u));
            if let Some(d) = i.def() {
                let nd = f.new_value(f.vcls[d as usize]);
                i.set_def(nd);
                map.insert(d, nd);
            }
            i
        })
        .collect()
}

fn fresh_params(f: &mut Func, params: &[V], map: &mut HashMap<V, V>) -> Vec<V> {
    params
        .iter()
        .map(|p| {
            let np = f.new_value(f.vcls[*p as usize]);
            map.insert(*p, np);
            np
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum St {
    /// A at the first block, B at the second.
    P(BlockId, BlockId),
    /// A is done with S; B is at the block.
    XA(BlockId),
    /// B is done with S; A is at the block.
    XB(BlockId),
    /// Both are done with S.
    XX,
    /// B was dropped; A is at the block.
    Ab(BlockId),
    /// B was dropped in the middle of A's block: A's terminator.
    AbT(BlockId),
}

/// One successor of a terminator: the target and its arguments.
type Choice = (BlockId, Vec<V>);

/// The successors of a terminator, as one jump or a two-way branch.
enum Succ {
    One(Choice),
    Two(V, Choice, Choice),
}

fn succ_of(t: &Term, map: &HashMap<V, V>) -> Succ {
    let m = |v: &V| *map.get(v).unwrap_or(v);
    match t {
        Term::Jump(b, a) => Succ::One((*b, a.iter().map(m).collect())),
        Term::Br { c, t, targs, f, fargs } => {
            Succ::Two(m(c), (*t, targs.iter().map(m).collect()), (*f, fargs.iter().map(m).collect()))
        }
        _ => unreachable!(),
    }
}

struct Builder<'a> {
    plan: &'a Plan,
    s_set: HashSet<BlockId>,
    blocks: HashMap<St, BlockId>,
    work: Vec<St>,
    /// The entry of the post part for A when B was dropped.
    x_abort: BlockId,
    /// The entry of the post part for A when B waits.
    x_a: BlockId,
}

impl Builder<'_> {
    fn block(&mut self, f: &mut Func, st: St) -> BlockId {
        if let Some(b) = self.blocks.get(&st) {
            return *b;
        }
        let b = f.new_block();
        self.blocks.insert(st, b);
        self.work.push(st);
        b
    }

    /// The state and the block for A at `a` (or done) and B at `b`.
    fn target(
        &mut self,
        f: &mut Func,
        a: Option<Choice>,
        b: Option<Choice>,
        a_x: &[V],
        b_x: &[V],
    ) -> (BlockId, Vec<V>) {
        let x = self.plan.x;
        let (ab, aargs) = a.unwrap_or_else(|| (x, a_x.to_vec()));
        let (bb, bargs) = b.unwrap_or_else(|| (x, b_x.to_vec()));
        let st = match (ab == x, bb == x) {
            (false, false) => St::P(ab, bb),
            (true, false) => St::XA(bb),
            (false, true) => St::XB(ab),
            (true, true) => St::XX,
        };
        let blk = self.block(f, st);
        let mut args = aargs;
        args.extend(bargs);
        (blk, args)
    }

    /// Emits the terminators of A and B in `cur`. `None` means that the
    /// side is done with S, and its arguments for `x` are in `a_x` or `b_x`.
    fn pair_term(&mut self, f: &mut Func, cur: BlockId, sa: Option<Succ>, sb: Option<Succ>, a_x: &[V], b_x: &[V]) {
        let a_choices: Vec<(Option<V>, Option<Choice>)> = match sa {
            None => vec![(None, None)],
            Some(Succ::One(c)) => vec![(None, Some(c))],
            Some(Succ::Two(c, t, e)) => vec![(Some(c), Some(t)), (None, Some(e))],
        };
        let b_split = |sb: &Option<Succ>| -> Vec<(Option<V>, Option<Choice>)> {
            match sb {
                None => vec![(None, None)],
                Some(Succ::One(c)) => vec![(None, Some(c.clone()))],
                Some(Succ::Two(c, t, e)) => vec![(Some(*c), Some(t.clone())), (None, Some(e.clone()))],
            }
        };
        let emit_b = |this: &mut Self, f: &mut Func, blk: BlockId, ac: Option<Choice>| {
            let bc = b_split(&sb);
            let wrap = |this: &mut Self, f: &mut Func, bch: Option<Choice>| {
                let (ab, aargs) = (ac.clone(), bch);
                this.target(f, ab, aargs, a_x, b_x)
            };
            f.blocks[blk as usize].term = if bc.len() == 2 {
                let (t, targs) = wrap(this, f, bc[0].1.clone());
                let (e, fargs) = wrap(this, f, bc[1].1.clone());
                Term::Br { c: bc[0].0.unwrap(), t, targs, f: e, fargs }
            } else {
                let (t, args) = wrap(this, f, bc[0].1.clone());
                Term::Jump(t, args)
            };
        };
        if a_choices.len() == 2 {
            let m1 = f.new_block();
            let m2 = f.new_block();
            f.blocks[cur as usize].term =
                Term::Br { c: a_choices[0].0.unwrap(), t: m1, targs: vec![], f: m2, fargs: vec![] };
            emit_b(self, f, m1, a_choices[0].1.clone());
            emit_b(self, f, m2, a_choices[1].1.clone());
        } else {
            emit_b(self, f, cur, a_choices[0].1.clone());
        }
    }

    /// Copies B's instructions into `cur`. A failed check of B jumps to
    /// `abort` with `abort_args`. Returns the block where the copy ends.
    fn copy_b(
        &mut self,
        f: &mut Func,
        mut cur: BlockId,
        insts: &[Inst],
        map: &mut HashMap<V, V>,
        abort: BlockId,
        abort_args: &[V],
    ) -> BlockId {
        for i in insts {
            let mut i = i.clone();
            i.map_uses(&mut |u| *map.get(&u).unwrap_or(&u));
            let c = match &i {
                Inst::IndexCheck { i: ix, len, .. } => {
                    let c = f.new_value(Cls::I);
                    f.blocks[cur as usize].insts.push(Inst::Cmp { d: c, cc: Cc::Uge, a: *ix, b: *len });
                    Some(c)
                }
                Inst::TrapIf { c, .. } => Some(*c),
                _ => None,
            };
            if let Some(c) = c {
                let next = f.new_block();
                f.blocks[cur as usize].term =
                    Term::Br { c, t: abort, targs: abort_args.to_vec(), f: next, fargs: vec![] };
                cur = next;
                continue;
            }
            if let Some(d) = i.def() {
                let nd = f.new_value(f.vcls[d as usize]);
                i.set_def(nd);
                map.insert(d, nd);
            }
            f.blocks[cur as usize].insts.push(i);
        }
        cur
    }

    fn build(&mut self, f: &mut Func, st: St) {
        let blk = self.blocks[&st];
        let x = self.plan.x;
        let xparams = f.blocks[x as usize].params.clone();
        match st {
            St::P(a, b) => {
                let (ab, bb) = (f.blocks[a as usize].clone(), f.blocks[b as usize].clone());
                let (mut ma, mut mb) = (HashMap::new(), HashMap::new());
                let mut ps = fresh_params(f, &ab.params, &mut ma);
                ps.extend(fresh_params(f, &bb.params, &mut mb));
                f.blocks[blk as usize].params = ps;
                let ia = copy_insts(f, &ab.insts, &mut ma);
                f.blocks[blk as usize].insts = ia;
                // A failed check of B: A goes on alone from its terminator.
                let t_uses = term_uses(&ab.term);
                let abort = self.block(f, St::AbT(a));
                let abort_args: Vec<V> = t_uses.iter().map(|v| *ma.get(v).unwrap_or(v)).collect();
                let cur = self.copy_b(f, blk, &bb.insts, &mut mb, abort, &abort_args);
                let (sa, sb) = (succ_of(&ab.term, &ma), succ_of(&bb.term, &mb));
                self.pair_term(f, cur, Some(sa), Some(sb), &[], &[]);
            }
            St::XA(b) => {
                let bb = f.blocks[b as usize].clone();
                let mut mb = HashMap::new();
                let a_x: Vec<V> = xparams.iter().map(|p| f.new_value(f.vcls[*p as usize])).collect();
                let mut ps = a_x.clone();
                ps.extend(fresh_params(f, &bb.params, &mut mb));
                f.blocks[blk as usize].params = ps;
                let abort = self.x_abort;
                let cur = self.copy_b(f, blk, &bb.insts, &mut mb, abort, &a_x);
                let sb = succ_of(&bb.term, &mb);
                self.pair_term(f, cur, None, Some(sb), &a_x, &[]);
            }
            St::XB(a) => {
                let ab = f.blocks[a as usize].clone();
                let mut ma = HashMap::new();
                let mut ps = fresh_params(f, &ab.params, &mut ma);
                let b_x: Vec<V> = xparams.iter().map(|p| f.new_value(f.vcls[*p as usize])).collect();
                ps.extend(b_x.iter().copied());
                f.blocks[blk as usize].params = ps;
                let ia = copy_insts(f, &ab.insts, &mut ma);
                f.blocks[blk as usize].insts = ia;
                let sa = succ_of(&ab.term, &ma);
                self.pair_term(f, blk, Some(sa), None, &[], &b_x);
            }
            St::XX => unreachable!("built by transform"),
            St::Ab(a) => {
                let ab = f.blocks[a as usize].clone();
                let mut ma = HashMap::new();
                let ps = fresh_params(f, &ab.params, &mut ma);
                f.blocks[blk as usize].params = ps;
                let ia = copy_insts(f, &ab.insts, &mut ma);
                f.blocks[blk as usize].insts = ia;
                self.alone_term(f, blk, &ab.term, &ma);
            }
            St::AbT(a) => {
                let ab = f.blocks[a as usize].clone();
                let mut ma = HashMap::new();
                let ps = fresh_params(f, &term_uses(&ab.term), &mut ma);
                f.blocks[blk as usize].params = ps;
                self.alone_term(f, blk, &ab.term, &ma);
            }
        }
    }

    /// A's terminator when B was dropped.
    fn alone_term(&mut self, f: &mut Func, blk: BlockId, t: &Term, ma: &HashMap<V, V>) {
        let go = |this: &mut Self, f: &mut Func, (b, args): Choice| -> Choice {
            if b == this.plan.x { (this.x_abort, args) } else { (this.block(f, St::Ab(b)), args) }
        };
        f.blocks[blk as usize].term = match succ_of(t, ma) {
            Succ::One(c) => {
                let (b, a) = go(self, f, c);
                Term::Jump(b, a)
            }
            Succ::Two(c, t, e) => {
                let (t, targs) = go(self, f, t);
                let (e, fargs) = go(self, f, e);
                Term::Br { c, t, targs, f: e, fargs }
            }
        };
    }
}

fn term_uses(t: &Term) -> Vec<V> {
    let mut out: Vec<V> = Vec::new();
    for u in t.uses() {
        if !out.contains(&u) {
            out.push(u);
        }
    }
    out
}

/// Copies the post part. The latch's back edge goes to `back`, with
/// arguments from `back_args` (given the copied latch arguments). Returns
/// the entry block.
fn copy_post(
    f: &mut Func,
    plan: &Plan,
    entry_params: Option<Vec<V>>,
    back: BlockId,
    back_args: &dyn Fn(&[V]) -> Vec<V>,
) -> BlockId {
    let mut bmap: HashMap<BlockId, BlockId> = HashMap::new();
    for &p in &plan.post {
        bmap.insert(p, f.new_block());
    }
    let mut vmap: HashMap<V, V> = HashMap::new();
    for &p in &plan.post {
        let params = f.blocks[p as usize].params.clone();
        let ps = if p == plan.x
            && let Some(e) = &entry_params
        {
            for (o, n) in params.iter().zip(e) {
                vmap.insert(*o, *n);
            }
            e.clone()
        } else {
            fresh_params(f, &params, &mut vmap)
        };
        f.blocks[bmap[&p] as usize].params = ps;
        for i in &f.blocks[p as usize].insts.clone() {
            if let Some(d) = i.def() {
                let nd = f.new_value(f.vcls[d as usize]);
                vmap.insert(d, nd);
            }
        }
    }
    for &p in &plan.post {
        let src = f.blocks[p as usize].clone();
        let insts: Vec<Inst> = src
            .insts
            .iter()
            .map(|i| {
                let mut i = i.clone();
                i.map_uses(&mut |u| *vmap.get(&u).unwrap_or(&u));
                if let Some(d) = i.def() {
                    i.set_def(vmap[&d]);
                }
                i
            })
            .collect();
        let mut term = src.term.clone();
        term.map_uses(&mut |u| *vmap.get(&u).unwrap_or(&u));
        if p == plan.lt {
            let Term::Br { c, targs, f: e, fargs, .. } = term else { unreachable!() };
            term = Term::Br { c, t: back, targs: back_args(&targs), f: e, fargs };
        } else {
            term.map_succs(&mut |s| *bmap.get(&s).unwrap_or(&s));
        }
        let nb = bmap[&p] as usize;
        f.blocks[nb].insts = insts;
        f.blocks[nb].term = term;
    }
    bmap[&plan.x]
}

fn transform(f: &mut Func, cfg: &Cfg, plan: Plan) {
    let body: HashSet<BlockId> = plan.s.iter().chain(&plan.post).copied().collect();
    let s_set: HashSet<BlockId> = plan.s.iter().copied().collect();

    // 1. Values of the loop that code after the loop reads go through
    //    parameters of the exit block.
    let mut defined: HashSet<V> = HashSet::new();
    for &b in &body {
        defined.extend(f.blocks[b as usize].params.iter().copied());
        defined.extend(f.blocks[b as usize].insts.iter().filter_map(|i| i.def()));
    }
    let mut live_out: Vec<V> = Vec::new();
    for (bi, b) in f.blocks.iter().enumerate() {
        if body.contains(&(bi as BlockId)) {
            continue;
        }
        let mut uses: Vec<V> = b.insts.iter().flat_map(|i| i.uses()).collect();
        uses.extend(b.term.uses());
        for u in uses {
            if defined.contains(&u) && !live_out.contains(&u) {
                live_out.push(u);
            }
        }
    }
    live_out.sort();
    if !live_out.is_empty() {
        let mut ren: HashMap<V, V> = HashMap::new();
        for &v in &live_out {
            let p = f.new_value(f.vcls[v as usize]);
            f.blocks[plan.e as usize].params.push(p);
            cfg::push_edge_arg(f, plan.lt, plan.e, v);
            ren.insert(v, p);
        }
        for bi in 0..f.blocks.len() {
            if body.contains(&(bi as BlockId)) {
                continue;
            }
            let b = &mut f.blocks[bi];
            for i in &mut b.insts {
                i.map_uses(&mut |u| *ren.get(&u).unwrap_or(&u));
            }
            b.term.map_uses(&mut |u| *ren.get(&u).unwrap_or(&u));
        }
    }

    // 2. Each block of S, and `x`, receives every value of S that it reads
    //    as a parameter. Then a copy of a block needs no other block.
    let mut def_s: HashSet<V> = HashSet::new();
    for &b in &plan.s {
        def_s.extend(f.blocks[b as usize].params.iter().copied());
        def_s.extend(f.blocks[b as usize].insts.iter().filter_map(|i| i.def()));
    }
    let mut region: Vec<BlockId> = plan.s.clone();
    region.push(plan.x);
    let mut used: HashMap<BlockId, HashSet<V>> = HashMap::new();
    let mut killed: HashMap<BlockId, HashSet<V>> = HashMap::new();
    for &b in &region {
        let blocks: Vec<BlockId> = if b == plan.x { plan.post.clone() } else { vec![b] };
        let mut u = HashSet::new();
        let mut k: HashSet<V> =
            if b == plan.x { HashSet::new() } else { f.blocks[b as usize].params.iter().copied().collect() };
        for bb in blocks {
            let blk = &f.blocks[bb as usize];
            for i in &blk.insts {
                for x in i.uses() {
                    if def_s.contains(&x) && !k.contains(&x) {
                        u.insert(x);
                    }
                }
                if let Some(d) = i.def()
                    && b != plan.x
                {
                    k.insert(d);
                }
            }
            for x in blk.term.uses() {
                if def_s.contains(&x) && !k.contains(&x) {
                    u.insert(x);
                }
            }
        }
        used.insert(b, u);
        killed.insert(b, k);
    }
    let mut live_in: HashMap<BlockId, HashSet<V>> = region.iter().map(|b| (*b, HashSet::new())).collect();
    loop {
        let mut changed = false;
        for &b in region.iter().rev() {
            let mut inn = used[&b].clone();
            if b != plan.x {
                for s in f.blocks[b as usize].term.succs() {
                    if let Some(li) = live_in.get(&s) {
                        for v in li {
                            if !killed[&b].contains(v) {
                                inn.insert(*v);
                            }
                        }
                    }
                }
            }
            if inn != live_in[&b] {
                live_in.insert(b, inn);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut extra: HashMap<BlockId, Vec<V>> = HashMap::new();
    for &b in &region {
        if b == plan.h {
            continue;
        }
        let params = &f.blocks[b as usize].params;
        let mut ex: Vec<V> = live_in[&b].iter().copied().filter(|v| !params.contains(v)).collect();
        ex.sort();
        extra.insert(b, ex);
    }
    let mut local: HashMap<(BlockId, V), V> = HashMap::new();
    for (&b, ex) in &extra {
        for &v in ex {
            let p = f.new_value(f.vcls[v as usize]);
            local.insert((b, v), p);
        }
    }
    // Edge arguments first, with the names of the source block.
    for &w in &plan.s {
        let name = |v: V| *local.get(&(w, v)).unwrap_or(&v);
        let mut term = f.blocks[w as usize].term.clone();
        match &mut term {
            Term::Jump(to, args) => {
                if let Some(ex) = extra.get(to) {
                    args.extend(ex.iter().map(|v| name(*v)));
                }
            }
            Term::Br { t, targs, f: fb, fargs, .. } => {
                if let Some(ex) = extra.get(t) {
                    targs.extend(ex.iter().map(|v| name(*v)));
                }
                if let Some(ex) = extra.get(fb) {
                    fargs.extend(ex.iter().map(|v| name(*v)));
                }
            }
            _ => unreachable!(),
        }
        // Rename the uses of the block itself, but not the new arguments,
        // which already have local names.
        let n_old = |t: &Term| -> (usize, usize) {
            match t {
                Term::Jump(_, a) => (a.len(), 0),
                Term::Br { targs, fargs, .. } => (targs.len(), fargs.len()),
                _ => (0, 0),
            }
        };
        let (ot, of) = n_old(&f.blocks[w as usize].term);
        let ren = |v: V| *local.get(&(w, v)).unwrap_or(&v);
        match &mut term {
            Term::Jump(_, args) => args[..ot].iter_mut().for_each(|a| *a = ren(*a)),
            Term::Br { c, targs, fargs, .. } => {
                *c = ren(*c);
                targs[..ot].iter_mut().for_each(|a| *a = ren(*a));
                fargs[..of].iter_mut().for_each(|a| *a = ren(*a));
            }
            _ => {}
        }
        f.blocks[w as usize].term = term;
        for i in &mut f.blocks[w as usize].insts {
            i.map_uses(&mut |u| ren(u));
        }
    }
    for (&b, ex) in &extra {
        let ps: Vec<V> = ex.iter().map(|v| local[&(b, *v)]).collect();
        f.blocks[b as usize].params.extend(ps);
    }
    // In the post part, the values of S come from the parameters of `x`.
    let x_ren: HashMap<V, V> = extra[&plan.x].iter().map(|v| (*v, local[&(plan.x, *v)])).collect();
    for &p in &plan.post {
        let blk = &mut f.blocks[p as usize];
        for i in &mut blk.insts {
            i.map_uses(&mut |u| *x_ren.get(&u).unwrap_or(&u));
        }
        blk.term.map_uses(&mut |u| *x_ren.get(&u).unwrap_or(&u));
    }
    // Which parameters of `x` carry a header parameter through S.
    let hparams = f.blocks[plan.h as usize].params.clone();
    let xparams = f.blocks[plan.x as usize].params.clone();
    let n_orig_x = xparams.len() - extra[&plan.x].len();
    let hpos: Vec<Option<usize>> = (0..xparams.len())
        .map(|j| if j < n_orig_x { None } else { hparams.iter().position(|p| *p == extra[&plan.x][j - n_orig_x]) })
        .collect();
    let _ = cfg;

    // 3. The new header: is there a round B?
    let jh = f.new_block();
    let mut jmap = HashMap::new();
    let jparams = fresh_params(f, &hparams, &mut jmap);
    f.blocks[jh as usize].params = jparams.clone();
    let stepv = f.new_value(Cls::I);
    let iv1 = f.new_value(Cls::I);
    let c = f.new_value(Cls::I);
    let (ca, cb) = if plan.iv_left { (iv1, plan.n) } else { (plan.n, iv1) };
    f.blocks[jh as usize].insts = vec![
        Inst::Iconst { d: stepv, v: plan.step },
        Inst::Bin { d: iv1, op: IOp::Add, a: jparams[plan.ivpos], b: stepv },
        Inst::Cmp { d: c, cc: plan.cc, a: ca, b: cb },
    ];
    let mut b_args = jparams.clone();
    b_args[plan.ivpos] = iv1;
    let mut pp_args = jparams.clone();
    pp_args.extend(b_args);
    let mut bld =
        Builder { plan: &plan, s_set: s_set.clone(), blocks: HashMap::new(), work: Vec::new(), x_abort: 0, x_a: 0 };
    let start = bld.block(f, St::P(plan.h, plan.h));
    f.blocks[jh as usize].term = Term::Br { c, t: start, targs: pp_args, f: plan.h, fargs: jparams.clone() };
    // The preheader enters the new header.
    let h = plan.h;
    f.blocks[plan.pre as usize].term.map_succs(&mut |s| if s == h { jh } else { s });

    // 4. The post copies.
    let x_abort = copy_post(f, &plan, None, plan.h, &|targs| targs.to_vec());
    bld.x_abort = x_abort;
    let xx = bld.block(f, St::XX);
    bld.work.retain(|s| *s != St::XX);
    let a_x: Vec<V> = xparams.iter().map(|p| f.new_value(f.vcls[*p as usize])).collect();
    let b_x: Vec<V> = xparams.iter().map(|p| f.new_value(f.vcls[*p as usize])).collect();
    let mut xx_params = a_x.clone();
    xx_params.extend(b_x.iter().copied());
    f.blocks[xx as usize].params = xx_params;
    // Post of B: back to the new header.
    let x_b = copy_post(f, &plan, None, jh, &|targs| targs.to_vec());
    // Post of A: on to the post of B. B's header parameters come from A's
    // latch, its values of S from `xx`.
    let b_x2 = b_x.clone();
    let hpos2 = hpos.clone();
    let x_a = copy_post(f, &plan, None, x_b, &move |targs| {
        (0..b_x2.len())
            .map(|j| match hpos2[j] {
                Some(i) => targs[i],
                None => b_x2[j],
            })
            .collect()
    });
    bld.x_a = x_a;
    f.blocks[xx as usize].term = Term::Jump(x_a, a_x);

    // 5. The states of A and B in S.
    while let Some(st) = bld.work.pop() {
        bld.build(f, st);
    }
    let _ = &bld.s_set;
}
