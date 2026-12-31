//! Generated helpers for each type: copy, drop, fmt (print), eq and hash.
//! Each helper takes the address of a value. Arrays keep pointers to the
//! copy and drop helpers of their elements, so these helpers use the C
//! calling convention for one pointer argument.

use check::program::TypeDefKind;
use check::types::{FloatTy, Ty};

use crate::layout::*;
use crate::lower::{Fb, Lower};
use crate::mir::*;

impl<'p> Lower<'p> {
    pub fn lower_helper(&mut self, kind: &'static str, t: &Ty, name: String) {
        let mut fb = Fb::new(name, 0);
        match kind {
            "copy" | "drop" => {
                let p = fb.param(Cls::I);
                self.contents(&mut fb, p, Area::Heap, t, kind == "copy");
                fb.terminate(Term::Ret(None));
            }
            "shared_drop" => {
                let obj = fb.param(Cls::I);
                let data = fb.lea(obj, OBJ_DATA);
                self.drop_at(&mut fb, data, Area::Heap, t);
                fb.terminate(Term::Ret(None));
            }
            "fmt" => {
                let p = fb.param(Cls::I);
                let sb = fb.param(Cls::I);
                let nested = fb.param(Cls::I);
                self.fmt_at(&mut fb, p, sb, nested, t);
                fb.terminate(Term::Ret(None));
            }
            "eq" => {
                let a = fb.param(Cls::I);
                let b = fb.param(Cls::I);
                fb.f.ret = Some(Cls::I);
                let r = self.eq_at(&mut fb, a, b, t);
                fb.terminate(Term::Ret(Some(r)));
            }
            "hash" => {
                let a = fb.param(Cls::I);
                fb.f.ret = Some(Cls::I);
                let h = self.hash_at(&mut fb, a, t);
                let mask = fb.iconst(i64::MAX);
                let r = fb.bin(IOp::And, h, mask);
                fb.terminate(Term::Ret(Some(r)));
            }
            other => panic!("unknown helper {other}"),
        }
        self.module.funcs.push(fb.f);
    }

    /// Copies or drops the heap data inside the value at `p`.
    fn contents(&mut self, fb: &mut Fb, p: V, area: Area, t: &Ty, copy: bool) {
        if !self.lay.needs_rc(t) {
            return;
        }
        if let Some(vs) = self.prog.variants(t) {
            self.switch_tag(fb, p, area, &vs, &mut |me, fb, payload, vt| {
                if me.lay.needs_rc(vt) {
                    if copy { me.copy_at(fb, payload, area, vt) } else { me.drop_at(fb, payload, area, vt) }
                }
            });
            return;
        }
        if copy { self.copy_at(fb, p, area, t) } else { self.drop_at(fb, p, area, t) }
    }

    /// Branches on a union's tag. `f` runs for each variant with the
    /// payload address. Code continues after the branch.
    pub fn switch_tag(
        &mut self,
        fb: &mut Fb,
        p: V,
        area: Area,
        vs: &[Ty],
        f: &mut dyn FnMut(&mut Self, &mut Fb, V, &Ty),
    ) {
        let tag = fb.load(Mem::U32, p, TAG, area);
        let end = fb.new_block();
        let blocks: Vec<BlockId> = vs.iter().map(|_| fb.new_block()).collect();
        let cases = blocks.iter().enumerate().map(|(i, b)| (i as i64, *b)).collect();
        fb.terminate(Term::Switch { v: tag, cases, default: end });
        for (i, v) in vs.iter().enumerate() {
            fb.switch_to(blocks[i]);
            let payload = fb.lea(p, PAYLOAD);
            f(self, fb, payload, v);
            fb.jump(end, vec![]);
        }
        fb.switch_to(end);
    }

    /// In an inline array the address already points at the first element.
    /// Only a heap array needs a length load and a header offset.
    pub fn array_parts(&self, fb: &mut Fb, arr: V, ty: &Ty) -> (V, V) {
        match ty {
            Ty::Inline(_, n) => (arr, fb.iconst(*n as i64)),
            Ty::Array(_) => (fb.lea(arr, ARR_DATA), fb.load(Mem::I64, arr, LEN, Area::ArrLen)),
            _ => unreachable!(),
        }
    }

