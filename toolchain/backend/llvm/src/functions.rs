//! Turns checked function bodies into LLVM IR.

use inkwell::attributes::{Attribute, AttributeLoc};
use inkwell::basic_block::BasicBlock;
use inkwell::intrinsics::Intrinsic;
use inkwell::module::Linkage;
use inkwell::types::{BasicMetadataTypeEnum, BasicTypeEnum};
use inkwell::values::{BasicMetadataValueEnum, BasicValue, BasicValueEnum, FunctionValue, IntValue, PointerValue};
use inkwell::{AtomicOrdering, AtomicRMWBinOp, FloatPredicate, IntPredicate};

use check::program::{FileId, FnKind};
use check::typed::*;
use check::types::{FloatTy, IntTy, Subst, Ty};
use syntax::ast::ParamMode;
use syntax::token::Span;

use crate::generator::{ARR_DATA, ARR_LEN, Gen, OBJ_DATA, STR_BYTES};

pub struct FnState<'ctx> {
    pub subst: Subst,
    pub slots: Vec<PointerValue<'ctx>>,
    pub tys: Vec<Ty>,
    pub by_ref: Vec<bool>,
    pub scopes: Vec<Vec<usize>>,
    /// For each loop: where `continue` goes, where `break` goes, and the scope depth.
    pub loops: Vec<(BasicBlock<'ctx>, BasicBlock<'ctx>, usize)>,
    pub ret: Ty,
    pub throws: Option<Ty>,
    pub file: FileId,
}

/// An evaluated argument: an owned value, or the address of an `inout` place.
#[derive(Clone, Copy)]
pub enum ArgVal<'ctx> {
    V(BasicValueEnum<'ctx>),
    P(PointerValue<'ctx>),
}

impl<'ctx> ArgVal<'ctx> {
    fn v(self) -> BasicValueEnum<'ctx> {
        match self {
            ArgVal::V(v) => v,
            ArgVal::P(p) => p.into(),
        }
    }
    fn p(self) -> PointerValue<'ctx> {
        match self {
            ArgVal::P(p) => p,
            ArgVal::V(v) => v.into_pointer_value(),
        }
    }
}

impl<'ctx> Gen<'ctx> {
    // ---------- Functions ----------

    pub fn fn_subst(&self, id: FnId, targs: &[Ty]) -> Subst {
        self.prog.fns[id].generics.iter().copied().zip(targs.iter().cloned()).collect()
    }

    /// C requires sub-word arguments and results to be extended to 32 bits
    /// on Darwin arm64 and x86-64, at the definition and at each call site.
    pub fn native_attributes(&self, id: FnId, add: impl Fn(AttributeLoc, Attribute)) {
        if !cfg!(any(target_os = "macos", target_arch = "x86_64")) {
            return;
        }
        let extend = |loc, t: &Ty| {
            let kind = match t {
                Ty::Int(IntTy::I8 | IntTy::I16) => "signext",
                Ty::Int(IntTy::U8 | IntTy::U16) | Ty::Bool => "zeroext",
                _ => return,
            };
            let id = Attribute::get_named_enum_kind_id(kind);
            add(loc, self.ctx.create_enum_attribute(id, 0));
        };
        let def = &self.prog.fns[id];
        if def.throws.is_none() {
            extend(AttributeLoc::Return, &def.ret);
        }
        for (i, p) in def.params.iter().enumerate() {
            if p.mode == ParamMode::Value {
                extend(AttributeLoc::Param(i as u32), &p.ty);
            }
        }
    }

