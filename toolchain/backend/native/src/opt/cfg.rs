//! Control-flow facts: predecessors, reverse postorder, dominators,
//! dominance frontiers and natural loops.

use std::collections::HashSet;

use crate::mir::*;

pub struct Cfg {
    pub preds: Vec<Vec<BlockId>>,
    pub succs: Vec<Vec<BlockId>>,
    /// Reachable blocks in reverse postorder. The entry is first.
    pub rpo: Vec<BlockId>,
    /// The position of each block in `rpo`, or `usize::MAX` if unreachable.
    pub order: Vec<usize>,
    pub idom: Vec<Option<BlockId>>,
}

impl Cfg {
    pub fn new(f: &Func) -> Cfg {
        let n = f.blocks.len();
        let succs: Vec<Vec<BlockId>> = f.blocks.iter().map(|b| b.term.succs()).collect();
        // Postorder by an explicit stack.
        let mut seen = vec![false; n];
        let mut post = Vec::new();
        let mut stack: Vec<(BlockId, usize)> = vec![(0, 0)];
        seen[0] = true;
        while let Some(&mut (b, ref mut i)) = stack.last_mut() {
            let ss = &succs[b as usize];
            if *i < ss.len() {
                let s = ss[*i];
                *i += 1;
                if !seen[s as usize] {
                    seen[s as usize] = true;
                    stack.push((s, 0));
                }
            } else {
                post.push(b);
                stack.pop();
            }
        }
        let rpo: Vec<BlockId> = post.into_iter().rev().collect();
        let mut order = vec![usize::MAX; n];
        for (i, b) in rpo.iter().enumerate() {
            order[*b as usize] = i;
        }
        let mut preds = vec![Vec::new(); n];
        for (i, ss) in succs.iter().enumerate() {
            if order[i] == usize::MAX {
                continue;
            }
            for s in ss {
                if !preds[*s as usize].contains(&(i as BlockId)) {
                    preds[*s as usize].push(i as BlockId);
                }
            }
        }
        // Dominators: Cooper, Harvey and Kennedy.
        let mut idom: Vec<Option<BlockId>> = vec![None; n];
        idom[0] = Some(0);
        let mut changed = true;
        while changed {
            changed = false;
            for &b in rpo.iter().skip(1) {
                let mut new: Option<BlockId> = None;
                for &p in &preds[b as usize] {
                    if idom[p as usize].is_none() {
                        continue;
                    }
                    new = Some(match new {
                        None => p,
                        Some(cur) => {
                            let (mut x, mut y) = (p, cur);
                            while x != y {
                                while order[x as usize] > order[y as usize] {
                                    x = idom[x as usize].unwrap();
                                }
                                while order[y as usize] > order[x as usize] {
                                    y = idom[y as usize].unwrap();
                                }
                            }
                            x
                        }
                    });
                }
                if new != idom[b as usize] {
                    idom[b as usize] = new;
                    changed = true;
                }
            }
        }
        Cfg { preds, succs, rpo, order, idom }
    }

    pub fn reachable(&self, b: BlockId) -> bool {
        self.order[b as usize] != usize::MAX
    }

    pub fn dominates(&self, a: BlockId, mut b: BlockId) -> bool {
        if !self.reachable(b) {
            return false;
        }
        loop {
            if a == b {
                return true;
            }
            match self.idom[b as usize] {
                Some(p) if p != b => b = p,
                _ => return false,
            }
        }
    }

    pub fn children(&self) -> Vec<Vec<BlockId>> {
        let mut c = vec![Vec::new(); self.idom.len()];
        for &b in &self.rpo {
            if b != 0
                && let Some(p) = self.idom[b as usize]
            {
                c[p as usize].push(b);
            }
        }
        c
    }

    pub fn frontiers(&self) -> Vec<HashSet<BlockId>> {
        let n = self.idom.len();
        let mut df = vec![HashSet::new(); n];
        for &b in &self.rpo {
            let ps = &self.preds[b as usize];
            if ps.len() < 2 {
                continue;
            }
            for &p in ps {
                let mut runner = p;
                while Some(runner) != self.idom[b as usize] {
                    df[runner as usize].insert(b);
                    match self.idom[runner as usize] {
                        Some(x) if x != runner => runner = x,
                        _ => break,
                    }
                }
            }
        }
        df
    }
}

pub struct Loop {
    pub header: BlockId,
    pub blocks: HashSet<BlockId>,
}

/// Natural loops, one per header, innermost first.
pub fn loops(cfg: &Cfg) -> Vec<Loop> {
    let mut out: Vec<Loop> = Vec::new();
    for &b in &cfg.rpo {
        for &s in &cfg.succs[b as usize] {
            if cfg.dominates(s, b) {
                // Back edge b -> s.
                let mut body: HashSet<BlockId> = HashSet::from([s]);
                let mut stack = vec![b];
                while let Some(x) = stack.pop() {
                    if body.insert(x) {
                        for &p in &cfg.preds[x as usize] {
                            stack.push(p);
                        }
                    }
                }
                match out.iter_mut().find(|l| l.header == s) {
                    Some(l) => l.blocks.extend(body),
                    None => out.push(Loop { header: s, blocks: body }),
                }
            }
        }
    }
    out.sort_by_key(|l| l.blocks.len());
    out
}

/// Gives each target of a `Switch`, and each `Br` whose two edges go to
/// one block, its own block. Then every edge into a block with parameters
/// can carry arguments.
pub fn split_edges(f: &mut Func) {
    let n = f.blocks.len();
    for b in 0..n {
        let term = f.blocks[b].term.clone();
        match term {
            Term::Switch { v, cases, default } => {
                let mut new_cases = Vec::new();
                for (c, t) in cases {
                    let nb = f.new_block();
                    f.blocks[nb as usize].term = Term::Jump(t, vec![]);
                    new_cases.push((c, nb));
                }
                let nd = f.new_block();
                f.blocks[nd as usize].term = Term::Jump(default, vec![]);
                f.blocks[b].term = Term::Switch { v, cases: new_cases, default: nd };
            }
            Term::Br { c, t, targs, f: fb, fargs } if t == fb => {
                let nb = f.new_block();
                f.blocks[nb as usize].term = Term::Jump(fb, fargs);
                f.blocks[b].term = Term::Br { c, t, targs, f: nb, fargs: vec![] };
            }
            _ => {}
        }
    }
}

/// Adds an argument to the edge from `from` to `to`.
pub fn push_edge_arg(f: &mut Func, from: BlockId, to: BlockId, v: V) {
    match &mut f.blocks[from as usize].term {
        Term::Jump(b, args) if *b == to => args.push(v),
        Term::Br { t, targs, f: fb, fargs, .. } => {
            if *t == to {
                targs.push(v);
            } else if *fb == to {
                fargs.push(v);
            }
        }
        other => panic!("edge {from} -> {to} cannot carry arguments: {other:?}"),
    }
}