    fn array_at(&self, fb: &mut Fb, slot: V, ty: &Ty) -> (V, V) {
        let arr = if matches!(ty, Ty::Array(_)) { fb.load(Mem::I64, slot, 0, Area::Heap) } else { slot };
        self.array_parts(fb, arr, ty)
    }

    /// Loops over the elements of an array. `f` gets the index and the element address.
    fn array_loop(&mut self, fb: &mut Fb, slot: V, ty: &Ty, f: &mut dyn FnMut(&mut Self, &mut Fb, V, V)) {
        let (data, len) = self.array_at(fb, slot, ty);
        let esize = self.lay.layout(ty.array_element().unwrap()).size;
        let (cb, bb, end) = (fb.new_block(), fb.new_block(), fb.new_block());
        let i = fb.block_param(cb, Cls::I);
        let zero = fb.iconst(0);
        fb.jump(cb, vec![zero]);
        fb.switch_to(cb);
        let more = fb.cmp(Cc::Slt, i, len);
        fb.br(more, bb, end);
        fb.switch_to(bb);
        let ep = fb.v(Cls::I);
        fb.ins(Inst::Lea { d: ep, addr: data, index: Some(i), scale: esize, off: 0 });
        f(self, fb, i, ep);
        let one = fb.iconst(1);
        let next = fb.bin(IOp::Add, i, one);
        fb.jump(cb, vec![next]);
        fb.switch_to(end);
    }

    fn text(&mut self, fb: &mut Fb, sb: V, s: &str) {
        let c = self.cstr(s);
        let cv = fb.global(&c);
        fb.rt("_gale_sb_cstr", vec![sb, cv], None, Effect::pure());
    }

    fn fmt_call(&mut self, fb: &mut Fb, p: V, sb: V, nested: V, t: &Ty) {
        let f = self.helper("fmt", t);
        fb.call(Target::Direct(f), vec![p, sb, nested], None, Effect::pure());
    }

    fn fmt_at(&mut self, fb: &mut Fb, p: V, sb: V, nested: V, t: &Ty) {
        let area = Area::Heap;
        match t {
            Ty::Int(k) => {
                let v = fb.load(int_mem(*k), p, 0, area);
                let name = if k.signed() { "_gale_sb_i64" } else { "_gale_sb_u64" };
                fb.rt(name, vec![sb, v], None, Effect::pure());
            }
            Ty::Float(f) => {
                let v = if *f == FloatTy::F32 {
                    let x = fb.load(Mem::F32, p, 0, area);
                    let d = fb.v(Cls::F64);
                    fb.ins(Inst::Conv { d, op: Conv::FExt, s: x });
                    d
                } else {
                    fb.load(Mem::F64, p, 0, area)
                };
                fb.rt("_gale_sb_f64", vec![sb, v], None, Effect::pure());
            }
            Ty::Bool => {
                let v = fb.load(Mem::U8, p, 0, area);
                let (t_s, f_s) = (self.cstr("true"), self.cstr("false"));
                let (a, b) = (fb.global(&t_s), fb.global(&f_s));
                let d = fb.v(Cls::I);
                fb.ins(Inst::Select { d, c: v, a, b });
                fb.rt("_gale_sb_cstr", vec![sb, d], None, Effect::pure());
            }
            Ty::Str => {
                let v = fb.load(Mem::I64, p, 0, area);
                let (q, plain, end) = (fb.new_block(), fb.new_block(), fb.new_block());
                fb.br(nested, q, plain);
                fb.switch_to(q);
                fb.rt("_gale_sb_quoted", vec![sb, v], None, Effect::pure());
                fb.jump(end, vec![]);
                fb.switch_to(plain);
                fb.rt("_gale_sb_str", vec![sb, v], None, Effect::pure());
                fb.jump(end, vec![]);
                fb.switch_to(end);
            }
            Ty::Lit(s) => {
                let quoted = format!("\"{s}\"");
                let (a, b) = (self.cstr(&quoted), self.cstr(s));
                let (av, bv) = (fb.global(&a), fb.global(&b));
                let d = fb.v(Cls::I);
                fb.ins(Inst::Select { d, c: nested, a: av, b: bv });
                fb.rt("_gale_sb_cstr", vec![sb, d], None, Effect::pure());
            }
            Ty::Null => self.text(fb, sb, "null"),
            Ty::Void | Ty::Never | Ty::Error | Ty::Param(_) => self.text(fb, sb, "void"),
            Ty::Fn(_) => self.text(fb, sb, "<function>"),
            Ty::Ptr(_) => self.text(fb, sb, "<pointer>"),
            Ty::Adt(id, _) if matches!(self.prog.types[*id].kind, TypeDefKind::Opaque) => {
                let name = format!("<{}>", self.prog.types[*id].name);
                self.text(fb, sb, &name);
            }
            Ty::Array(elem) | Ty::Inline(elem, _) => {
                self.text(fb, sb, "[");
                self.array_loop(fb, p, t, &mut |me, fb, i, ep| {
                    let (sep, body) = (fb.new_block(), fb.new_block());
                    let z = fb.iconst(0);
                    let first = fb.cmp(Cc::Eq, i, z);
                    fb.br(first, body, sep);
                    fb.switch_to(sep);
                    me.text(fb, sb, ", ");
                    fb.jump(body, vec![]);
                    fb.switch_to(body);
                    let one = fb.iconst(1);
                    me.fmt_call(fb, ep, sb, one, elem);
                });
                self.text(fb, sb, "]");
            }
            _ if self.prog.variants(t).is_some() => {
                let vs = self.prog.variants(t).unwrap();
                self.switch_tag(fb, p, area, &vs, &mut |me, fb, payload, vt| {
                    if me.lay.layout(vt).size == 0 {
                        me.fmt_at(fb, payload, sb, nested, vt);
                    } else {
                        me.fmt_call(fb, payload, sb, nested, vt);
                    }
                });
            }
            _ => {
                let fields = self.prog.fields(t).unwrap_or_default();
                if fields.is_empty() {
                    self.text(fb, sb, "{}");
                    return;
                }
                let lay = self.lay.layout(t);
                self.text(fb, sb, "{ ");
                let one = fb.iconst(1);
                for (i, (name, ft)) in fields.iter().enumerate() {
                    let label = if i == 0 { format!("{name}: ") } else { format!(", {name}: ") };
                    self.text(fb, sb, &label);
                    let fp = fb.lea(p, lay.fields[i] as i32);
                    if self.lay.layout(ft).size == 0 {
                        self.fmt_at(fb, fp, sb, one, ft);
                    } else {
                        self.fmt_call(fb, fp, sb, one, ft);
                    }
                }
                self.text(fb, sb, " }");
            }
        }
    }

