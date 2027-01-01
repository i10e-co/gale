//! The code generator's shared state: LLVM types for Gale types, the
//! runtime functions, and generated helpers that copy, free, print,
//! compare and hash values of each type.
//!
//! Memory rule: every expression produces an owned value. Reading a
//! variable copies it, which adds one to the reference count of each
//! heap buffer inside. Each owner releases its value when it goes away.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

use inkwell::AddressSpace;
use inkwell::builder::Builder;
use inkwell::context::Context;
use inkwell::module::{Linkage, Module};
use inkwell::targets::TargetData;
use inkwell::types::{BasicMetadataTypeEnum, BasicType, BasicTypeEnum, FunctionType, IntType, PointerType, StructType};
use inkwell::values::{BasicMetadataValueEnum, BasicValueEnum, FunctionValue, IntValue, PointerValue};
use inkwell::{FloatPredicate, IntPredicate};

use check::Program;
use check::program::TypeDefKind;
use check::typed::{FnId, LambdaId};
use check::types::{FloatTy, Subst, Ty};

/// Offsets inside runtime objects. They must match runtime/core.gl and runtime/values.gl.
pub const ARR_LEN: u64 = 8;
pub const ARR_DATA: u64 = 48;
pub const STR_BYTES: u64 = 16;
pub const OBJ_DATA: u64 = 16;

/// A lambda with the type arguments of the function around it.
pub type LambdaKey = (LambdaId, Vec<(usize, Ty)>);

