//! Cheaper forms of expensive instructions.
//!
//! - Division and remainder by a constant become a multiply and shifts.
//! - A remainder by a power of 2 that is only compared with 0 becomes a mask.
//! - An element address `base + i * size + off` splits into `base + off`,
//!   which does not change in a loop, and `+ i * size`, which fits one
//!   AArch64 addressing mode.

use std::collections::HashMap;

use crate::mir::*;

/// The multiplier and shift for signed division by `d` (d >= 2), from
/// Hacker's Delight, figure 10-1, for 64 bits.
fn magic_signed(d: i64) -> (i64, u32) {
    let two63: u64 = 1 << 63;
    let ad = d.unsigned_abs();
    let t = two63 + ((d as u64) >> 63);
    let anc = t - 1 - t % ad;
    let mut p = 63u32;
    let mut q1 = two63 / anc;
    let mut r1 = two63 - q1 * anc;
    let mut q2 = two63 / ad;
    let mut r2 = two63 - q2 * ad;
    loop {
        p += 1;
        q1 = q1.wrapping_mul(2);
        r1 = r1.wrapping_mul(2);
        if r1 >= anc {
            q1 = q1.wrapping_add(1);
            r1 = r1.wrapping_sub(anc);
        }
        q2 = q2.wrapping_mul(2);
        r2 = r2.wrapping_mul(2);
        if r2 >= ad {
            q2 = q2.wrapping_add(1);
            r2 = r2.wrapping_sub(ad);
        }
        let delta = ad - r2;
        if !(q1 < delta || (q1 == delta && r1 == 0)) {
            break;
        }
    }
    (q2.wrapping_add(1) as i64, p - 64)
}

/// The early form: everything but the expansion of division, which waits
/// until the range pass has looked at the division itself.
pub fn run(f: &mut Func) {
    pass(f, false)
}

/// The late form: also expands division and remainder by a constant.
pub fn divs(f: &mut Func) {
    pass(f, true)
}

