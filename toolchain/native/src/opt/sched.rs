//! Late definitions for jump arguments.
//!
//! A block that jumps to a loop header passes the new value of each loop
//! variable. If the new value `x1` is made while the old value `x0` is
//! still in use, the two values cannot share a register, and the jump
//! needs a copy. In a floating-point loop, that copy adds latency to each
//! round.
//!
//! This pass moves each pure instruction whose result only the jump reads
//! to the end of its block. Then the old value is dead when the new value
//! is made, and the register allocator gives both the same register.

use std::collections::HashSet;

use crate::mir::*;

pub fn run(f: &mut Func) {
    for b in 0..f.blocks.len() {
        let blk = &f.blocks[b];
        let edge_args: HashSet<V> = match &blk.term {
            Term::Jump(_, args) => args.iter().copied().collect(),
            Term::Br { targs, fargs, .. } => targs.iter().chain(fargs).copied().collect(),
            _ => continue,
        };
        if edge_args.is_empty() {
            continue;
        }
        let n = blk.insts.len();
        let mut late = vec![false; n];
        // Values that a later instruction of the block reads.
        let mut read_later: HashSet<V> = HashSet::new();
        for k in (0..n).rev() {
            let i = &blk.insts[k];
            if let Some(d) = i.def()
                && i.is_pure()
                && edge_args.contains(&d)
                && !read_later.contains(&d)
            {
                late[k] = true;
            }
            i.for_uses(&mut |u| {
                read_later.insert(u);
            });
        }
        if !late.iter().any(|x| *x)
            || late.iter().rev().take_while(|x| **x).count() == late.iter().filter(|x| **x).count()
        {
            continue;
        }
        let insts = std::mem::take(&mut f.blocks[b].insts);
        let (mut keep, mut moved) = (Vec::with_capacity(n), Vec::new());
        for (k, i) in insts.into_iter().enumerate() {
            if late[k] { moved.push(i) } else { keep.push(i) }
        }
        keep.extend(moved);
        f.blocks[b].insts = keep;
    }
}
