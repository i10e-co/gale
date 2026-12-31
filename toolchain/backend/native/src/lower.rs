//! Lowering: from the typed program to the intermediate form in `mir`.
//!
//! The ownership rule here differs from the LLVM code generator in one
//! way: parameters are borrowed. A caller passes its values without a
//! copy, and the callee does not release them at its end. Gale makes this
//! safe: parameters cannot change, and a caller that passes a variable
//! both by value and as `inout` in one call copies the value first.
//!
//! Expressions that only look at a value (a length, an index, a
//! comparison, a print) also borrow it. Everything that stores a value
//! takes an owned copy.

use std::collections::{HashMap, HashSet, VecDeque};

use check::Program;
use check::program::{FileId, FnKind};
use check::typed::*;
use check::types::{FloatTy, IntTy, Subst, Ty};
use syntax::ast::ParamMode;
use syntax::token::Span;

use crate::layout::*;
use crate::mir::{self, *};

/// Where a local lives.
#[derive(Debug, Clone, Copy)]
pub enum Loc {
    /// In a stack slot that the function owns.
    Slot(SlotId),
    /// In memory that someone else owns: an `inout` parameter, a borrowed
    /// aggregate parameter, or a captured aggregate.
    Ptr(V, Area),
    /// A scalar that never changes: a borrowed parameter or a capture.
    Val(V),
    Unit,
    Unset,
}

/// A value in code.
#[derive(Debug, Clone, Copy)]
pub enum Val {
    Unit,
    S(V),
    /// The address of memory that holds the value, and its area.
    M(V, Area),
}

impl Val {
    pub fn v(self) -> V {
        match self {
            Val::S(v) | Val::M(v, _) => v,
            Val::Unit => panic!("unit value has no register"),
        }
    }
}

pub struct Fb {
    pub f: Func,
    pub cur: BlockId,
    done: Vec<bool>,
    pub subst: Subst,
    locals: Vec<Loc>,
    tys: Vec<Ty>,
    scopes: Vec<Vec<(SlotId, Ty)>>,
    loops: Vec<(BlockId, BlockId, usize)>,
    ret: Ty,
    throws: Option<Ty>,
    ret_ptr: Option<V>,
    pub file: FileId,
    mutable: Vec<bool>,
    /// The slot behind each value made by `slot_addr`.
    slot_of: HashMap<V, SlotId>,
}

impl Fb {
    pub fn new(name: String, file: FileId) -> Fb {
        let mut f = Func {
            name,
            params: Vec::new(),
            ret: None,
            blocks: Vec::new(),
            slots: Vec::new(),
            vcls: Vec::new(),
            traps: Vec::new(),
            locs: Vec::new(),
            exported: false,
            inout_params: Vec::new(),
        };
        f.new_block();
        Fb {
            f,
            cur: 0,
            done: vec![false],
            subst: Subst::new(),
            locals: Vec::new(),
            tys: Vec::new(),
            scopes: vec![Vec::new()],
            loops: Vec::new(),
            ret: Ty::Void,
            throws: None,
            ret_ptr: None,
            file,
            mutable: Vec::new(),
            slot_of: HashMap::new(),
        }
    }

    pub fn param(&mut self, c: Cls) -> V {
        let v = self.f.new_value(c);
        self.f.params.push(v);
        v
    }

    /// The C ABI only defines the low bits of narrow integer arguments and
    /// results, whereas our integer SSA values are extended to a full word.
    fn extend_c_value(&mut self, value: V, ty: &Ty) -> V {
        let op = match ty {
            Ty::Bool => Conv::Zext(8),
            Ty::Int(k) if k.bits() < 64 => {
                if k.signed() {
                    Conv::Sext(k.bits() as u8)
                } else {
                    Conv::Zext(k.bits() as u8)
                }
            }
            _ => return value,
        };
        let d = self.v(Cls::I);
        self.ins(Inst::Conv { d, op, s: value });
        d
    }

    pub fn v(&mut self, c: Cls) -> V {
        self.f.new_value(c)
    }

    pub fn ins(&mut self, i: Inst) {
        if !self.done[self.cur as usize] {
            self.f.blocks[self.cur as usize].insts.push(i);
        }
    }

    pub fn iconst(&mut self, v: i64) -> V {
        let d = self.v(Cls::I);
        self.ins(Inst::Iconst { d, v });
        d
    }

    pub fn fconst(&mut self, x: f64, c: Cls) -> V {
        let d = self.v(c);
        let bits = if c == Cls::F32 { (x as f32).to_bits() as u64 } else { x.to_bits() };
        self.ins(Inst::Fconst { d, bits });
        d
    }

    pub fn bin(&mut self, op: IOp, a: V, b: V) -> V {
        let d = self.v(Cls::I);
        self.ins(Inst::Bin { d, op, a, b });
        d
    }

    pub fn cmp(&mut self, cc: Cc, a: V, b: V) -> V {
        let d = self.v(Cls::I);
        self.ins(Inst::Cmp { d, cc, a, b });
        d
    }

    pub fn load(&mut self, ty: Mem, addr: V, off: i32, area: Area) -> V {
        let d = self.v(ty.cls());
        self.ins(Inst::Load { d, ty, addr, off, area, handle: false });
        d
    }

    /// Loads an array pointer from a cell that always holds a valid array.
    pub fn load_handle(&mut self, addr: V, area: Area) -> V {
        let d = self.v(Cls::I);
        self.ins(Inst::Load { d, ty: Mem::I64, addr, off: 0, area, handle: true });
        d
    }

    pub fn store(&mut self, ty: Mem, addr: V, off: i32, v: V, area: Area) {
        self.ins(Inst::Store { ty, addr, off, v, area });
    }

    pub fn lea(&mut self, addr: V, off: i32) -> V {
        if off == 0 {
            return addr;
        }
        let d = self.v(Cls::I);
        self.ins(Inst::Lea { d, addr, index: None, scale: 1, off });
        d
    }

    pub fn slot(&mut self, size: u32, align: u32) -> SlotId {
        self.f.slots.push(Slot { size: size.max(1), align: align.max(1) });
        (self.f.slots.len() - 1) as SlotId
    }

    pub fn slot_addr(&mut self, s: SlotId) -> V {
        let d = self.v(Cls::I);
        self.ins(Inst::SlotAddr { d, slot: s });
        self.slot_of.insert(d, s);
        d
    }

    /// True if no scope owns the slot: it holds a temporary value.
    fn is_temp_slot(&self, s: SlotId) -> bool {
        !self.scopes.iter().any(|sc| sc.iter().any(|(x, _)| *x == s))
    }

    pub fn global(&mut self, sym: &str) -> V {
        let d = self.v(Cls::I);
        self.ins(Inst::Global { d, sym: sym.to_string() });
        d
    }

    pub fn call(&mut self, f: Target, args: Vec<V>, ret: Option<Cls>, effect: Effect) -> Option<V> {
        let d = ret.map(|c| self.v(c));
        let noreturn = effect.noreturn;
        self.ins(Inst::Call { d, f, args, effect, ret_bits: 64 });
        if noreturn {
            self.terminate(Term::Unreachable);
        }
        d
    }

    pub fn rt(&mut self, name: &str, args: Vec<V>, ret: Option<Cls>, effect: Effect) -> Option<V> {
        self.call(Target::Direct(name.to_string()), args, ret, effect)
    }

    /// A runtime call that returns a C `bool` or `uint8_t`.
    pub fn rt_small(&mut self, name: &str, args: Vec<V>, effect: Effect) -> V {
        let d = self.v(Cls::I);
        self.ins(Inst::Call { d: Some(d), f: Target::Direct(name.to_string()), args, effect, ret_bits: 8 });
        d
    }

    pub fn new_block(&mut self) -> BlockId {
        self.done.push(false);
        self.f.new_block()
    }

    pub fn block_param(&mut self, b: BlockId, c: Cls) -> V {
        let v = self.v(c);
        self.f.blocks[b as usize].params.push(v);
        v
    }

    pub fn terminate(&mut self, t: Term) {
        if !self.done[self.cur as usize] {
            self.f.blocks[self.cur as usize].term = t;
            self.done[self.cur as usize] = true;
        }
    }

    pub fn switch_to(&mut self, b: BlockId) {
        self.cur = b;
    }

    pub fn is_done(&self) -> bool {
        self.done[self.cur as usize]
    }

    pub fn jump(&mut self, b: BlockId, args: Vec<V>) {
        self.terminate(Term::Jump(b, args));
    }

    pub fn br(&mut self, c: V, t: BlockId, f: BlockId) {
        self.terminate(Term::Br { c, t, targs: vec![], f, fargs: vec![] });
    }

    /// Continues in a block that nothing reaches, after `return` or `break`.
    fn dead(&mut self) {
        let b = self.new_block();
        self.switch_to(b);
    }

    pub fn trap(&mut self, msg: &str, loc: String) -> u32 {
        self.f.traps.push(Trap { msg: msg.to_string(), loc });
        (self.f.traps.len() - 1) as u32
    }

    pub fn trap_if(&mut self, c: V, msg: &str, loc: String) {
        let trap = self.trap(msg, loc);
        self.ins(Inst::TrapIf { c, trap });
    }

    pub fn loc_id(&mut self, loc: String) -> u32 {
        self.f.locs.push(loc);
        (self.f.locs.len() - 1) as u32
    }

    fn conc(&self, t: &Ty) -> Ty {
        t.subst(&self.subst)
    }
}

/// A lambda and the types of its captures: one generated function each.
type LambdaKey = (LambdaId, Vec<(usize, Ty)>);