fn pass(f: &mut Func, divs: bool) {
    let mut consts: HashMap<V, i64> = HashMap::new();
    let mut fconsts: HashMap<V, f64> = HashMap::new();
    let mut fneg: HashMap<V, V> = HashMap::new();
    let mut uses: HashMap<V, Vec<(BlockId, usize)>> = HashMap::new();
    for (bi, b) in f.blocks.iter().enumerate() {
        for (ii, i) in b.insts.iter().enumerate() {
            if let Inst::Iconst { d, v } = i {
                consts.insert(*d, *v);
            }
            if let Inst::FNeg { d, s } = i {
                fneg.insert(*d, *s);
            }
            if let Inst::Fconst { d, bits } = i {
                let x = if f.vcls[*d as usize] == Cls::F32 {
                    f32::from_bits(*bits as u32) as f64
                } else {
                    f64::from_bits(*bits)
                };
                fconsts.insert(*d, x);
            }
            i.for_uses(&mut |u| uses.entry(u).or_default().push((bi as BlockId, ii)));
        }
        for u in b.term.uses() {
            uses.entry(u).or_default().push((bi as BlockId, usize::MAX));
        }
    }
    // Remainders that only feed `== 0` or `!= 0`.
    let mut zero_tested: std::collections::HashSet<V> = std::collections::HashSet::new();
    for b in &f.blocks {
        for i in &b.insts {
            if let Inst::Bin { d, op: IOp::SRem, .. } = i {
                let ok = uses.get(d).is_some_and(|us| {
                    us.iter().all(|&(ub, ui)| {
                        ui != usize::MAX
                            && matches!(&f.blocks[ub as usize].insts[ui], Inst::Cmp { cc: Cc::Eq | Cc::Ne, a, b, .. }
                                if (a == d && consts.get(b) == Some(&0)) || (b == d && consts.get(a) == Some(&0)))
                    })
                });
                if ok {
                    zero_tested.insert(*d);
                }
            }
        }
    }
    for bi in 0..f.blocks.len() {
        let insts = std::mem::take(&mut f.blocks[bi].insts);
        let mut out = Vec::with_capacity(insts.len());
        for i in insts {
            match i {
                Inst::Bin { d, op, a, b } if divs && matches!(op, IOp::SDiv | IOp::SRem | IOp::UDiv | IOp::URem) => {
                    let Some(&c) = consts.get(&b) else {
                        out.push(i);
                        continue;
                    };
                    if c <= 1 || c == i64::MIN {
                        out.push(i);
                        continue;
                    }
                    let k = |out: &mut Vec<Inst>, f: &mut Func, v: i64| {
                        let x = f.new_value(Cls::I);
                        out.push(Inst::Iconst { d: x, v });
                        x
                    };
                    let bin = |out: &mut Vec<Inst>, f: &mut Func, op: IOp, a: V, b: V| {
                        let x = f.new_value(Cls::I);
                        out.push(Inst::Bin { d: x, op, a, b });
                        x
                    };
                    let pow2 = (c as u64).is_power_of_two();
                    match op {
                        IOp::UDiv | IOp::URem if pow2 => {
                            let sh = c.trailing_zeros() as i64;
                            if op == IOp::UDiv {
                                let s = k(&mut out, f, sh);
                                out.push(Inst::Bin { d, op: IOp::LShr, a, b: s });
                            } else {
                                let m = k(&mut out, f, c - 1);
                                out.push(Inst::Bin { d, op: IOp::And, a, b: m });
                            }
                        }
                        IOp::UDiv | IOp::URem => out.push(i),
                        IOp::SRem if pow2 && zero_tested.contains(&d) => {
                            let m = k(&mut out, f, c - 1);
                            out.push(Inst::Bin { d, op: IOp::And, a, b: m });
                        }
                        _ if pow2 => {
                            let sh = c.trailing_zeros() as i64;
                            let s63 = k(&mut out, f, 63);
                            let sign = bin(&mut out, f, IOp::AShr, a, s63);
                            let sb = k(&mut out, f, 64 - sh);
                            let bias = bin(&mut out, f, IOp::LShr, sign, sb);
                            let t = bin(&mut out, f, IOp::Add, a, bias);
                            let shv = k(&mut out, f, sh);
                            if op == IOp::SDiv {
                                out.push(Inst::Bin { d, op: IOp::AShr, a: t, b: shv });
                            } else {
                                let q = bin(&mut out, f, IOp::AShr, t, shv);
                                let back = bin(&mut out, f, IOp::Shl, q, shv);
                                out.push(Inst::Bin { d, op: IOp::Sub, a, b: back });
                            }
                        }
                        _ => {
                            let (m, s) = magic_signed(c);
                            let mv = k(&mut out, f, m);
                            let mut q = bin(&mut out, f, IOp::MulHS, a, mv);
                            if m < 0 {
                                q = bin(&mut out, f, IOp::Add, q, a);
                            }
                            if s > 0 {
                                let sv = k(&mut out, f, s as i64);
                                q = bin(&mut out, f, IOp::AShr, q, sv);
                            }
                            let s63 = k(&mut out, f, 63);
                            let neg = bin(&mut out, f, IOp::LShr, q, s63);
                            if op == IOp::SDiv {
                                out.push(Inst::Bin { d, op: IOp::Add, a: q, b: neg });
                            } else {
                                let q = bin(&mut out, f, IOp::Add, q, neg);
                                let cv = k(&mut out, f, c);
                                let prod = bin(&mut out, f, IOp::Mul, q, cv);
                                out.push(Inst::Bin { d, op: IOp::Sub, a, b: prod });
                            }
                        }
                    }
                }
                // x * 2 checks overflow with one add: x + x.
                Inst::Checked { d, op: IOp::Mul, a, b, ty, trap }
                    if consts.get(&b) == Some(&2) || consts.get(&a) == Some(&2) =>
                {
                    let x = if consts.get(&b) == Some(&2) { a } else { b };
                    out.push(Inst::Checked { d, op: IOp::Add, a: x, b: x, ty, trap });
                }
                // x * 3 as two checked adds: x + x, then + x. If 3x
                // overflows, one of the adds overflows, and if 3x fits,
                // both fit. The adds are faster than a checked multiply.
                Inst::Checked { d, op: IOp::Mul, a, b, ty, trap }
                    if ty.signed && (consts.get(&b) == Some(&3) || consts.get(&a) == Some(&3)) =>
                {
                    let x = if consts.get(&b) == Some(&3) { a } else { b };
                    let t = f.new_value(Cls::I);
                    out.push(Inst::Checked { d: t, op: IOp::Add, a: x, b: x, ty, trap });
                    out.push(Inst::Checked { d, op: IOp::Add, a: t, b: x, ty, trap });
                }
                // x * 2.0 is exactly x + x, and an add is faster.
                Inst::FBin { d, op: FOp::Mul, a, b }
                    if fconsts.get(&b) == Some(&2.0) || fconsts.get(&a) == Some(&2.0) =>
                {
                    let x = if fconsts.get(&b) == Some(&2.0) { a } else { b };
                    out.push(Inst::FBin { d, op: FOp::Add, a: x, b: x });
                }
                // (-x) * c is exactly x * (-c): rounding is symmetric.
                Inst::FBin { d, op: FOp::Mul, a, b }
                    if (fneg.contains_key(&a) && fconsts.contains_key(&b))
                        || (fneg.contains_key(&b) && fconsts.contains_key(&a)) =>
                {
                    let (n, c) = if fneg.contains_key(&a) && fconsts.contains_key(&b) { (a, b) } else { (b, a) };
                    let cls = f.vcls[d as usize];
                    let nc = -fconsts[&c];
                    let rv = f.new_value(cls);
                    let bits = if cls == Cls::F32 { (nc as f32).to_bits() as u64 } else { nc.to_bits() };
                    out.push(Inst::Fconst { d: rv, bits });
                    out.push(Inst::FBin { d, op: FOp::Mul, a: fneg[&n], b: rv });
                }
                // x / 2^k is exactly x * 2^-k, when 2^-k is a normal number.
                Inst::FBin { d, op: FOp::Div, a, b }
                    if fconsts.get(&b).is_some_and(|&c| {
                        let r = 1.0 / c;
                        c.is_normal()
                            && c.to_bits() & ((1u64 << 52) - 1) == 0
                            && r.is_normal()
                            && (f.vcls[d as usize] == Cls::F64 || (r as f32).is_normal())
                    }) =>
                {
                    let r = 1.0 / fconsts[&b];
                    let cls = f.vcls[d as usize];
                    let rv = f.new_value(cls);
                    let bits = if cls == Cls::F32 { (r as f32).to_bits() as u64 } else { r.to_bits() };
                    out.push(Inst::Fconst { d: rv, bits });
                    out.push(Inst::FBin { d, op: FOp::Mul, a, b: rv });
                }
                Inst::Lea { d, addr, index: Some(ix), scale, off } if off != 0 => {
                    let base = f.new_value(Cls::I);
                    out.push(Inst::Lea { d: base, addr, index: None, scale: 1, off });
                    out.push(Inst::Lea { d, addr: base, index: Some(ix), scale, off: 0 });
                }
                other => out.push(other),
            }
        }
        f.blocks[bi].insts = out;
    }
}

#[cfg(test)]
mod tests {
    use super::magic_signed;

    fn div(n: i64, d: i64) -> i64 {
        let (m, s) = magic_signed(d);
        let mut q = ((n as i128 * m as i128) >> 64) as i64;
        if m < 0 {
            q = q.wrapping_add(n);
        }
        q >>= s;
        q + ((q as u64) >> 63) as i64
    }

    #[test]
    fn magic_division_matches_real_division() {
        for d in [3i64, 5, 6, 7, 10, 12, 97, 1000, 1000003, 1000000007, 1103515245, i64::MAX] {
            for n in [0i64, 1, -1, 2, -2, 99, -99, 123456789, -123456789, i64::MAX, i64::MIN + 1, i64::MIN] {
                assert_eq!(div(n, d), n / d, "{n} / {d}");
            }
        }
    }
}