pub struct Gen<'ctx> {
    pub ctx: &'ctx Context,
    pub module: Module<'ctx>,
    pub b: Builder<'ctx>,
    pub prog: &'ctx Program,
    pub td: TargetData,
    pub fns: HashMap<(FnId, Vec<Ty>), FunctionValue<'ctx>>,
    runtime: RefCell<HashMap<String, FunctionValue<'ctx>>>,
    pub abi_error: RefCell<Option<String>>,
    standalone: bool,
    pub fn_wrappers: HashMap<(FnId, Vec<Ty>), FunctionValue<'ctx>>,
    pub lambdas: HashMap<LambdaKey, (FunctionValue<'ctx>, Option<FunctionValue<'ctx>>)>,
    pub queue: VecDeque<(FnId, Vec<Ty>, FunctionValue<'ctx>)>,
    pub lambda_queue: VecDeque<(LambdaId, Subst, FunctionValue<'ctx>, usize)>,
    lltys: RefCell<HashMap<Ty, BasicTypeEnum<'ctx>>>,
    helpers: HashMap<(&'static str, Ty), FunctionValue<'ctx>>,
    strs: HashMap<String, PointerValue<'ctx>>,
    cstrs: HashMap<String, PointerValue<'ctx>>,
    rc_memo: RefCell<HashMap<Ty, bool>>,
}

impl<'ctx> Gen<'ctx> {
    pub fn new(ctx: &'ctx Context, prog: &'ctx Program, td: TargetData, standalone: bool) -> Self {
        Gen {
            ctx,
            standalone,
            module: ctx.create_module("gale"),
            b: ctx.create_builder(),
            prog,
            td,
            fns: HashMap::new(),
            runtime: RefCell::default(),
            abi_error: RefCell::default(),
            fn_wrappers: HashMap::new(),
            lambdas: HashMap::new(),
            queue: VecDeque::new(),
            lambda_queue: VecDeque::new(),
            lltys: RefCell::new(HashMap::new()),
            helpers: HashMap::new(),
            strs: HashMap::new(),
            cstrs: HashMap::new(),
            rc_memo: RefCell::new(HashMap::new()),
        }
    }

    // ---------- Basic types and constants ----------

    pub fn ptr_t(&self) -> PointerType<'ctx> {
        self.ctx.ptr_type(AddressSpace::default())
    }

    pub fn i64_t(&self) -> IntType<'ctx> {
        self.ctx.i64_type()
    }

    pub fn i32_t(&self) -> IntType<'ctx> {
        self.ctx.i32_type()
    }

    pub fn i1_t(&self) -> IntType<'ctx> {
        self.ctx.bool_type()
    }

    pub fn unit_t(&self) -> StructType<'ctx> {
        self.ctx.struct_type(&[], false)
    }

    pub fn unit(&self) -> BasicValueEnum<'ctx> {
        self.unit_t().const_zero().into()
    }

    pub fn ci(&self, v: i64) -> IntValue<'ctx> {
        self.i64_t().const_int(v as u64, true)
    }

    pub fn ci32(&self, v: i64) -> IntValue<'ctx> {
        self.i32_t().const_int(v as u64, true)
    }

    pub fn null(&self) -> PointerValue<'ctx> {
        self.ptr_t().const_null()
    }

    pub fn size_of(&self, t: BasicTypeEnum<'ctx>) -> u64 {
        self.td.get_abi_size(&t)
    }

    /// A pointer `offset` bytes after `p`.
    pub fn offset(&self, p: PointerValue<'ctx>, offset: u64) -> PointerValue<'ctx> {
        unsafe { self.b.build_in_bounds_gep(self.ctx.i8_type(), p, &[self.ci(offset as i64)], "off").unwrap() }
    }

    pub fn load(&self, t: BasicTypeEnum<'ctx>, p: PointerValue<'ctx>) -> BasicValueEnum<'ctx> {
        self.b.build_load(t, p, "").unwrap()
    }

    pub fn store(&self, p: PointerValue<'ctx>, v: BasicValueEnum<'ctx>) {
        self.b.build_store(p, v).unwrap();
    }

    /// An alloca in the entry block of the current function.
    pub fn alloca(&self, t: BasicTypeEnum<'ctx>) -> PointerValue<'ctx> {
        let func = self.cur_fn();
        let entry = func.get_first_basic_block().unwrap();
        let tmp = self.ctx.create_builder();
        match entry.get_first_instruction() {
            Some(i) => tmp.position_before(&i),
            None => tmp.position_at_end(entry),
        }
        tmp.build_alloca(t, "slot").unwrap()
    }

    pub fn cur_fn(&self) -> FunctionValue<'ctx> {
        self.b.get_insert_block().unwrap().get_parent().unwrap()
    }

    /// A constant string object, as the runtime lays it out. It is never freed.
    pub fn str_const(&mut self, s: &str) -> PointerValue<'ctx> {
        if let Some(p) = self.strs.get(s) {
            return *p;
        }
        let bytes = self.ctx.const_string(s.as_bytes(), true);
        let ty = self.ctx.struct_type(&[self.i64_t().into(), self.i64_t().into(), bytes.get_type().into()], false);
        let g = self.module.add_global(ty, None, "str");
        g.set_initializer(
            &self.ctx.const_struct(&[self.ci(-1).into(), self.ci(s.len() as i64).into(), bytes.into()], false),
        );
        g.set_constant(true);
        g.set_linkage(Linkage::Private);
        let p = g.as_pointer_value();
        self.strs.insert(s.to_string(), p);
        p
    }

    /// A C string constant, for messages to the runtime.
    pub fn cstr(&mut self, s: &str) -> PointerValue<'ctx> {
        if let Some(p) = self.cstrs.get(s) {
            return *p;
        }
        let bytes = self.ctx.const_string(s.as_bytes(), true);
        let g = self.module.add_global(bytes.get_type(), None, "cstr");
        g.set_initializer(&bytes);
        g.set_constant(true);
        g.set_linkage(Linkage::Private);
        let p = g.as_pointer_value();
        self.cstrs.insert(s.to_string(), p);
        p
    }

    // ---------- Runtime functions ----------

    /// Resolve a C symbol once, including when this module implements it.
    /// Bootstrap functions may spell a raw address as `int`. Keep the actual
    /// definition's type and bridge ptr/i64 at the use, not by declaring a
    /// second function (which LLVM would silently rename).
    pub fn native_symbol(&self, name: &str, ty: FunctionType<'ctx>) -> FunctionValue<'ctx> {
        let Some(f) = self.module.get_function(name) else {
            return self.module.add_function(name, ty, Some(Linkage::External));
        };
        let actual = f.get_type();
        if actual == ty {
            return f;
        }
        let adapter = self.module.add_function("gale.abi", ty, Some(Linkage::Private));
        let b = self.ctx.create_builder();
        b.position_at_end(self.ctx.append_basic_block(adapter, "entry"));
        let cast = |value: BasicValueEnum<'ctx>, to: BasicTypeEnum<'ctx>| {
            let from = value.get_type();
            if from == to {
                Some(value)
            } else if from == self.ptr_t().into() && to == self.i64_t().into() {
                Some(b.build_ptr_to_int(value.into_pointer_value(), self.i64_t(), "").unwrap().into())
            } else if from == self.i64_t().into() && to == self.ptr_t().into() {
                Some(b.build_int_to_ptr(value.into_int_value(), self.ptr_t(), "").unwrap().into())
            } else {
                None
            }
        };
        let bridge = || -> Option<()> {
            if f.count_params() != adapter.count_params() {
                return None;
            }
            let args: Vec<BasicMetadataValueEnum> = adapter
                .get_param_iter()
                .zip(f.get_param_iter())
                .map(|(arg, param)| cast(arg, param.get_type()).map(Into::into))
                .collect::<Option<_>>()?;
            let ret = b.build_call(f, &args, "").unwrap().try_as_basic_value().basic();
            match (ret, ty.get_return_type()) {
                (Some(v), Some(t)) => b.build_return(Some(&cast(v, t)?)).unwrap(),
                (None, None) => b.build_return(None).unwrap(),
                _ => return None,
            };
            Some(())
        };
        if bridge().is_none() {
            // Keep the caller well typed until the generator reports the error.
            b.build_unreachable().unwrap();
            self.abi_error
                .replace(Some(format!("incompatible native signatures for `{name}`: expected {ty}, found {actual}")));
        }
        adapter
    }

    fn rt(&self, name: &str) -> FunctionValue<'ctx> {
        if let Some(f) = self.runtime.borrow().get(name) {
            return *f;
        }
        let sig =
            RUNTIME.iter().find(|(n, _)| *n == name).unwrap_or_else(|| panic!("unknown runtime function {name}")).1;
        let mut chars = sig.chars();
        let ret = chars.next().unwrap();
        let params: Vec<BasicMetadataTypeEnum> = chars.map(|c| self.code_ty(c).into()).collect();
        let fty = match ret {
            'v' => self.ctx.void_type().fn_type(&params, false),
            c => self.code_ty(c).fn_type(&params, false),
        };
        let f = self.native_symbol(name, fty);
        self.runtime.borrow_mut().insert(name.to_owned(), f);
        f
    }

    fn code_ty(&self, c: char) -> BasicTypeEnum<'ctx> {
        match c {
            'p' => self.ptr_t().into(),
            'l' => self.i64_t().into(),
            'i' => self.i32_t().into(),
            'b' => self.i1_t().into(),
            'c' => self.ctx.i8_type().into(),
            'd' => self.ctx.f64_type().into(),
            other => panic!("bad runtime type code {other}"),
        }
    }

    pub fn call_rt(&self, name: &str, args: &[BasicValueEnum<'ctx>]) -> Option<BasicValueEnum<'ctx>> {
        // Checked arithmetic and indexing must still stop in a freestanding
        // object. Use a trap unless a panic handler was provided explicitly.
        if self.standalone && matches!(name, "gale_panic" | "gale_index_fail") {
            if self.module.get_function(name).is_some()
                || self.prog.fns.iter().any(|f| f.kind == check::program::FnKind::ExternC && f.name == name)
            {
                let params: Vec<BasicMetadataValueEnum> = args.iter().map(|a| (*a).into()).collect();
                self.b.build_call(self.rt(name), &params, "").unwrap();
            }
            let trap =
                inkwell::intrinsics::Intrinsic::find("llvm.trap").unwrap().get_declaration(&self.module, &[]).unwrap();
            self.b.build_call(trap, &[], "").unwrap();
            return None;
        }
        let f = self.rt(name);
        let args: Vec<BasicMetadataValueEnum> = args.iter().map(|a| (*a).into()).collect();
        self.b.build_call(f, &args, "").unwrap().try_as_basic_value().basic()
    }

    // ---------- Gale types in LLVM ----------

    pub fn llty(&self, t: &Ty) -> BasicTypeEnum<'ctx> {
        if let Some(l) = self.lltys.borrow().get(t) {
            return *l;
        }
        let l: BasicTypeEnum<'ctx> = match t {
            Ty::Int(k) => self.ctx.custom_width_int_type(std::num::NonZeroU32::new(k.bits()).unwrap()).unwrap().into(),
            Ty::Float(FloatTy::F64) => self.ctx.f64_type().into(),
            Ty::Float(FloatTy::F32) => self.ctx.f32_type().into(),
            Ty::Bool => self.i1_t().into(),
            Ty::Str | Ty::Array(_) | Ty::Ptr(_) => self.ptr_t().into(),
            Ty::Inline(elem, count) => self.llty(elem).array_type(*count).into(),
            Ty::Void | Ty::Never | Ty::Null | Ty::Lit(_) | Ty::Error | Ty::Param(_) => self.unit_t().into(),
            Ty::Fn(_) => self.ctx.struct_type(&[self.ptr_t().into(), self.ptr_t().into()], false).into(),
            Ty::Adt(id, _) if matches!(self.prog.types[*id].kind, TypeDefKind::Opaque) => self.ptr_t().into(),
            _ if self.prog.variants(t).is_some() => {
                let vs = self.prog.variants(t).unwrap();
                let mut size = 0;
                for v in &vs {
                    let vt = self.llty(v);
                    size = size.max(self.size_of(vt));
                }
                let words = size.div_ceil(8);
                if words == 0 {
                    self.ctx.struct_type(&[self.i32_t().into()], false).into()
                } else {
                    self.ctx
                        .struct_type(&[self.i32_t().into(), self.i64_t().array_type(words as u32).into()], false)
                        .into()
                }
            }
            _ => {
                let fields = self.prog.fields(t).unwrap_or_default();
                let ftys: Vec<BasicTypeEnum> = fields.iter().map(|(_, ft)| self.llty(ft)).collect();
                self.ctx.struct_type(&ftys, false).into()
            }
        };
        self.lltys.borrow_mut().insert(t.clone(), l);
        l
    }

    pub fn is_unit(&self, t: &Ty) -> bool {
        matches!(t, Ty::Void | Ty::Never | Ty::Null | Ty::Lit(_) | Ty::Error)
    }

    /// The return type of a Gale function in LLVM. Functions that can fail
    /// return `{ failed, value, error }`.
    pub fn ret_ty(&self, ret: &Ty, throws: Option<&Ty>) -> Option<BasicTypeEnum<'ctx>> {
        match throws {
            Some(e) => {
                let ok = self.llty(ret);
                let err = self.llty(e);
                Some(self.ctx.struct_type(&[self.i1_t().into(), ok, err], false).into())
            }
            None if matches!(ret, Ty::Void | Ty::Never) => None,
            None => Some(self.llty(ret)),
        }
    }

    pub fn fn_type(
        &self,
        ret: Option<BasicTypeEnum<'ctx>>,
        params: &[BasicMetadataTypeEnum<'ctx>],
    ) -> FunctionType<'ctx> {
        match ret {
            Some(r) => r.fn_type(params, false),
            None => self.ctx.void_type().fn_type(params, false),
        }
    }

    pub fn union_payload_words(&self, t: &Ty) -> u64 {
        let l = self.llty(t).into_struct_type();
        if l.count_fields() < 2 { 0 } else { l.get_field_type_at_index(1).map_or(0, |f| self.size_of(f) / 8) }
    }

    /// True if values of the type hold reference-counted heap data.
    pub fn needs_rc(&self, t: &Ty) -> bool {
        if let Some(v) = self.rc_memo.borrow().get(t) {
            return *v;
        }
        let v = match t {
            Ty::Str | Ty::Array(_) | Ty::Fn(_) => true,
            Ty::Adt(id, _) if matches!(self.prog.types[*id].kind, TypeDefKind::Opaque) => true,
            _ => {
                self.rc_memo.borrow_mut().insert(t.clone(), false);
                let mut parts: Vec<Ty> = self.prog.fields(t).unwrap_or_default().into_iter().map(|f| f.1).collect();
                parts.extend(self.prog.variants(t).unwrap_or_default());
                parts.iter().any(|p| self.needs_rc(p))
            }
        };
        self.rc_memo.borrow_mut().insert(t.clone(), v);
        v
    }

    // ---------- Generated helpers ----------

    /// Builds a helper function. Saves and restores the builder position,
    /// so helpers can be made in the middle of another function.
    fn helper(
        &mut self,
        kind: &'static str,
        t: &Ty,
        ret: Option<BasicTypeEnum<'ctx>>,
        params: &[BasicMetadataTypeEnum<'ctx>],
        body: impl FnOnce(&mut Self, FunctionValue<'ctx>),
    ) -> FunctionValue<'ctx> {
        if let Some(f) = self.helpers.get(&(kind, t.clone())) {
            return *f;
        }
        let fty = self.fn_type(ret, params);
        let f = self.module.add_function(&format!("{kind}.{}", self.prog.display(t)), fty, Some(Linkage::Private));
        self.helpers.insert((kind, t.clone()), f);
        let saved = self.b.get_insert_block();
        let entry = self.ctx.append_basic_block(f, "entry");
        self.b.position_at_end(entry);
        body(self, f);
        if let Some(bb) = saved {
            self.b.position_at_end(bb);
        }
        f
    }

    fn param_ptr(f: FunctionValue<'ctx>, n: u32) -> PointerValue<'ctx> {
        f.get_nth_param(n).unwrap().into_pointer_value()
    }

    /// Adds one owner to the heap data inside the value at `p`.
    pub fn copy_fn(&mut self, t: &Ty) -> FunctionValue<'ctx> {
        let t = t.clone();
        let p = self.ptr_t().into();
        self.helper("copy", &t.clone(), None, &[p], move |g, f| {
            let at = Self::param_ptr(f, 0);
            g.copy_at(at, &t);
            g.b.build_return(None).unwrap();
        })
    }

    pub fn drop_fn(&mut self, t: &Ty) -> FunctionValue<'ctx> {
        let t = t.clone();
        let p = self.ptr_t().into();
        self.helper("drop", &t.clone(), None, &[p], move |g, f| {
            let at = Self::param_ptr(f, 0);
            g.drop_at(at, &t);
            g.b.build_return(None).unwrap();
        })
    }

    /// The element helpers that an array keeps, or null if the type needs none.
    pub fn elem_fns(&mut self, t: &Ty) -> (BasicValueEnum<'ctx>, BasicValueEnum<'ctx>) {
        if !self.needs_rc(t) {
            return (self.null().into(), self.null().into());
        }
        let c = self.copy_fn(t).as_global_value().as_pointer_value();
        let d = self.drop_fn(t).as_global_value().as_pointer_value();
        (c.into(), d.into())
    }

    fn release_fn_for(&self, t: &Ty) -> &'static str {
        match t {
            Ty::Str => "gale_str_release",
            Ty::Array(_) => "gale_array_release",
            _ => "gale_obj_release",
        }
    }

    fn copy_at(&mut self, at: PointerValue<'ctx>, t: &Ty) {
        if !self.needs_rc(t) {
            return;
        }
        match t {
            Ty::Str | Ty::Array(_) | Ty::Adt(..) if self.is_handle(t) => {
                let v = self.load(self.ptr_t().into(), at);
                self.call_rt("gale_retain", &[v]);
            }
            Ty::Fn(_) => {
                let lt = self.llty(t);
                let env = self.b.build_struct_gep(lt, at, 1, "").unwrap();
                let v = self.load(self.ptr_t().into(), env);
                self.call_rt("gale_retain", &[v]);
            }
            _ => self.each_part(at, t, |g, p, pt| g.copy_at(p, pt)),
        }
    }

    fn drop_at(&mut self, at: PointerValue<'ctx>, t: &Ty) {
        if !self.needs_rc(t) {
            return;
        }
        match t {
            Ty::Str | Ty::Array(_) | Ty::Adt(..) if self.is_handle(t) => {
                let v = self.load(self.ptr_t().into(), at);
                let name = self.release_fn_for(t);
                self.call_rt(name, &[v]);
            }
            Ty::Fn(_) => {
                let lt = self.llty(t);
                let env = self.b.build_struct_gep(lt, at, 1, "").unwrap();
                let v = self.load(self.ptr_t().into(), env);
                self.call_rt("gale_obj_release", &[v]);
            }
            _ => self.each_part(at, t, |g, p, pt| g.drop_at(p, pt)),
        }
    }

    /// True for types whose value is one pointer to a counted object.
    pub fn is_handle(&self, t: &Ty) -> bool {
        match t {
            Ty::Str | Ty::Array(_) => true,
            Ty::Adt(id, _) => matches!(self.prog.types[*id].kind, TypeDefKind::Opaque),
            _ => false,
        }
    }

    /// Calls `f` on each field of a struct, or on the payload of a union's
    /// current variant.
    fn each_part(&mut self, at: PointerValue<'ctx>, t: &Ty, mut f: impl FnMut(&mut Self, PointerValue<'ctx>, &Ty)) {
        let lt = self.llty(t);
        if let Some(fields) = self.prog.fields(t) {
            for (i, (_, ft)) in fields.iter().enumerate() {
                if self.needs_rc(ft) {
                    let p = self.b.build_struct_gep(lt, at, i as u32, "").unwrap();
                    f(self, p, ft);
                }
            }
            return;
        }
        if let Some(vs) = self.prog.variants(t) {
            self.switch_variants(at, t, &vs, |g, payload, vt| {
                if g.needs_rc(vt) {
                    f(g, payload, vt)
                }
            });
        }
    }

    /// Emits a switch on a union's tag. `f` runs for each variant with the
    /// payload address. Code continues after the switch.
    pub fn switch_variants(
        &mut self,
        at: PointerValue<'ctx>,
        t: &Ty,
        vs: &[Ty],
        mut f: impl FnMut(&mut Self, PointerValue<'ctx>, &Ty),
    ) {
        let lt = self.llty(t);
        let func = self.cur_fn();
        let tag_p = self.b.build_struct_gep(lt, at, 0, "").unwrap();
        let tag = self.load(self.i32_t().into(), tag_p).into_int_value();
        let end = self.ctx.append_basic_block(func, "end");
        let mut cases = Vec::new();
        let mut blocks = Vec::new();
        for (i, _) in vs.iter().enumerate() {
            let bb = self.ctx.append_basic_block(func, "case");
            cases.push((self.ci32(i as i64), bb));
            blocks.push(bb);
        }
        let payload = if lt.into_struct_type().count_fields() > 1 {
            Some(self.b.build_struct_gep(lt, at, 1, "").unwrap())
        } else {
            None
        };
        self.b.build_switch(tag, end, &cases).unwrap();
        for (i, v) in vs.iter().enumerate() {
            self.b.position_at_end(blocks[i]);
            if let Some(p) = payload {
                f(self, p, v);
            }
            self.b.build_unconditional_branch(end).unwrap();
        }
        self.b.position_at_end(end);
    }

    /// Adds one owner to the heap data in a value.
    pub fn emit_copy(&mut self, v: BasicValueEnum<'ctx>, t: &Ty) {
        if !self.needs_rc(t) {
            return;
        }
        if self.is_handle(t) {
            self.call_rt("gale_retain", &[v]);
            return;
        }
        if let Ty::Fn(_) = t {
            let env = self.b.build_extract_value(v.into_struct_value(), 1, "").unwrap();
            self.call_rt("gale_retain", &[env]);
            return;
        }
        let p = self.alloca(v.get_type());
        self.store(p, v);
        let f = self.copy_fn(t);
        self.b.build_call(f, &[p.into()], "").unwrap();
    }

    /// Releases a value that its owner no longer needs.
    pub fn emit_drop(&mut self, v: BasicValueEnum<'ctx>, t: &Ty) {
        // String constants are immortal (rc = -1). Borrowing their bytes
        // must not introduce a dependency on the runtime's release path.
        if *t == Ty::Str && v.into_pointer_value().is_const() {
            return;
        }
        if !self.needs_rc(t) {
            return;
        }
        if self.is_handle(t) {
            let name = self.release_fn_for(t);
            self.call_rt(name, &[v]);
            return;
        }
        if let Ty::Fn(_) = t {
            let env = self.b.build_extract_value(v.into_struct_value(), 1, "").unwrap();
            self.call_rt("gale_obj_release", &[env]);
            return;
        }
        let p = self.alloca(v.get_type());
        self.store(p, v);
        let f = self.drop_fn(t);
        self.b.build_call(f, &[p.into()], "").unwrap();
    }

    // ---------- Printing ----------

    /// `fmt(value address, builder, nested)` appends the text of a value.
    /// Inside arrays and objects (`nested`), strings get quotes.
    pub fn fmt_fn(&mut self, t: &Ty) -> FunctionValue<'ctx> {
        let t = t.clone();
        let p = self.ptr_t().into();
        let i1 = self.i1_t().into();
        self.helper("fmt", &t.clone(), None, &[p, p, i1], move |g, f| {
            let at = Self::param_ptr(f, 0);
            let sb = Self::param_ptr(f, 1);
            let nested = f.get_nth_param(2).unwrap().into_int_value();
            g.fmt_at(at, sb, nested, &t);
            g.b.build_return(None).unwrap();
        })
    }

    fn sb_text(&mut self, sb: PointerValue<'ctx>, s: &str) {
        let c = self.cstr(s);
        self.call_rt("gale_sb_cstr", &[sb.into(), c.into()]);
    }

    fn fmt_at(&mut self, at: PointerValue<'ctx>, sb: PointerValue<'ctx>, nested: IntValue<'ctx>, t: &Ty) {
        let lt = self.llty(t);
        match t {
            Ty::Int(k) => {
                let v = self.load(lt, at).into_int_value();
                if k.signed() {
                    let w = self.b.build_int_s_extend_or_bit_cast(v, self.i64_t(), "").unwrap();
                    self.call_rt("gale_sb_i64", &[sb.into(), w.into()]);
                } else {
                    let w = self.b.build_int_z_extend_or_bit_cast(v, self.i64_t(), "").unwrap();
                    self.call_rt("gale_sb_u64", &[sb.into(), w.into()]);
                }
            }
            Ty::Float(_) => {
                let v = self.load(lt, at).into_float_value();
                let w = self.b.build_float_ext(v, self.ctx.f64_type(), "").unwrap();
                self.call_rt("gale_sb_f64", &[sb.into(), w.into()]);
            }
            Ty::Bool => {
                let v = self.load(lt, at).into_int_value();
                let (t_s, f_s) = (self.cstr("true"), self.cstr("false"));
                let s = self.b.build_select(v, t_s, f_s, "").unwrap();
                self.call_rt("gale_sb_cstr", &[sb.into(), s]);
            }
            Ty::Str => {
                let v = self.load(lt, at);
                let func = self.cur_fn();
                let (q, plain, end) = (
                    self.ctx.append_basic_block(func, "q"),
                    self.ctx.append_basic_block(func, "p"),
                    self.ctx.append_basic_block(func, "e"),
                );
                self.b.build_conditional_branch(nested, q, plain).unwrap();
                self.b.position_at_end(q);
                self.call_rt("gale_sb_quoted", &[sb.into(), v]);
                self.b.build_unconditional_branch(end).unwrap();
                self.b.position_at_end(plain);
                self.call_rt("gale_sb_str", &[sb.into(), v]);
                self.b.build_unconditional_branch(end).unwrap();
                self.b.position_at_end(end);
            }
            Ty::Lit(s) => {
                let quoted = format!("\"{s}\"");
                let (a, b) = (self.cstr(&quoted), self.cstr(s));
                let s = self.b.build_select(nested, a, b, "").unwrap();
                self.call_rt("gale_sb_cstr", &[sb.into(), s]);
            }
            Ty::Null => self.sb_text(sb, "null"),
            Ty::Void | Ty::Never | Ty::Error | Ty::Param(_) => self.sb_text(sb, "void"),
            Ty::Fn(_) => self.sb_text(sb, "<function>"),
            Ty::Ptr(_) => self.sb_text(sb, "<pointer>"),
            Ty::Adt(id, _) if matches!(self.prog.types[*id].kind, TypeDefKind::Opaque) => {
                let name = format!("<{}>", self.prog.types[*id].name);
                self.sb_text(sb, &name);
            }
            Ty::Array(elem) | Ty::Inline(elem, _) => {
                let (data, len) = self.array_parts(at, t);
                self.sb_text(sb, "[");
                let ef = self.fmt_fn(elem);
                let one = self.i1_t().const_int(1, false);
                self.array_loop(data, len, elem, |g, i, p| {
                    let first = g.b.build_int_compare(IntPredicate::EQ, i, g.ci(0), "").unwrap();
                    let func = g.cur_fn();
                    let (sep, body) = (g.ctx.append_basic_block(func, "sep"), g.ctx.append_basic_block(func, "body"));
                    g.b.build_conditional_branch(first, body, sep).unwrap();
                    g.b.position_at_end(sep);
                    g.sb_text(sb, ", ");
                    g.b.build_unconditional_branch(body).unwrap();
                    g.b.position_at_end(body);
                    g.b.build_call(ef, &[p.into(), sb.into(), one.into()], "").unwrap();
                });
                self.sb_text(sb, "]");
            }
            _ if self.prog.variants(t).is_some() => {
                let vs = self.prog.variants(t).unwrap();
                let lt_s = lt.into_struct_type();
                if lt_s.count_fields() < 2 {
                    // Every variant is a string literal type or null.
                    self.switch_variants_unit(at, t, &vs, sb, nested);
                    return;
                }
                self.switch_variants(at, t, &vs, |g, payload, vt| {
                    let ff = g.fmt_fn(vt);
                    g.b.build_call(ff, &[payload.into(), sb.into(), nested.into()], "").unwrap();
                });
            }
            _ => {
                let fields = self.prog.fields(t).unwrap_or_default();
                if fields.is_empty() {
                    self.sb_text(sb, "{}");
                    return;
                }
                self.sb_text(sb, "{ ");
                let one = self.i1_t().const_int(1, false);
                for (i, (name, ft)) in fields.iter().enumerate() {
                    let label = if i == 0 { format!("{name}: ") } else { format!(", {name}: ") };
                    self.sb_text(sb, &label);
                    let p = self.b.build_struct_gep(lt, at, i as u32, "").unwrap();
                    let ff = self.fmt_fn(ft);
                    self.b.build_call(ff, &[p.into(), sb.into(), one.into()], "").unwrap();
                }
                self.sb_text(sb, " }");
            }
        }
    }

    fn switch_variants_unit(
        &mut self,
        at: PointerValue<'ctx>,
        t: &Ty,
        vs: &[Ty],
        sb: PointerValue<'ctx>,
        nested: IntValue<'ctx>,
    ) {
        let lt = self.llty(t);
        let func = self.cur_fn();
        let tag_p = self.b.build_struct_gep(lt, at, 0, "").unwrap();
        let tag = self.load(self.i32_t().into(), tag_p).into_int_value();
        let end = self.ctx.append_basic_block(func, "end");
        let mut cases = Vec::new();
        let mut blocks = Vec::new();
        for i in 0..vs.len() {
            let bb = self.ctx.append_basic_block(func, "case");
            cases.push((self.ci32(i as i64), bb));
            blocks.push(bb);
        }
        self.b.build_switch(tag, end, &cases).unwrap();
        let dummy = self.null();
        for (i, v) in vs.iter().enumerate() {
            self.b.position_at_end(blocks[i]);
            self.fmt_at(dummy, sb, nested, v);
            self.b.build_unconditional_branch(end).unwrap();
        }
        self.b.position_at_end(end);
    }

    /// Given an array slot, return the first element and the length, not a
    /// pointer to the heap header. Inline arrays are already at offset zero.
    pub fn array_parts(&self, slot: PointerValue<'ctx>, ty: &Ty) -> (PointerValue<'ctx>, IntValue<'ctx>) {
        match ty {
            Ty::Inline(_, n) => (slot, self.ci(*n as i64)),
            Ty::Array(_) => {
                let arr = self.load(self.ptr_t().into(), slot).into_pointer_value();
                let len = self.load(self.i64_t().into(), self.offset(arr, ARR_LEN)).into_int_value();
                (self.offset(arr, ARR_DATA), len)
            }
            _ => unreachable!(),
        }
    }

    /// Loops over the elements of an array. `f` gets the index and the element address.
    fn array_loop(
        &mut self,
        data: PointerValue<'ctx>,
        len: IntValue<'ctx>,
        elem: &Ty,
        mut f: impl FnMut(&mut Self, IntValue<'ctx>, PointerValue<'ctx>),
    ) {
        let el = self.llty(elem);
        let i_slot = self.alloca(self.i64_t().into());
        self.store(i_slot, self.ci(0).into());
        let func = self.cur_fn();
        let (cond, body, end) = (
            self.ctx.append_basic_block(func, "cond"),
            self.ctx.append_basic_block(func, "body"),
            self.ctx.append_basic_block(func, "end"),
        );
        self.b.build_unconditional_branch(cond).unwrap();
        self.b.position_at_end(cond);
        let i = self.load(self.i64_t().into(), i_slot).into_int_value();
        let more = self.b.build_int_compare(IntPredicate::SLT, i, len, "").unwrap();
        self.b.build_conditional_branch(more, body, end).unwrap();
        self.b.position_at_end(body);
        let p = unsafe { self.b.build_in_bounds_gep(el, data, &[i], "").unwrap() };
        f(self, i, p);
        let next = self.b.build_int_add(i, self.ci(1), "").unwrap();
        self.store(i_slot, next.into());
        self.b.build_unconditional_branch(cond).unwrap();
        self.b.position_at_end(end);
    }

    // ---------- Equality and hashing ----------

    /// `eq(a address, b address) -> bool`.
    pub fn eq_fn(&mut self, t: &Ty) -> FunctionValue<'ctx> {
        let t = t.clone();
        let p = self.ptr_t().into();
        let ret = Some(self.i1_t().into());
        self.helper("eq", &t.clone(), ret, &[p, p], move |g, f| {
            let a = Self::param_ptr(f, 0);
            let b = Self::param_ptr(f, 1);
            let r = g.eq_at(a, b, &t);
            g.b.build_return(Some(&r)).unwrap();
        })
    }

    pub fn eq_at(&mut self, a: PointerValue<'ctx>, b: PointerValue<'ctx>, t: &Ty) -> IntValue<'ctx> {
        let lt = self.llty(t);
        let tru = self.i1_t().const_int(1, false);
        match t {
            Ty::Int(_) | Ty::Bool => {
                let (x, y) = (self.load(lt, a).into_int_value(), self.load(lt, b).into_int_value());
                self.b.build_int_compare(IntPredicate::EQ, x, y, "").unwrap()
            }
            Ty::Float(_) => {
                let (x, y) = (self.load(lt, a).into_float_value(), self.load(lt, b).into_float_value());
                self.b.build_float_compare(FloatPredicate::OEQ, x, y, "").unwrap()
            }
            Ty::Str => {
                let (x, y) = (self.load(lt, a), self.load(lt, b));
                self.call_rt("gale_str_eq", &[x, y]).unwrap().into_int_value()
            }
            Ty::Array(elem) | Ty::Inline(elem, _) => {
                let el = self.llty(elem);
                let (x, lx) = self.array_parts(a, t);
                let (y, ly) = self.array_parts(b, t);
                let result = self.alloca(self.i1_t().into());
                let same_len = self.b.build_int_compare(IntPredicate::EQ, lx, ly, "").unwrap();
                self.store(result, same_len.into());
                let func = self.cur_fn();
                let (check, done) =
                    (self.ctx.append_basic_block(func, "check"), self.ctx.append_basic_block(func, "done"));
                self.b.build_conditional_branch(same_len, check, done).unwrap();
                self.b.position_at_end(check);
                let ef = self.eq_fn(elem);
                self.array_loop(x, lx, elem, |g, i, p| {
                    let q = unsafe { g.b.build_in_bounds_gep(el, y, &[i], "").unwrap() };
                    let e =
                        g.b.build_call(ef, &[p.into(), q.into()], "")
                            .unwrap()
                            .try_as_basic_value()
                            .basic()
                            .unwrap()
                            .into_int_value();
                    let prev = g.load(g.i1_t().into(), result).into_int_value();
                    let both = g.b.build_and(prev, e, "").unwrap();
                    g.store(result, both.into());
                });
                self.b.build_unconditional_branch(done).unwrap();
                self.b.position_at_end(done);
                self.load(self.i1_t().into(), result).into_int_value()
            }
            _ if self.prog.variants(t).is_some() => {
                let vs = self.prog.variants(t).unwrap();
                let ta = self.b.build_struct_gep(lt, a, 0, "").unwrap();
                let tb = self.b.build_struct_gep(lt, b, 0, "").unwrap();
                let (x, y) = (
                    self.load(self.i32_t().into(), ta).into_int_value(),
                    self.load(self.i32_t().into(), tb).into_int_value(),
                );
                let same = self.b.build_int_compare(IntPredicate::EQ, x, y, "").unwrap();
                let result = self.alloca(self.i1_t().into());
                self.store(result, same.into());
                if lt.into_struct_type().count_fields() < 2 {
                    return same;
                }
                let func = self.cur_fn();
                let (check, done) =
                    (self.ctx.append_basic_block(func, "check"), self.ctx.append_basic_block(func, "done"));
                self.b.build_conditional_branch(same, check, done).unwrap();
                self.b.position_at_end(check);
                let pb = self.b.build_struct_gep(lt, b, 1, "").unwrap();
                self.switch_variants(a, t, &vs, |g, pa, vt| {
                    let r = g.eq_at(pa, pb, vt);
                    g.store(result, r.into());
                });
                self.b.build_unconditional_branch(done).unwrap();
                self.b.position_at_end(done);
                self.load(self.i1_t().into(), result).into_int_value()
            }
            _ => {
                let Some(fields) = self.prog.fields(t) else { return tru };
                let mut acc = tru;
                for (i, (_, ft)) in fields.iter().enumerate() {
                    let pa = self.b.build_struct_gep(lt, a, i as u32, "").unwrap();
                    let pb = self.b.build_struct_gep(lt, b, i as u32, "").unwrap();
                    let ef = self.eq_fn(ft);
                    let e = self
                        .b
                        .build_call(ef, &[pa.into(), pb.into()], "")
                        .unwrap()
                        .try_as_basic_value()
                        .basic()
                        .unwrap()
                        .into_int_value();
                    acc = self.b.build_and(acc, e, "").unwrap();
                }
                acc
            }
        }
    }

    /// `hash(value address) -> int`. Equal values get equal hashes.
    pub fn hash_fn(&mut self, t: &Ty) -> FunctionValue<'ctx> {
        let t = t.clone();
        let p = self.ptr_t().into();
        let ret = Some(self.i64_t().into());
        self.helper("hash", &t.clone(), ret, &[p], move |g, f| {
            let a = Self::param_ptr(f, 0);
            let h = g.hash_at(a, &t);
            let pos = g.b.build_and(h, g.ci(i64::MAX), "").unwrap();
            g.b.build_return(Some(&pos)).unwrap();
        })
    }

    fn mix(&self, h: IntValue<'ctx>, v: IntValue<'ctx>) -> IntValue<'ctx> {
        let x = self.b.build_xor(h, v, "").unwrap();
        let m = self.b.build_int_mul(x, self.ci(0x100000001b3), "").unwrap();
        let s = self.b.build_right_shift(m, self.ci(29), false, "").unwrap();
        self.b.build_xor(m, s, "").unwrap()
    }

    fn hash_at(&mut self, a: PointerValue<'ctx>, t: &Ty) -> IntValue<'ctx> {
        let lt = self.llty(t);
        let seed = self.ci(0x5bd1e995);
        match t {
            Ty::Int(k) => {
                let v = self.load(lt, a).into_int_value();
                let w = if k.signed() {
                    self.b.build_int_s_extend_or_bit_cast(v, self.i64_t(), "").unwrap()
                } else {
                    self.b.build_int_z_extend_or_bit_cast(v, self.i64_t(), "").unwrap()
                };
                self.mix(seed, w)
            }
            Ty::Bool => {
                let v = self.load(lt, a).into_int_value();
                let w = self.b.build_int_z_extend(v, self.i64_t(), "").unwrap();
                self.mix(seed, w)
            }
            Ty::Float(_) => {
                let v = self.load(lt, a).into_float_value();
                let d = self.b.build_float_ext(v, self.ctx.f64_type(), "").unwrap();
                // 0.0 and -0.0 are equal, so they need the same hash.
                let zero = self.ctx.f64_type().const_zero();
                let is_zero = self.b.build_float_compare(FloatPredicate::OEQ, d, zero, "").unwrap();
                let d = self.b.build_select(is_zero, zero, d, "").unwrap().into_float_value();
                let bits = self.b.build_bit_cast(d, self.i64_t(), "").unwrap().into_int_value();
                self.mix(seed, bits)
            }
            Ty::Str => {
                let v = self.load(lt, a);
                self.call_rt("gale_str_hash", &[v, seed.into()]).unwrap().into_int_value()
            }
            Ty::Array(elem) | Ty::Inline(elem, _) => {
                let (data, len) = self.array_parts(a, t);
                let acc = self.alloca(self.i64_t().into());
                self.store(acc, seed.into());
                let hf = self.hash_fn(elem);
                self.array_loop(data, len, elem, |g, _, p| {
                    let h =
                        g.b.build_call(hf, &[p.into()], "")
                            .unwrap()
                            .try_as_basic_value()
                            .basic()
                            .unwrap()
                            .into_int_value();
                    let prev = g.load(g.i64_t().into(), acc).into_int_value();
                    let m = g.mix(prev, h);
                    g.store(acc, m.into());
                });
                self.load(self.i64_t().into(), acc).into_int_value()
            }
            _ if self.prog.variants(t).is_some() => {
                let vs = self.prog.variants(t).unwrap();
                let tp = self.b.build_struct_gep(lt, a, 0, "").unwrap();
                let tag = self.load(self.i32_t().into(), tp).into_int_value();
                let tag64 = self.b.build_int_z_extend(tag, self.i64_t(), "").unwrap();
                let acc = self.alloca(self.i64_t().into());
                let h0 = self.mix(seed, tag64);
                self.store(acc, h0.into());
                if lt.into_struct_type().count_fields() < 2 {
                    return h0;
                }
                self.switch_variants(a, t, &vs, |g, p, vt| {
                    let hf = g.hash_fn(vt);
                    let h =
                        g.b.build_call(hf, &[p.into()], "")
                            .unwrap()
                            .try_as_basic_value()
                            .basic()
                            .unwrap()
                            .into_int_value();
                    let prev = g.load(g.i64_t().into(), acc).into_int_value();
                    let m = g.mix(prev, h);
                    g.store(acc, m.into());
                });
                self.load(self.i64_t().into(), acc).into_int_value()
            }
            _ => {
                let mut h = seed;
                if let Ty::Lit(s) = t {
                    let mut x: i64 = 0;
                    for byte in s.bytes() {
                        x = x.wrapping_mul(31).wrapping_add(byte as i64);
                    }
                    return self.mix(seed, self.ci(x));
                }
                for (i, (_, ft)) in self.prog.fields(t).unwrap_or_default().iter().enumerate() {
                    let p = self.b.build_struct_gep(lt, a, i as u32, "").unwrap();
                    let hf = self.hash_fn(ft);
                    let fh = self
                        .b
                        .build_call(hf, &[p.into()], "")
                        .unwrap()
                        .try_as_basic_value()
                        .basic()
                        .unwrap()
                        .into_int_value();
                    h = self.mix(h, fh);
                }
                h
            }
        }
    }
}