    fn eq_call(&mut self, fb: &mut Fb, a: V, b: V, t: &Ty) -> V {
        let f = self.helper("eq", t);
        fb.call(Target::Direct(f), vec![a, b], Some(Cls::I), Effect::pure()).unwrap()
    }

    fn eq_at(&mut self, fb: &mut Fb, a: V, b: V, t: &Ty) -> V {
        let area = Area::Heap;
        match t {
            Ty::Int(_) | Ty::Bool => {
                let Shape::Scalar(m) = self.lay.shape(t) else { unreachable!() };
                let (x, y) = (fb.load(m, a, 0, area), fb.load(m, b, 0, area));
                fb.cmp(Cc::Eq, x, y)
            }
            Ty::Float(_) => {
                let Shape::Scalar(m) = self.lay.shape(t) else { unreachable!() };
                let (x, y) = (fb.load(m, a, 0, area), fb.load(m, b, 0, area));
                let d = fb.v(Cls::I);
                fb.ins(Inst::FCmp { d, cc: FCc::Eq, a: x, b: y });
                d
            }
            Ty::Str => {
                let (x, y) = (fb.load(Mem::I64, a, 0, area), fb.load(Mem::I64, b, 0, area));
                fb.rt_small("_gale_str_eq", vec![x, y], Effect::pure())
            }
            Ty::Array(elem) | Ty::Inline(elem, _) => {
                let (x, lx) = self.array_at(fb, a, t);
                let (y, ly) = self.array_at(fb, b, t);
                let same = fb.cmp(Cc::Eq, lx, ly);
                let (check, done) = (fb.new_block(), fb.new_block());
                let r = fb.block_param(done, Cls::I);
                fb.terminate(Term::Br { c: same, t: check, targs: vec![], f: done, fargs: vec![same] });
                fb.switch_to(check);
                let esize = self.lay.layout(elem).size;
                let (cb, bb, ne) = (fb.new_block(), fb.new_block(), fb.new_block());
                let i = fb.block_param(cb, Cls::I);
                let zero = fb.iconst(0);
                fb.jump(cb, vec![zero]);
                fb.switch_to(cb);
                let more = fb.cmp(Cc::Slt, i, lx);
                let one = fb.iconst(1);
                fb.terminate(Term::Br { c: more, t: bb, targs: vec![], f: done, fargs: vec![one] });
                fb.switch_to(bb);
                let pa = fb.v(Cls::I);
                fb.ins(Inst::Lea { d: pa, addr: x, index: Some(i), scale: esize, off: 0 });
                let pb = fb.v(Cls::I);
                fb.ins(Inst::Lea { d: pb, addr: y, index: Some(i), scale: esize, off: 0 });
                let e = self.eq_call(fb, pa, pb, elem);
                let next_b = fb.new_block();
                fb.br(e, next_b, ne);
                fb.switch_to(next_b);
                let one2 = fb.iconst(1);
                let next = fb.bin(IOp::Add, i, one2);
                fb.jump(cb, vec![next]);
                fb.switch_to(ne);
                let z = fb.iconst(0);
                fb.jump(done, vec![z]);
                fb.switch_to(done);
                r
            }
            _ if self.prog.variants(t).is_some() => {
                let vs = self.prog.variants(t).unwrap();
                let ta = fb.load(Mem::U32, a, TAG, area);
                let tb = fb.load(Mem::U32, b, TAG, area);
                let same = fb.cmp(Cc::Eq, ta, tb);
                if self.lay.layout(t).size <= PAYLOAD as u32 {
                    return same;
                }
                let (check, done) = (fb.new_block(), fb.new_block());
                let r = fb.block_param(done, Cls::I);
                fb.terminate(Term::Br { c: same, t: check, targs: vec![], f: done, fargs: vec![same] });
                fb.switch_to(check);
                let blocks: Vec<BlockId> = vs.iter().map(|_| fb.new_block()).collect();
                let cases = blocks.iter().enumerate().map(|(i, b)| (i as i64, *b)).collect();
                let one = fb.iconst(1);
                let fallback = fb.new_block();
                fb.terminate(Term::Switch { v: ta, cases, default: fallback });
                fb.switch_to(fallback);
                fb.jump(done, vec![one]);
                for (i, vt) in vs.iter().enumerate() {
                    fb.switch_to(blocks[i]);
                    let r = if self.lay.layout(vt).size == 0 {
                        fb.iconst(1)
                    } else {
                        let pa = fb.lea(a, PAYLOAD);
                        let pb = fb.lea(b, PAYLOAD);
                        self.eq_call(fb, pa, pb, vt)
                    };
                    fb.jump(done, vec![r]);
                }
                fb.switch_to(done);
                r
            }
            _ => {
                let Some(fields) = self.prog.fields(t) else { return fb.iconst(1) };
                let lay = self.lay.layout(t);
                let mut acc = fb.iconst(1);
                for (i, (_, ft)) in fields.iter().enumerate() {
                    if self.lay.layout(ft).size == 0 {
                        continue;
                    }
                    let pa = fb.lea(a, lay.fields[i] as i32);
                    let pb = fb.lea(b, lay.fields[i] as i32);
                    let e = match self.lay.shape(ft) {
                        Shape::Scalar(_) if matches!(ft, Ty::Int(_) | Ty::Bool | Ty::Float(_)) => {
                            self.eq_at(fb, pa, pb, ft)
                        }
                        _ => self.eq_call(fb, pa, pb, ft),
                    };
                    acc = fb.bin(IOp::And, acc, e);
                }
                acc
            }
        }
    }