pub struct Lower<'p> {
    pub prog: &'p Program,
    pub lay: Layouts<'p>,
    pub module: Module,
    names: HashSet<String>,
    fns: HashMap<(FnId, Vec<Ty>), String>,
    fn_queue: VecDeque<(FnId, Vec<Ty>, String)>,
    lambdas: HashMap<LambdaKey, (String, Option<String>)>,
    lambda_queue: VecDeque<(LambdaId, Subst, String, FileId)>,
    wrappers: HashMap<(FnId, Vec<Ty>), String>,
    pub(crate) helpers: HashMap<(&'static str, Ty), String>,
    pub(crate) helper_queue: VecDeque<(&'static str, Ty, String)>,
    strs: HashMap<String, String>,
    cstrs: HashMap<String, String>,
    tables: usize,
}

/// The ABI shape of a function: which hidden pointer comes first, and how
/// the value comes back.
#[derive(Debug, Clone)]
pub struct Sig {
    /// A hidden first parameter: the address where the callee writes its
    /// result. Used for aggregate results and for functions that can fail.
    pub ret_ptr: bool,
    /// The register class of the returned value, if any. For a function
    /// that can fail, this is the failure flag.
    pub ret: Option<Cls>,
    /// Offset of the error in the result memory of a function that can fail.
    pub err_off: u32,
    pub res_size: u32,
}

impl<'p> Lower<'p> {
    pub fn new(prog: &'p Program) -> Self {
        Lower {
            prog,
            lay: Layouts::new(prog),
            module: Module::default(),
            names: HashSet::new(),
            fns: HashMap::new(),
            fn_queue: VecDeque::new(),
            lambdas: HashMap::new(),
            lambda_queue: VecDeque::new(),
            wrappers: HashMap::new(),
            helpers: HashMap::new(),
            helper_queue: VecDeque::new(),
            strs: HashMap::new(),
            cstrs: HashMap::new(),
            tables: 0,
        }
    }

    pub fn unique_name(&mut self, base: &str) -> String {
        let clean: String = base.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let mut name = format!("_g_{clean}");
        let mut n = 1;
        while self.names.contains(&name) {
            n += 1;
            name = format!("_g_{clean}_{n}");
        }
        self.names.insert(name.clone());
        name
    }

    /// With a runtime, the only root is the `gale_entry` shim. Otherwise
    /// reserve all externally visible symbols before lowering any body.
    pub fn run(self, main: Option<FnId>) -> Module {
        self.lower(main, None)
    }

    pub fn dev(self, main: FnId, slots: &mut Vec<(String, String)>) -> Module {
        self.lower(Some(main), Some(slots))
    }

    fn lower(mut self, main: Option<FnId>, mut dev: Option<&mut Vec<(String, String)>>) -> Module {
        // An external caller may use these entry points on multiple threads.
        self.module.threads = dev.is_some() || main.is_none() || self.uses_threads();
        for (id, f) in self.prog.fns.iter().enumerate() {
            if f.kind == FnKind::ExternC {
                self.native_symbol(id);
            }
        }
        if let Some(main) = main {
            self.entry(main);
        } else {
            for id in self.prog.native_exports() {
                let name = self.native_symbol(id);
                self.fns.insert((id, Vec::new()), name);
            }
            for id in self.prog.native_exports() {
                let name = self.instance(id, &[]);
                self.lower_fn(id, Vec::new(), name, true);
            }
        }
        loop {
            if let Some((id, targs, name)) = self.fn_queue.pop_front() {
                if let Some(slots) = dev.as_mut()
                    && Some(id) != main
                    && !self.prog.files[self.prog.fns[id].file].is_std
                {
                    slots.push((name.clone(), format!("fn:{id}:{targs:?}")));
                }
                self.lower_fn(id, targs, name, false);
                continue;
            }
            if let Some((id, subst, name, file)) = self.lambda_queue.pop_front() {
                if let Some(slots) = dev.as_mut()
                    && !self.prog.files[file].is_std
                {
                    let mut sorted: Vec<_> = subst.iter().collect();
                    sorted.sort();
                    slots.push((name.clone(), format!("lambda:{id}:{sorted:?}")));
                }
                self.lower_lambda(id, subst, name, file);
                continue;
            }
            if let Some((kind, t, name)) = self.helper_queue.pop_front() {
                self.lower_helper(kind, &t, name);
                continue;
            }
            break;
        }
        self.module
    }

    /// True if any reachable code can start a task.
    fn uses_threads(&self) -> bool {
        self.prog.fns.iter().any(|f| f.kind == FnKind::Intrinsic("spawn".into()))
            && self.prog.fns.iter().filter(|f| f.body.is_some()).any(|f| {
                let mut found = false;
                for_each_call(&f.body.as_ref().unwrap().block, &mut |c| {
                    if let Callee::Fn { id, .. } = c
                        && self.prog.fns[*id].kind == FnKind::Intrinsic("spawn".into())
                    {
                        found = true;
                    }
                });
                found
            })
            || self.prog.lambdas.iter().any(|l| {
                let mut found = false;
                for_each_call(&l.body.block, &mut |c| {
                    if let Callee::Fn { id, .. } = c
                        && self.prog.fns[*id].kind == FnKind::Intrinsic("spawn".into())
                    {
                        found = true;
                    }
                });
                found
            })
    }

    // ---------- Constants ----------

    /// A string literal: a runtime string object that is never freed.
    pub fn str_const(&mut self, s: &str) -> String {
        if let Some(n) = self.strs.get(s) {
            return n.clone();
        }
        let name = self.unique_name("str");
        let mut bytes = Vec::new();
        bytes.extend((-1i64).to_le_bytes());
        bytes.extend((s.len() as i64).to_le_bytes());
        bytes.extend(s.as_bytes());
        bytes.push(0);
        self.module.data.push((name.clone(), Data::Bytes(bytes)));
        self.strs.insert(s.to_string(), name.clone());
        name
    }

    pub fn cstr(&mut self, s: &str) -> String {
        if let Some(n) = self.cstrs.get(s) {
            return n.clone();
        }
        let name = self.unique_name("cstr");
        let mut bytes = s.as_bytes().to_vec();
        bytes.push(0);
        self.module.data.push((name.clone(), Data::Bytes(bytes)));
        self.cstrs.insert(s.to_string(), name.clone());
        name
    }

    pub fn loc(&self, fb: &Fb, span: Span) -> String {
        let (line, col) = self.prog.line_col(fb.file, span.start);
        format!("{}:{line}:{col}", self.prog.files[fb.file].path)
    }

    // ---------- Signatures ----------

    pub fn sig(&self, ret: &Ty, throws: Option<&Ty>) -> Sig {
        match throws {
            Some(e) => {
                let ok = self.lay.layout(ret);
                let el = self.lay.layout(e);
                let err_off = ok.size.div_ceil(el.align.max(1)) * el.align.max(1);
                Sig { ret_ptr: true, ret: Some(Cls::I), err_off, res_size: err_off + el.size }
            }
            None => match self.lay.shape(ret) {
                Shape::Unit => Sig { ret_ptr: false, ret: None, err_off: 0, res_size: 0 },
                Shape::Scalar(m) => Sig { ret_ptr: false, ret: Some(m.cls()), err_off: 0, res_size: 0 },
                Shape::Mem => Sig { ret_ptr: true, ret: None, err_off: 0, res_size: self.lay.layout(ret).size },
            },
        }
    }

    pub fn fn_subst(&self, id: FnId, targs: &[Ty]) -> Subst {
        self.prog.fns[id].generics.iter().copied().zip(targs.iter().cloned()).collect()
    }

    fn native_symbol(&mut self, id: FnId) -> String {
        let def = &self.prog.fns[id];
        let name = format!("_{}", def.name);
        let params = def
            .params
            .iter()
            .map(|p| match (&p.mode, &p.ty) {
                (ParamMode::Value, Ty::Int(k)) => int_mem(*k),
                (ParamMode::Value, Ty::Bool) => Mem::U8,
                (ParamMode::Value, Ty::Float(FloatTy::F32)) => Mem::F32,
                (ParamMode::Value, Ty::Float(FloatTy::F64)) => Mem::F64,
                _ => Mem::I64,
            })
            .collect();
        self.module.c_params.insert(name.clone(), params);
        self.names.insert(name.clone());
        name
    }

    /// The symbol of a Gale function with these type arguments.
    pub fn instance(&mut self, id: FnId, targs: &[Ty]) -> String {
        if let Some(n) = self.fns.get(&(id, targs.to_vec())) {
            return n.clone();
        }
        let def = &self.prog.fns[id];
        let name = if def.kind == FnKind::ExternC {
            format!("_{}", def.name)
        } else {
            let mut base = self.prog.fn_display(id);
            if !targs.is_empty() {
                let shown: Vec<String> = targs.iter().map(|t| self.prog.display(t)).collect();
                base = format!("{base}<{}>", shown.join(","));
            }
            let n = self.unique_name(&base);
            self.fn_queue.push_back((id, targs.to_vec(), n.clone()));
            n
        };
        self.fns.insert((id, targs.to_vec()), name.clone());
        name
    }

    fn entry(&mut self, main: FnId) {
        let mut fb = Fb::new("_gale_entry".into(), self.prog.fns[main].file);
        fb.f.exported = true;
        let name = self.instance(main, &[]);
        let def = &self.prog.fns[main];
        match def.throws.clone() {
            None => {
                fb.call(Target::Direct(name), vec![], None, Effect::all(vec![]));
            }
            Some(err_t) => {
                let sig = self.sig(&Ty::Void, Some(&err_t));
                let s = fb.slot(sig.res_size, 8);
                let p = fb.slot_addr(s);
                let failed =
                    fb.call(Target::Direct(name), vec![p], Some(Cls::I), Effect::all(vec![Area::Slot(s)])).unwrap();
                let (fail, ok) = (fb.new_block(), fb.new_block());
                fb.br(failed, fail, ok);
                fb.switch_to(fail);
                let ep = fb.lea(p, sig.err_off as i32);
                let ev = self.load_val(&mut fb, ep, Area::Slot(s), &err_t);
                let text = self.stringify(&mut fb, ev, &err_t);
                let prefix = self.str_const("error: ");
                let pre = fb.global(&prefix);
                let full = fb.rt("_gale_str_concat", vec![pre, text], Some(Cls::I), Effect::pure()).unwrap();
                let one = fb.iconst(1);
                fb.rt("_gale_print", vec![full, one], None, Effect::pure());
                fb.rt("_gale_exit", vec![one], None, Effect::noreturn());
                fb.switch_to(ok);
            }
        }
        fb.terminate(Term::Ret(None));
        self.module.funcs.push(fb.f);
    }

    // ---------- Function bodies ----------

    fn lower_fn(&mut self, id: FnId, targs: Vec<Ty>, name: String, exported: bool) {
        let def = &self.prog.fns[id];
        let Some(body) = &def.body else { return };
        let s = self.fn_subst(id, &targs);
        let ret = def.ret.subst(&s);
        let throws = def.throws.as_ref().map(|t| t.subst(&s));
        let mut fb = Fb::new(name, def.file);
        fb.f.exported = exported;
        fb.subst = s;
        self.body(&mut fb, body, ret, throws, None);
        self.module.funcs.push(fb.f);
    }

    fn lower_lambda(&mut self, id: LambdaId, subst: Subst, name: String, file: FileId) {
        let def = &self.prog.lambdas[id];
        let t = def.ty.subst(&subst);
        let Ty::Fn(ft) = t else { unreachable!() };
        let mut fb = Fb::new(name, file);
        fb.subst = subst;
        let caps = def.captures.clone();
        self.body(&mut fb, &def.body, ft.ret.clone(), None, Some(&caps));
    }

    /// Lowers a body. A closure gets its environment after the result
    /// pointer and before its parameters.
    fn body(&mut self, fb: &mut Fb, body: &Body, ret: Ty, throws: Option<Ty>, caps: Option<&[(LocalId, Expr)]>) {
        let sig = self.sig(&ret, throws.as_ref());
        fb.ret = ret;
        fb.throws = throws;
        fb.f.ret = sig.ret;
        if sig.ret_ptr {
            fb.ret_ptr = Some(fb.param(Cls::I));
        }
        let env = caps.map(|_| fb.param(Cls::I));
        for l in &body.locals {
            let t = l.ty.subst(&fb.subst);
            fb.tys.push(t);
            fb.locals.push(Loc::Unset);
            fb.mutable.push(l.mutable);
        }
        let mut inout_n = 0u32;
        for &l in &body.params {
            let t = fb.tys[l].clone();
            let local = &body.locals[l];
            if local.by_ref {
                let p = fb.param(Cls::I);
                let k = inout_n;
                inout_n += 1;
                fb.f.inout_params.push((fb.f.params.len() - 1) as u32);
                fb.locals[l] = Loc::Ptr(p, Area::Inout(k));
                continue;
            }
            match self.lay.shape(&t) {
                Shape::Unit => fb.locals[l] = Loc::Unit,
                Shape::Scalar(m) => {
                    let p = fb.param(m.cls());
                    let p = if fb.f.exported { fb.extend_c_value(p, &t) } else { p };
                    fb.locals[l] = Loc::Val(p);
                }
                Shape::Mem => {
                    let p = fb.param(Cls::I);
                    fb.locals[l] = Loc::Ptr(p, Area::Frozen);
                }
            }
        }
        if let (Some(caps), Some(env)) = (caps, env) {
            let mut off = OBJ_DATA as u32;
            for (inner, e) in caps {
                let t = e.ty.subst(&fb.subst);
                let lay = self.lay.layout(&t);
                off = off.div_ceil(lay.align.max(1)) * lay.align.max(1);
                fb.locals[*inner] = match self.lay.shape(&t) {
                    Shape::Unit => Loc::Unit,
                    Shape::Scalar(m) => Loc::Val(fb.load(m, env, off as i32, Area::Frozen)),
                    Shape::Mem => Loc::Ptr(fb.lea(env, off as i32), Area::Frozen),
                };
                off += lay.size;
            }
        }
        self.stmts(fb, &body.block.stmts);
        if !fb.is_done() && matches!(fb.ret, Ty::Void) {
            self.emit_return(fb, Val::Unit);
        }
        fb.terminate(Term::Unreachable);
        if caps.is_some() {
            self.module.funcs.push(std::mem::replace(&mut fb.f, Fb::new(String::new(), 0).f));
        }
    }

    /// The layout of a closure environment: offsets of each capture.
    fn env_layout(&self, caps: &[(LocalId, Expr)], s: &Subst) -> (Vec<u32>, u32) {
        let mut off = OBJ_DATA as u32;
        let mut offs = Vec::new();
        for (_, e) in caps {
            let t = e.ty.subst(s);
            let lay = self.lay.layout(&t);
            off = off.div_ceil(lay.align.max(1)) * lay.align.max(1);
            offs.push(off);
            off += lay.size;
        }
        (offs, off.max(OBJ_DATA as u32))
    }

    fn emit_return(&mut self, fb: &mut Fb, v: Val) {
        for d in (0..fb.scopes.len()).rev() {
            self.drop_scope(fb, d);
        }
        let ret = fb.ret.clone();
        match fb.throws.clone() {
            Some(_) => {
                if let Val::Unit = v {
                } else {
                    let p = fb.ret_ptr.unwrap();
                    self.store_val(fb, p, Area::Frozen, &ret, v);
                }
                let z = fb.iconst(0);
                fb.terminate(Term::Ret(Some(z)));
            }
            None => match v {
                Val::Unit => fb.terminate(Term::Ret(None)),
                Val::S(x) => fb.terminate(Term::Ret(Some(x))),
                Val::M(..) => {
                    let p = fb.ret_ptr.unwrap();
                    self.store_val(fb, p, Area::Frozen, &ret, v);
                    fb.terminate(Term::Ret(None));
                }
            },
        }
        fb.dead();
    }

    fn emit_throw(&mut self, fb: &mut Fb, err: Val) {
        for d in (0..fb.scopes.len()).rev() {
            self.drop_scope(fb, d);
        }
        let e = fb.throws.clone().unwrap();
        let sig = self.sig(&fb.ret.clone(), Some(&e));
        let p = fb.ret_ptr.unwrap();
        let ep = fb.lea(p, sig.err_off as i32);
        self.store_val(fb, ep, Area::Frozen, &e, err);
        let one = fb.iconst(1);
        fb.terminate(Term::Ret(Some(one)));
        fb.dead();
    }

    fn drop_scope(&mut self, fb: &mut Fb, depth: usize) {
        let entries = fb.scopes[depth].clone();
        for (slot, t) in entries.into_iter().rev() {
            if self.lay.needs_rc(&t) {
                let a = fb.slot_addr(slot);
                self.drop_at(fb, a, Area::Slot(slot), &t);
            }
        }
    }

    fn push_scope(&mut self, fb: &mut Fb) {
        fb.scopes.push(Vec::new());
    }

    fn pop_scope(&mut self, fb: &mut Fb) {
        let d = fb.scopes.len() - 1;
        self.drop_scope(fb, d);
        fb.scopes.pop();
    }

    /// A slot that owns a value until the current scope ends.
    fn owned_slot(&mut self, fb: &mut Fb, t: &Ty) -> SlotId {
        let l = self.lay.layout(t);
        let s = fb.slot(l.size, l.align);
        fb.scopes.last_mut().unwrap().push((s, t.clone()));
        s
    }

    pub(crate) fn temp_slot(&mut self, fb: &mut Fb, t: &Ty) -> (V, Area) {
        let l = self.lay.layout(t);
        let s = fb.slot(l.size, l.align);
        (fb.slot_addr(s), Area::Slot(s))
    }

    // ---------- Values ----------

    /// A view of the value stored at `addr`. It is not a copy.
    pub fn load_val(&mut self, fb: &mut Fb, addr: V, area: Area, t: &Ty) -> Val {
        match self.lay.shape(t) {
            Shape::Unit => Val::Unit,
            Shape::Scalar(m) => Val::S(fb.load(m, addr, 0, area)),
            Shape::Mem => Val::M(addr, area),
        }
    }

    /// Stores an owned value. The value moves into the memory.
    pub fn store_val(&mut self, fb: &mut Fb, addr: V, area: Area, t: &Ty, v: Val) {
        match (self.lay.shape(t), v) {
            (Shape::Unit, _) | (_, Val::Unit) => {}
            (Shape::Scalar(m), Val::S(x)) => fb.store(m, addr, 0, x, area),
            (Shape::Mem, Val::M(src, sarea)) => {
                if src != addr {
                    self.copy_mem(fb, addr, area, src, sarea, t);
                }
            }
            (s, v) => panic!("store of {v:?} as {s:?}"),
        }
    }

    /// Copies the bytes of a value. Structs copy field by field, with typed
    /// loads and stores, so the optimizer can keep the fields in registers.
    pub fn copy_mem(&mut self, fb: &mut Fb, dst: V, darea: Area, src: V, sarea: Area, t: &Ty) {
        self.copy_mem_at(fb, dst, 0, darea, src, 0, sarea, t);
    }

    #[allow(clippy::too_many_arguments)]
    fn copy_mem_at(&mut self, fb: &mut Fb, dst: V, doff: i32, darea: Area, src: V, soff: i32, sarea: Area, t: &Ty) {
        match self.lay.shape(t) {
            Shape::Unit => {}
            Shape::Scalar(m) => {
                let x = fb.load(m, src, soff, sarea);
                fb.store(m, dst, doff, x, darea);
            }
            Shape::Mem => {
                if let Ty::Fn(_) = t {
                    for o in [0, 8] {
                        let x = fb.load(Mem::I64, src, soff + o, sarea);
                        fb.store(Mem::I64, dst, doff + o, x, darea);
                    }
                } else if let Some(fields) = self.prog.fields(t) {
                    let lay = self.lay.layout(t);
                    for (i, (_, ft)) in fields.iter().enumerate() {
                        let o = lay.fields[i] as i32;
                        self.copy_mem_at(fb, dst, doff + o, darea, src, soff + o, sarea, ft);
                    }
                } else if let Some(vs) = self.prog.variants(t) {
                    // A union: the tag, then the payload. With one payload
                    // type, copy it field by field, so the copy stays typed.
                    let size = self.lay.layout(t).size as i32;
                    let x = fb.load(Mem::U32, src, soff, sarea);
                    fb.store(Mem::U32, dst, doff, x, darea);
                    let payloads: Vec<Ty> = vs.iter().filter(|v| self.lay.layout(v).size > 0).cloned().collect();
                    let p = crate::layout::PAYLOAD;
                    if let [only] = payloads.as_slice() {
                        self.copy_mem_at(fb, dst, doff + p, darea, src, soff + p, sarea, only);
                    } else {
                        let mut o = p;
                        while o + 8 <= size {
                            let x = fb.load(Mem::I64, src, soff + o, sarea);
                            fb.store(Mem::I64, dst, doff + o, x, darea);
                            o += 8;
                        }
                    }
                } else {
                    let size = self.lay.layout(t).size;
                    let d = fb.lea(dst, doff);
                    let s = fb.lea(src, soff);
                    fb.ins(Inst::MemCopy { dst: d, src: s, size, dst_area: darea });
                }
            }
        }
    }

    /// An owned copy of a value.
    pub fn copy_val(&mut self, fb: &mut Fb, v: Val, t: &Ty) -> Val {
        match v {
            Val::Unit => Val::Unit,
            Val::S(x) => {
                if self.lay.is_handle(t) {
                    fb.ins(Inst::Retain { p: x, kind: self.lay.rc_kind(t) });
                }
                v
            }
            Val::M(src, sarea) => {
                let (dst, area) = self.temp_slot(fb, t);
                self.copy_mem(fb, dst, area, src, sarea, t);
                if self.lay.needs_rc(t) {
                    self.copy_at(fb, dst, area, t);
                }
                Val::M(dst, area)
            }
        }
    }

    pub fn drop_val(&mut self, fb: &mut Fb, v: Val, t: &Ty) {
        if !self.lay.needs_rc(t) {
            return;
        }
        match v {
            Val::Unit => {}
            Val::S(x) => fb.ins(Inst::Release { p: x, kind: self.lay.rc_kind(t) }),
            Val::M(a, area) => self.drop_at(fb, a, area, t),
        }
    }

    /// The address of a value: for a scalar, a temporary slot holds it.
    pub fn addr_of(&mut self, fb: &mut Fb, v: Val, t: &Ty) -> V {
        match v {
            Val::M(a, _) => a,
            Val::S(x) => {
                let (a, area) = self.temp_slot(fb, t);
                let Shape::Scalar(m) = self.lay.shape(t) else { unreachable!() };
                fb.store(m, a, 0, x, area);
                a
            }
            Val::Unit => {
                let (a, _) = self.temp_slot(fb, &Ty::Void);
                a
            }
        }
    }

    // ---------- Statements ----------

    fn stmts(&mut self, fb: &mut Fb, mut stmts: &[Stmt]) {
        while let Some((stmt, rest)) = stmts.split_first() {
            if let Some((fill, remaining)) = ArrayFill::recognize(self.prog, stmts) {
                let bound = self.expr(fb, fill.bound).v();
                let zero = fb.iconst(0);
                let negative = fb.cmp(Cc::Slt, bound, zero);
                // An inclusive INT_MAX wraps to a negative allocation size,
                // which array_new rejects before we compute the byte count.
                let count = if fill.inclusive {
                    let one = fb.iconst(1);
                    fb.bin(IOp::Add, bound, one)
                } else {
                    bound
                };
                let len = fb.v(Cls::I);
                fb.ins(Inst::Select { d: len, c: negative, a: zero, b: count });
                let stride = fb.iconst(fill.stride);
                let arr =
                    fb.rt("_gale_array_new", vec![len, stride, zero, zero], Some(Cls::I), Effect::pure()).unwrap();
                let data = fb.lea(arr, ARR_DATA);
                let byte = fb.iconst(fill.byte as i64);
                let size = fb.bin(IOp::Mul, len, stride);
                fb.rt("_memset", vec![data, byte, size], None, Effect { arrays: true, ..Effect::pure() });
                let ty = fb.tys[fill.local].clone();
                self.bind_owned(fb, fill.local, &ty, Val::S(arr));
                stmts = remaining;
            } else {
                self.stmt(fb, stmt);
                stmts = rest;
            }
        }
    }

    fn block(&mut self, fb: &mut Fb, b: &Block, want: Option<&Ty>) -> Val {
        self.push_scope(fb);
        self.stmts(fb, &b.stmts);
        let v = match (&b.tail, want) {
            (Some(t), Some(w)) => self.expr_to(fb, t, w),
            (Some(t), None) => {
                let tt = fb.conc(&t.ty);
                let (v, owned) = self.borrow(fb, t);
                if owned {
                    self.drop_val(fb, v, &tt);
                }
                Val::Unit
            }
            (None, Some(w)) => self.zero_val(fb, w),
            (None, None) => Val::Unit,
        };
        // A block value that lives in a slot of this scope must move out first.
        let v = self.escape_scope(fb, v, want);
        self.pop_scope(fb);
        v
    }

    /// A block value can live in a slot that the block's scope owns. The
    /// scope then gives the slot up, so the value survives the scope's end.
    /// Slots live for the whole function, so the address stays valid.
    fn escape_scope(&mut self, fb: &mut Fb, v: Val, t: Option<&Ty>) -> Val {
        if let (Val::M(_, Area::Slot(s)), Some(_)) = (v, t)
            && let Some(sc) = fb.scopes.last_mut()
        {
            sc.retain(|(x, _)| *x != s);
        }
        v
    }

    pub(crate) fn zero_val(&mut self, fb: &mut Fb, t: &Ty) -> Val {
        match self.lay.shape(t) {
            Shape::Unit => Val::Unit,
            Shape::Scalar(m) => {
                if m.cls() == Cls::I {
                    Val::S(fb.iconst(0))
                } else {
                    Val::S(fb.fconst(0.0, m.cls()))
                }
            }
            Shape::Mem => {
                let (a, area) = self.temp_slot(fb, t);
                Val::M(a, area)
            }
        }
    }

    fn stmt(&mut self, fb: &mut Fb, s: &Stmt) {
        match s {
            Stmt::Let(l, e) => {
                let t = fb.tys[*l].clone();
                let v = self.expr_to(fb, e, &t);
                self.bind_owned(fb, *l, &t, v);
            }
            Stmt::Expr(e) => {
                let t = fb.conc(&e.ty);
                let (v, owned) = self.borrow(fb, e);
                if owned {
                    self.drop_val(fb, v, &t);
                }
            }
            Stmt::Return(e) => {
                let ret = fb.ret.clone();
                let v = match e {
                    Some(e) if !matches!(ret, Ty::Void) => self.expr_to(fb, e, &ret),
                    Some(e) => {
                        self.stmt(fb, &Stmt::Expr(e.clone()));
                        Val::Unit
                    }
                    None => Val::Unit,
                };
                self.emit_return(fb, v);
            }
            Stmt::If { cond, then, else_ } => {
                let c = self.expr(fb, cond).v();
                let (tb, eb, end) = (fb.new_block(), fb.new_block(), fb.new_block());
                fb.br(c, tb, eb);
                fb.switch_to(tb);
                self.block(fb, then, None);
                fb.jump(end, vec![]);
                fb.switch_to(eb);
                if let Some(e) = else_ {
                    self.block(fb, e, None);
                }
                fb.jump(end, vec![]);
                fb.switch_to(end);
            }
            Stmt::While { cond, body, step } => {
                let (cb, bb, sb, end) = (fb.new_block(), fb.new_block(), fb.new_block(), fb.new_block());
                fb.jump(cb, vec![]);
                fb.switch_to(cb);
                let c = self.expr(fb, cond).v();
                fb.br(c, bb, end);
                fb.switch_to(bb);
                fb.loops.push((sb, end, fb.scopes.len()));
                self.block(fb, body, None);
                fb.loops.pop();
                fb.jump(sb, vec![]);
                fb.switch_to(sb);
                if let Some(step) = step {
                    self.stmt(fb, &Stmt::Expr(step.clone()));
                }
                fb.jump(cb, vec![]);
                fb.switch_to(end);
            }
            Stmt::ForOf { local, iter, body } => {
                self.push_scope(fb);
                let it = fb.conc(&iter.ty);
                let elem = it.array_element().unwrap();
                // The checker forbids changes to the array during the loop,
                // so the loop can read the array without a copy.
                let (arr, owned) = self.borrow(fb, iter);
                if owned && matches!(it, Ty::Array(_)) {
                    let s = self.owned_slot(fb, &it);
                    let a = fb.slot_addr(s);
                    fb.store(Mem::I64, a, 0, arr.v(), Area::Slot(s));
                }
                let (data, len) = self.array_parts(fb, arr.v(), &it);
                let area = if let Val::M(_, area) = arr { area } else { Area::ArrData };
                let esize = self.lay.layout(elem).size;
                let (cb, bb, sb, end) = (fb.new_block(), fb.new_block(), fb.new_block(), fb.new_block());
                let zero = fb.iconst(0);
                let i = fb.block_param(cb, Cls::I);
                fb.jump(cb, vec![zero]);
                fb.switch_to(cb);
                let more = fb.cmp(Cc::Slt, i, len);
                fb.br(more, bb, end);
                fb.switch_to(bb);
                let ep = fb.v(Cls::I);
                fb.ins(Inst::Lea { d: ep, addr: data, index: Some(i), scale: esize, off: 0 });
                fb.loops.push((sb, end, fb.scopes.len()));
                self.push_scope(fb);
                let elem_view = self.load_val(fb, ep, area, elem);
                if fb.mutable[*local] {
                    let v = self.copy_val(fb, elem_view, elem);
                    self.bind_owned(fb, *local, elem, v);
                } else {
                    fb.locals[*local] = match elem_view {
                        Val::Unit => Loc::Unit,
                        Val::S(x) => Loc::Val(x),
                        Val::M(a, area) => Loc::Ptr(a, area),
                    };
                }
                self.block(fb, body, None);
                self.pop_scope(fb);
                fb.loops.pop();
                fb.jump(sb, vec![]);
                fb.switch_to(sb);
                let one = fb.iconst(1);
                let next = fb.bin(IOp::Add, i, one);
                fb.jump(cb, vec![next]);
                fb.switch_to(end);
                self.pop_scope(fb);
            }
            Stmt::Break | Stmt::Continue => {
                let (cont, brk, depth) = *fb.loops.last().unwrap();
                for d in (depth..fb.scopes.len()).rev() {
                    self.drop_scope(fb, d);
                }
                fb.jump(if matches!(s, Stmt::Break) { brk } else { cont }, vec![]);
                fb.dead();
            }
            Stmt::Throw(e) => {
                let t = fb.throws.clone().unwrap();
                let v = self.expr_to(fb, e, &t);
                self.emit_throw(fb, v);
            }
            Stmt::Block(b) => {
                self.block(fb, b, None);
            }
        }
    }

    /// Gives local `l` an owned value. A temporary slot becomes the local's
    /// slot, so the value is not copied again.
    fn bind_owned(&mut self, fb: &mut Fb, l: LocalId, t: &Ty, v: Val) {
        if let Shape::Unit = self.lay.shape(t) {
            fb.locals[l] = Loc::Unit;
            return;
        }
        if let Val::M(addr, Area::Slot(s)) = v
            && fb.slot_of.get(&addr) == Some(&s)
            && fb.is_temp_slot(s)
        {
            fb.scopes.last_mut().unwrap().push((s, t.clone()));
            fb.locals[l] = Loc::Slot(s);
            return;
        }
        let slot = self.owned_slot(fb, t);
        let a = fb.slot_addr(slot);
        self.store_val(fb, a, Area::Slot(slot), t, v);
        fb.locals[l] = Loc::Slot(slot);
    }

    // ---------- Expressions ----------

    /// An owned value of the expression, converted to `want`'s shape. An
    /// expression of type `never` gives a placeholder.
    fn expr_to(&mut self, fb: &mut Fb, e: &Expr, want: &Ty) -> Val {
        let v = self.expr(fb, e);
        if fb.conc(&e.ty) == Ty::Never || matches!(v, Val::Unit) && !matches!(self.lay.shape(want), Shape::Unit) {
            return self.zero_val(fb, want);
        }
        v
    }

    /// An owned value.
    pub fn expr(&mut self, fb: &mut Fb, e: &Expr) -> Val {
        let (v, owned) = self.borrow(fb, e);
        if owned || matches!(e.kind, ExprKind::Str(_)) {
            v
        } else {
            let t = fb.conc(&e.ty);
            self.copy_val(fb, v, &t)
        }
    }

    /// The value of an expression, and whether the caller owns it. A
    /// borrowed value is valid until its place changes.
    pub fn borrow(&mut self, fb: &mut Fb, e: &Expr) -> (Val, bool) {
        let t = fb.conc(&e.ty);
        let owned = |v| (v, true);
        match &e.kind {
            ExprKind::Int(v) => {
                let x = fb.iconst(*v as i64);
                owned(Val::S(x))
            }
            ExprKind::Float(v) => {
                let c = self.lay.cls(&t).unwrap_or(Cls::F64);
                owned(Val::S(fb.fconst(*v, c)))
            }
            ExprKind::Bool(b) => owned(Val::S(fb.iconst(*b as i64))),
            ExprKind::Str(s) => {
                let sym = self.str_const(s);
                // A literal's lifetime is static: no release after a borrow.
                (Val::S(fb.global(&sym)), false)
            }
            ExprKind::Unit => owned(self.zero_val(fb, &t)),
            ExprKind::Read(p) => (self.read_place(fb, p), false),
            ExprKind::Const(c) => {
                let saved = std::mem::take(&mut fb.subst);
                let r = self.borrow(fb, self.prog.const_value(*c));
                fb.subst = saved;
                r
            }
            ExprKind::FnValue(Callee::Fn { id, targs }) => {
                let targs: Vec<Ty> = targs.iter().map(|x| fb.conc(x)).collect();
                let w = self.fn_wrapper(*id, targs);
                let fp = fb.global(&w);
                let z = fb.iconst(0);
                owned(self.closure(fb, fp, z))
            }
            ExprKind::FnValue(_) => unreachable!(),
            ExprKind::Array(items) => {
                if let Ty::Inline(elem, _) = &t {
                    let stride = self.lay.layout(elem).size;
                    let (a, area) = self.temp_slot(fb, &t);
                    for (i, item) in items.iter().enumerate() {
                        let v = self.expr_to(fb, item, elem);
                        let p = fb.lea(a, (i as u32 * stride) as i32);
                        self.store_val(fb, p, area, elem, v);
                    }
                    return owned(Val::M(a, area));
                }
                let Ty::Array(elem) = &t else { unreachable!() };
                let elem = (**elem).clone();
                let esize = self.lay.layout(&elem).size;
                let vals: Vec<Val> = items.iter().map(|i| self.expr_to(fb, i, &elem)).collect();
                let (c, d) = self.elem_fns(fb, &elem);
                let n = fb.iconst(items.len() as i64);
                let es = fb.iconst(esize as i64);
                let arr = fb.rt("_gale_array_new", vec![n, es, c, d], Some(Cls::I), Effect::pure()).unwrap();
                for (i, v) in vals.into_iter().enumerate() {
                    let p = fb.lea(arr, ARR_DATA + (i as u32 * esize) as i32);
                    self.store_val(fb, p, Area::ArrData, &elem, v);
                }
                owned(Val::S(arr))
            }
            ExprKind::Struct(fields) => {
                let ftys: Vec<Ty> = self.prog.fields(&t).unwrap_or_default().into_iter().map(|f| f.1).collect();
                let lay = self.lay.layout(&t);
                let vals: Vec<Val> = fields.iter().enumerate().map(|(i, f)| self.expr_to(fb, f, &ftys[i])).collect();
                if lay.size == 0 {
                    return owned(Val::Unit);
                }
                let (a, area) = self.temp_slot(fb, &t);
                for (i, v) in vals.into_iter().enumerate() {
                    let p = fb.lea(a, lay.fields[i] as i32);
                    self.store_val(fb, p, area, &ftys[i], v);
                }
                owned(Val::M(a, area))
            }
            ExprKind::Unary(op, x) => {
                let v = self.expr(fb, x).v();
                match op {
                    UnOp::Not => {
                        let one = fb.iconst(1);
                        owned(Val::S(fb.bin(IOp::Xor, v, one)))
                    }
                    UnOp::Neg => match &t {
                        Ty::Float(_) => {
                            let d = fb.v(self.lay.cls(&t).unwrap());
                            fb.ins(Inst::FNeg { d, s: v });
                            owned(Val::S(d))
                        }
                        Ty::Int(k) => {
                            let z = fb.iconst(0);
                            owned(Val::S(self.checked(fb, IOp::Sub, z, v, *k, e.span)))
                        }
                        _ => unreachable!(),
                    },
                }
            }
            ExprKind::Binary(op, a, b) => owned(self.binary(fb, *op, a, b, e.span)),
            ExprKind::Assign { place, op, value } => {
                self.assign(fb, place, *op, value, e.span);
                owned(Val::Unit)
            }
            ExprKind::Call { callee, args } => self.call(fb, callee, args, &t, e.span),
            ExprKind::Field(x, i) => {
                let xt = fb.conc(&x.ty);
                let (v, own) = self.borrow(fb, x);
                let lay = self.lay.layout(&xt);
                let ft = self.prog.fields(&xt).unwrap()[*i].1.clone();
                let (addr, area) = match v {
                    Val::M(a, area) => (a, area),
                    _ => unreachable!("field of a scalar"),
                };
                let fa = fb.lea(addr, lay.fields[*i] as i32);
                let view = self.load_val(fb, fa, area, &ft);
                if own {
                    let c = self.copy_val(fb, view, &ft);
                    self.drop_val(fb, v, &xt);
                    owned(c)
                } else {
                    (view, false)
                }
            }
            ExprKind::Index(x, i) => {
                let xt = fb.conc(&x.ty);
                let (arr, own) = self.borrow(fb, x);
                let idx = self.expr_to(fb, i, &check::types::INT).v();
                let p = self.elem_ptr(fb, arr.v(), idx, &xt, e.span);
                let area = if let Val::M(_, area) = arr { area } else { Area::ArrData };
                let view = self.load_val(fb, p, area, &t);
                if own {
                    let c = self.copy_val(fb, view, &t);
                    self.drop_val(fb, arr, &xt);
                    owned(c)
                } else {
                    (view, false)
                }
            }
            ExprKind::Lambda(id) => owned(self.lambda(fb, *id)),
            ExprKind::Inject { value, variant } => {
                let vt = fb.conc(&value.ty);
                let v = self.expr_to(fb, value, &vt);
                owned(self.make_union(fb, &t, *variant, v, &vt))
            }
            ExprKind::Widen(x) => {
                let from = fb.conc(&x.ty);
                let (v, own) = self.borrow(fb, x);
                let v = if own { v } else { self.copy_val(fb, v, &from) };
                owned(self.convert_union(fb, v, &from, &t))
            }
            ExprKind::Narrow(x) => {
                let from = fb.conc(&x.ty);
                let (v, own) = self.borrow(fb, x);
                if self.prog.variants(&t).is_none() {
                    // The payload of one variant: a view into the union.
                    let Val::M(a, area) = v else { return (self.zero_val(fb, &t), true) };
                    let p = fb.lea(a, PAYLOAD);
                    return (self.load_val(fb, p, area, &t), own);
                }
                let v = if own { v } else { self.copy_val(fb, v, &from) };
                owned(self.convert_union(fb, v, &from, &t))
            }
            ExprKind::IsVariant { value, variant } => {
                let vt = fb.conc(&value.ty);
                let (v, own) = self.borrow(fb, value);
                let tag = fb.load(Mem::U32, v.v(), TAG, val_area(v));
                let want = fb.iconst(*variant as i64);
                let r = fb.cmp(Cc::Eq, tag, want);
                if own {
                    self.drop_val(fb, v, &vt);
                }
                owned(Val::S(r))
            }
            ExprKind::Cast(x) => {
                let from = fb.conc(&x.ty);
                let v = self.expr(fb, x).v();
                owned(Val::S(self.cast(fb, v, &from, &t, e.span)))
            }
            ExprKind::ToString(x) => {
                let xt = fb.conc(&x.ty);
                let (v, own) = self.borrow(fb, x);
                let s = self.stringify(fb, v, &xt);
                if own {
                    self.drop_val(fb, v, &xt);
                }
                owned(Val::S(s))
            }
            ExprKind::Concat(parts) => {
                let sb = fb.rt("_gale_sb_new", vec![], Some(Cls::I), Effect::pure()).unwrap();
                for p in parts {
                    if matches!(&p.kind, ExprKind::Str(s) if s.is_empty()) {
                        continue;
                    }
                    let ty = fb.conc(&p.ty);
                    let (v, own) = self.borrow(fb, p);
                    self.append_text(fb, sb, v, &ty);
                    if own {
                        self.drop_val(fb, v, &ty);
                    }
                }
                owned(Val::S(fb.rt("_gale_sb_finish", vec![sb], Some(Cls::I), Effect::pure()).unwrap()))
            }
            ExprKind::Match { scrutinee, arms } => {
                let st = fb.conc(&scrutinee.ty);
                owned(self.lower_match(fb, scrutinee, &st, arms, &t, e.span))
            }
            ExprKind::Try(call) => {
                let (res, err_t, sig) = self.failing_call(fb, call);
                let failed = res.0;
                let (err_b, ok_b) = (fb.new_block(), fb.new_block());
                fb.br(failed, err_b, ok_b);
                fb.switch_to(err_b);
                let ep = fb.lea(res.1, sig.err_off as i32);
                let ev = self.load_val(fb, ep, res.2, &err_t);
                let ev = self.copy_owned_view(fb, ev, &err_t);
                let target = fb.throws.clone().unwrap();
                let converted = self.coerce_value(fb, ev, &err_t, &target);
                self.emit_throw(fb, converted);
                fb.switch_to(ok_b);
                let ok = self.load_val(fb, res.1, res.2, &t);
                owned(self.copy_owned_view(fb, ok, &t))
            }
            ExprKind::Catch { body, arms } => owned(self.lower_catch(fb, body, arms, &t, e.span)),
            ExprKind::Block(b) => {
                let want = if self.lay.shape(&t) == Shape::Unit { None } else { Some(t.clone()) };
                let v = self.block(fb, b, want.as_ref());
                owned(if want.is_none() { Val::Unit } else { v })
            }
            ExprKind::If { cond, then, else_ } => {
                let c = self.expr(fb, cond).v();
                let (tb, eb, end) = (fb.new_block(), fb.new_block(), fb.new_block());
                fb.br(c, tb, eb);
                let r = self.lay.cls(&t).map(|c| fb.block_param(end, c));
                for (bb, x) in [(tb, then), (eb, else_)] {
                    fb.switch_to(bb);
                    let v = self.expr_to(fb, x, &t);
                    let v = self.copy_to_slot_if_mem(fb, v, &t);
                    let args = match (r, v) {
                        (Some(_), Val::S(x)) | (Some(_), Val::M(x, _)) => vec![x],
                        _ => vec![],
                    };
                    fb.jump(end, args);
                }
                fb.switch_to(end);
                owned(match (r, self.lay.shape(&t)) {
                    (Some(x), Shape::Mem) => Val::M(x, Area::Heap),
                    (Some(x), _) => Val::S(x),
                    _ => Val::Unit,
                })
            }
            ExprKind::Coalesce(a, b) => {
                let at = fb.conc(&a.ty);
                let (v, own) = self.borrow(fb, a);
                let null_idx = self.prog.variants(&at).unwrap().iter().position(|x| *x == Ty::Null).unwrap();
                let tag = fb.load(Mem::U32, v.v(), TAG, val_area(v));
                let ni = fb.iconst(null_idx as i64);
                let is_null = fb.cmp(Cc::Eq, tag, ni);
                let (nb, vb, end) = (fb.new_block(), fb.new_block(), fb.new_block());
                fb.br(is_null, nb, vb);
                let r = self.lay.cls(&t).map(|c| fb.block_param(end, c));
                fb.switch_to(nb);
                let fallback = self.expr_to(fb, b, &t);
                let fallback = self.copy_to_slot_if_mem(fb, fallback, &t);
                let args = r.map(|_| vec![fallback.v()]).unwrap_or_default();
                fb.jump(end, args);
                fb.switch_to(vb);
                let inner = self.prog.without_null(&at);
                let vv = if own { v } else { self.copy_val(fb, v, &at) };
                let narrowed = self.convert_union(fb, vv, &at, &inner);
                let narrowed = self.coerce_value(fb, narrowed, &inner, &t);
                let narrowed = self.copy_to_slot_if_mem(fb, narrowed, &t);
                let args = r.map(|_| vec![narrowed.v()]).unwrap_or_default();
                fb.jump(end, args);
                fb.switch_to(end);
                owned(match (r, self.lay.shape(&t)) {
                    (Some(x), Shape::Mem) => Val::M(x, Area::Heap),
                    (Some(x), _) => Val::S(x),
                    _ => Val::Unit,
                })
            }
            ExprKind::SharedGet(x) => {
                let xt = fb.conc(&x.ty);
                let (obj, own) = self.borrow(fb, x);
                let data = fb.lea(obj.v(), OBJ_DATA);
                let view = self.load_val(fb, data, Area::Frozen, &t);
                if own {
                    let c = self.copy_val(fb, view, &t);
                    self.drop_val(fb, obj, &xt);
                    owned(c)
                } else {
                    (view, false)
                }
            }
            ExprKind::Len(x) => {
                let xt = fb.conc(&x.ty);
                let (v, own) = self.borrow(fb, x);
                if let Ty::Inline(_, n) = xt {
                    return owned(Val::S(fb.iconst(n as i64)));
                }
                let area = if xt == Ty::Str { Area::Frozen } else { Area::ArrLen };
                let len = fb.load(Mem::I64, v.v(), LEN, area);
                if own {
                    self.drop_val(fb, v, &xt);
                }
                owned(Val::S(len))
            }
        }
    }

    /// A value that comes out of a branch must live in memory that both
    /// branches share, so it is copied to a fresh slot.
    fn copy_to_slot_if_mem(&mut self, fb: &mut Fb, v: Val, t: &Ty) -> Val {
        if let Val::M(src, sarea) = v {
            let (dst, area) = self.temp_slot(fb, t);
            self.copy_mem(fb, dst, area, src, sarea, t);
            return Val::M(dst, area);
        }
        v
    }

    /// For a view into memory that the caller owns and gives up: moves the
    /// value into its own slot. Scalars need nothing.
    fn copy_owned_view(&mut self, fb: &mut Fb, v: Val, t: &Ty) -> Val {
        self.copy_to_slot_if_mem(fb, v, t)
    }

    // ---------- Places ----------

    /// A view of the value in a place.
    fn read_place(&mut self, fb: &mut Fb, p: &Place) -> Val {
        let t = fb.conc(&p.ty);
        match (fb.locals[p.root], p.projs.is_empty()) {
            (Loc::Val(v), true) => return Val::S(v),
            (Loc::Unit, true) => return Val::Unit,
            _ => {}
        }
        match self.place_addr(fb, p, false) {
            Some((a, area)) => self.load_val(fb, a, area, &t),
            None => Val::Unit,
        }
    }

    /// The address of a place. With `write`, each array on the way gets its
    /// own buffer first.
    pub(crate) fn place_addr(&mut self, fb: &mut Fb, p: &Place, write: bool) -> Option<(V, Area)> {
        // Evaluate indexes first: they can read the same place.
        let mut idx = Vec::new();
        for proj in &p.projs {
            idx.push(match proj {
                Proj::Index(e) => Some(self.expr_to(fb, e, &check::types::INT)),
                Proj::PoolSlot(e) => Some(self.expr(fb, e)),
                Proj::Field(_) => None,
            });
        }
        enum Cur {
            Addr(V, Area),
            Value(V),
        }
        let mut cur = match fb.locals[p.root] {
            Loc::Slot(s) => Cur::Addr(fb.slot_addr(s), Area::Slot(s)),
            Loc::Ptr(v, area) => Cur::Addr(v, area),
            Loc::Val(v) => Cur::Value(v),
            Loc::Unit | Loc::Unset => return None,
        };
        let mut ty = fb.tys[p.root].clone();
        for (proj, iv) in p.projs.iter().zip(idx) {
            match proj {
                Proj::Field(i) => {
                    let lay = self.lay.layout(&ty);
                    let Cur::Addr(a, area) = cur else { unreachable!() };
                    cur = Cur::Addr(fb.lea(a, lay.fields[*i] as i32), area);
                    ty = self.prog.fields(&ty).unwrap()[*i].1.clone();
                }
                Proj::Index(e) => {
                    let (arr, area) = match cur {
                        // Inline arrays live in their containing slot, not an
                        // array buffer. Preserve that area for alias analysis.
                        Cur::Addr(a, area) if matches!(ty, Ty::Inline(..)) => (a, area),
                        Cur::Addr(a, area) => {
                            if write {
                                fb.ins(Inst::Unique { cell: a, area });
                            }
                            (fb.load_handle(a, area), Area::ArrData)
                        }
                        Cur::Value(v) => (v, Area::ArrData),
                    };
                    let ep = self.elem_ptr(fb, arr, iv.unwrap().v(), &ty, e.span);
                    cur = Cur::Addr(ep, area);
                    ty = ty.array_element().unwrap().clone();
                }
                Proj::PoolSlot(e) => {
                    let Cur::Addr(a, area) = cur else { unreachable!() };
                    let h = iv.unwrap();
                    let (np, nt) = self.pool_slot(fb, a, area, &ty, h, write, e.span);
                    cur = Cur::Addr(np, Area::ArrData);
                    ty = nt;
                }
            }
        }
        match cur {
            Cur::Addr(a, area) => Some((a, area)),
            Cur::Value(_) => None,
        }
    }

    /// The address of an element, after the bounds check.
    fn elem_ptr(&mut self, fb: &mut Fb, arr: V, idx: V, ty: &Ty, span: Span) -> V {
        let (data, len) = self.array_parts(fb, arr, ty);
        let loc = self.loc(fb, span);
        let l = fb.loc_id(loc);
        fb.ins(Inst::IndexCheck { i: idx, len, loc: l });
        let esize = self.lay.layout(ty.array_element().unwrap()).size;
        let d = fb.v(Cls::I);
        fb.ins(Inst::Lea { d, addr: data, index: Some(idx), scale: esize, off: 0 });
        d
    }

    #[allow(clippy::too_many_arguments)]
    fn pool_slot(
        &mut self,
        fb: &mut Fb,
        pool: V,
        area: Area,
        pool_t: &Ty,
        handle: Val,
        write: bool,
        span: Span,
    ) -> (V, Ty) {
        let fields = self.prog.fields(pool_t).unwrap();
        let lay = self.lay.layout(pool_t);
        let si = fields.iter().position(|f| f.0 == "slots").unwrap();
        let Ty::Array(slot_t) = fields[si].1.clone() else { unreachable!() };
        let cell = fb.lea(pool, lay.fields[si] as i32);
        if write {
            fb.ins(Inst::Unique { cell, area });
        }
        let ht = Ty::Adt(self.prog.known.handle.unwrap(), vec![Ty::Int(IntTy::I64)]);
        let hf = self.prog.fields(&ht).unwrap();
        let hl = self.lay.layout(&ht);
        let hi = hf.iter().position(|f| f.0 == "index").unwrap();
        let hg = hf.iter().position(|f| f.0 == "generation").unwrap();
        let (idx, gen_) = match handle {
            Val::M(h, harea) => {
                (fb.load(Mem::I64, h, hl.fields[hi] as i32, harea), fb.load(Mem::I64, h, hl.fields[hg] as i32, harea))
            }
            _ => unreachable!(),
        };
        let arr = fb.load_handle(cell, area);
        let slot = self.elem_ptr(fb, arr, idx, &fields[si].1, span);
        let sf = self.prog.fields(&slot_t).unwrap();
        let sl = self.lay.layout(&slot_t);
        let gi = sf.iter().position(|f| f.0 == "generation").unwrap();
        let vi = sf.iter().position(|f| f.0 == "value").unwrap();
        let g = fb.load(Mem::I64, slot, sl.fields[gi] as i32, Area::ArrData);
        let stale = fb.cmp(Cc::Ne, g, gen_);
        let loc = self.loc(fb, span);
        fb.trap_if(stale, "the handle refers to an item that was removed from the pool", loc.clone());
        let value_t = sf[vi].1.clone();
        let vp = fb.lea(slot, sl.fields[vi] as i32);
        let null_idx = self.prog.variants(&value_t).unwrap().iter().position(|v| *v == Ty::Null).unwrap();
        let tag = fb.load(Mem::U32, vp, TAG, Area::ArrData);
        let ni = fb.iconst(null_idx as i64);
        let empty = fb.cmp(Cc::Eq, tag, ni);
        fb.trap_if(empty, "the handle refers to an item that was removed from the pool", loc);
        (fb.lea(vp, PAYLOAD), self.prog.without_null(&value_t))
    }

    fn assign(&mut self, fb: &mut Fb, place: &Place, op: Option<BinOp>, value: &Expr, span: Span) {
        let t = fb.conc(&place.ty);
        if t == Ty::Str
            && let Some(x) = place.append_rhs(op, value)
            && fb.conc(&x.ty) == Ty::Str
        {
            let v = self.expr_to(fb, x, &Ty::Str);
            let Some((addr, area)) = self.place_addr(fb, place, true) else { return };
            let effect = Effect::no_arrays(vec![area]);
            fb.rt("_gale_str_append", vec![addr, v.v()], None, effect);
            fb.ins(Inst::Release { p: v.v(), kind: RcKind::Str });
            return;
        }
        let v = self.expr_to(fb, value, &t);
        let Some((addr, area)) = self.place_addr(fb, place, true) else { return };
        match op {
            None => {
                let old = self.load_val(fb, addr, area, &t);
                // Save the old value before the store overwrites its memory.
                let old = if self.lay.needs_rc(&t) { self.copy_to_slot_if_mem(fb, old, &t) } else { old };
                self.store_val(fb, addr, area, &t, v);
                self.drop_val(fb, old, &t);
            }
            Some(BinOp::Add) if t == Ty::Str => {
                let old = fb.load(Mem::I64, addr, 0, area);
                let s = fb.rt("_gale_str_concat", vec![old, v.v()], Some(Cls::I), Effect::pure()).unwrap();
                fb.ins(Inst::Release { p: v.v(), kind: RcKind::Str });
                fb.store(Mem::I64, addr, 0, s, area);
                fb.ins(Inst::Release { p: old, kind: RcKind::Str });
            }
            Some(op) => {
                let Shape::Scalar(m) = self.lay.shape(&t) else { unreachable!() };
                let old = fb.load(m, addr, 0, area);
                let new = self.arith(fb, op, old, v.v(), &t, span);
                fb.store(m, addr, 0, new, area);
            }
        }
    }

    // ---------- Operators ----------

    fn checked(&mut self, fb: &mut Fb, op: IOp, a: V, b: V, k: IntTy, span: Span) -> V {
        let loc = self.loc(fb, span);
        let trap = fb.trap("integer overflow", loc);
        let d = fb.v(Cls::I);
        fb.ins(Inst::Checked { d, op, a, b, ty: mir::IntTy { bits: k.bits() as u8, signed: k.signed() }, trap });
        d
    }

    fn arith(&mut self, fb: &mut Fb, op: BinOp, a: V, b: V, t: &Ty, span: Span) -> V {
        match t {
            Ty::Float(_) => {
                let c = self.lay.cls(t).unwrap();
                let fop = match op {
                    BinOp::Add => FOp::Add,
                    BinOp::Sub => FOp::Sub,
                    BinOp::Mul => FOp::Mul,
                    BinOp::Div => FOp::Div,
                    BinOp::Rem => {
                        let name = if c == Cls::F32 { "_fmodf" } else { "_fmod" };
                        return fb.rt(name, vec![a, b], Some(c), Effect::pure()).unwrap();
                    }
                    _ => unreachable!(),
                };
                let d = fb.v(c);
                fb.ins(Inst::FBin { d, op: fop, a, b });
                d
            }
            Ty::Int(k) => match op {
                BinOp::Add | BinOp::Sub | BinOp::Mul => {
                    let mop = match op {
                        BinOp::Add => IOp::Add,
                        BinOp::Sub => IOp::Sub,
                        _ => IOp::Mul,
                    };
                    self.checked(fb, mop, a, b, *k, span)
                }
                BinOp::Div | BinOp::Rem => {
                    let loc = self.loc(fb, span);
                    let z = fb.iconst(0);
                    let is_zero = fb.cmp(Cc::Eq, b, z);
                    fb.trap_if(is_zero, "division by zero", loc.clone());
                    if k.signed() {
                        let min = fb.iconst((-(1i128 << (k.bits() - 1))) as i64);
                        let m1 = fb.iconst(-1);
                        let is_min = fb.cmp(Cc::Eq, a, min);
                        let is_m1 = fb.cmp(Cc::Eq, b, m1);
                        let both = fb.bin(mir::IOp::And, is_min, is_m1);
                        fb.trap_if(both, "integer overflow", loc);
                    }
                    let mop = match (op, k.signed()) {
                        (BinOp::Div, true) => IOp::SDiv,
                        (BinOp::Div, false) => IOp::UDiv,
                        (_, true) => IOp::SRem,
                        (_, false) => IOp::URem,
                    };
                    fb.bin(mop, a, b)
                }
                BinOp::BitAnd => fb.bin(IOp::And, a, b),
                BinOp::BitOr => fb.bin(IOp::Or, a, b),
                _ => unreachable!(),
            },
            _ => unreachable!("arithmetic on {t:?}"),
        }
    }

    fn binary(&mut self, fb: &mut Fb, op: check::typed::BinOp, a: &Expr, b: &Expr, span: Span) -> Val {
        use check::typed::BinOp as B;
        if matches!(op, B::And | B::Or) {
            let x = self.expr(fb, a).v();
            let (rhs, end) = (fb.new_block(), fb.new_block());
            let r = fb.block_param(end, Cls::I);
            if op == B::And {
                fb.terminate(Term::Br { c: x, t: rhs, targs: vec![], f: end, fargs: vec![x] });
            } else {
                fb.terminate(Term::Br { c: x, t: end, targs: vec![x], f: rhs, fargs: vec![] });
            }
            fb.switch_to(rhs);
            let y = self.expr(fb, b).v();
            fb.jump(end, vec![y]);
            fb.switch_to(end);
            return Val::S(r);
        }
        let t = fb.conc(&a.ty);
        let (x, ox) = self.borrow(fb, a);
        let (y, oy) = self.borrow(fb, b);
        let r = match op {
            B::Eq | B::Ne | B::Lt | B::Le | B::Gt | B::Ge => Val::S(self.compare(fb, op, x, y, &t)),
            B::Add if t == Ty::Str => {
                Val::S(fb.rt("_gale_str_concat", vec![x.v(), y.v()], Some(Cls::I), Effect::pure()).unwrap())
            }
            _ => {
                let mop = match op {
                    B::Add => BinOp::Add,
                    B::Sub => BinOp::Sub,
                    B::Mul => BinOp::Mul,
                    B::Div => BinOp::Div,
                    B::Rem => BinOp::Rem,
                    B::BitAnd => BinOp::BitAnd,
                    B::BitOr => BinOp::BitOr,
                    _ => unreachable!(),
                };
                Val::S(self.arith(fb, mop, x.v(), y.v(), &t, span))
            }
        };
        if ox {
            self.drop_val(fb, x, &t);
        }
        if oy {
            self.drop_val(fb, y, &t);
        }
        r
    }

    pub fn compare(&mut self, fb: &mut Fb, op: check::typed::BinOp, x: Val, y: Val, t: &Ty) -> V {
        use check::typed::BinOp as B;
        match t {
            Ty::Int(k) => {
                let s = k.signed();
                let cc = match op {
                    B::Eq => Cc::Eq,
                    B::Ne => Cc::Ne,
                    B::Lt => {
                        if s {
                            Cc::Slt
                        } else {
                            Cc::Ult
                        }
                    }
                    B::Le => {
                        if s {
                            Cc::Sle
                        } else {
                            Cc::Ule
                        }
                    }
                    B::Gt => {
                        if s {
                            Cc::Sgt
                        } else {
                            Cc::Ugt
                        }
                    }
                    _ => {
                        if s {
                            Cc::Sge
                        } else {
                            Cc::Uge
                        }
                    }
                };
                fb.cmp(cc, x.v(), y.v())
            }
            Ty::Bool => fb.cmp(if op == B::Eq { Cc::Eq } else { Cc::Ne }, x.v(), y.v()),
            Ty::Float(_) => {
                let cc = match op {
                    B::Eq => FCc::Eq,
                    B::Ne => FCc::Ne,
                    B::Lt => FCc::Lt,
                    B::Le => FCc::Le,
                    B::Gt => FCc::Gt,
                    _ => FCc::Ge,
                };
                let d = fb.v(Cls::I);
                fb.ins(Inst::FCmp { d, cc, a: x.v(), b: y.v() });
                d
            }
            Ty::Str if !matches!(op, B::Eq | B::Ne) => {
                let c = fb.rt("_gale_str_cmp", vec![x.v(), y.v()], Some(Cls::I), Effect::pure()).unwrap();
                let z = fb.iconst(0);
                let cc = match op {
                    B::Lt => Cc::Slt,
                    B::Le => Cc::Sle,
                    B::Gt => Cc::Sgt,
                    _ => Cc::Sge,
                };
                fb.cmp(cc, c, z)
            }
            Ty::Str => {
                let r = fb.rt_small("_gale_str_eq", vec![x.v(), y.v()], Effect::pure());
                if op == B::Ne {
                    let one = fb.iconst(1);
                    fb.bin(IOp::Xor, r, one)
                } else {
                    r
                }
            }
            _ if self.lay.shape(t) == Shape::Unit => fb.iconst((op == B::Eq) as i64),
            _ => {
                let pa = self.addr_of(fb, x, t);
                let pb = self.addr_of(fb, y, t);
                let f = self.helper("eq", t);
                let r = fb.call(Target::Direct(f), vec![pa, pb], Some(Cls::I), Effect::pure()).unwrap();
                if op == B::Ne {
                    let one = fb.iconst(1);
                    fb.bin(IOp::Xor, r, one)
                } else {
                    r
                }
            }
        }
    }

    fn cast(&mut self, fb: &mut Fb, v: V, from: &Ty, to: &Ty, span: Span) -> V {
        let loc = self.loc(fb, span);
        match (from, to) {
            (Ty::Int(a), Ty::Int(b)) => {
                let (slo, shi) = a.range();
                let (dlo, dhi) = b.range();
                if slo < dlo {
                    let lo = fb.iconst(dlo as i64);
                    let below = fb.cmp(Cc::Slt, v, lo);
                    fb.trap_if(below, &format!("the value does not fit in `{}`", b.name()), loc.clone());
                }
                if shi > dhi {
                    let hi = fb.iconst(dhi as i64);
                    let above = fb.cmp(if a.signed() { Cc::Sgt } else { Cc::Ugt }, v, hi);
                    fb.trap_if(above, &format!("the value does not fit in `{}`", b.name()), loc);
                }
                v
            }
            (Ty::Int(a), Ty::Float(_)) => {
                let d = fb.v(self.lay.cls(to).unwrap());
                fb.ins(Inst::Conv { d, op: if a.signed() { Conv::SToF } else { Conv::UToF }, s: v });
                d
            }
            (Ty::Float(f), Ty::Int(b)) => {
                let x = if *f == FloatTy::F32 {
                    let d = fb.v(Cls::F64);
                    fb.ins(Inst::Conv { d, op: Conv::FExt, s: v });
                    d
                } else {
                    v
                };
                let (lo, hi) = b.range();
                let flo = fb.fconst(lo as f64, Cls::F64);
                let fhi = fb.fconst(hi as f64 + 1.0, Cls::F64);
                let ge = fb.v(Cls::I);
                fb.ins(Inst::FCmp { d: ge, cc: FCc::Ge, a: x, b: flo });
                let lt = fb.v(Cls::I);
                fb.ins(Inst::FCmp { d: lt, cc: FCc::Lt, a: x, b: fhi });
                let ok = fb.bin(IOp::And, ge, lt);
                let one = fb.iconst(1);
                let bad = fb.bin(IOp::Xor, ok, one);
                fb.trap_if(bad, &format!("the number is outside the range of `{}`", b.name()), loc);
                let d = fb.v(Cls::I);
                fb.ins(Inst::Conv { d, op: if b.signed() { Conv::FToS } else { Conv::FToU }, s: x });
                d
            }
            (Ty::Float(FloatTy::F32), Ty::Float(FloatTy::F64)) => {
                let d = fb.v(Cls::F64);
                fb.ins(Inst::Conv { d, op: Conv::FExt, s: v });
                d
            }
            (Ty::Float(FloatTy::F64), Ty::Float(FloatTy::F32)) => {
                let d = fb.v(Cls::F32);
                fb.ins(Inst::Conv { d, op: Conv::FTrunc, s: v });
                d
            }
            _ => v,
        }
    }

    // ---------- Unions ----------

    pub fn make_union(&mut self, fb: &mut Fb, t: &Ty, variant: usize, payload: Val, pt: &Ty) -> Val {
        let (a, area) = self.temp_slot(fb, t);
        let tag = fb.iconst(variant as i64);
        fb.store(Mem::U32, a, TAG, tag, area);
        if self.lay.layout(t).size > PAYLOAD as u32 {
            let p = fb.lea(a, PAYLOAD);
            self.store_val(fb, p, area, pt, payload);
        }
        Val::M(a, area)
    }

    /// Moves an owned union value into another union type, or out to the
    /// payload when `to` is one variant.
    pub fn convert_union(&mut self, fb: &mut Fb, v: Val, from: &Ty, to: &Ty) -> Val {
        let Val::M(src, sarea) = v else { return v };
        let fv = self.prog.variants(from).unwrap_or_default();
        // A substituted T in T | null is one payload, even for union T.
        let Some(tv) = self.prog.variants(to).filter(|_| !fv.contains(to)) else {
            let p = fb.lea(src, PAYLOAD);
            let view = self.load_val(fb, p, sarea, to);
            return self.copy_to_slot_if_mem(fb, view, to);
        };
        let (dst, darea) = self.temp_slot(fb, to);
        let map: Vec<i64> = fv.iter().map(|v| tv.iter().position(|x| x == v).map_or(0, |i| i as i64)).collect();
        let tag = fb.load(Mem::U32, src, TAG, sarea);
        let new_tag = if map.iter().enumerate().all(|(i, m)| *m == i as i64) {
            tag
        } else {
            let name = format!("_g_tagmap{}", self.tables);
            self.tables += 1;
            let mut bytes = Vec::new();
            for m in &map {
                bytes.extend((*m as u32).to_le_bytes());
            }
            self.module.data.push((name.clone(), Data::Bytes(bytes)));
            let table = fb.global(&name);
            let p = fb.v(Cls::I);
            fb.ins(Inst::Lea { d: p, addr: table, index: Some(tag), scale: 4, off: 0 });
            fb.load(Mem::U32, p, 0, Area::Frozen)
        };
        fb.store(Mem::U32, dst, TAG, new_tag, darea);
        let words = self.lay.layout(from).size.min(self.lay.layout(to).size).saturating_sub(PAYLOAD as u32);
        if words > 0 {
            let sp = fb.lea(src, PAYLOAD);
            let dp = fb.lea(dst, PAYLOAD);
            fb.ins(Inst::MemCopy { dst: dp, src: sp, size: words, dst_area: darea });
        }
        Val::M(dst, darea)
    }

    /// The conversions that code generation adds itself, for errors in `try`.
    fn coerce_value(&mut self, fb: &mut Fb, v: Val, from: &Ty, to: &Ty) -> Val {
        if from == to || *from == Ty::Never {
            return v;
        }
        let Some(tv) = self.prog.variants(to) else { return v };
        if !tv.contains(from) && self.prog.variants(from).is_some() {
            return self.convert_union(fb, v, from, to);
        }
        match tv.iter().position(|x| x == from) {
            Some(i) => self.make_union(fb, to, i, v, from),
            None => v,
        }
    }

    // ---------- Match ----------

    fn lower_match(&mut self, fb: &mut Fb, scrutinee: &Expr, st: &Ty, arms: &[Arm], t: &Ty, span: Span) -> Val {
        self.push_scope(fb);
        let (v, own) = self.borrow(fb, scrutinee);
        let (addr, area) = match v {
            Val::M(a, area) => (a, area),
            Val::S(_) | Val::Unit => {
                let a = self.addr_of(fb, v, st);
                (a, Area::Heap)
            }
        };
        if own && self.lay.needs_rc(st) {
            // The scope owns the value until the match ends.
            let s = self.owned_slot(fb, st);
            let sa = fb.slot_addr(s);
            self.copy_mem(fb, sa, Area::Slot(s), addr, area, st);
            let r = self.arms(fb, sa, Area::Slot(s), st, arms, t, span);
            self.pop_scope(fb);
            return r;
        }
        let r = self.arms(fb, addr, area, st, arms, t, span);
        self.pop_scope(fb);
        r
    }

    #[allow(clippy::too_many_arguments)]
    fn arms(&mut self, fb: &mut Fb, addr: V, area: Area, st: &Ty, arms: &[Arm], t: &Ty, span: Span) -> Val {
        let end = fb.new_block();
        let r = self.lay.cls(t).map(|c| fb.block_param(end, c));
        for arm in arms {
            let next = fb.new_block();
            self.pat_branch(fb, &arm.pat, addr, area, st, next);
            self.push_scope(fb);
            self.pat_bind(fb, &arm.pat, addr, area, st);
            let v = self.expr_to(fb, &arm.body, t);
            let v = self.copy_to_slot_if_mem(fb, v, t);
            self.pop_scope(fb);
            if !fb.is_done() {
                let args = match (r, v) {
                    (Some(_), Val::S(x)) | (Some(_), Val::M(x, _)) => vec![x],
                    (Some(_), Val::Unit) => vec![self.zero_val(fb, t).v()],
                    _ => vec![],
                };
                fb.jump(end, args);
            }
            fb.switch_to(next);
        }
        let loc = self.loc(fb, span);
        let one = fb.iconst(1);
        fb.trap_if(one, "no case of the match applies", loc);
        fb.terminate(Term::Unreachable);
        fb.switch_to(end);
        match (r, self.lay.shape(t)) {
            (Some(x), Shape::Mem) => Val::M(x, Area::Heap),
            (Some(x), _) => Val::S(x),
            _ => Val::Unit,
        }
    }

    fn pat_branch(&mut self, fb: &mut Fb, p: &Pat, at: V, area: Area, t: &Ty, fail: BlockId) {
        let test = |fb: &mut Fb, ok: V| {
            let cont = fb.new_block();
            fb.br(ok, cont, fail);
            fb.switch_to(cont);
        };
        match p {
            Pat::Wild | Pat::Bind(_) => {}
            Pat::Int(n) => {
                let Shape::Scalar(m) = self.lay.shape(t) else { return };
                let v = fb.load(m, at, 0, area);
                let c = fb.iconst(*n as i64);
                let ok = fb.cmp(Cc::Eq, v, c);
                test(fb, ok);
            }
            Pat::Float(x) => {
                let Shape::Scalar(m) = self.lay.shape(t) else { return };
                let v = fb.load(m, at, 0, area);
                let c = fb.fconst(*x, m.cls());
                let ok = fb.v(Cls::I);
                fb.ins(Inst::FCmp { d: ok, cc: FCc::Eq, a: v, b: c });
                test(fb, ok);
            }
            Pat::Bool(b) => {
                let v = fb.load(Mem::U8, at, 0, area);
                let c = fb.iconst(*b as i64);
                let ok = fb.cmp(Cc::Eq, v, c);
                test(fb, ok);
            }
            Pat::Str(s) => {
                let v = fb.load(Mem::I64, at, 0, area);
                let sym = self.str_const(s);
                let c = fb.global(&sym);
                let ok = fb.rt_small("_gale_str_eq", vec![v, c], Effect::pure());
                test(fb, ok);
            }
            Pat::Variant(i, inner) => {
                let tag = fb.load(Mem::U32, at, TAG, area);
                let c = fb.iconst(*i as i64);
                let ok = fb.cmp(Cc::Eq, tag, c);
                test(fb, ok);
                let vt = self.prog.variants(t).unwrap()[*i].clone();
                let payload = fb.lea(at, PAYLOAD);
                self.pat_branch(fb, inner, payload, area, &vt, fail);
            }
            Pat::Struct(fields) => {
                let ftys = self.prog.fields(t).unwrap();
                let lay = self.lay.layout(t);
                for (i, fp) in fields {
                    let p = fb.lea(at, lay.fields[*i] as i32);
                    self.pat_branch(fb, fp, p, area, &ftys[*i].1.clone(), fail);
                }
            }
        }
    }

    fn pat_bind(&mut self, fb: &mut Fb, p: &Pat, at: V, area: Area, t: &Ty) {
        match p {
            Pat::Bind(l) => {
                let view = self.load_val(fb, at, area, t);
                let v = self.copy_val(fb, view, t);
                self.bind_owned(fb, *l, t, v);
            }
            Pat::Variant(i, inner) => {
                let vt = self.prog.variants(t).unwrap()[*i].clone();
                let payload = fb.lea(at, PAYLOAD);
                self.pat_bind(fb, inner, payload, area, &vt);
            }
            Pat::Struct(fields) => {
                let ftys = self.prog.fields(t).unwrap();
                let lay = self.lay.layout(t);
                for (i, fp) in fields {
                    let p = fb.lea(at, lay.fields[*i] as i32);
                    self.pat_bind(fb, fp, p, area, &ftys[*i].1.clone());
                }
            }
            _ => {}
        }
    }

    /// Calls a function that can fail. Returns the failure flag, the
    /// address of the result memory, its area, the error type and the signature.
    #[allow(clippy::type_complexity)]
    fn failing_call(&mut self, fb: &mut Fb, call: &Expr) -> ((V, V, Area), Ty, Sig) {
        let ExprKind::Call { callee: Callee::Fn { id, targs }, args } = &call.kind else { unreachable!() };
        let targs: Vec<Ty> = targs.iter().map(|t| fb.conc(t)).collect();
        let (id, targs) = self.prog.specialize_call(*id, targs);
        let s = self.fn_subst(id, &targs);
        let def = &self.prog.fns[id];
        let ret = def.ret.subst(&s);
        let err_t = def.throws.as_ref().unwrap().subst(&s);
        let sig = self.sig(&ret, Some(&err_t));
        let slot = fb.slot(sig.res_size, 8);
        let res = fb.slot_addr(slot);
        let failed = if let FnKind::Intrinsic(key) = &def.kind {
            let key = key.clone();
            self.failing_intrinsic(fb, &key, args, res, &sig, Area::Slot(slot))
        } else {
            let name = self.instance(id, &targs);
            let (vals, cleanup, effect) =
                self.call_args(fb, &def.params.iter().map(|p| (p.mode, p.ty.subst(&s))).collect::<Vec<_>>(), args);
            let mut all = vec![res];
            all.extend(vals);
            let mut effect = effect;
            effect.areas.push(Area::Slot(slot));
            let r = fb.call(Target::Direct(name), all, Some(Cls::I), effect).unwrap();
            self.cleanup_args(fb, cleanup);
            r
        };
        ((failed, res, Area::Slot(slot)), err_t, sig)
    }

    fn lower_catch(&mut self, fb: &mut Fb, body: &Expr, arms: &[Arm], t: &Ty, span: Span) -> Val {
        let ((failed, res, area), err_t, sig) = self.failing_call(fb, body);
        let body_t = fb.conc(&body.ty);
        let end = fb.new_block();
        let r = self.lay.cls(t).map(|c| fb.block_param(end, c));
        let (err_b, ok_b) = (fb.new_block(), fb.new_block());
        fb.br(failed, err_b, ok_b);
        fb.switch_to(ok_b);
        let ok = self.load_val(fb, res, area, &body_t);
        let ok = self.copy_owned_view(fb, ok, &body_t);
        let ok = self.coerce_value(fb, ok, &body_t, t);
        let ok = self.copy_to_slot_if_mem(fb, ok, t);
        fb.jump(end, r.map(|_| vec![ok.v()]).unwrap_or_default());
        fb.switch_to(err_b);
        self.push_scope(fb);
        let ep = fb.lea(res, sig.err_off as i32);
        let owner = if self.lay.needs_rc(&err_t) {
            let s = self.owned_slot(fb, &err_t);
            let sa = fb.slot_addr(s);
            self.copy_mem(fb, sa, Area::Slot(s), ep, area, &err_t);
            (sa, Area::Slot(s))
        } else {
            (ep, area)
        };
        let v = self.arms(fb, owner.0, owner.1, &err_t, arms, t, span);
        self.pop_scope(fb);
        if !fb.is_done() {
            fb.jump(end, r.map(|_| vec![v.v()]).unwrap_or_default());
        }
        fb.switch_to(end);
        match (r, self.lay.shape(t)) {
            (Some(x), Shape::Mem) => Val::M(x, Area::Heap),
            (Some(x), _) => Val::S(x),
            _ => Val::Unit,
        }
    }

    // ---------- Closures ----------

    fn closure(&mut self, fb: &mut Fb, fp: V, env: V) -> Val {
        let (a, area) = self.temp_slot(fb, &check::types::fn_ty(vec![], Ty::Void));
        fb.store(Mem::I64, a, 0, fp, area);
        fb.store(Mem::I64, a, 8, env, area);
        Val::M(a, area)
    }

    fn fn_wrapper(&mut self, id: FnId, targs: Vec<Ty>) -> String {
        if let Some(n) = self.wrappers.get(&(id, targs.clone())) {
            return n.clone();
        }
        let target = self.instance(id, &targs);
        let s = self.fn_subst(id, &targs);
        let def = &self.prog.fns[id];
        let ret = def.ret.subst(&s);
        let sig = self.sig(&ret, None);
        let name = self.unique_name(&format!("{}.value", self.prog.fn_display(id)));
        self.wrappers.insert((id, targs), name.clone());
        let mut fb = Fb::new(name.clone(), def.file);
        fb.f.ret = sig.ret;
        let mut args = Vec::new();
        if sig.ret_ptr {
            args.push(fb.param(Cls::I));
        }
        let _env = fb.param(Cls::I);
        for p in &def.params {
            let t = p.ty.subst(&s);
            let c = if p.mode == ParamMode::Inout { Some(Cls::I) } else { self.lay.cls(&t) };
            if let Some(c) = c {
                args.push(fb.param(c));
            }
        }
        let r = fb.call(Target::Direct(target), args, sig.ret, Effect::all(vec![]));
        fb.terminate(Term::Ret(r));
        self.module.funcs.push(fb.f);
        name
    }

    fn lambda(&mut self, fb: &mut Fb, id: LambdaId) -> Val {
        let def = &self.prog.lambdas[id];
        let mut key: Vec<(usize, Ty)> = fb.subst.iter().map(|(k, v)| (*k, v.clone())).collect();
        key.sort();
        let caps = def.captures.clone();
        let (fname, drop) = match self.lambdas.get(&(id, key.clone())) {
            Some(x) => x.clone(),
            None => {
                let name = self.unique_name("lambda");
                let drop = if caps.iter().any(|(_, e)| self.lay.needs_rc(&e.ty.subst(&fb.subst))) {
                    Some(self.env_drop(id, &fb.subst))
                } else {
                    None
                };
                self.lambdas.insert((id, key), (name.clone(), drop.clone()));
                self.lambda_queue.push_back((id, fb.subst.clone(), name.clone(), fb.file));
                (name, drop)
            }
        };
        let fp = fb.global(&fname);
        if caps.is_empty() {
            let z = fb.iconst(0);
            return self.closure(fb, fp, z);
        }
        let (offs, size) = self.env_layout(&caps, &fb.subst);
        let size_v = fb.iconst(size as i64);
        let drop_v = match &drop {
            Some(d) => fb.global(d),
            None => fb.iconst(0),
        };
        let env = fb.rt("_gale_obj_new", vec![size_v, drop_v], Some(Cls::I), Effect::pure()).unwrap();
        for (i, (_, e)) in caps.iter().enumerate() {
            let t = e.ty.subst(&fb.subst);
            let v = self.expr(fb, e);
            let p = fb.lea(env, offs[i] as i32);
            self.store_val(fb, p, Area::Heap, &t, v);
        }
        self.closure(fb, fp, env)
    }

    fn env_drop(&mut self, id: LambdaId, s: &Subst) -> String {
        let caps = self.prog.lambdas[id].captures.clone();
        let (offs, _) = self.env_layout(&caps, s);
        let name = self.unique_name("lambda.drop");
        let mut fb = Fb::new(name.clone(), 0);
        let env = fb.param(Cls::I);
        for (i, (_, e)) in caps.iter().enumerate() {
            let t = e.ty.subst(s);
            if self.lay.needs_rc(&t) {
                let p = fb.lea(env, offs[i] as i32);
                self.drop_at(&mut fb, p, Area::Heap, &t);
            }
        }
        fb.terminate(Term::Ret(None));
        self.module.funcs.push(fb.f);
        name
    }

    // ---------- Calls ----------

    /// Evaluates arguments. Value arguments are borrowed. If the call also
    /// passes the same variable as `inout`, the value is copied first.
    /// Returns the registers, the owned temporaries to drop after the call,
    /// and the call's effect.
    #[allow(clippy::type_complexity)]
    fn call_args(&mut self, fb: &mut Fb, params: &[(ParamMode, Ty)], args: &[Arg]) -> (Vec<V>, Vec<(Val, Ty)>, Effect) {
        let inout_roots: Vec<LocalId> = args
            .iter()
            .filter_map(|a| match a {
                Arg::Inout(p) => Some(p.root),
                _ => None,
            })
            .collect();
        let mut vals: Vec<Option<V>> = vec![None; args.len()];
        let mut cleanup = Vec::new();
        for (i, a) in args.iter().enumerate() {
            if let Arg::Value(e) = a {
                let t = fb.conc(&e.ty);
                let shares_root = borrowed_root(e).is_some_and(|r| inout_roots.contains(&r));
                let (v, own) = if shares_root {
                    let v = self.expr(fb, e);
                    (v, true)
                } else {
                    self.borrow(fb, e)
                };
                let v = if fb.conc(&e.ty) == Ty::Never { self.zero_val(fb, &params[i].1) } else { v };
                if own {
                    cleanup.push((v, t));
                }
                vals[i] = match v {
                    Val::Unit => None,
                    x => Some(x.v()),
                };
            }
        }
        let mut areas = Vec::new();
        for (i, a) in args.iter().enumerate() {
            if let Arg::Inout(p) = a
                && let Some((addr, area)) = self.place_addr(fb, p, true)
            {
                vals[i] = Some(addr);
                areas.push(area);
            }
        }
        let effect = if areas.is_empty() { Effect::no_arrays(vec![]) } else { Effect::all(areas) };
        (vals.into_iter().flatten().collect(), cleanup, effect)
    }

    fn cleanup_args(&mut self, fb: &mut Fb, cleanup: Vec<(Val, Ty)>) {
        for (v, t) in cleanup {
            self.drop_val(fb, v, &t);
        }
    }

    fn call(&mut self, fb: &mut Fb, callee: &Callee, args: &[Arg], ret: &Ty, span: Span) -> (Val, bool) {
        let (id, targs) = match callee {
            Callee::Fn { id, targs } => self.prog.specialize_call(*id, targs.iter().map(|t| fb.conc(t)).collect()),
            Callee::Interface { self_ty, name, .. } => {
                let concrete = fb.conc(self_ty);
                let (fid, s) = self.prog.lookup_methods(&concrete, name).into_iter().next().expect("method");
                let targs =
                    self.prog.fns[fid].generics.iter().map(|g| s.get(g).cloned().unwrap_or(Ty::Error)).collect();
                (fid, targs)
            }
            Callee::Value(f) => {
                let ft = fb.conc(&f.ty);
                let Ty::Fn(fty) = ft.clone() else { unreachable!() };
                let (clo, own) = self.borrow(fb, f);
                let params: Vec<(ParamMode, Ty)> = fty.params.clone();
                let (vals, cleanup, effect) = self.call_args(fb, &params, args);
                let ca = clo.v();
                let fp = fb.load(Mem::I64, ca, 0, val_area(clo));
                let env = fb.load(Mem::I64, ca, 8, val_area(clo));
                let sig = self.sig(&fty.ret, None);
                let mut all = Vec::new();
                let res = if sig.ret_ptr {
                    let (a, area) = self.temp_slot(fb, &fty.ret);
                    all.push(a);
                    Some((a, area))
                } else {
                    None
                };
                all.push(env);
                all.extend(vals);
                let mut effect = effect;
                if let Some((_, area)) = res {
                    effect.areas.push(area);
                }
                let r = fb.call(Target::Indirect(fp), all, sig.ret, effect);
                self.cleanup_args(fb, cleanup);
                if own {
                    self.drop_val(fb, clo, &ft);
                }
                if *ret == Ty::Never {
                    fb.terminate(Term::Unreachable);
                    fb.dead();
                }
                return match (r, res) {
                    (Some(x), _) => (Val::S(x), true),
                    (None, Some((a, area))) => (Val::M(a, area), true),
                    _ => (Val::Unit, true),
                };
            }
        };
        let def = &self.prog.fns[id];
        if let FnKind::Intrinsic(key) = &def.kind {
            let key = key.clone();
            return (self.intrinsic(fb, &key, &targs, args, ret, span), true);
        }
        let s = self.fn_subst(id, &targs);
        let params: Vec<(ParamMode, Ty)> = def.params.iter().map(|p| (p.mode, p.ty.subst(&s))).collect();
        let fret = def.ret.subst(&s);
        let name = self.instance(id, &targs);
        let sig = self.sig(&fret, None);
        let (vals, cleanup, effect) = self.call_args(fb, &params, args);
        let mut all = Vec::new();
        let res = if sig.ret_ptr {
            let (a, area) = self.temp_slot(fb, &fret);
            all.push(a);
            Some((a, area))
        } else {
            None
        };
        all.extend(vals);
        // A C function can write through an integer or a pointer, even
        // without an inout argument.
        let mut effect = if def.kind == FnKind::ExternC { Effect::raw() } else { effect };
        if let Some((_, area)) = res {
            effect.areas.push(area);
        }
        if *ret == Ty::Never {
            effect.noreturn = true;
        }
        let r = fb.call(Target::Direct(name), all, sig.ret, effect);
        let r = if def.kind == FnKind::ExternC { r.map(|v| fb.extend_c_value(v, &fret)) } else { r };
        self.cleanup_args(fb, cleanup);
        match (r, res) {
            (Some(x), _) => (Val::S(x), true),
            (None, Some((a, area))) => (Val::M(a, area), true),
            _ => (Val::Unit, true),
        }
    }

    /// Element helpers for an array: copy and drop functions, or 0.
    pub fn elem_fns(&mut self, fb: &mut Fb, t: &Ty) -> (V, V) {
        if !self.lay.needs_rc(t) {
            let z = fb.iconst(0);
            return (z, z);
        }
        let c = self.helper("copy", t);
        let d = self.helper("drop", t);
        (fb.global(&c), fb.global(&d))
    }

    pub fn copy_at(&mut self, fb: &mut Fb, at: V, area: Area, t: &Ty) {
        if !self.lay.needs_rc(t) {
            return;
        }
        if self.lay.is_handle(t) {
            let v = fb.load(Mem::I64, at, 0, area);
            fb.ins(Inst::Retain { p: v, kind: self.lay.rc_kind(t) });
            return;
        }
        if let Ty::Fn(_) = t {
            let env = fb.load(Mem::I64, at, 8, area);
            fb.ins(Inst::Retain { p: env, kind: RcKind::Obj });
            return;
        }
        if self.prog.fields(t).is_some() {
            let lay = self.lay.layout(t);
            for (i, (_, ft)) in self.prog.fields(t).unwrap().iter().enumerate() {
                if self.lay.needs_rc(ft) {
                    let p = fb.lea(at, lay.fields[i] as i32);
                    self.copy_at(fb, p, area, ft);
                }
            }
            return;
        }
        let f = self.helper("copy", t);
        fb.call(Target::Direct(f), vec![at], None, Effect::no_arrays(vec![]));
    }

    pub fn drop_at(&mut self, fb: &mut Fb, at: V, area: Area, t: &Ty) {
        if !self.lay.needs_rc(t) {
            return;
        }
        if self.lay.is_handle(t) {
            let v = fb.load(Mem::I64, at, 0, area);
            fb.ins(Inst::Release { p: v, kind: self.lay.rc_kind(t) });
            return;
        }
        if let Ty::Fn(_) = t {
            let env = fb.load(Mem::I64, at, 8, area);
            fb.ins(Inst::Release { p: env, kind: RcKind::Obj });
            return;
        }
        if self.prog.fields(t).is_some() {
            let lay = self.lay.layout(t);
            for (i, (_, ft)) in self.prog.fields(t).unwrap().iter().enumerate() {
                if self.lay.needs_rc(ft) {
                    let p = fb.lea(at, lay.fields[i] as i32);
                    self.drop_at(fb, p, area, ft);
                }
            }
            return;
        }
        let f = self.helper("drop", t);
        fb.call(Target::Direct(f), vec![at], None, Effect::no_arrays(vec![]));
    }

    /// The text of a value, as an owned string.
    pub fn stringify(&mut self, fb: &mut Fb, v: Val, t: &Ty) -> V {
        if *t == Ty::Str {
            let x = v.v();
            fb.ins(Inst::Retain { p: x, kind: RcKind::Str });
            return x;
        }
        let sb = fb.rt("_gale_sb_new", vec![], Some(Cls::I), Effect::pure()).unwrap();
        self.append_text(fb, sb, v, t);
        fb.rt("_gale_sb_finish", vec![sb], Some(Cls::I), Effect::pure()).unwrap()
    }

    fn append_text(&mut self, fb: &mut Fb, sb: V, v: Val, t: &Ty) {
        if *t == Ty::Str {
            fb.rt("_gale_sb_str", vec![sb, v.v()], None, Effect::pure());
            return;
        }
        let a = self.addr_of(fb, v, t);
        let f = self.helper("fmt", t);
        let z = fb.iconst(0);
        fb.call(Target::Direct(f), vec![a, sb, z], None, Effect::pure());
    }

    /// The symbol of a generated helper. It is made later, from the queue.
    pub fn helper(&mut self, kind: &'static str, t: &Ty) -> String {
        if let Some(n) = self.helpers.get(&(kind, t.clone())) {
            return n.clone();
        }
        let name = self.unique_name(&format!("{kind}.{}", self.prog.display(t)));
        self.helpers.insert((kind, t.clone()), name.clone());
        self.helper_queue.push_back((kind, t.clone(), name.clone()));
        name
    }
}

/// The local that a borrowed view of the expression points into.
fn borrowed_root(e: &Expr) -> Option<LocalId> {
    match &e.kind {
        ExprKind::Read(p) => Some(p.root),
        ExprKind::Field(x, _) | ExprKind::Index(x, _) | ExprKind::Narrow(x) | ExprKind::SharedGet(x) => {
            borrowed_root(x)
        }
        _ => None,
    }
}

pub fn val_area(v: Val) -> Area {
    match v {
        Val::M(_, a) => a,
        _ => Area::Heap,
    }
}

/// Calls `f` for each callee in a block, also inside nested expressions.
fn for_each_call(b: &Block, f: &mut impl FnMut(&Callee)) {
    fn expr(e: &Expr, f: &mut dyn FnMut(&Callee)) {
        match &e.kind {
            ExprKind::Call { callee, args } => {
                f(callee);
                if let Callee::Value(x) = callee {
                    expr(x, f);
                }
                for a in args {
                    if let Arg::Value(x) = a {
                        expr(x, f)
                    }
                }
            }
            ExprKind::Array(xs) | ExprKind::Struct(xs) | ExprKind::Concat(xs) => xs.iter().for_each(|x| expr(x, f)),
            ExprKind::Unary(_, x)
            | ExprKind::Field(x, _)
            | ExprKind::Inject { value: x, .. }
            | ExprKind::Widen(x)
            | ExprKind::Narrow(x)
            | ExprKind::IsVariant { value: x, .. }
            | ExprKind::Cast(x)
            | ExprKind::ToString(x)
            | ExprKind::Try(x)
            | ExprKind::SharedGet(x)
            | ExprKind::Len(x) => expr(x, f),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) | ExprKind::Coalesce(a, b) => {
                expr(a, f);
                expr(b, f)
            }
            ExprKind::Assign { value, .. } => expr(value, f),
            ExprKind::Match { scrutinee, arms } => {
                expr(scrutinee, f);
                arms.iter().for_each(|a| expr(&a.body, f))
            }
            ExprKind::Catch { body, arms } => {
                expr(body, f);
                arms.iter().for_each(|a| expr(&a.body, f))
            }
            ExprKind::Block(b) => block(b, f),
            ExprKind::If { cond, then, else_ } => {
                expr(cond, f);
                expr(then, f);
                expr(else_, f)
            }
            _ => {}
        }
    }
    fn block(b: &Block, f: &mut dyn FnMut(&Callee)) {
        for s in &b.stmts {
            match s {
                Stmt::Let(_, e) | Stmt::Expr(e) | Stmt::Throw(e) => expr(e, f),
                Stmt::Return(Some(e)) => expr(e, f),
                Stmt::If { cond, then, else_ } => {
                    expr(cond, f);
                    block(then, f);
                    if let Some(e) = else_ {
                        block(e, f)
                    }
                }
                Stmt::While { cond, body, step } => {
                    expr(cond, f);
                    block(body, f);
                    if let Some(s) = step {
                        expr(s, f)
                    }
                }
                Stmt::ForOf { iter, body, .. } => {
                    expr(iter, f);
                    block(body, f)
                }
                Stmt::Block(b) => block(b, f),
                _ => {}
            }
        }
        if let Some(t) = &b.tail {
            expr(t, f)
        }
    }
    block(b, f)
}
