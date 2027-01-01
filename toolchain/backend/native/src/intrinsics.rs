//! Built-in functions: the bodies of the signatures in `extern "intrinsic"`
//! blocks of the standard library.

use check::typed::*;
use check::types::{FloatTy, IntTy, Ty};
use syntax::token::Span;

use crate::layout::*;
use crate::lower::{Fb, Lower, Sig, Val, val_area};
use crate::mir::*;

impl<'p> Lower<'p> {
    fn arg_ty(&self, fb: &Fb, a: &Arg) -> Ty {
        match a {
            Arg::Value(e) => e.ty.subst(&fb.subst),
            Arg::Inout(p) => p.ty.subst(&fb.subst),
        }
    }

    /// A borrowed argument. The second value says whether to drop it after use.
    fn arg_borrow(&mut self, fb: &mut Fb, a: &Arg) -> (Val, bool) {
        match a {
            Arg::Value(e) => self.borrow(fb, e),
            Arg::Inout(_) => unreachable!("inout argument used as a value"),
        }
    }

    fn arg_owned(&mut self, fb: &mut Fb, a: &Arg, t: &Ty) -> Val {
        match a {
            Arg::Value(e) => {
                let v = self.expr(fb, e);
                if e.ty.subst(&fb.subst) == Ty::Never { self.zero_val(fb, t) } else { v }
            }
            Arg::Inout(_) => unreachable!(),
        }
    }

    /// The address of an `inout` array argument: the cell that holds the array pointer.
    fn arg_cell(&mut self, fb: &mut Fb, a: &Arg) -> (V, Area) {
        match a {
            Arg::Inout(p) => self.place_addr(fb, p, true).expect("inout place"),
            Arg::Value(_) => unreachable!(),
        }
    }

    fn release_if(&mut self, fb: &mut Fb, v: Val, own: bool, t: &Ty) {
        if own {
            self.drop_val(fb, v, t);
        }
    }