    fn mix(&mut self, fb: &mut Fb, h: V, v: V) -> V {
        let x = fb.bin(IOp::Xor, h, v);
        let k = fb.iconst(0x100000001b3);
        let m = fb.bin(IOp::Mul, x, k);
        let s29 = fb.iconst(29);
        let s = fb.bin(IOp::LShr, m, s29);
        fb.bin(IOp::Xor, m, s)
    }

    fn hash_call(&mut self, fb: &mut Fb, p: V, t: &Ty) -> V {
        let f = self.helper("hash", t);
        fb.call(Target::Direct(f), vec![p], Some(Cls::I), Effect::pure()).unwrap()
    }

    fn hash_at(&mut self, fb: &mut Fb, a: V, t: &Ty) -> V {
        let area = Area::Heap;
        let seed = fb.iconst(0x5bd1e995);
        match t {
            Ty::Int(_) | Ty::Bool => {
                let Shape::Scalar(m) = self.lay.shape(t) else { unreachable!() };
                let v = fb.load(m, a, 0, area);
                self.mix(fb, seed, v)
            }
            Ty::Float(f) => {
                let v = if *f == FloatTy::F32 {
                    let x = fb.load(Mem::F32, a, 0, area);
                    let d = fb.v(Cls::F64);
                    fb.ins(Inst::Conv { d, op: Conv::FExt, s: x });
                    d
                } else {
                    fb.load(Mem::F64, a, 0, area)
                };
                // 0.0 and -0.0 are equal, so they need the same hash.
                let zero = fb.fconst(0.0, Cls::F64);
                let is_zero = fb.v(Cls::I);
                fb.ins(Inst::FCmp { d: is_zero, cc: FCc::Eq, a: v, b: zero });
                let bits = fb.v(Cls::I);
                fb.ins(Inst::Conv { d: bits, op: Conv::FBits, s: v });
                let z = fb.iconst(0);
                let b = fb.v(Cls::I);
                fb.ins(Inst::Select { d: b, c: is_zero, a: z, b: bits });
                self.mix(fb, seed, b)
            }
            Ty::Str => {
                let v = fb.load(Mem::I64, a, 0, area);
                fb.rt("_gale_str_hash", vec![v, seed], Some(Cls::I), Effect::pure()).unwrap()
            }
            Ty::Array(elem) | Ty::Inline(elem, _) => {
                let s = fb.slot(8, 8);
                let sa = fb.slot_addr(s);
                fb.store(Mem::I64, sa, 0, seed, Area::Slot(s));
                self.array_loop(fb, a, t, &mut |me, fb, _, ep| {
                    let h = me.hash_call(fb, ep, elem);
                    let sa = fb.slot_addr(s);
                    let prev = fb.load(Mem::I64, sa, 0, Area::Slot(s));
                    let m = me.mix(fb, prev, h);
                    fb.store(Mem::I64, sa, 0, m, Area::Slot(s));
                });
                let sa = fb.slot_addr(s);
                fb.load(Mem::I64, sa, 0, Area::Slot(s))
            }
            _ if self.prog.variants(t).is_some() => {
                let vs = self.prog.variants(t).unwrap();
                let tag = fb.load(Mem::U32, a, TAG, area);
                let h0 = self.mix(fb, seed, tag);
                if self.lay.layout(t).size <= PAYLOAD as u32 {
                    return h0;
                }
                let s = fb.slot(8, 8);
                let sa = fb.slot_addr(s);
                fb.store(Mem::I64, sa, 0, h0, Area::Slot(s));
                self.switch_tag(fb, a, area, &vs, &mut |me, fb, payload, vt| {
                    if me.lay.layout(vt).size == 0 {
                        return;
                    }
                    let h = me.hash_call(fb, payload, vt);
                    let sa = fb.slot_addr(s);
                    let prev = fb.load(Mem::I64, sa, 0, Area::Slot(s));
                    let m = me.mix(fb, prev, h);
                    fb.store(Mem::I64, sa, 0, m, Area::Slot(s));
                });
                let sa = fb.slot_addr(s);
                fb.load(Mem::I64, sa, 0, Area::Slot(s))
            }
            Ty::Lit(s) => {
                let mut x: i64 = 0;
                for byte in s.bytes() {
                    x = x.wrapping_mul(31).wrapping_add(byte as i64);
                }
                let c = fb.iconst(x);
                self.mix(fb, seed, c)
            }
            _ => {
                let lay = self.lay.layout(t);
                let mut h = seed;
                for (i, (_, ft)) in self.prog.fields(t).unwrap_or_default().iter().enumerate() {
                    let p = fb.lea(a, lay.fields[i] as i32);
                    let fh = if self.lay.layout(ft).size == 0 && !matches!(ft, Ty::Lit(_)) {
                        continue;
                    } else if matches!(ft, Ty::Lit(_)) {
                        self.hash_at(fb, p, ft)
                    } else {
                        self.hash_call(fb, p, ft)
                    };
                    h = self.mix(fb, h, fh);
                }
                h
            }
        }
    }
}