    /// The LLVM function for a Gale function with these type arguments.
    pub fn instance(&mut self, id: FnId, targs: &[Ty]) -> FunctionValue<'ctx> {
        let key = (id, targs.to_vec());
        if let Some(f) = self.fns.get(&key) {
            return *f;
        }
        let def = &self.prog.fns[id];
        let s = self.fn_subst(id, targs);
        let mut params: Vec<BasicMetadataTypeEnum> = Vec::new();
        for p in &def.params {
            let t = p.ty.subst(&s);
            params.push(if p.mode == ParamMode::Inout { self.ptr_t().into() } else { self.llty(&t).into() });
        }
        let ret = def.ret.subst(&s);
        let throws = def.throws.as_ref().map(|t| t.subst(&s));
        let rt = self.ret_ty(&ret, throws.as_ref());
        let fty = self.fn_type(rt, &params);
        let f = if def.kind == FnKind::ExternC {
            let f = self.native_symbol(&def.name, fty);
            self.native_attributes(id, |loc, attr| f.add_attribute(loc, attr));
            f
        } else {
            let mut name = format!("gale.{}", self.prog.fn_display(id));
            if !targs.is_empty() {
                let shown: Vec<String> = targs.iter().map(|t| self.prog.display(t)).collect();
                name = format!("{name}<{}>", shown.join(", "));
            }
            let f = self.module.add_function(&name, fty, Some(Linkage::Internal));
            self.queue.push_back((id, targs.to_vec(), f));
            f
        };
        self.fns.insert(key, f);
        f
    }

    pub fn gen_fn(&mut self, id: FnId, targs: Vec<Ty>, func: FunctionValue<'ctx>) {
        let def = &self.prog.fns[id];
        let Some(body) = &def.body else { return };
        let s = self.fn_subst(id, &targs);
        let ret = def.ret.subst(&s);
        let throws = def.throws.as_ref().map(|t| t.subst(&s));
        self.gen_body(func, body, s, ret, throws, def.file, None);
    }

    /// Generates a function body. A closure gets its environment as the first
    /// LLVM parameter, and `captures` says how to read each captured value.
    #[allow(clippy::too_many_arguments)]
    fn gen_body(
        &mut self,
        func: FunctionValue<'ctx>,
        body: &Body,
        subst: Subst,
        ret: Ty,
        throws: Option<Ty>,
        file: FileId,
        captures: Option<&[(LocalId, Expr)]>,
    ) {
        let entry = self.ctx.append_basic_block(func, "entry");
        self.b.position_at_end(entry);
        let mut fs = FnState {
            subst,
            slots: Vec::new(),
            tys: Vec::new(),
            by_ref: Vec::new(),
            scopes: vec![Vec::new()],
            loops: Vec::new(),
            ret,
            throws,
            file,
        };
        for l in &body.locals {
            let t = l.ty.subst(&fs.subst);
            let lt = if l.by_ref { self.ptr_t().into() } else { self.llty(&t) };
            let slot = self.alloca(lt);
            fs.slots.push(slot);
            fs.tys.push(t);
            fs.by_ref.push(l.by_ref);
        }
        let offset = if captures.is_some() { 1 } else { 0 };
        for (i, &l) in body.params.iter().enumerate() {
            let v = func.get_nth_param(i as u32 + offset).unwrap();
            self.store(fs.slots[l], v);
            // Native callers lend managed arguments. Only internal Gale
            // functions receive and release an owned copy.
            if !fs.by_ref[l] && func.get_linkage() != Linkage::External {
                fs.scopes[0].push(l);
            }
        }
        if let Some(caps) = captures
            && !caps.is_empty()
        {
            let env = func.get_nth_param(0).unwrap().into_pointer_value();
            let env_t = self.env_type(caps, &fs.subst);
            for (i, (inner, _)) in caps.iter().enumerate() {
                let t = fs.tys[*inner].clone();
                let p = self.b.build_struct_gep(env_t, env, i as u32 + 2, "").unwrap();
                let v = self.load(self.llty(&t), p);
                self.emit_copy(v, &t);
                self.store(fs.slots[*inner], v);
                fs.scopes[0].push(*inner);
            }
        }
        self.gen_stmts(&mut fs, &body.block.stmts);
        if !self.terminated() && matches!(fs.ret, Ty::Void) {
            let unit = self.unit();
            self.emit_return(&mut fs, unit);
        }
        // Blocks after `return`, `throw` or `panic` are never reached. Each
        // block still needs a terminator.
        let mut bb = func.get_first_basic_block();
        while let Some(block) = bb {
            if block.get_terminator().is_none() {
                self.b.position_at_end(block);
                self.b.build_unreachable().unwrap();
            }
            bb = block.get_next_basic_block();
        }
    }

    fn terminated(&self) -> bool {
        self.b.get_insert_block().unwrap().get_terminator().is_some()
    }

    /// Continues code generation in a block that nothing jumps to, after a
    /// `return`, `break` or `panic`.
    fn dead_block(&mut self) {
        let f = self.cur_fn();
        let bb = self.ctx.append_basic_block(f, "dead");
        self.b.position_at_end(bb);
    }

    fn emit_return(&mut self, fs: &mut FnState<'ctx>, v: BasicValueEnum<'ctx>) {
        for depth in (0..fs.scopes.len()).rev() {
            self.drop_scope(fs, depth);
        }
        match fs.throws.clone() {
            Some(e) => {
                let rt = self.ret_ty(&fs.ret.clone(), Some(&e)).unwrap().into_struct_type();
                let ok_t = self.llty(&fs.ret.clone());
                let v = if v.get_type() == ok_t { v } else { ok_t.const_zero() };
                let s = rt.get_undef();
                let s = self.b.build_insert_value(s, self.i1_t().const_zero(), 0, "").unwrap();
                let s = self.b.build_insert_value(s, v, 1, "").unwrap();
                self.b.build_return(Some(&s.as_basic_value_enum())).unwrap();
            }
            None if matches!(fs.ret, Ty::Void | Ty::Never) => {
                self.b.build_return(None).unwrap();
            }
            None => {
                self.b.build_return(Some(&v)).unwrap();
            }
        }
        self.dead_block();
    }

    fn emit_throw(&mut self, fs: &mut FnState<'ctx>, err: BasicValueEnum<'ctx>) {
        for depth in (0..fs.scopes.len()).rev() {
            self.drop_scope(fs, depth);
        }
        let e = fs.throws.clone().unwrap();
        let rt = self.ret_ty(&fs.ret.clone(), Some(&e)).unwrap().into_struct_type();
        let s = rt.get_undef();
        let s = self.b.build_insert_value(s, self.i1_t().const_int(1, false), 0, "").unwrap();
        let s = self.b.build_insert_value(s, err, 2, "").unwrap();
        self.b.build_return(Some(&s.as_basic_value_enum())).unwrap();
        self.dead_block();
    }

    fn drop_scope(&mut self, fs: &mut FnState<'ctx>, depth: usize) {
        let locals = fs.scopes[depth].clone();
        for l in locals.into_iter().rev() {
            let t = fs.tys[l].clone();
            if self.needs_rc(&t) {
                let v = self.load(self.llty(&t), fs.slots[l]);
                self.emit_drop(v, &t);
            }
        }
    }

    fn push_scope(&mut self, fs: &mut FnState<'ctx>) {
        fs.scopes.push(Vec::new());
    }

    fn pop_scope(&mut self, fs: &mut FnState<'ctx>) {
        let d = fs.scopes.len() - 1;
        self.drop_scope(fs, d);
        fs.scopes.pop();
    }

    /// A new hidden local that owns a value until its scope ends.
    fn temp(&mut self, fs: &mut FnState<'ctx>, t: &Ty, v: BasicValueEnum<'ctx>) -> PointerValue<'ctx> {
        let slot = self.alloca(self.llty(t));
        self.store(slot, v);
        fs.slots.push(slot);
        fs.tys.push(t.clone());
        fs.by_ref.push(false);
        let id = fs.slots.len() - 1;
        fs.scopes.last_mut().unwrap().push(id);
        slot
    }

    fn conc(&self, fs: &FnState<'ctx>, t: &Ty) -> Ty {
        t.subst(&fs.subst)
    }

    fn loc(&mut self, fs: &FnState<'ctx>, span: Span) -> PointerValue<'ctx> {
        let (line, col) = self.prog.line_col(fs.file, span.start);
        let path = self.prog.files[fs.file].path.clone();
        self.cstr(&format!("{path}:{line}:{col}"))
    }

    fn panic(&mut self, fs: &FnState<'ctx>, msg: &str, span: Span) {
        let m = self.cstr(msg);
        let l = self.loc(fs, span);
        self.call_rt("gale_panic", &[m.into(), l.into()]);
        self.b.build_unreachable().unwrap();
        self.dead_block();
    }

    /// Branches to a panic if `bad` is true.
    fn panic_if(&mut self, fs: &FnState<'ctx>, bad: IntValue<'ctx>, msg: &str, span: Span) {
        let f = self.cur_fn();
        let (fail, ok) = (self.ctx.append_basic_block(f, "fail"), self.ctx.append_basic_block(f, "ok"));
        self.b.build_conditional_branch(bad, fail, ok).unwrap();
        self.b.position_at_end(fail);
        let m = self.cstr(msg);
        let l = self.loc(fs, span);
        self.call_rt("gale_panic", &[m.into(), l.into()]);
        self.b.build_unreachable().unwrap();
        self.b.position_at_end(ok);
    }

    // ---------- Statements ----------

    fn gen_stmts(&mut self, fs: &mut FnState<'ctx>, mut stmts: &[Stmt]) {
        while let Some((stmt, rest)) = stmts.split_first() {
            if let Some((fill, remaining)) = ArrayFill::recognize(self.prog, stmts) {
                let bound = self.expr(fs, fill.bound).into_int_value();
                let negative = self.b.build_int_compare(IntPredicate::SLT, bound, self.ci(0), "").unwrap();
                // Do not mark the add nsw: array_new rejects an impossibly
                // large inclusive count before we compute the byte count.
                let count = if fill.inclusive { self.b.build_int_add(bound, self.ci(1), "").unwrap() } else { bound };
                let len = self.b.build_select(negative, self.ci(0), count, "").unwrap().into_int_value();
                let stride = self.ci(fill.stride);
                let arr = self
                    .call_rt("gale_array_new", &[len.into(), stride.into(), self.null().into(), self.null().into()])
                    .unwrap();
                let data = self.offset(arr.into_pointer_value(), ARR_DATA);
                let byte = self.ctx.i8_type().const_int(fill.byte as u64, false);
                let size = self.b.build_int_mul(len, stride, "").unwrap();
                self.b.build_memset(data, 1, byte, size).unwrap();
                self.store(fs.slots[fill.local], arr);
                fs.scopes.last_mut().unwrap().push(fill.local);
                stmts = remaining;
            } else {
                self.gen_stmt(fs, stmt);
                stmts = rest;
            }
        }
    }

    fn gen_block(&mut self, fs: &mut FnState<'ctx>, b: &Block, want: Option<&Ty>) -> BasicValueEnum<'ctx> {
        self.push_scope(fs);
        self.gen_stmts(fs, &b.stmts);
        let v = match (&b.tail, want) {
            (Some(t), Some(w)) => self.expr_to(fs, t, w),
            (Some(t), None) => {
                let v = self.expr(fs, t);
                let tt = self.conc(fs, &t.ty);
                self.emit_drop(v, &tt);
                self.unit()
            }
            (None, Some(w)) => self.llty(w).const_zero(),
            (None, None) => self.unit(),
        };
        self.pop_scope(fs);
        v
    }

    fn gen_stmt(&mut self, fs: &mut FnState<'ctx>, s: &Stmt) {
        match s {
            Stmt::Let(l, e) => {
                let t = fs.tys[*l].clone();
                let v = self.expr_to(fs, e, &t);
                self.store(fs.slots[*l], v);
                fs.scopes.last_mut().unwrap().push(*l);
            }
            Stmt::Expr(e) => {
                let v = self.expr(fs, e);
                let t = self.conc(fs, &e.ty);
                self.emit_drop(v, &t);
            }
            Stmt::Return(e) => {
                let ret = fs.ret.clone();
                let v = match e {
                    Some(e) if !matches!(ret, Ty::Void) => self.expr_to(fs, e, &ret),
                    Some(e) => {
                        let v = self.expr(fs, e);
                        let t = self.conc(fs, &e.ty);
                        self.emit_drop(v, &t);
                        self.unit()
                    }
                    None => self.unit(),
                };
                self.emit_return(fs, v);
            }
            Stmt::If { cond, then, else_ } => {
                let c = self.expr(fs, cond).into_int_value();
                let f = self.cur_fn();
                let (tb, eb, end) = (
                    self.ctx.append_basic_block(f, "then"),
                    self.ctx.append_basic_block(f, "else"),
                    self.ctx.append_basic_block(f, "endif"),
                );
                self.b.build_conditional_branch(c, tb, eb).unwrap();
                self.b.position_at_end(tb);
                self.gen_block(fs, then, None);
                self.b.build_unconditional_branch(end).unwrap();
                self.b.position_at_end(eb);
                if let Some(e) = else_ {
                    self.gen_block(fs, e, None);
                }
                self.b.build_unconditional_branch(end).unwrap();
                self.b.position_at_end(end);
            }
            Stmt::While { cond, body, step } => {
                let f = self.cur_fn();
                let (cb, bb, sb, end) = (
                    self.ctx.append_basic_block(f, "cond"),
                    self.ctx.append_basic_block(f, "body"),
                    self.ctx.append_basic_block(f, "step"),
                    self.ctx.append_basic_block(f, "end"),
                );
                self.b.build_unconditional_branch(cb).unwrap();
                self.b.position_at_end(cb);
                let c = self.expr(fs, cond).into_int_value();
                self.b.build_conditional_branch(c, bb, end).unwrap();
                self.b.position_at_end(bb);
                fs.loops.push((sb, end, fs.scopes.len()));
                self.gen_block(fs, body, None);
                fs.loops.pop();
                self.b.build_unconditional_branch(sb).unwrap();
                self.b.position_at_end(sb);
                if let Some(step) = step {
                    let v = self.expr(fs, step);
                    let t = self.conc(fs, &step.ty);
                    self.emit_drop(v, &t);
                }
                self.b.build_unconditional_branch(cb).unwrap();
                self.b.position_at_end(end);
            }
            Stmt::ForOf { local, iter, body } => {
                self.push_scope(fs);
                let it = self.conc(fs, &iter.ty);
                let arr = self.expr(fs, iter);
                let arr_slot = self.temp(fs, &it, arr);
                let elem = it.array_element().unwrap();
                let el = self.llty(elem);
                let (data, len) = self.array_parts(arr_slot, &it);
                let i_slot = self.alloca(self.i64_t().into());
                self.store(i_slot, self.ci(0).into());
                let f = self.cur_fn();
                let (cb, bb, sb, end) = (
                    self.ctx.append_basic_block(f, "cond"),
                    self.ctx.append_basic_block(f, "body"),
                    self.ctx.append_basic_block(f, "step"),
                    self.ctx.append_basic_block(f, "end"),
                );
                self.b.build_unconditional_branch(cb).unwrap();
                self.b.position_at_end(cb);
                let i = self.load(self.i64_t().into(), i_slot).into_int_value();
                let more = self.b.build_int_compare(IntPredicate::SLT, i, len, "").unwrap();
                self.b.build_conditional_branch(more, bb, end).unwrap();
                self.b.position_at_end(bb);
                let p = unsafe { self.b.build_in_bounds_gep(el, data, &[i], "").unwrap() };
                let v = self.load(el, p);
                self.emit_copy(v, elem);
                fs.loops.push((sb, end, fs.scopes.len()));
                self.push_scope(fs);
                self.store(fs.slots[*local], v);
                fs.scopes.last_mut().unwrap().push(*local);
                self.gen_block(fs, body, None);
                self.pop_scope(fs);
                fs.loops.pop();
                self.b.build_unconditional_branch(sb).unwrap();
                self.b.position_at_end(sb);
                let i = self.load(self.i64_t().into(), i_slot).into_int_value();
                let next = self.b.build_int_add(i, self.ci(1), "").unwrap();
                self.store(i_slot, next.into());
                self.b.build_unconditional_branch(cb).unwrap();
                self.b.position_at_end(end);
                self.pop_scope(fs);
            }
            Stmt::Break | Stmt::Continue => {
                let (cont, brk, depth) = *fs.loops.last().unwrap();
                for d in (depth..fs.scopes.len()).rev() {
                    self.drop_scope(fs, d);
                }
                let target = if matches!(s, Stmt::Break) { brk } else { cont };
                self.b.build_unconditional_branch(target).unwrap();
                self.dead_block();
            }
            Stmt::Throw(e) => {
                let t = fs.throws.clone().unwrap();
                let v = self.expr_to(fs, e, &t);
                self.emit_throw(fs, v);
            }
            Stmt::Block(b) => {
                self.gen_block(fs, b, None);
            }
        }
    }

    // ---------- Expressions ----------

    /// Generates an expression whose result goes where a `want` is expected.
    /// An expression of type `never` gives a placeholder of the right type.
    fn expr_to(&mut self, fs: &mut FnState<'ctx>, e: &Expr, want: &Ty) -> BasicValueEnum<'ctx> {
        let v = self.expr(fs, e);
        let lt = self.llty(want);
        if v.get_type() != lt { lt.const_zero() } else { v }
    }

    pub fn expr(&mut self, fs: &mut FnState<'ctx>, e: &Expr) -> BasicValueEnum<'ctx> {
        let t = self.conc(fs, &e.ty);
        match &e.kind {
            ExprKind::Int(v) => self.llty(&t).into_int_type().const_int(*v as u64, true).into(),
            ExprKind::Float(v) => self.llty(&t).into_float_type().const_float(*v).into(),
            ExprKind::Bool(b) => self.i1_t().const_int(*b as u64, false).into(),
            ExprKind::Str(s) => self.str_const(s).into(),
            ExprKind::Unit => self.llty(&t).const_zero(),
            ExprKind::Read(p) => {
                let ptr = self.place_ptr(fs, p, false);
                let v = self.load(self.llty(&t), ptr);
                self.emit_copy(v, &t);
                v
            }
            ExprKind::Const(c) => {
                let saved = std::mem::take(&mut fs.subst);
                let v = self.expr(fs, self.prog.const_value(*c));
                fs.subst = saved;
                v
            }
            ExprKind::FnValue(Callee::Fn { id, targs }) => {
                let targs: Vec<Ty> = targs.iter().map(|x| self.conc(fs, x)).collect();
                let w = self.fn_wrapper(*id, targs);
                self.closure(w, self.null())
            }
            ExprKind::FnValue(_) => unreachable!(),
            ExprKind::Array(items) => {
                if let Ty::Inline(elem, _) = &t {
                    let mut array = self.llty(&t).into_array_type().get_undef();
                    for (i, item) in items.iter().enumerate() {
                        let v = self.expr_to(fs, item, elem);
                        array = self.b.build_insert_value(array, v, i as u32, "").unwrap().into_array_value();
                    }
                    return array.into();
                }
                let Ty::Array(elem) = &t else { unreachable!() };
                let elem = (**elem).clone();
                let el = self.llty(&elem);
                let (c, d) = self.elem_fns(&elem);
                let size = self.size_of(el);
                let arr = self
                    .call_rt("gale_array_new", &[self.ci(items.len() as i64).into(), self.ci(size as i64).into(), c, d])
                    .unwrap();
                let vals: Vec<BasicValueEnum> = items.iter().map(|i| self.expr_to(fs, i, &elem)).collect();
                let data = self.offset(arr.into_pointer_value(), ARR_DATA);
                for (i, v) in vals.into_iter().enumerate() {
                    let p = unsafe { self.b.build_in_bounds_gep(el, data, &[self.ci(i as i64)], "").unwrap() };
                    self.store(p, v);
                }
                arr
            }
            ExprKind::Struct(fields) => {
                let ftys: Vec<Ty> = self.prog.fields(&t).unwrap_or_default().into_iter().map(|f| f.1).collect();
                let lt = self.llty(&t).into_struct_type();
                let mut agg = lt.get_undef();
                for (i, f) in fields.iter().enumerate() {
                    let v = self.expr_to(fs, f, &ftys[i]);
                    agg = self.b.build_insert_value(agg, v, i as u32, "").unwrap().into_struct_value();
                }
                agg.into()
            }
            ExprKind::Unary(op, x) => {
                let v = self.expr(fs, x);
                match op {
                    UnOp::Not => self.b.build_not(v.into_int_value(), "").unwrap().into(),
                    UnOp::Neg => match &t {
                        Ty::Float(_) => self.b.build_float_neg(v.into_float_value(), "").unwrap().into(),
                        _ => {
                            let zero = v.into_int_value().get_type().const_zero();
                            self.checked(fs, "ssub", zero, v.into_int_value(), e.span).into()
                        }
                    },
                }
            }
            ExprKind::Binary(op, a, b) => self.gen_binary(fs, *op, a, b, e.span),
            ExprKind::Assign { place, op, value } => {
                self.gen_assign(fs, place, *op, value, e.span);
                self.unit()
            }
            ExprKind::Call { callee, args } => self.gen_call(fs, callee, args, &t, e.span),
            ExprKind::Field(x, i) => {
                let xt = self.conc(fs, &x.ty);
                let v = self.expr(fs, x);
                let f = self.b.build_extract_value(v.into_struct_value(), *i as u32, "").unwrap();
                self.emit_copy(f, &t);
                self.emit_drop(v, &xt);
                f
            }
            ExprKind::Index(x, i) => {
                let xt = self.conc(fs, &x.ty);
                let arr = self.expr(fs, x);
                let slot = self.alloca(self.llty(&xt));
                self.store(slot, arr);
                let idx = self.expr_to(fs, i, &check::types::INT).into_int_value();
                let p = self.elem_ptr(fs, slot, idx, &xt, e.span);
                let v = self.load(self.llty(&t), p);
                self.emit_copy(v, &t);
                self.emit_drop(arr, &xt);
                v
            }
            ExprKind::Lambda(id) => self.gen_lambda(fs, *id),
            ExprKind::Inject { value, variant } => {
                let vt = self.conc(fs, &value.ty);
                let v = self.expr_to(fs, value, &vt);
                self.make_union(&t, *variant, Some(v))
            }
            ExprKind::Widen(x) | ExprKind::Narrow(x) => {
                let from = self.conc(fs, &x.ty);
                let v = self.expr(fs, x);
                self.convert_union(v, &from, &t)
            }
            ExprKind::IsVariant { value, variant } => {
                let vt = self.conc(fs, &value.ty);
                let v = self.expr(fs, value);
                let slot = self.alloca(v.get_type());
                self.store(slot, v);
                let tag = self.union_tag(slot, &vt);
                let r = self.b.build_int_compare(IntPredicate::EQ, tag, self.ci32(*variant as i64), "").unwrap();
                self.emit_drop(v, &vt);
                r.into()
            }
            ExprKind::Cast(x) => {
                let from = self.conc(fs, &x.ty);
                let v = self.expr(fs, x);
                self.gen_cast(fs, v, &from, &t, e.span)
            }
            ExprKind::ToString(x) => {
                let xt = self.conc(fs, &x.ty);
                let v = self.expr(fs, x);
                let s = self.stringify(v, &xt);
                self.emit_drop(v, &xt);
                s
            }
            ExprKind::Concat(parts) => {
                let sb = self.call_rt("gale_sb_new", &[]).unwrap();
                for p in parts {
                    if let ExprKind::Str(s) = &p.kind {
                        if !s.is_empty() {
                            let c = self.str_const(s);
                            self.call_rt("gale_sb_str", &[sb, c.into()]);
                        }
                        continue;
                    }
                    let ty = self.conc(fs, &p.ty);
                    let v = self.expr(fs, p);
                    self.append_text(sb, v, &ty);
                    self.emit_drop(v, &ty);
                }
                self.call_rt("gale_sb_finish", &[sb]).unwrap()
            }
            ExprKind::Match { scrutinee, arms } => {
                let st = self.conc(fs, &scrutinee.ty);
                let v = self.expr(fs, scrutinee);
                self.gen_match(fs, v, &st, arms, &t, e.span)
            }
            ExprKind::Try(call) => {
                let r = self.expr(fs, call).into_struct_value();
                let failed = self.b.build_extract_value(r, 0, "").unwrap().into_int_value();
                let f = self.cur_fn();
                let (err_b, ok_b) = (self.ctx.append_basic_block(f, "err"), self.ctx.append_basic_block(f, "ok"));
                self.b.build_conditional_branch(failed, err_b, ok_b).unwrap();
                self.b.position_at_end(err_b);
                let err = self.b.build_extract_value(r, 2, "").unwrap();
                let err_t = self.call_error_type(fs, call);
                let target = fs.throws.clone().unwrap();
                let converted = self.coerce_value(err, &err_t, &target);
                self.emit_throw(fs, converted);
                self.b.position_at_end(ok_b);
                self.b.build_extract_value(r, 1, "").unwrap()
            }
            ExprKind::Catch { body, arms } => {
                let r = self.expr(fs, body).into_struct_value();
                let err_t = self.call_error_type(fs, body);
                let failed = self.b.build_extract_value(r, 0, "").unwrap().into_int_value();
                let result = if self.is_unit(&t) { None } else { Some(self.alloca(self.llty(&t))) };
                let f = self.cur_fn();
                let (err_b, ok_b, end) = (
                    self.ctx.append_basic_block(f, "err"),
                    self.ctx.append_basic_block(f, "ok"),
                    self.ctx.append_basic_block(f, "end"),
                );
                self.b.build_conditional_branch(failed, err_b, ok_b).unwrap();
                self.b.position_at_end(ok_b);
                let ok = self.b.build_extract_value(r, 1, "").unwrap();
                let body_t = self.conc(fs, &body.ty);
                let ok = self.coerce_value(ok, &body_t, &t);
                if let Some(slot) = result {
                    self.store(slot, ok);
                }
                self.b.build_unconditional_branch(end).unwrap();
                self.b.position_at_end(err_b);
                let err = self.b.build_extract_value(r, 2, "").unwrap();
                let v = self.gen_match(fs, err, &err_t, arms, &t, e.span);
                if let Some(slot) = result
                    && !self.terminated()
                {
                    self.store(slot, v);
                }
                if !self.terminated() {
                    self.b.build_unconditional_branch(end).unwrap();
                }
                self.b.position_at_end(end);
                match result {
                    Some(slot) => self.load(self.llty(&t), slot),
                    None => self.llty(&t).const_zero(),
                }
            }
            ExprKind::Block(b) => {
                let want = if self.is_unit(&t) { None } else { Some(t.clone()) };
                let v = self.gen_block(fs, b, want.as_ref());
                if want.is_none() { self.llty(&t).const_zero() } else { v }
            }
            ExprKind::If { cond, then, else_ } => {
                let c = self.expr(fs, cond).into_int_value();
                let result = if self.is_unit(&t) { None } else { Some(self.alloca(self.llty(&t))) };
                let f = self.cur_fn();
                let (tb, eb, end) = (
                    self.ctx.append_basic_block(f, "then"),
                    self.ctx.append_basic_block(f, "else"),
                    self.ctx.append_basic_block(f, "end"),
                );
                self.b.build_conditional_branch(c, tb, eb).unwrap();
                for (bb, x) in [(tb, then), (eb, else_)] {
                    self.b.position_at_end(bb);
                    let v = self.expr_to(fs, x, &t);
                    if let Some(slot) = result {
                        self.store(slot, v);
                    }
                    self.b.build_unconditional_branch(end).unwrap();
                }
                self.b.position_at_end(end);
                match result {
                    Some(slot) => self.load(self.llty(&t), slot),
                    None => self.llty(&t).const_zero(),
                }
            }
            ExprKind::Coalesce(a, b) => {
                let at = self.conc(fs, &a.ty);
                let v = self.expr(fs, a);
                let slot = self.alloca(v.get_type());
                self.store(slot, v);
                let null_idx = self.prog.variants(&at).unwrap().iter().position(|x| *x == Ty::Null).unwrap();
                let tag = self.union_tag(slot, &at);
                let is_null = self.b.build_int_compare(IntPredicate::EQ, tag, self.ci32(null_idx as i64), "").unwrap();
                let result = self.alloca(self.llty(&t));
                let f = self.cur_fn();
                let (nb, vb, end) = (
                    self.ctx.append_basic_block(f, "null"),
                    self.ctx.append_basic_block(f, "value"),
                    self.ctx.append_basic_block(f, "end"),
                );
                self.b.build_conditional_branch(is_null, nb, vb).unwrap();
                self.b.position_at_end(nb);
                let fallback = self.expr_to(fs, b, &t);
                self.store(result, fallback);
                self.b.build_unconditional_branch(end).unwrap();
                self.b.position_at_end(vb);
                let inner = self.prog.without_null(&at);
                let narrowed = self.convert_union(v, &at, &inner);
                let narrowed = self.coerce_value(narrowed, &inner, &t);
                self.store(result, narrowed);
                self.b.build_unconditional_branch(end).unwrap();
                self.b.position_at_end(end);
                self.load(self.llty(&t), result)
            }
            ExprKind::SharedGet(x) => {
                let xt = self.conc(fs, &x.ty);
                let obj = self.expr(fs, x).into_pointer_value();
                let data = self.offset(obj, OBJ_DATA);
                let v = self.load(self.llty(&t), data);
                self.emit_copy(v, &t);
                self.emit_drop(obj.into(), &xt);
                v
            }
            ExprKind::Len(x) => {
                let xt = self.conc(fs, &x.ty);
                if let Ty::Inline(_, n) = xt {
                    self.expr(fs, x); // Preserve side effects and any enclosing bounds check.
                    return self.ci(n as i64).into();
                }
                // Reading a place's length doesn't take ownership; there is
                // no intervening expression that can invalidate the borrow.
                if let ExprKind::Read(place) = &x.kind {
                    let slot = self.place_ptr(fs, place, false);
                    let v = self.load(self.ptr_t().into(), slot).into_pointer_value();
                    return self.load(self.i64_t().into(), self.offset(v, ARR_LEN));
                }
                let v = self.expr(fs, x).into_pointer_value();
                let p = self.offset(v, ARR_LEN);
                let len = self.load(self.i64_t().into(), p);
                self.emit_drop(v.into(), &xt);
                len
            }
        }
    }

    /// Converts a value between types the way the checker's `coerce` does,
    /// for conversions that code generation adds (errors in `try`).
    fn coerce_value(&mut self, v: BasicValueEnum<'ctx>, from: &Ty, to: &Ty) -> BasicValueEnum<'ctx> {
        if from == to || *from == Ty::Never {
            return if v.get_type() == self.llty(to) { v } else { self.llty(to).const_zero() };
        }
        let Some(tv) = self.prog.variants(to) else { return v };
        if !tv.contains(from) && self.prog.variants(from).is_some() {
            return self.convert_union(v, from, to);
        }
        match tv.iter().position(|x| x == from) {
            Some(i) => self.make_union(to, i, Some(v)),
            None => v,
        }
    }

    fn call_error_type(&self, fs: &FnState<'ctx>, call: &Expr) -> Ty {
        match &call.kind {
            ExprKind::Call { callee: Callee::Fn { id, targs }, .. } => {
                let targs: Vec<Ty> = targs.iter().map(|t| self.conc(fs, t)).collect();
                let s = self.fn_subst(*id, &targs);
                self.prog.fns[*id].throws.as_ref().map(|t| t.subst(&s)).unwrap_or(Ty::Void)
            }
            _ => Ty::Void,
        }
    }

    pub fn stringify(&mut self, v: BasicValueEnum<'ctx>, t: &Ty) -> BasicValueEnum<'ctx> {
        if *t == Ty::Str {
            self.emit_copy(v, t);
            return v;
        }
        let sb = self.call_rt("gale_sb_new", &[]).unwrap();
        self.append_text(sb, v, t);
        self.call_rt("gale_sb_finish", &[sb]).unwrap()
    }

    fn append_text(&mut self, sb: BasicValueEnum<'ctx>, v: BasicValueEnum<'ctx>, t: &Ty) {
        if *t == Ty::Str {
            self.call_rt("gale_sb_str", &[sb, v]);
            return;
        }
        let slot = self.alloca(v.get_type());
        self.store(slot, v);
        let f = self.fmt_fn(t);
        self.b.build_call(f, &[slot.into(), sb.into(), self.i1_t().const_zero().into()], "").unwrap();
    }

    // ---------- Unions ----------

    fn union_tag(&mut self, slot: PointerValue<'ctx>, t: &Ty) -> IntValue<'ctx> {
        let lt = self.llty(t);
        let p = self.b.build_struct_gep(lt, slot, 0, "").unwrap();
        self.load(self.i32_t().into(), p).into_int_value()
    }

    pub fn make_union(
        &mut self,
        t: &Ty,
        variant: usize,
        payload: Option<BasicValueEnum<'ctx>>,
    ) -> BasicValueEnum<'ctx> {
        let lt = self.llty(t);
        let slot = self.alloca(lt);
        let tp = self.b.build_struct_gep(lt, slot, 0, "").unwrap();
        self.store(tp, self.ci32(variant as i64).into());
        if let Some(v) = payload
            && lt.into_struct_type().count_fields() > 1
            && self.size_of(v.get_type()) > 0
        {
            let pp = self.b.build_struct_gep(lt, slot, 1, "").unwrap();
            self.store(pp, v);
        }
        self.load(lt, slot)
    }

    /// Moves a union value into another union type, or takes out the
    /// payload when `to` is one of the variants.
    fn convert_union(&mut self, v: BasicValueEnum<'ctx>, from: &Ty, to: &Ty) -> BasicValueEnum<'ctx> {
        let fv = self.prog.variants(from).unwrap_or_default();
        let src = self.alloca(v.get_type());
        self.store(src, v);
        let flt = self.llty(from);
        // A substituted T in T | null is one payload, even for union T.
        let Some(tv) = self.prog.variants(to).filter(|_| !fv.contains(to)) else {
            // The payload of one variant.
            let lt = self.llty(to);
            if self.size_of(lt) == 0 || flt.into_struct_type().count_fields() < 2 {
                return lt.const_zero();
            }
            let pp = self.b.build_struct_gep(flt, src, 1, "").unwrap();
            return self.load(lt, pp);
        };
        let tlt = self.llty(to);
        let dst = self.alloca(tlt);
        let map: Vec<i64> = fv.iter().map(|v| tv.iter().position(|x| x == v).map_or(0, |i| i as i64)).collect();
        let tag = self.union_tag(src, from);
        let new_tag = if map.iter().enumerate().all(|(i, m)| *m == i as i64) {
            tag
        } else {
            let arr_t = self.i32_t().array_type(map.len() as u32);
            let vals: Vec<IntValue> = map.iter().map(|m| self.ci32(*m)).collect();
            let g = self.module.add_global(arr_t, None, "tagmap");
            g.set_initializer(&self.i32_t().const_array(&vals));
            g.set_constant(true);
            g.set_linkage(Linkage::Private);
            let p =
                unsafe { self.b.build_in_bounds_gep(arr_t, g.as_pointer_value(), &[self.ci32(0), tag], "").unwrap() };
            self.load(self.i32_t().into(), p).into_int_value()
        };
        let tp = self.b.build_struct_gep(tlt, dst, 0, "").unwrap();
        self.store(tp, new_tag.into());
        let words = self.union_payload_words(from).min(self.union_payload_words(to));
        if words > 0 {
            let sp = self.b.build_struct_gep(flt, src, 1, "").unwrap();
            let dp = self.b.build_struct_gep(tlt, dst, 1, "").unwrap();
            self.b.build_memcpy(dp, 8, sp, 8, self.ci(words as i64 * 8)).unwrap();
        }
        self.load(tlt, dst)
    }

    // ---------- Places ----------

    /// The address of a place. With `write`, arrays on the way get their
    /// own buffers first, so a change does not show up in copies.
    fn place_ptr(&mut self, fs: &mut FnState<'ctx>, p: &Place, write: bool) -> PointerValue<'ctx> {
        // Evaluate indexes first. They might read the same place.
        let mut idx_vals = Vec::new();
        for proj in &p.projs {
            match proj {
                Proj::Index(e) => idx_vals.push(Some(self.expr_to(fs, e, &check::types::INT))),
                Proj::PoolSlot(e) => idx_vals.push(Some(self.expr(fs, e))),
                Proj::Field(_) => idx_vals.push(None),
            }
        }
        let mut ptr = fs.slots[p.root];
        if fs.by_ref[p.root] {
            ptr = self.load(self.ptr_t().into(), ptr).into_pointer_value();
        }
        let mut ty = fs.tys[p.root].clone();
        let span = Span::default();
        for (proj, iv) in p.projs.iter().zip(idx_vals) {
            match proj {
                Proj::Field(i) => {
                    let lt = self.llty(&ty);
                    ptr = self.b.build_struct_gep(lt, ptr, *i as u32, "").unwrap();
                    ty = self.prog.fields(&ty).unwrap()[*i].1.clone();
                }
                Proj::Index(e) => {
                    if write && matches!(ty, Ty::Array(_)) {
                        self.make_unique(ptr);
                    }
                    ptr = self.elem_ptr(fs, ptr, iv.unwrap().into_int_value(), &ty, e.span);
                    ty = ty.array_element().unwrap().clone();
                }
                Proj::PoolSlot(e) => {
                    let (np, nt) = self.pool_slot(fs, ptr, &ty, iv.unwrap(), write, e.span);
                    ptr = np;
                    ty = nt;
                }
            }
        }
        let _ = span;
        ptr
    }

    /// Gives the array at `slot` its own buffer before a change. Only calls
    /// the runtime when another owner shares the buffer.
    fn make_unique(&mut self, slot: PointerValue<'ctx>) {
        let arr = self.load(self.ptr_t().into(), slot).into_pointer_value();
        let rc = self.load(self.i64_t().into(), arr).into_int_value();
        let shared = self.b.build_int_compare(IntPredicate::NE, rc, self.ci(1), "").unwrap();
        let f = self.cur_fn();
        let (copy, done) = (self.ctx.append_basic_block(f, "cow"), self.ctx.append_basic_block(f, "unique"));
        self.b.build_conditional_branch(shared, copy, done).unwrap();
        self.b.position_at_end(copy);
        self.call_rt("gale_array_unique", &[slot.into()]);
        self.b.build_unconditional_branch(done).unwrap();
        self.b.position_at_end(done);
    }

    /// The address of an element, after a bounds check.
    fn elem_ptr(
        &mut self,
        fs: &FnState<'ctx>,
        slot: PointerValue<'ctx>,
        idx: IntValue<'ctx>,
        ty: &Ty,
        span: Span,
    ) -> PointerValue<'ctx> {
        let (data, len) = self.array_parts(slot, ty);
        let bad = self.b.build_int_compare(IntPredicate::UGE, idx, len, "").unwrap();
        let f = self.cur_fn();
        let (fail, ok) = (self.ctx.append_basic_block(f, "oob"), self.ctx.append_basic_block(f, "inb"));
        self.b.build_conditional_branch(bad, fail, ok).unwrap();
        self.b.position_at_end(fail);
        let l = self.loc(fs, span);
        self.call_rt("gale_index_fail", &[idx.into(), len.into(), l.into()]);
        self.b.build_unreachable().unwrap();
        self.b.position_at_end(ok);
        let el = self.llty(ty.array_element().unwrap());
        unsafe { self.b.build_in_bounds_gep(el, data, &[idx], "").unwrap() }
    }

    /// `pool[handle]`: the address of the item, after the checks.
    fn pool_slot(
        &mut self,
        fs: &FnState<'ctx>,
        pool: PointerValue<'ctx>,
        pool_t: &Ty,
        handle: BasicValueEnum<'ctx>,
        write: bool,
        span: Span,
    ) -> (PointerValue<'ctx>, Ty) {
        let fields = self.prog.fields(pool_t).unwrap();
        let si = fields.iter().position(|f| f.0 == "slots").unwrap();
        let slots_t = fields[si].1.clone();
        let Ty::Array(slot_t) = slots_t else { unreachable!() };
        let lt = self.llty(pool_t);
        let slots_p = self.b.build_struct_gep(lt, pool, si as u32, "").unwrap();
        if write {
            self.make_unique(slots_p);
        }
        let h = handle.into_struct_value();
        let ht = self.prog.fields(&Ty::Adt(self.prog.known.handle.unwrap(), vec![Ty::Int(IntTy::I64)])).unwrap();
        let hi = ht.iter().position(|f| f.0 == "index").unwrap();
        let hg = ht.iter().position(|f| f.0 == "generation").unwrap();
        let idx = self.b.build_extract_value(h, hi as u32, "").unwrap().into_int_value();
        let gen_ = self.b.build_extract_value(h, hg as u32, "").unwrap().into_int_value();
        let slot = self.elem_ptr(fs, slots_p, idx, &fields[si].1, span);
        let sf = self.prog.fields(&slot_t).unwrap();
        let gi = sf.iter().position(|f| f.0 == "generation").unwrap();
        let vi = sf.iter().position(|f| f.0 == "value").unwrap();
        let slt = self.llty(&slot_t);
        let gp = self.b.build_struct_gep(slt, slot, gi as u32, "").unwrap();
        let g = self.load(self.i64_t().into(), gp).into_int_value();
        let stale = self.b.build_int_compare(IntPredicate::NE, g, gen_, "").unwrap();
        self.panic_if(fs, stale, "the handle refers to an item that was removed from the pool", span);
        let value_t = sf[vi].1.clone();
        let vp = self.b.build_struct_gep(slt, slot, vi as u32, "").unwrap();
        let item_t = self.prog.without_null(&value_t);
        let null_idx = self.prog.variants(&value_t).unwrap().iter().position(|v| *v == Ty::Null).unwrap();
        let tag = self.union_tag(vp, &value_t);
        let empty = self.b.build_int_compare(IntPredicate::EQ, tag, self.ci32(null_idx as i64), "").unwrap();
        self.panic_if(fs, empty, "the handle refers to an item that was removed from the pool", span);
        let vlt = self.llty(&value_t);
        let payload = self.b.build_struct_gep(vlt, vp, 1, "").unwrap();
        (payload, item_t)
    }

    fn gen_assign(&mut self, fs: &mut FnState<'ctx>, place: &Place, op: Option<BinOp>, value: &Expr, span: Span) {
        let t = self.conc(fs, &place.ty);
        if t == Ty::Str
            && let Some(x) = place.append_rhs(op, value)
            && self.conc(fs, &x.ty) == Ty::Str
        {
            let v = self.expr_to(fs, x, &t);
            let ptr = self.place_ptr(fs, place, true);
            self.call_rt("gale_str_append", &[ptr.into(), v]);
            self.emit_drop(v, &t);
            return;
        }
        let v = self.expr_to(fs, value, &t);
        let ptr = self.place_ptr(fs, place, true);
        let lt = self.llty(&t);
        let old = self.load(lt, ptr);
        let new = match op {
            None => v,
            Some(BinOp::Add) if t == Ty::Str => {
                let s = self.call_rt("gale_str_concat", &[old, v]).unwrap();
                self.emit_drop(v, &t);
                s
            }
            Some(op) => self.arith(fs, op, old, v, &t, span),
        };
        self.store(ptr, new);
        self.emit_drop(old, &t);
    }

    // ---------- Operators ----------

    fn checked(
        &mut self,
        fs: &FnState<'ctx>,
        name: &str,
        a: IntValue<'ctx>,
        b: IntValue<'ctx>,
        span: Span,
    ) -> IntValue<'ctx> {
        let intr = Intrinsic::find(&format!("llvm.{name}.with.overflow")).unwrap();
        let f = intr.get_declaration(&self.module, &[a.get_type().into()]).unwrap();
        let r = self
            .b
            .build_call(f, &[a.into(), b.into()], "")
            .unwrap()
            .try_as_basic_value()
            .basic()
            .unwrap()
            .into_struct_value();
        let v = self.b.build_extract_value(r, 0, "").unwrap().into_int_value();
        let o = self.b.build_extract_value(r, 1, "").unwrap().into_int_value();
        self.panic_if(fs, o, "integer overflow", span);
        v
    }

    fn arith(
        &mut self,
        fs: &FnState<'ctx>,
        op: BinOp,
        a: BasicValueEnum<'ctx>,
        b: BasicValueEnum<'ctx>,
        t: &Ty,
        span: Span,
    ) -> BasicValueEnum<'ctx> {
        match t {
            Ty::Float(_) => {
                let (x, y) = (a.into_float_value(), b.into_float_value());
                match op {
                    BinOp::Add => self.b.build_float_add(x, y, "").unwrap().into(),
                    BinOp::Sub => self.b.build_float_sub(x, y, "").unwrap().into(),
                    BinOp::Mul => self.b.build_float_mul(x, y, "").unwrap().into(),
                    BinOp::Div => self.b.build_float_div(x, y, "").unwrap().into(),
                    BinOp::Rem => self.b.build_float_rem(x, y, "").unwrap().into(),
                    _ => unreachable!(),
                }
            }
            Ty::Int(k) => {
                let (x, y) = (a.into_int_value(), b.into_int_value());
                let s = k.signed();
                match op {
                    BinOp::Add => self.checked(fs, if s { "sadd" } else { "uadd" }, x, y, span).into(),
                    BinOp::Sub => self.checked(fs, if s { "ssub" } else { "usub" }, x, y, span).into(),
                    BinOp::Mul => self.checked(fs, if s { "smul" } else { "umul" }, x, y, span).into(),
                    BinOp::Div | BinOp::Rem => {
                        let zero =
                            self.b.build_int_compare(IntPredicate::EQ, y, y.get_type().const_zero(), "").unwrap();
                        self.panic_if(fs, zero, "division by zero", span);
                        if s {
                            let min = y.get_type().const_int(1u64 << (k.bits() - 1), false);
                            let is_min = self.b.build_int_compare(IntPredicate::EQ, x, min, "").unwrap();
                            let neg1 = self
                                .b
                                .build_int_compare(IntPredicate::EQ, y, y.get_type().const_all_ones(), "")
                                .unwrap();
                            let both = self.b.build_and(is_min, neg1, "").unwrap();
                            self.panic_if(fs, both, "integer overflow", span);
                        }
                        match (op, s) {
                            (BinOp::Div, true) => self.b.build_int_signed_div(x, y, "").unwrap().into(),
                            (BinOp::Div, false) => self.b.build_int_unsigned_div(x, y, "").unwrap().into(),
                            (_, true) => self.b.build_int_signed_rem(x, y, "").unwrap().into(),
                            (_, false) => self.b.build_int_unsigned_rem(x, y, "").unwrap().into(),
                        }
                    }
                    BinOp::BitAnd => self.b.build_and(x, y, "").unwrap().into(),
                    BinOp::BitOr => self.b.build_or(x, y, "").unwrap().into(),
                    _ => unreachable!(),
                }
            }
            _ => unreachable!("arithmetic on {t:?}"),
        }
    }

    fn gen_binary(
        &mut self,
        fs: &mut FnState<'ctx>,
        op: BinOp,
        a: &Expr,
        b: &Expr,
        span: Span,
    ) -> BasicValueEnum<'ctx> {
        if matches!(op, BinOp::And | BinOp::Or) {
            let x = self.expr(fs, a).into_int_value();
            let result = self.alloca(self.i1_t().into());
            self.store(result, x.into());
            let f = self.cur_fn();
            let (rhs, end) = (self.ctx.append_basic_block(f, "rhs"), self.ctx.append_basic_block(f, "end"));
            if op == BinOp::And {
                self.b.build_conditional_branch(x, rhs, end).unwrap();
            } else {
                self.b.build_conditional_branch(x, end, rhs).unwrap();
            }
            self.b.position_at_end(rhs);
            let y = self.expr(fs, b);
            self.store(result, y);
            self.b.build_unconditional_branch(end).unwrap();
            self.b.position_at_end(end);
            return self.load(self.i1_t().into(), result);
        }
        let t = self.conc(fs, &a.ty);
        let x = self.expr(fs, a);
        let y = self.expr(fs, b);
        match op {
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let r = self.compare(op, x, y, &t);
                self.emit_drop(x, &t);
                self.emit_drop(y, &t);
                r.into()
            }
            BinOp::Add if t == Ty::Str => {
                let s = self.call_rt("gale_str_concat", &[x, y]).unwrap();
                self.emit_drop(x, &t);
                self.emit_drop(y, &t);
                s
            }
            _ => self.arith(fs, op, x, y, &t, span),
        }
    }

    fn compare(&mut self, op: BinOp, x: BasicValueEnum<'ctx>, y: BasicValueEnum<'ctx>, t: &Ty) -> IntValue<'ctx> {
        match t {
            Ty::Int(k) => {
                let s = k.signed();
                let p = match op {
                    BinOp::Eq => IntPredicate::EQ,
                    BinOp::Ne => IntPredicate::NE,
                    BinOp::Lt => {
                        if s {
                            IntPredicate::SLT
                        } else {
                            IntPredicate::ULT
                        }
                    }
                    BinOp::Le => {
                        if s {
                            IntPredicate::SLE
                        } else {
                            IntPredicate::ULE
                        }
                    }
                    BinOp::Gt => {
                        if s {
                            IntPredicate::SGT
                        } else {
                            IntPredicate::UGT
                        }
                    }
                    _ => {
                        if s {
                            IntPredicate::SGE
                        } else {
                            IntPredicate::UGE
                        }
                    }
                };
                self.b.build_int_compare(p, x.into_int_value(), y.into_int_value(), "").unwrap()
            }
            Ty::Bool => {
                let p = if op == BinOp::Eq { IntPredicate::EQ } else { IntPredicate::NE };
                self.b.build_int_compare(p, x.into_int_value(), y.into_int_value(), "").unwrap()
            }
            Ty::Float(_) => {
                let p = match op {
                    BinOp::Eq => FloatPredicate::OEQ,
                    BinOp::Ne => FloatPredicate::UNE,
                    BinOp::Lt => FloatPredicate::OLT,
                    BinOp::Le => FloatPredicate::OLE,
                    BinOp::Gt => FloatPredicate::OGT,
                    _ => FloatPredicate::OGE,
                };
                self.b.build_float_compare(p, x.into_float_value(), y.into_float_value(), "").unwrap()
            }
            Ty::Str if !matches!(op, BinOp::Eq | BinOp::Ne) => {
                let c = self.call_rt("gale_str_cmp", &[x, y]).unwrap().into_int_value();
                let p = match op {
                    BinOp::Lt => IntPredicate::SLT,
                    BinOp::Le => IntPredicate::SLE,
                    BinOp::Gt => IntPredicate::SGT,
                    _ => IntPredicate::SGE,
                };
                self.b.build_int_compare(p, c, self.ci(0), "").unwrap()
            }
            _ => {
                let (pa, pb) = (self.alloca(x.get_type()), self.alloca(y.get_type()));
                self.store(pa, x);
                self.store(pb, y);
                let f = self.eq_fn(t);
                let r = self
                    .b
                    .build_call(f, &[pa.into(), pb.into()], "")
                    .unwrap()
                    .try_as_basic_value()
                    .basic()
                    .unwrap()
                    .into_int_value();
                if op == BinOp::Ne { self.b.build_not(r, "").unwrap() } else { r }
            }
        }
    }

    fn gen_cast(
        &mut self,
        fs: &FnState<'ctx>,
        v: BasicValueEnum<'ctx>,
        from: &Ty,
        to: &Ty,
        span: Span,
    ) -> BasicValueEnum<'ctx> {
        let lt = self.llty(to);
        match (from, to) {
            (Ty::Int(a), Ty::Int(b)) => {
                let x = v.into_int_value();
                let wide = self.ctx.i128_type();
                let w = if a.signed() {
                    self.b.build_int_s_extend(x, wide, "").unwrap()
                } else {
                    self.b.build_int_z_extend(x, wide, "").unwrap()
                };
                let (lo, hi) = b.range();
                let lo_c = wide.const_int(lo as u64, true);
                let lo_c = if lo < 0 { lo_c } else { wide.const_int(lo as u64, false) };
                let hi_c = wide.const_int_from_string(&hi.to_string(), inkwell::types::StringRadix::Decimal).unwrap();
                let lo_c = if lo < 0 {
                    wide.const_int_from_string(&lo.to_string(), inkwell::types::StringRadix::Decimal).unwrap()
                } else {
                    lo_c
                };
                let below = self.b.build_int_compare(IntPredicate::SLT, w, lo_c, "").unwrap();
                let above = self.b.build_int_compare(IntPredicate::SGT, w, hi_c, "").unwrap();
                let bad = self.b.build_or(below, above, "").unwrap();
                let msg = format!("the value does not fit in `{}`", b.name());
                self.panic_if(fs, bad, &msg, span);
                self.b.build_int_truncate_or_bit_cast(w, lt.into_int_type(), "").unwrap().into()
            }
            (Ty::Int(a), Ty::Float(_)) => {
                if a.signed() {
                    self.b.build_signed_int_to_float(v.into_int_value(), lt.into_float_type(), "").unwrap().into()
                } else {
                    self.b.build_unsigned_int_to_float(v.into_int_value(), lt.into_float_type(), "").unwrap().into()
                }
            }
            (Ty::Float(_), Ty::Int(b)) => {
                let x = self.b.build_float_ext(v.into_float_value(), self.ctx.f64_type(), "").unwrap();
                let (lo, hi) = b.range();
                let f64t = self.ctx.f64_type();
                let below =
                    self.b.build_float_compare(FloatPredicate::ULT, x, f64t.const_float(lo as f64), "").unwrap();
                let above =
                    self.b.build_float_compare(FloatPredicate::UGE, x, f64t.const_float(hi as f64 + 1.0), "").unwrap();
                let bad = self.b.build_or(below, above, "").unwrap();
                let msg = format!("the number is outside the range of `{}`", b.name());
                self.panic_if(fs, bad, &msg, span);
                if b.signed() {
                    self.b.build_float_to_signed_int(x, lt.into_int_type(), "").unwrap().into()
                } else {
                    self.b.build_float_to_unsigned_int(x, lt.into_int_type(), "").unwrap().into()
                }
            }
            (Ty::Float(FloatTy::F32), Ty::Float(FloatTy::F64)) => {
                self.b.build_float_ext(v.into_float_value(), lt.into_float_type(), "").unwrap().into()
            }
            (Ty::Float(FloatTy::F64), Ty::Float(FloatTy::F32)) => {
                self.b.build_float_trunc(v.into_float_value(), lt.into_float_type(), "").unwrap().into()
            }
            _ => v,
        }
    }

    // ---------- Match ----------

    fn gen_match(
        &mut self,
        fs: &mut FnState<'ctx>,
        v: BasicValueEnum<'ctx>,
        st: &Ty,
        arms: &[Arm],
        t: &Ty,
        span: Span,
    ) -> BasicValueEnum<'ctx> {
        self.push_scope(fs);
        let slot = self.temp(fs, st, v);
        let result = if self.is_unit(t) { None } else { Some(self.alloca(self.llty(t))) };
        let f = self.cur_fn();
        let end = self.ctx.append_basic_block(f, "end");
        for arm in arms {
            let next = self.ctx.append_basic_block(f, "next");
            self.pat_branch(&arm.pat, slot, st, next);
            self.push_scope(fs);
            self.pat_bind(fs, &arm.pat, slot, st);
            let body_v = self.expr_to(fs, &arm.body, t);
            if let Some(r) = result
                && !self.terminated()
            {
                self.store(r, body_v);
            }
            self.pop_scope(fs);
            if !self.terminated() {
                self.b.build_unconditional_branch(end).unwrap();
            }
            self.b.position_at_end(next);
        }
        self.panic(fs, "no case of the match applies", span);
        self.b.build_unconditional_branch(end).unwrap();
        self.b.position_at_end(end);
        self.pop_scope(fs);
        match result {
            Some(r) => self.load(self.llty(t), r),
            None => self.llty(t).const_zero(),
        }
    }

    /// Emits the tests of a pattern. Jumps to `fail` if the value does not match.
    fn pat_branch(&mut self, p: &Pat, at: PointerValue<'ctx>, t: &Ty, fail: BasicBlock<'ctx>) {
        let f = self.cur_fn();
        let test = |g: &mut Self, ok: IntValue<'ctx>| {
            let cont = g.ctx.append_basic_block(f, "match");
            g.b.build_conditional_branch(ok, cont, fail).unwrap();
            g.b.position_at_end(cont);
        };
        match p {
            Pat::Wild | Pat::Bind(_) => {}
            Pat::Int(n) => {
                let lt = self.llty(t);
                let v = self.load(lt, at).into_int_value();
                let c = lt.into_int_type().const_int(*n as u64, true);
                let ok = self.b.build_int_compare(IntPredicate::EQ, v, c, "").unwrap();
                test(self, ok);
            }
            Pat::Float(x) => {
                let lt = self.llty(t);
                let v = self.load(lt, at).into_float_value();
                let ok = self
                    .b
                    .build_float_compare(FloatPredicate::OEQ, v, lt.into_float_type().const_float(*x), "")
                    .unwrap();
                test(self, ok);
            }
            Pat::Bool(b) => {
                let v = self.load(self.i1_t().into(), at).into_int_value();
                let ok =
                    self.b.build_int_compare(IntPredicate::EQ, v, self.i1_t().const_int(*b as u64, false), "").unwrap();
                test(self, ok);
            }
            Pat::Str(s) => {
                let v = self.load(self.ptr_t().into(), at);
                let c = self.str_const(s);
                let ok = self.call_rt("gale_str_eq", &[v, c.into()]).unwrap().into_int_value();
                test(self, ok);
            }
            Pat::Variant(i, inner) => {
                let tag = self.union_tag(at, t);
                let ok = self.b.build_int_compare(IntPredicate::EQ, tag, self.ci32(*i as i64), "").unwrap();
                test(self, ok);
                let vt = self.prog.variants(t).unwrap()[*i].clone();
                let lt = self.llty(t);
                let payload = if lt.into_struct_type().count_fields() > 1 {
                    self.b.build_struct_gep(lt, at, 1, "").unwrap()
                } else {
                    at
                };
                self.pat_branch(inner, payload, &vt, fail);
            }
            Pat::Struct(fields) => {
                let ftys = self.prog.fields(t).unwrap();
                let lt = self.llty(t);
                for (i, fp) in fields {
                    let p = self.b.build_struct_gep(lt, at, *i as u32, "").unwrap();
                    self.pat_branch(fp, p, &ftys[*i].1.clone(), fail);
                }
            }
        }
    }

    fn pat_bind(&mut self, fs: &mut FnState<'ctx>, p: &Pat, at: PointerValue<'ctx>, t: &Ty) {
        match p {
            Pat::Bind(l) => {
                let lt = self.llty(t);
                let v = self.load(lt, at);
                self.emit_copy(v, t);
                self.store(fs.slots[*l], v);
                fs.scopes.last_mut().unwrap().push(*l);
            }
            Pat::Variant(i, inner) => {
                let vt = self.prog.variants(t).unwrap()[*i].clone();
                let lt = self.llty(t);
                let payload = if lt.into_struct_type().count_fields() > 1 {
                    self.b.build_struct_gep(lt, at, 1, "").unwrap()
                } else {
                    at
                };
                self.pat_bind(fs, inner, payload, &vt);
            }
            Pat::Struct(fields) => {
                let ftys = self.prog.fields(t).unwrap();
                let lt = self.llty(t);
                for (i, fp) in fields {
                    let p = self.b.build_struct_gep(lt, at, *i as u32, "").unwrap();
                    self.pat_bind(fs, fp, p, &ftys[*i].1.clone());
                }
            }
            _ => {}
        }
    }

    // ---------- Closures ----------

    fn closure(&mut self, f: FunctionValue<'ctx>, env: PointerValue<'ctx>) -> BasicValueEnum<'ctx> {
        let t = self.ctx.struct_type(&[self.ptr_t().into(), self.ptr_t().into()], false);
        let s = t.get_undef();
        let s = self.b.build_insert_value(s, f.as_global_value().as_pointer_value(), 0, "").unwrap();
        let s = self.b.build_insert_value(s, env, 1, "").unwrap();
        s.as_basic_value_enum()
    }

    /// The LLVM type of a call through a function value: the environment first.
    fn closure_fn_type(&mut self, t: &Ty) -> inkwell::types::FunctionType<'ctx> {
        let Ty::Fn(ft) = t else { unreachable!() };
        let mut params: Vec<BasicMetadataTypeEnum> = vec![self.ptr_t().into()];
        for (m, pt) in &ft.params {
            params.push(if *m == ParamMode::Inout { self.ptr_t().into() } else { self.llty(pt).into() });
        }
        let ret = self.ret_ty(&ft.ret, None);
        self.fn_type(ret, &params)
    }

    /// A function with the closure calling convention that calls a named function.
    fn fn_wrapper(&mut self, id: FnId, targs: Vec<Ty>) -> FunctionValue<'ctx> {
        if let Some(f) = self.fn_wrappers.get(&(id, targs.clone())) {
            return *f;
        }
        let target = self.instance(id, &targs);
        let s = self.fn_subst(id, &targs);
        let def = &self.prog.fns[id];
        let fty_gale =
            check::types::fn_ty(def.params.iter().map(|p| (p.mode, p.ty.subst(&s))).collect(), def.ret.subst(&s));
        let fty = self.closure_fn_type(&fty_gale);
        let w = self.module.add_function(&format!("{}.value", self.prog.fn_display(id)), fty, Some(Linkage::Private));
        self.fn_wrappers.insert((id, targs), w);
        let saved = self.b.get_insert_block();
        let entry = self.ctx.append_basic_block(w, "entry");
        self.b.position_at_end(entry);
        let args: Vec<BasicMetadataValueEnum> =
            (1..w.count_params()).map(|i| w.get_nth_param(i).unwrap().into()).collect();
        let call = self.b.build_call(target, &args, "").unwrap();
        let r = call.try_as_basic_value().basic();
        if target.get_linkage() == Linkage::External || def.kind == FnKind::ExternC {
            self.native_attributes(id, |loc, attr| call.add_attribute(loc, attr));
            for (i, param) in def.params.iter().enumerate() {
                if param.mode == ParamMode::Value {
                    self.emit_drop(w.get_nth_param(i as u32 + 1).unwrap(), &param.ty.subst(&s));
                }
            }
        }
        match r {
            Some(v) => self.b.build_return(Some(&v)).unwrap(),
            None => self.b.build_return(None).unwrap(),
        };
        if let Some(bb) = saved {
            self.b.position_at_end(bb);
        }
        w
    }

    fn env_type(&mut self, caps: &[(LocalId, Expr)], s: &Subst) -> BasicTypeEnum<'ctx> {
        let mut fields: Vec<BasicTypeEnum> = vec![self.i64_t().into(), self.ptr_t().into()];
        for (_, e) in caps {
            let t = e.ty.subst(s);
            fields.push(self.llty(&t));
        }
        self.ctx.struct_type(&fields, false).into()
    }

    fn gen_lambda(&mut self, fs: &mut FnState<'ctx>, id: LambdaId) -> BasicValueEnum<'ctx> {
        let def = &self.prog.lambdas[id];
        let mut key_subst: Vec<(usize, Ty)> = fs.subst.iter().map(|(k, v)| (*k, v.clone())).collect();
        key_subst.sort();
        let key = (id, key_subst);
        let t = def.ty.subst(&fs.subst);
        let (func, drop_fn) = match self.lambdas.get(&key) {
            Some(x) => *x,
            None => {
                let fty = self.closure_fn_type(&t);
                let func = self.module.add_function("lambda", fty, Some(Linkage::Private));
                let drop_fn = if def.captures.is_empty() { None } else { Some(self.env_drop_fn(id, &fs.subst)) };
                self.lambdas.insert(key, (func, drop_fn));
                self.lambda_queue.push_back((id, fs.subst.clone(), func, fs.file));
                (func, drop_fn)
            }
        };
        if def.captures.is_empty() {
            return self.closure(func, self.null());
        }
        let env_t = self.env_type(&def.captures, &fs.subst);
        let size = self.size_of(env_t);
        let env = self
            .call_rt(
                "gale_obj_new",
                &[self.ci(size as i64).into(), drop_fn.unwrap().as_global_value().as_pointer_value().into()],
            )
            .unwrap()
            .into_pointer_value();
        let caps = def.captures.clone();
        for (i, (_, e)) in caps.iter().enumerate() {
            let v = self.expr(fs, e);
            let p = self.b.build_struct_gep(env_t, env, i as u32 + 2, "").unwrap();
            self.store(p, v);
        }
        self.closure(func, env)
    }

    /// Releases the captured values in a closure's environment.
    fn env_drop_fn(&mut self, id: LambdaId, s: &Subst) -> FunctionValue<'ctx> {
        let def = &self.prog.lambdas[id];
        let caps = def.captures.clone();
        let env_t = self.env_type(&caps, s);
        let fty = self.ctx.void_type().fn_type(&[self.ptr_t().into()], false);
        let f = self.module.add_function("lambda.drop", fty, Some(Linkage::Private));
        let saved = self.b.get_insert_block();
        let entry = self.ctx.append_basic_block(f, "entry");
        self.b.position_at_end(entry);
        let env = f.get_nth_param(0).unwrap().into_pointer_value();
        for (i, (_, e)) in caps.iter().enumerate() {
            let t = e.ty.subst(s);
            if self.needs_rc(&t) {
                let p = self.b.build_struct_gep(env_t, env, i as u32 + 2, "").unwrap();
                let v = self.load(self.llty(&t), p);
                self.emit_drop(v, &t);
            }
        }
        self.b.build_return(None).unwrap();
        if let Some(bb) = saved {
            self.b.position_at_end(bb);
        }
        f
    }

    pub fn gen_lambda_body(&mut self, id: LambdaId, subst: Subst, func: FunctionValue<'ctx>, file: FileId) {
        let def = &self.prog.lambdas[id];
        let t = def.ty.subst(&subst);
        let Ty::Fn(ft) = t else { unreachable!() };
        let caps = def.captures.clone();
        self.gen_body(func, &def.body, subst, ft.ret.clone(), None, file, Some(&caps));
    }

    // ---------- Calls ----------

    fn gen_args(&mut self, fs: &mut FnState<'ctx>, args: &[Arg]) -> Vec<ArgVal<'ctx>> {
        let mut out: Vec<Option<ArgVal>> = vec![None; args.len()];
        for (i, a) in args.iter().enumerate() {
            if let Arg::Value(e) = a {
                let t = self.conc(fs, &e.ty);
                out[i] = Some(ArgVal::V(self.expr_to(fs, e, &t)));
            }
        }
        for (i, a) in args.iter().enumerate() {
            if let Arg::Inout(p) = a {
                out[i] = Some(ArgVal::P(self.place_ptr(fs, p, true)));
            }
        }
        out.into_iter().map(Option::unwrap).collect()
    }

    fn arg_types(&self, fs: &FnState<'ctx>, args: &[Arg]) -> Vec<Ty> {
        args.iter()
            .map(|a| match a {
                Arg::Value(e) => self.conc(fs, &e.ty),
                Arg::Inout(p) => self.conc(fs, &p.ty),
            })
            .collect()
    }

    fn gen_call(
        &mut self,
        fs: &mut FnState<'ctx>,
        callee: &Callee,
        args: &[Arg],
        ret: &Ty,
        span: Span,
    ) -> BasicValueEnum<'ctx> {
        let (id, targs) = match callee {
            Callee::Fn { id, targs } => {
                self.prog.specialize_call(*id, targs.iter().map(|t| self.conc(fs, t)).collect())
            }
            Callee::Interface { self_ty, name, .. } => {
                let concrete = self.conc(fs, self_ty);
                let found = self.prog.lookup_methods(&concrete, name);
                let (fid, s) = found
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| panic!("no method {name} on {}", self.prog.display(&concrete)));
                let targs =
                    self.prog.fns[fid].generics.iter().map(|g| s.get(g).cloned().unwrap_or(Ty::Error)).collect();
                (fid, targs)
            }
            Callee::Value(f) => {
                let ft = self.conc(fs, &f.ty);
                let clo = self.expr(fs, f).into_struct_value();
                let vals = self.gen_args(fs, args);
                let fp = self.b.build_extract_value(clo, 0, "").unwrap().into_pointer_value();
                let env = self.b.build_extract_value(clo, 1, "").unwrap();
                let fty = self.closure_fn_type(&ft);
                let mut call_args: Vec<BasicMetadataValueEnum> = vec![env.into()];
                call_args.extend(vals.iter().map(|v| BasicMetadataValueEnum::from(v.v())));
                let r = self.b.build_indirect_call(fty, fp, &call_args, "").unwrap().try_as_basic_value().basic();
                self.emit_drop(clo.into(), &ft);
                if *ret == Ty::Never {
                    self.b.build_unreachable().unwrap();
                    self.dead_block();
                }
                return r.unwrap_or_else(|| self.llty(ret).const_zero());
            }
        };
        if let FnKind::Intrinsic(key) = &self.prog.fns[id].kind {
            // Borrow the string in place. In particular a native parameter
            // needs no retain/release (and no dependency on those symbols).
            if key == "bytesAddress"
                && let Arg::Value(Expr { kind: ExprKind::Read(p), .. }) = &args[0]
            {
                let slot = self.place_ptr(fs, p, false);
                let string = self.load(self.ptr_t().into(), slot).into_pointer_value();
                let data = self.offset(string, STR_BYTES);
                return self.b.build_ptr_to_int(data, self.i64_t(), "bytes").unwrap().into();
            }
            // Do not materialize the closure wrapper: it takes a hidden
            // environment argument that a native callback must not receive.
            if key == "functionAddress" {
                let Arg::Value(Expr { kind: ExprKind::FnValue(Callee::Fn { id, .. }), .. }) = &args[0] else {
                    unreachable!()
                };
                let f = self.instance(*id, &[]).as_global_value().as_pointer_value();
                return self.b.build_ptr_to_int(f, self.i64_t(), "callback").unwrap().into();
            }
            let key = key.clone();
            let arg_tys = self.arg_types(fs, args);
            let vals = self.gen_args(fs, args);
            // A diverging argument has no value to reinterpret or dereference.
            if arg_tys.contains(&Ty::Never) {
                return self.llty(ret).const_zero();
            }
            return self.intrinsic(fs, &key, &targs, &vals, &arg_tys, ret, span);
        }
        let f = self.instance(id, &targs);
        let vals = self.gen_args(fs, args);
        let call_args: Vec<BasicMetadataValueEnum> = vals.iter().map(|v| v.v().into()).collect();
        let call = self.b.build_call(f, &call_args, "").unwrap();
        let r = call.try_as_basic_value().basic();
        // gen_args owns value arguments. Native functions (including
        // exports defined in this module) only borrow them for the call.
        if f.get_linkage() == Linkage::External || self.prog.fns[id].kind == FnKind::ExternC {
            self.native_attributes(id, |loc, attr| call.add_attribute(loc, attr));
            for (val, ty) in vals.iter().zip(self.arg_types(fs, args)) {
                if let ArgVal::V(value) = val {
                    self.emit_drop(*value, &ty);
                }
            }
        }
        if *ret == Ty::Never && self.prog.fns[id].throws.is_none() {
            self.b.build_unreachable().unwrap();
            self.dead_block();
        }
        r.unwrap_or_else(|| self.llty(ret).const_zero())
    }

    /// Builds `T | null` from a success flag and the value's address.
    fn nullable_from(&mut self, t: &Ty, ok: IntValue<'ctx>, out: PointerValue<'ctx>) -> BasicValueEnum<'ctx> {
        let vs = self.prog.variants(t).unwrap();
        let null_idx = vs.iter().position(|v| *v == Ty::Null).unwrap();
        let inner = self.prog.without_null(t);
        let inner_idx = vs.iter().position(|v| *v == inner);
        let result = self.alloca(self.llty(t));
        let f = self.cur_fn();
        let (yes, no, end) = (
            self.ctx.append_basic_block(f, "some"),
            self.ctx.append_basic_block(f, "none"),
            self.ctx.append_basic_block(f, "end"),
        );
        self.b.build_conditional_branch(ok, yes, no).unwrap();
        self.b.position_at_end(yes);
        let v = self.load(self.llty(&inner), out);
        let u = match inner_idx {
            Some(i) => self.make_union(t, i, Some(v)),
            // The inner type is itself a union, such as `A | B | null`.
            None => self.coerce_value(v, &inner, t),
        };
        self.store(result, u);
        self.b.build_unconditional_branch(end).unwrap();
        self.b.position_at_end(no);
        let n = self.make_union(t, null_idx, None);
        self.store(result, n);
        self.b.build_unconditional_branch(end).unwrap();
        self.b.position_at_end(end);
        self.load(self.llty(t), result)
    }

    #[allow(clippy::too_many_arguments)]
    fn intrinsic(
        &mut self,
        fs: &mut FnState<'ctx>,
        key: &str,
        targs: &[Ty],
        a: &[ArgVal<'ctx>],
        at: &[Ty],
        ret: &Ty,
        span: Span,
    ) -> BasicValueEnum<'ctx> {
        let unit = self.llty(ret).const_zero();
        let elem = |i: usize| match &at[i] {
            Ty::Array(e) => (**e).clone(),
            Ty::Adt(_, args) => args[0].clone(),
            _ => Ty::Error,
        };
        match key {
            "wrappingMul64" | "xor64" => {
                let x = a[0].v().into_int_value();
                let y = a[1].v().into_int_value();
                if key == "xor64" {
                    self.b.build_xor(x, y, "xor").unwrap().into()
                } else {
                    self.b.build_int_mul(x, y, "wrapping").unwrap().into()
                }
            }
            "sizeOf" => self.ci(self.size_of(self.llty(&targs[0])) as i64).into(),
            "alignOf" => self.ci(self.td.get_abi_alignment(&self.llty(&targs[0])) as i64).into(),
            "zeroed" => self.llty(ret).const_zero(),
            "bitCast" => self.b.build_bit_cast(a[0].v(), self.llty(ret), "bits").unwrap(),
            "pointer" => self.b.build_int_to_ptr(a[0].v().into_int_value(), self.ptr_t(), "ptr").unwrap().into(),
            "address" => self.b.build_ptr_to_int(a[0].p(), self.i64_t(), "addr").unwrap().into(),
            "addressOf" => a[0].p().into(),
            // Not inbounds: arithmetic on an integer-derived pointer is allowed
            // even when the result is not (yet) a dereferenceable address.
            "offset" => unsafe {
                self.b.build_gep(self.llty(&targs[0]), a[0].p(), &[a[1].v().into_int_value()], "offset").unwrap().into()
            },
            "load" => {
                let v = self.load(self.llty(ret), a[0].p());
                self.emit_copy(v, ret);
                v
            }
            "store" => {
                // gen_args produced an owned value. Transfer it into the slot
                // without reading or dropping potentially uninitialized data.
                self.store(a[0].p(), a[1].v());
                unit
            }
            "staticWord" => {
                let name = format!("gale.word.{}.{}", fs.file, span.start);
                let word = self.module.get_global(&name).unwrap_or_else(|| {
                    let g = self.module.add_global(self.i64_t(), None, &name);
                    g.set_initializer(&self.ci(0));
                    g.set_linkage(Linkage::Private);
                    g.set_alignment(8);
                    g
                });
                self.b.build_ptr_to_int(word.as_pointer_value(), self.i64_t(), "word").unwrap().into()
            }
            "atomicLoad" | "atomicStore" | "atomicAdd" | "atomicCAS" => {
                let p = self.b.build_int_to_ptr(a[0].v().into_int_value(), self.ptr_t(), "ptr").unwrap();
                let order = AtomicOrdering::SequentiallyConsistent;
                match key {
                    "atomicLoad" => {
                        let v = self.load(self.i64_t().into(), p);
                        let inst = v.as_instruction_value().unwrap();
                        inst.set_alignment(8).unwrap();
                        inst.set_atomic_ordering(order).unwrap();
                        v
                    }
                    "atomicStore" => {
                        let inst = self.b.build_store(p, a[1].v()).unwrap();
                        inst.set_alignment(8).unwrap();
                        inst.set_atomic_ordering(order).unwrap();
                        unit
                    }
                    "atomicAdd" => {
                        self.b.build_atomicrmw(AtomicRMWBinOp::Add, p, a[1].v().into_int_value(), order).unwrap().into()
                    }
                    _ => {
                        let pair = self.b.build_cmpxchg(p, a[1].v(), a[2].v(), order, order).unwrap();
                        self.b.build_extract_value(pair, 0, "previous").unwrap()
                    }
                }
            }
            "invoke" => {
                let p = self.b.build_int_to_ptr(a[0].v().into_int_value(), self.ptr_t(), "callback").unwrap();
                let sig = self.fn_type(None, &[self.i64_t().into()]);
                self.b.build_indirect_call(sig, p, &[a[1].v().into()], "").unwrap();
                unit
            }
            "print" | "eprint" => {
                let s = self.stringify(a[0].v(), &at[0]);
                let fd = self.ci32(if key == "eprint" { 1 } else { 0 });
                self.call_rt("gale_print", &[s, fd.into()]);
                self.emit_drop(s, &Ty::Str);
                self.emit_drop(a[0].v(), &at[0]);
                unit
            }
            "panic" => {
                let s = self.stringify(a[0].v(), &at[0]);
                let l = self.loc(fs, span);
                self.call_rt("gale_panic_str", &[s, l.into()]);
                self.b.build_unreachable().unwrap();
                self.dead_block();
                unit
            }
            "assert" => {
                let ok = a[0].v().into_int_value();
                let bad = self.b.build_not(ok, "").unwrap();
                self.panic_if(fs, bad, "assertion failed", span);
                unit
            }
            "hashOf" => {
                let slot = self.alloca(a[0].v().get_type());
                self.store(slot, a[0].v());
                let f = self.hash_fn(&at[0]);
                let h = self.b.build_call(f, &[slot.into()], "").unwrap().try_as_basic_value().basic().unwrap();
                self.emit_drop(a[0].v(), &at[0]);
                h
            }
            "parseInt" | "parseFloat" => {
                let inner = if key == "parseInt" { Ty::Int(IntTy::I64) } else { Ty::Float(FloatTy::F64) };
                let out = self.alloca(self.llty(&inner));
                let name = if key == "parseInt" { "gale_parse_int" } else { "gale_parse_float" };
                let ok = self.call_rt(name, &[a[0].v(), out.into()]).unwrap().into_int_value();
                self.emit_drop(a[0].v(), &at[0]);
                self.nullable_from(ret, ok, out)
            }
            "readLine" => {
                let out = self.alloca(self.ptr_t().into());
                let ok = self.call_rt("gale_read_line", &[out.into()]).unwrap().into_int_value();
                self.nullable_from(ret, ok, out)
            }
            "env" => {
                let out = self.alloca(self.ptr_t().into());
                let ok = self.call_rt("gale_env", &[a[0].v(), out.into()]).unwrap().into_int_value();
                self.emit_drop(a[0].v(), &at[0]);
                self.nullable_from(ret, ok, out)
            }
            "readFile" | "writeFile" => {
                let out = self.alloca(self.ptr_t().into());
                let err_msg = self.alloca(self.ptr_t().into());
                let ok = if key == "readFile" {
                    self.call_rt("gale_read_file", &[a[0].v(), out.into(), err_msg.into()])
                } else {
                    self.call_rt("gale_write_file", &[a[0].v(), a[1].v(), err_msg.into()])
                }
                .unwrap()
                .into_int_value();
                for (v, t) in a.iter().zip(at) {
                    self.emit_drop(v.v(), t);
                }
                // The result struct: { failed, value, IoError { message } }.
                let def = self.prog.fns.iter().find(|f| f.kind == FnKind::Intrinsic(key.to_string())).unwrap();
                let err_t = def.throws.clone().unwrap();
                let rt = self.ret_ty(ret, Some(&err_t)).unwrap().into_struct_type();
                let result = self.alloca(rt.into());
                let f = self.cur_fn();
                let (yes, no, end) = (
                    self.ctx.append_basic_block(f, "ok"),
                    self.ctx.append_basic_block(f, "fail"),
                    self.ctx.append_basic_block(f, "end"),
                );
                self.b.build_conditional_branch(ok, yes, no).unwrap();
                self.b.position_at_end(yes);
                let okv =
                    if key == "readFile" { self.load(self.ptr_t().into(), out) } else { self.llty(ret).const_zero() };
                let s = rt.get_undef();
                let s = self.b.build_insert_value(s, self.i1_t().const_zero(), 0, "").unwrap();
                let s = self.b.build_insert_value(s, okv, 1, "").unwrap();
                self.store(result, s.as_basic_value_enum());
                self.b.build_unconditional_branch(end).unwrap();
                self.b.position_at_end(no);
                let msg = self.load(self.ptr_t().into(), err_msg);
                let elt = self.llty(&err_t).into_struct_type();
                let e = self.b.build_insert_value(elt.get_undef(), msg, 0, "").unwrap();
                let s = rt.get_undef();
                let s = self.b.build_insert_value(s, self.i1_t().const_int(1, false), 0, "").unwrap();
                let s = self.b.build_insert_value(s, e.as_basic_value_enum(), 2, "").unwrap();
                self.store(result, s.as_basic_value_enum());
                self.b.build_unconditional_branch(end).unwrap();
                self.b.position_at_end(end);
                self.load(rt.into(), result)
            }
            "sqrt" | "sin" | "cos" | "tan" | "exp" | "ln" | "asin" | "acos" | "atan" | "log2" | "log10" | "cbrt"
            | "hypot" | "trunc" | "floor" | "ceil" | "round" | "abs" | "pow" | "atan2" => {
                let name = match key {
                    "abs" => "fabs",
                    "ln" => "log",
                    _ => key,
                };
                let vals: Vec<BasicValueEnum> = a.iter().map(|x| x.v()).collect();
                self.call_rt(name, &vals).unwrap()
            }
            "args" => self.call_rt("gale_args", &[]).unwrap(),
            "exit" => {
                self.call_rt("gale_exit", &[a[0].v()]);
                self.b.build_unreachable().unwrap();
                self.dead_block();
                unit
            }
            "spawn" => {
                let clo = a[0].v().into_struct_value();
                let fp = self.b.build_extract_value(clo, 0, "").unwrap();
                let env = self.b.build_extract_value(clo, 1, "").unwrap();
                self.call_rt("gale_spawn", &[fp, env]);
                self.emit_drop(clo.into(), &at[0]);
                unit
            }
            // ---- Arrays. `self` is the address of the array for `inout` methods.
            "array.push" => {
                let e = elem(0);
                let p = self.call_rt("gale_array_push_slot", &[a[0].p().into()]).unwrap().into_pointer_value();
                self.store(p, a[1].v());
                let _ = e;
                unit
            }
            "array.pop" => {
                let e = elem(0);
                let out = self.alloca(self.llty(&e));
                let ok = self.call_rt("gale_array_pop", &[a[0].p().into(), out.into()]).unwrap().into_int_value();
                self.nullable_from(ret, ok, out)
            }
            "array.insert" => {
                let l = self.loc(fs, span);
                let p = self
                    .call_rt("gale_array_insert_slot", &[a[0].p().into(), a[1].v(), l.into()])
                    .unwrap()
                    .into_pointer_value();
                self.store(p, a[2].v());
                unit
            }
            "array.removeAt" => {
                let e = elem(0);
                let out = self.alloca(self.llty(&e));
                let l = self.loc(fs, span);
                self.call_rt("gale_array_remove_at", &[a[0].p().into(), a[1].v(), out.into(), l.into()]);
                self.load(self.llty(&e), out)
            }
            "array.slice" => {
                let r = self.call_rt("gale_array_slice", &[a[0].v(), a[1].v(), a[2].v()]).unwrap();
                self.emit_drop(a[0].v(), &at[0]);
                r
            }
            "array.clear" => {
                self.call_rt("gale_array_clear", &[a[0].p().into()]);
                unit
            }
            "array.ptr" => {
                let p = self.offset(a[0].v().into_pointer_value(), ARR_DATA);
                self.emit_drop(a[0].v(), &at[0]);
                p.into()
            }
            "string.ptr" | "bytesAddress" => {
                let p = self.offset(a[0].v().into_pointer_value(), STR_BYTES);
                self.emit_drop(a[0].v(), &at[0]);
                if key == "bytesAddress" {
                    self.b.build_ptr_to_int(p, self.i64_t(), "bytes").unwrap().into()
                } else {
                    p.into()
                }
            }
            k if k.starts_with("string.") => {
                let name = match k {
                    "string.slice" => "gale_str_slice",
                    "string.indexOf" => "gale_str_index_of",
                    "string.includes" => "gale_str_includes",
                    "string.startsWith" => "gale_str_starts_with",
                    "string.endsWith" => "gale_str_ends_with",
                    "string.split" => "gale_str_split",
                    "string.trim" => "gale_str_trim",
                    "string.toUppercaseAscii" => "gale_str_upper",
                    "string.toLowercaseAscii" => "gale_str_lower",
                    "string.replaceAll" => "gale_str_replace_all",
                    "string.repeat" => "gale_str_repeat",
                    "string.charAt" => "gale_str_char_at",
                    "string.byteAt" => "gale_str_byte_at",
                    "string.chars" => "gale_str_chars",
                    other => panic!("unknown intrinsic {other}"),
                };
                let mut vals: Vec<BasicValueEnum> = a.iter().map(|x| x.v()).collect();
                if matches!(k, "string.charAt" | "string.byteAt") {
                    vals.push(self.loc(fs, span).into());
                }
                let r = self.call_rt(name, &vals).unwrap();
                for (v, t) in a.iter().zip(at) {
                    self.emit_drop(v.v(), t);
                }
                r
            }
            // ---- Channels.
            "Channel.constructor" => {
                let e = targs[0].clone();
                let el = self.llty(&e);
                let (_, d) = self.elem_fns(&e);
                self.call_rt("gale_channel_new", &[self.ci(self.size_of(el) as i64).into(), d]).unwrap()
            }
            "Channel.send" => {
                let slot = self.alloca(a[1].v().get_type());
                self.store(slot, a[1].v());
                self.call_rt("gale_channel_send", &[a[0].v(), slot.into()]);
                self.emit_drop(a[0].v(), &at[0]);
                unit
            }
            "Channel.receive" => {
                let e = elem(0);
                let out = self.alloca(self.llty(&e));
                self.call_rt("gale_channel_receive", &[a[0].v(), out.into()]);
                self.emit_drop(a[0].v(), &at[0]);
                self.load(self.llty(&e), out)
            }
            "Channel.tryReceive" => {
                let e = elem(0);
                let out = self.alloca(self.llty(&e));
                let ok = self.call_rt("gale_channel_try_receive", &[a[0].v(), out.into()]).unwrap().into_int_value();
                self.emit_drop(a[0].v(), &at[0]);
                self.nullable_from(ret, ok, out)
            }
            // ---- Mutex.
            "Mutex.constructor" => {
                let e = targs[0].clone();
                let el = self.llty(&e);
                let (_, d) = self.elem_fns(&e);
                let m = self.call_rt("gale_mutex_new", &[self.ci(self.size_of(el) as i64).into(), d]).unwrap();
                let data = self.call_rt("gale_mutex_data", &[m]).unwrap().into_pointer_value();
                self.store(data, a[0].v());
                m
            }
            "Mutex.lock" => {
                let m = a[0].v();
                let clo = a[1].v().into_struct_value();
                let data = self.call_rt("gale_mutex_lock", &[m]).unwrap();
                let fp = self.b.build_extract_value(clo, 0, "").unwrap().into_pointer_value();
                let env = self.b.build_extract_value(clo, 1, "").unwrap();
                let fty = self.closure_fn_type(&at[1]);
                let r = self
                    .b
                    .build_indirect_call(fty, fp, &[env.into(), data.into()], "")
                    .unwrap()
                    .try_as_basic_value()
                    .basic();
                self.call_rt("gale_mutex_unlock", &[m]);
                self.emit_drop(clo.into(), &at[1]);
                self.emit_drop(m, &at[0]);
                r.unwrap_or(unit)
            }
            // ---- Shared.
            "Shared.of" => {
                let e = targs[0].clone();
                let el = self.llty(&e);
                let size = OBJ_DATA + self.size_of(el);
                let drop = if self.needs_rc(&e) {
                    self.shared_drop_fn(&e).as_global_value().as_pointer_value()
                } else {
                    self.null()
                };
                let obj = self.call_rt("gale_obj_new", &[self.ci(size as i64).into(), drop.into()]).unwrap();
                let data = self.offset(obj.into_pointer_value(), OBJ_DATA);
                self.store(data, a[0].v());
                obj
            }
            "Shared.get" => {
                let e = elem(0);
                let data = self.offset(a[0].v().into_pointer_value(), OBJ_DATA);
                let v = self.load(self.llty(&e), data);
                self.emit_copy(v, &e);
                self.emit_drop(a[0].v(), &at[0]);
                v
            }
            other => panic!("intrinsic `{other}` has no code generation"),
        }
    }

    fn shared_drop_fn(&mut self, t: &Ty) -> FunctionValue<'ctx> {
        let name = format!("shared.drop.{}", self.prog.display(t));
        if let Some(f) = self.module.get_function(&name) {
            return f;
        }
        let fty = self.ctx.void_type().fn_type(&[self.ptr_t().into()], false);
        let f = self.module.add_function(&name, fty, Some(Linkage::Private));
        let saved = self.b.get_insert_block();
        let entry = self.ctx.append_basic_block(f, "entry");
        self.b.position_at_end(entry);
        let obj = f.get_nth_param(0).unwrap().into_pointer_value();
        let data = self.offset(obj, OBJ_DATA);
        let d = self.drop_fn(t);
        self.b.build_call(d, &[data.into()], "").unwrap();
        self.b.build_return(None).unwrap();
        if let Some(bb) = saved {
            self.b.position_at_end(bb);
        }
        f
    }

    /// `gale_entry`, which the runtime's `main` calls.
    pub fn gen_entry(&mut self, main: FnId) {
        let fty = self.ctx.void_type().fn_type(&[], false);
        let f = self.module.add_function("gale_entry", fty, Some(Linkage::External));
        let entry = self.ctx.append_basic_block(f, "entry");
        self.b.position_at_end(entry);
        let m = self.instance(main, &[]);
        let r = self.b.build_call(m, &[], "").unwrap().try_as_basic_value().basic();
        if let Some(err_t) = self.prog.fns[main].throws.clone() {
            let r = r.unwrap().into_struct_value();
            let failed = self.b.build_extract_value(r, 0, "").unwrap().into_int_value();
            let (fail, done) = (self.ctx.append_basic_block(f, "fail"), self.ctx.append_basic_block(f, "done"));
            self.b.build_conditional_branch(failed, fail, done).unwrap();
            self.b.position_at_end(fail);
            let e = self.b.build_extract_value(r, 2, "").unwrap();
            let s = self.stringify(e, &err_t);
            let prefix = self.str_const("error: ");
            let full = self.call_rt("gale_str_concat", &[prefix.into(), s]).unwrap();
            self.call_rt("gale_print", &[full, self.ci32(1).into()]);
            self.call_rt("gale_exit", &[self.ci(1).into()]);
            self.b.build_unreachable().unwrap();
            self.b.position_at_end(done);
        }
        self.b.build_return(None).unwrap();
    }
}