/// Runtime functions: the first letter is the return type, then one letter
/// per parameter. p = pointer, l = i64, i = i32, b = bool, c = u8,
/// d = f64, v = no value.
const RUNTIME: &[(&str, &str)] = &[
    ("gale_panic", "vpp"),
    ("gale_panic_str", "vpp"),
    ("gale_index_fail", "vllp"),
    ("gale_retain", "vp"),
    ("gale_obj_new", "plp"),
    ("gale_obj_release", "vp"),
    ("gale_str_new", "ppl"),
    ("gale_str_release", "vp"),
    ("gale_str_concat", "ppp"),
    ("gale_str_append", "vpp"),
    ("gale_str_eq", "bpp"),
    ("gale_str_cmp", "lpp"),
    ("gale_str_hash", "lpl"),
    ("gale_str_slice", "ppll"),
    ("gale_str_index_of", "lpp"),
    ("gale_str_includes", "bpp"),
    ("gale_str_starts_with", "bpp"),
    ("gale_str_ends_with", "bpp"),
    ("gale_str_trim", "pp"),
    ("gale_str_upper", "pp"),
    ("gale_str_lower", "pp"),
    ("gale_str_repeat", "ppl"),
    ("gale_str_replace_all", "pppp"),
    ("gale_str_char_at", "pplp"),
    ("gale_str_byte_at", "cplp"),
    ("gale_str_split", "ppp"),
    ("gale_str_chars", "pp"),
    ("gale_array_new", "pllpp"),
    ("gale_array_release", "vp"),
    ("gale_array_unique", "vp"),
    ("gale_array_push_slot", "pp"),
    ("gale_array_pop", "bpp"),
    ("gale_array_insert_slot", "pplp"),
    ("gale_array_remove_at", "vplpp"),
    ("gale_array_clear", "vp"),
    ("gale_array_slice", "ppll"),
    ("gale_sb_new", "p"),
    ("gale_sb_bytes", "vppl"),
    ("gale_sb_cstr", "vpp"),
    ("gale_sb_str", "vpp"),
    ("gale_sb_quoted", "vpp"),
    ("gale_sb_i64", "vpl"),
    ("gale_sb_u64", "vpl"),
    ("gale_sb_f64", "vpd"),
    ("gale_sb_finish", "pp"),
    ("gale_parse_int", "bpp"),
    ("gale_parse_float", "bpp"),
    ("gale_print", "vpi"),
    ("gale_read_line", "bp"),
    ("gale_read_file", "bppp"),
    ("gale_write_file", "bppp"),
    ("gale_args", "p"),
    ("gale_env", "bpp"),
    ("gale_exit", "vl"),
    ("gale_spawn", "vpp"),
    ("gale_mutex_new", "plp"),
    ("gale_mutex_data", "pp"),
    ("gale_mutex_lock", "pp"),
    ("gale_mutex_unlock", "vp"),
    ("gale_channel_new", "plp"),
    ("gale_channel_send", "vpp"),
    ("gale_channel_receive", "vpp"),
    ("gale_channel_try_receive", "bpp"),
    ("sqrt", "dd"),
    ("asin", "dd"),
    ("acos", "dd"),
    ("atan", "dd"),
    ("log2", "dd"),
    ("log10", "dd"),
    ("cbrt", "dd"),
    ("trunc", "dd"),
    ("hypot", "ddd"),
    ("sin", "dd"),
    ("cos", "dd"),
    ("tan", "dd"),
    ("exp", "dd"),
    ("log", "dd"),
    ("floor", "dd"),
    ("ceil", "dd"),
    ("round", "dd"),
    ("fabs", "dd"),
    ("pow", "ddd"),
    ("atan2", "ddd"),
];