    /// Builds `T | null` from a success flag and the address of a `T`.
    fn nullable_from(&mut self, fb: &mut Fb, t: &Ty, ok: V, out: V, out_area: Area) -> Val {
        let vs = self.prog.variants(t).unwrap();
        let null_idx = vs.iter().position(|v| *v == Ty::Null).unwrap();
        let inner = self.prog.without_null(t);
        match vs.iter().position(|v| *v == inner) {
            Some(i) => {
                let (a, area) = self.temp_slot(fb, t);
                let yes = fb.iconst(i as i64);
                let no = fb.iconst(null_idx as i64);
                let tag = fb.v(Cls::I);
                fb.ins(Inst::Select { d: tag, c: ok, a: yes, b: no });
                fb.store(Mem::U32, a, TAG, tag, area);
                let size = self.lay.layout(&inner).size;
                if size > 0 {
                    let p = fb.lea(a, PAYLOAD);
                    fb.ins(Inst::MemCopy { dst: p, src: out, size, dst_area: area });
                }
                Val::M(a, area)
            }
            None => {
                // The inner type is itself a union, such as `A | B | null`.
                let end = fb.new_block();
                let r = fb.block_param(end, Cls::I);
                let (yb, nb) = (fb.new_block(), fb.new_block());
                fb.br(ok, yb, nb);
                fb.switch_to(yb);
                let view = Val::M(out, out_area);
                let w = self.convert_union(fb, view, &inner, t);
                fb.jump(end, vec![w.v()]);
                fb.switch_to(nb);
                let n = self.make_union(fb, t, null_idx, Val::Unit, &Ty::Null);
                fb.jump(end, vec![n.v()]);
                fb.switch_to(end);
                Val::M(r, Area::Heap)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn intrinsic(&mut self, fb: &mut Fb, key: &str, targs: &[Ty], args: &[Arg], ret: &Ty, span: Span) -> Val {
        let at: Vec<Ty> = args.iter().map(|a| self.arg_ty(fb, a)).collect();
        let elem = |i: usize| match &at[i] {
            Ty::Array(e) => (**e).clone(),
            Ty::Adt(_, args) => args[0].clone(),
            _ => Ty::Error,
        };
        // A diverging argument has no representation to reinterpret or
        // dereference. Evaluate up to it, then leave an unreachable result.
        if let Some(stop) = at.iter().position(|ty| *ty == Ty::Never) {
            for a in &args[..=stop] {
                if let Arg::Value(e) = a {
                    self.expr(fb, e);
                }
            }
            return self.zero_val(fb, ret);
        }
        let loc = self.loc(fb, span);
        match key {
            "wrappingMul64" | "xor64" => {
                let x = self.arg_owned(fb, &args[0], ret).v();
                let y = self.arg_owned(fb, &args[1], ret).v();
                Val::S(fb.bin(if key == "xor64" { IOp::Xor } else { IOp::Mul }, x, y))
            }
            "sizeOf" => Val::S(fb.iconst(self.lay.layout(&targs[0]).size as i64)),
            "alignOf" => Val::S(fb.iconst(self.lay.layout(&targs[0]).align as i64)),
            "zeroed" => {
                let (slot, area) = self.temp_slot(fb, ret);
                let zero = fb.iconst(0);
                let size = fb.iconst(self.lay.layout(ret).size as i64);
                fb.rt("_memset", vec![slot, zero, size], None, Effect::no_arrays(vec![area]));
                Val::M(slot, area)
            }
            "bitCast" => {
                // The checker guarantees equal-width numeric scalars. Reload
                // with the target's register class and signed extension.
                let v = self.arg_owned(fb, &args[0], &targs[0]);
                let (slot, area) = self.temp_slot(fb, ret);
                self.store_val(fb, slot, area, &targs[0], v);
                self.load_val(fb, slot, area, ret)
            }
            "pointer" | "address" => self.arg_owned(fb, &args[0], &at[0]),
            "addressOf" => {
                let Arg::Inout(p) = &args[0] else { unreachable!() };
                let addr = self.place_addr(fb, p, true).unwrap_or_else(|| self.temp_slot(fb, &targs[0])).0;
                Val::S(addr)
            }
            "offset" => {
                let p = self.arg_owned(fb, &args[0], ret).v();
                let n = self.arg_owned(fb, &args[1], &Ty::Int(IntTy::I64)).v();
                let size = fb.iconst(self.lay.layout(&targs[0]).size as i64);
                let bytes = fb.bin(IOp::Mul, n, size);
                Val::S(fb.bin(IOp::Add, p, bytes))
            }
            "load" => {
                let p = self.arg_owned(fb, &args[0], &at[0]).v();
                match self.lay.shape(ret) {
                    Shape::Unit => Val::Unit,
                    Shape::Scalar(m) => {
                        let v =
                            fb.call(Target::Memory(MemoryOp::Load(m)), vec![p], Some(m.cls()), Effect::raw()).unwrap();
                        self.copy_val(fb, Val::S(v), ret)
                    }
                    Shape::Mem => {
                        // Snapshot now, not when the resulting struct is first read.
                        let (dst, area) = self.temp_slot(fb, ret);
                        let size = self.lay.layout(ret).size;
                        fb.call(Target::Memory(MemoryOp::Copy(size)), vec![dst, p], None, Effect::raw());
                        self.copy_at(fb, dst, area, ret);
                        Val::M(dst, area)
                    }
                }
            }
            "store" => {
                let t = &targs[0];
                let p = self.arg_owned(fb, &args[0], &at[0]).v();
                let value = self.arg_owned(fb, &args[1], t);
                let op = match self.lay.shape(t) {
                    Shape::Unit => return Val::Unit,
                    Shape::Scalar(m) => MemoryOp::Store(m),
                    Shape::Mem => MemoryOp::Copy(self.lay.layout(t).size),
                };
                fb.call(Target::Memory(op), vec![p, value.v()], None, Effect::raw());
                Val::Unit
            }
            "staticWord" => {
                let name = format!("Lgale_word_{}_{}", fb.file, span.start);
                self.module.static_words.insert(name.clone());
                Val::S(fb.global(&name))
            }
            "atomicLoad" | "atomicStore" | "atomicAdd" | "atomicCAS" => {
                let op = match key {
                    "atomicLoad" => MemoryOp::AtomicLoad,
                    "atomicStore" => MemoryOp::AtomicStore,
                    "atomicAdd" => MemoryOp::AtomicAdd,
                    _ => MemoryOp::AtomicCas,
                };
                let vals = args.iter().map(|a| self.arg_owned(fb, a, &Ty::Int(IntTy::I64)).v()).collect();
                fb.call(Target::Memory(op), vals, self.lay.cls(ret), Effect::raw()).map_or(Val::Unit, Val::S)
            }
            "functionAddress" => {
                // A native caller may enter on a different thread, even
                // when no Gale task was spawned in this program.
                self.module.threads = true;
                // Use the real entry, not fn_wrapper (which takes an environment).
                let Arg::Value(Expr { kind: ExprKind::FnValue(Callee::Fn { id, .. }), .. }) = &args[0] else {
                    unreachable!()
                };
                let name = self.instance(*id, &[]);
                Val::S(fb.global(&name))
            }
            "invoke" => {
                let callback = self.arg_owned(fb, &args[0], &Ty::Int(IntTy::I64)).v();
                let arg = self.arg_owned(fb, &args[1], &Ty::Int(IntTy::I64)).v();
                fb.call(Target::Indirect(callback), vec![arg], None, Effect::raw());
                Val::Unit
            }
            "print" | "eprint" => {
                let (v, own) = self.arg_borrow(fb, &args[0]);
                let s = self.stringify(fb, v, &at[0]);
                let fd = fb.iconst(if key == "eprint" { 1 } else { 0 });
                fb.rt("_gale_print", vec![s, fd], None, Effect::pure());
                fb.ins(Inst::Release { p: s, kind: RcKind::Str });
                self.release_if(fb, v, own, &at[0]);
                Val::Unit
            }
            "panic" => {
                let (v, _) = self.arg_borrow(fb, &args[0]);
                let s = self.stringify(fb, v, &at[0]);
                let l = self.cstr(&loc);
                let lv = fb.global(&l);
                fb.rt("_gale_panic_str", vec![s, lv], None, Effect::noreturn());
                Val::Unit
            }
            "assert" => {
                let c = self.arg_owned(fb, &args[0], &Ty::Bool).v();
                let one = fb.iconst(1);
                let bad = fb.bin(IOp::Xor, c, one);
                fb.trap_if(bad, "assertion failed", loc);
                Val::Unit
            }
            "hashOf" => {
                let (v, own) = self.arg_borrow(fb, &args[0]);
                let a = self.addr_of(fb, v, &at[0]);
                let f = self.helper("hash", &at[0]);
                let h = fb.call(Target::Direct(f), vec![a], Some(Cls::I), Effect::pure()).unwrap();
                self.release_if(fb, v, own, &at[0]);
                Val::S(h)
            }
            "parseInt" | "parseFloat" => {
                let (v, own) = self.arg_borrow(fb, &args[0]);
                let inner = if key == "parseInt" { Ty::Int(IntTy::I64) } else { Ty::Float(FloatTy::F64) };
                let (out, area) = self.temp_slot(fb, &inner);
                let name = if key == "parseInt" { "_gale_parse_int" } else { "_gale_parse_float" };
                let ok = fb.rt_small(name, vec![v.v(), out], Effect { areas: vec![area], ..Effect::pure() });
                self.release_if(fb, v, own, &at[0]);
                self.nullable_from(fb, ret, ok, out, area)
            }
            "readLine" => {
                let (out, area) = self.temp_slot(fb, &Ty::Str);
                let ok = fb.rt_small("_gale_read_line", vec![out], Effect { areas: vec![area], ..Effect::pure() });
                self.nullable_from(fb, ret, ok, out, area)
            }
            "env" => {
                let (v, own) = self.arg_borrow(fb, &args[0]);
                let (out, area) = self.temp_slot(fb, &Ty::Str);
                let ok = fb.rt_small("_gale_env", vec![v.v(), out], Effect { areas: vec![area], ..Effect::pure() });
                self.release_if(fb, v, own, &at[0]);
                self.nullable_from(fb, ret, ok, out, area)
            }
            "sqrt" | "floor" | "ceil" | "round" | "abs" => {
                let x = self.arg_owned(fb, &args[0], &at[0]).v();
                let op = match key {
                    "sqrt" => FUn::Sqrt,
                    "floor" => FUn::Floor,
                    "ceil" => FUn::Ceil,
                    "round" => FUn::Round,
                    _ => FUn::Abs,
                };
                let d = fb.v(Cls::F64);
                fb.ins(Inst::FUnary { d, op, s: x });
                Val::S(d)
            }
            "sin" | "cos" | "tan" | "exp" | "ln" | "pow" | "atan2" | "asin" | "acos" | "atan" | "log2" | "log10"
            | "cbrt" | "hypot" | "trunc" => {
                let vals: Vec<V> = args.iter().zip(&at).map(|(a, t)| self.arg_owned(fb, a, t).v()).collect();
                let name = if key == "ln" { "_log".to_string() } else { format!("_{key}") };
                Val::S(fb.rt(&name, vals, Some(Cls::F64), Effect::pure()).unwrap())
            }
            "args" => Val::S(fb.rt("_gale_args", vec![], Some(Cls::I), Effect::pure()).unwrap()),
            "exit" => {
                let c = self.arg_owned(fb, &args[0], &Ty::Int(IntTy::I64)).v();
                fb.rt("_gale_exit", vec![c], None, Effect::noreturn());
                Val::Unit
            }
            "spawn" => {
                let (clo, own) = self.arg_borrow(fb, &args[0]);
                let fp = fb.load(Mem::I64, clo.v(), 0, val_area(clo));
                let env = fb.load(Mem::I64, clo.v(), 8, val_area(clo));
                fb.rt("_gale_spawn", vec![fp, env], None, Effect::no_arrays(vec![]));
                self.release_if(fb, clo, own, &at[0]);
                Val::Unit
            }
            // ---- Arrays. The runtime gives the array its own buffer first.
            "array.push" => {
                let e = elem(0);
                let v = self.arg_owned(fb, &args[1], &e);
                let (cell, area) = self.arg_cell(fb, &args[0]);
                let p = fb.rt("_gale_array_push_slot", vec![cell], Some(Cls::I), Effect::all(vec![area])).unwrap();
                self.store_val(fb, p, Area::ArrData, &e, v);
                Val::Unit
            }
            "array.pop" => {
                let e = elem(0);
                let (cell, area) = self.arg_cell(fb, &args[0]);
                let (out, oarea) = self.temp_slot(fb, &e);
                let ok = fb.rt_small("_gale_array_pop", vec![cell, out], Effect::all(vec![area, oarea]));
                self.nullable_from(fb, ret, ok, out, oarea)
            }
            "array.insert" => {
                let e = elem(0);
                let idx = self.arg_owned(fb, &args[1], &Ty::Int(IntTy::I64)).v();
                let v = self.arg_owned(fb, &args[2], &e);
                let (cell, area) = self.arg_cell(fb, &args[0]);
                let l = self.cstr(&loc);
                let lv = fb.global(&l);
                let p = fb
                    .rt("_gale_array_insert_slot", vec![cell, idx, lv], Some(Cls::I), Effect::all(vec![area]))
                    .unwrap();
                self.store_val(fb, p, Area::ArrData, &e, v);
                Val::Unit
            }
            "array.removeAt" => {
                let e = elem(0);
                let idx = self.arg_owned(fb, &args[1], &Ty::Int(IntTy::I64)).v();
                let (cell, area) = self.arg_cell(fb, &args[0]);
                let (out, oarea) = self.temp_slot(fb, &e);
                let l = self.cstr(&loc);
                let lv = fb.global(&l);
                fb.rt("_gale_array_remove_at", vec![cell, idx, out, lv], None, Effect::all(vec![area, oarea]));
                self.load_val(fb, out, oarea, &e)
            }
            "array.slice" => {
                let (a, own) = self.arg_borrow(fb, &args[0]);
                let s = self.arg_owned(fb, &args[1], &Ty::Int(IntTy::I64)).v();
                let e = self.arg_owned(fb, &args[2], &Ty::Int(IntTy::I64)).v();
                let r = fb.rt("_gale_array_slice", vec![a.v(), s, e], Some(Cls::I), Effect::no_arrays(vec![])).unwrap();
                self.release_if(fb, a, own, &at[0]);
                Val::S(r)
            }
            "array.clear" => {
                let (cell, area) = self.arg_cell(fb, &args[0]);
                fb.rt("_gale_array_clear", vec![cell], None, Effect::all(vec![area]));
                Val::Unit
            }
            "array.ptr" | "string.ptr" | "bytesAddress" => {
                let (a, own) = self.arg_borrow(fb, &args[0]);
                let off = if key == "array.ptr" { ARR_DATA } else { STR_BYTES };
                let p = fb.lea(a.v(), off);
                self.release_if(fb, a, own, &at[0]);
                Val::S(p)
            }
            k if k.starts_with("string.") => {
                let (name, small) = match k {
                    "string.slice" => ("_gale_str_slice", false),
                    "string.indexOf" => ("_gale_str_index_of", false),
                    "string.includes" => ("_gale_str_includes", true),
                    "string.startsWith" => ("_gale_str_starts_with", true),
                    "string.endsWith" => ("_gale_str_ends_with", true),
                    "string.split" => ("_gale_str_split", false),
                    "string.trim" => ("_gale_str_trim", false),
                    "string.toUppercaseAscii" => ("_gale_str_upper", false),
                    "string.toLowercaseAscii" => ("_gale_str_lower", false),
                    "string.replaceAll" => ("_gale_str_replace_all", false),
                    "string.repeat" => ("_gale_str_repeat", false),
                    "string.charAt" => ("_gale_str_char_at", false),
                    "string.byteAt" => ("_gale_str_byte_at", true),
                    "string.chars" => ("_gale_str_chars", false),
                    other => panic!("unknown intrinsic {other}"),
                };
                let mut vals = Vec::new();
                let mut owned = Vec::new();
                for (a, t) in args.iter().zip(&at) {
                    let (v, own) = self.arg_borrow(fb, a);
                    vals.push(v.v());
                    owned.push((v, own, t.clone()));
                }
                if matches!(k, "string.charAt" | "string.byteAt") {
                    let l = self.cstr(&loc);
                    vals.push(fb.global(&l));
                }
                let r = if small {
                    fb.rt_small(name, vals, Effect::pure())
                } else {
                    fb.rt(name, vals, Some(Cls::I), Effect::pure()).unwrap()
                };
                for (v, own, t) in owned {
                    self.release_if(fb, v, own, &t);
                }
                Val::S(r)
            }
            // ---- Channels.
            "Channel.constructor" => {
                let e = targs[0].clone();
                let size = fb.iconst(self.lay.layout(&e).size as i64);
                let (_, d) = self.elem_fns(fb, &e);
                Val::S(fb.rt("_gale_channel_new", vec![size, d], Some(Cls::I), Effect::pure()).unwrap())
            }
            "Channel.send" => {
                let e = elem(0);
                let (ch, own) = self.arg_borrow(fb, &args[0]);
                let v = self.arg_owned(fb, &args[1], &e);
                let a = self.addr_of(fb, v, &e);
                fb.rt("_gale_channel_send", vec![ch.v(), a], None, Effect::no_arrays(vec![]));
                self.release_if(fb, ch, own, &at[0]);
                Val::Unit
            }
            "Channel.receive" => {
                let e = elem(0);
                let (ch, own) = self.arg_borrow(fb, &args[0]);
                let (out, area) = self.temp_slot(fb, &e);
                fb.rt("_gale_channel_receive", vec![ch.v(), out], None, Effect::no_arrays(vec![area]));
                self.release_if(fb, ch, own, &at[0]);
                self.load_val(fb, out, area, &e)
            }
            "Channel.tryReceive" => {
                let e = elem(0);
                let (ch, own) = self.arg_borrow(fb, &args[0]);
                let (out, area) = self.temp_slot(fb, &e);
                let ok = fb.rt_small("_gale_channel_try_receive", vec![ch.v(), out], Effect::no_arrays(vec![area]));
                self.release_if(fb, ch, own, &at[0]);
                self.nullable_from(fb, ret, ok, out, area)
            }
            // ---- Mutex.
            "Mutex.constructor" => {
                let e = targs[0].clone();
                let v = self.arg_owned(fb, &args[0], &e);
                let size = fb.iconst(self.lay.layout(&e).size as i64);
                let (_, d) = self.elem_fns(fb, &e);
                let m = fb.rt("_gale_mutex_new", vec![size, d], Some(Cls::I), Effect::pure()).unwrap();
                let data = fb.rt("_gale_mutex_data", vec![m], Some(Cls::I), Effect::pure()).unwrap();
                self.store_val(fb, data, Area::Heap, &e, v);
                Val::S(m)
            }
            "Mutex.lock" => {
                let (m, mown) = self.arg_borrow(fb, &args[0]);
                let (clo, cown) = self.arg_borrow(fb, &args[1]);
                let Ty::Fn(fty) = at[1].clone() else { unreachable!() };
                let data = fb.rt("_gale_mutex_lock", vec![m.v()], Some(Cls::I), Effect::no_arrays(vec![])).unwrap();
                let fp = fb.load(Mem::I64, clo.v(), 0, val_area(clo));
                let env = fb.load(Mem::I64, clo.v(), 8, val_area(clo));
                let sig: Sig = self.sig(&fty.ret, None);
                let mut all = Vec::new();
                let res = if sig.ret_ptr {
                    let (a, area) = self.temp_slot(fb, &fty.ret);
                    all.push(a);
                    Some((a, area))
                } else {
                    None
                };
                all.push(env);
                all.push(data);
                let r = fb.call(Target::Indirect(fp), all, sig.ret, Effect::all(res.iter().map(|x| x.1).collect()));
                fb.rt("_gale_mutex_unlock", vec![m.v()], None, Effect::no_arrays(vec![]));
                self.release_if(fb, clo, cown, &at[1]);
                self.release_if(fb, m, mown, &at[0]);
                match (r, res) {
                    (Some(x), _) => Val::S(x),
                    (None, Some((a, area))) => Val::M(a, area),
                    _ => Val::Unit,
                }
            }
            // ---- Shared.
            "Shared.of" => {
                let e = targs[0].clone();
                let v = self.arg_owned(fb, &args[0], &e);
                let size = fb.iconst((OBJ_DATA as u32 + self.lay.layout(&e).size) as i64);
                let drop = if self.lay.needs_rc(&e) {
                    let d = self.helper("shared_drop", &e);
                    fb.global(&d)
                } else {
                    fb.iconst(0)
                };
                let obj = fb.rt("_gale_obj_new", vec![size, drop], Some(Cls::I), Effect::pure()).unwrap();
                let data = fb.lea(obj, OBJ_DATA);
                self.store_val(fb, data, Area::Frozen, &e, v);
                Val::S(obj)
            }
            "Shared.get" => {
                let e = elem(0);
                let (s, own) = self.arg_borrow(fb, &args[0]);
                let data = fb.lea(s.v(), OBJ_DATA);
                let view = self.load_val(fb, data, Area::Frozen, &e);
                let c = self.copy_val(fb, view, &e);
                self.release_if(fb, s, own, &at[0]);
                c
            }
            other => panic!("intrinsic `{other}` has no native code generation"),
        }
    }

    /// `readFile` and `writeFile`. They write their result into `res` and
    /// return the failure flag.
    pub fn failing_intrinsic(&mut self, fb: &mut Fb, key: &str, args: &[Arg], res: V, sig: &Sig, area: Area) -> V {
        let at: Vec<Ty> = args.iter().map(|a| self.arg_ty(fb, a)).collect();
        let mut vals = Vec::new();
        let mut owned = Vec::new();
        for (a, t) in args.iter().zip(&at) {
            let (v, own) = self.arg_borrow(fb, a);
            vals.push(v.v());
            owned.push((v, own, t.clone()));
        }
        let err = fb.lea(res, sig.err_off as i32);
        // Either branch writes the result slot. Otherwise a loop may hoist
        // the error/result load above the I/O that initializes it.
        let writes_result = Effect { areas: vec![area], ..Effect::pure() };
        let ok = if key == "readFile" {
            fb.rt_small("_gale_read_file", vec![vals[0], res, err], writes_result)
        } else {
            fb.rt_small("_gale_write_file", vec![vals[0], vals[1], err], writes_result)
        };
        for (v, own, t) in owned {
            self.release_if(fb, v, own, &t);
        }
        let one = fb.iconst(1);
        fb.bin(IOp::Xor, ok, one)
    }
}
