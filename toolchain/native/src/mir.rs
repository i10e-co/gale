//! The intermediate form of the native code generator.
//!
//! A function is a list of blocks in SSA form: each value has exactly one
//! definition. Blocks take parameters in place of phi nodes. Values live in
//! one of three register classes. Aggregates (structs, unions, closures)
//! live in memory, in stack slots or on the heap.
//!
//! Each memory access names the `Area` it touches. The areas carry facts
//! that only Gale guarantees, for example that a store to array elements
//! never changes an array length, and that the variable behind an `inout`
//! parameter is reachable through no other pointer. The optimizer uses
//! these facts to move work out of loops.

use std::fmt;

pub type V = u32;
pub type BlockId = u32;
pub type SlotId = u32;

/// The register class of a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cls {
    /// A 64-bit integer register. Narrower integers are kept sign- or
    /// zero-extended to 64 bits, by their Gale type.
    I,
    F64,
    F32,
}

/// The width and kind of a memory access.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mem {
    U8,
    S8,
    U16,
    S16,
    U32,
    S32,
    I64,
    F32,
    F64,
}

impl Mem {
    pub fn size(self) -> u32 {
        match self {
            Mem::U8 | Mem::S8 => 1,
            Mem::U16 | Mem::S16 => 2,
            Mem::U32 | Mem::S32 | Mem::F32 => 4,
            Mem::I64 | Mem::F64 => 8,
        }
    }

    pub fn cls(self) -> Cls {
        match self {
            Mem::F32 => Cls::F32,
            Mem::F64 => Cls::F64,
            _ => Cls::I,
        }
    }
}

/// Which memory an access touches. Two accesses of different areas never
/// overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Area {
    /// A stack slot of this function.
    Slot(SlotId),
    /// The value behind `inout` parameter number n. Gale guarantees that no
    /// other pointer in the function reaches it.
    Inout(u32),
    /// The reference count of any heap object.
    RcCount,
    /// The length field of any array.
    ArrLen,
    /// The capacity field of any array.
    ArrCap,
    /// The elements of any array.
    ArrData,
    /// Memory that never changes after it is made: string bytes, string
    /// lengths, closure environments, and borrowed parameters.
    Frozen,
    /// Other heap memory, such as the value in a mutex. Any call can change it.
    Heap,
}

/// What a call can change, apart from the memory that it allocates itself.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Effect {
    /// The lengths, capacities and elements of arrays.
    pub arrays: bool,
    /// Reference counts.
    pub rc: bool,
    /// Other heap memory, such as the value in a mutex.
    pub heap: bool,
    /// Specific slots and `inout` areas whose address the call receives.
    pub areas: Vec<Area>,
    /// A raw address can also alias escaped slots, inout places and arrays
    /// that are not named by the signature.
    pub raw: bool,
    /// The call never returns.
    pub noreturn: bool,
}

impl Effect {
    /// Changes nothing that the caller can see: string functions, printing.
    pub fn pure() -> Effect {
        Effect::default()
    }

    /// A Gale function without `inout` arguments. It can change reference
    /// counts and heap memory, but no array and no memory of the caller.
    pub fn no_arrays(areas: Vec<Area>) -> Effect {
        Effect { rc: true, heap: true, areas, ..Default::default() }
    }

    /// A call that can change arrays, and the given areas.
    pub fn all(areas: Vec<Area>) -> Effect {
        Effect { arrays: true, rc: true, heap: true, areas, ..Default::default() }
    }

    pub fn raw() -> Effect {
        Effect { raw: true, ..Effect::all(vec![]) }
    }

    pub fn noreturn() -> Effect {
        Effect { noreturn: true, ..Effect::all(Vec::new()) }
    }

    /// True if a call with this effect can change memory in `a`.
    pub fn writes(&self, a: Area) -> bool {
        if self.raw {
            return true;
        }
        match a {
            Area::Frozen => false,
            Area::RcCount => self.rc,
            Area::ArrLen | Area::ArrCap | Area::ArrData => self.arrays,
            Area::Heap => self.heap,
            Area::Slot(_) | Area::Inout(_) => self.areas.contains(&a),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IOp {
    Add,
    Sub,
    Mul,
    SDiv,
    UDiv,
    SRem,
    URem,
    And,
    Or,
    Xor,
    Shl,
    LShr,
    AShr,
    /// The high 64 bits of the 128-bit signed product.
    MulHS,
    /// The high 64 bits of the 128-bit unsigned product.
    MulHU,
}

/// Float operations with one operand, each one AArch64 instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FUn {
    Sqrt,
    Abs,
    Floor,
    Ceil,
    Round,
}

/// Integer conditions for comparisons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cc {
    Eq,
    Ne,
    Slt,
    Sle,
    Sgt,
    Sge,
    Ult,
    Ule,
    Ugt,
    Uge,
}

impl Cc {
    pub fn invert(self) -> Cc {
        match self {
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

    pub fn swap(self) -> Cc {
        match self {
            Cc::Eq => Cc::Eq,
            Cc::Ne => Cc::Ne,
            Cc::Slt => Cc::Sgt,
            Cc::Sle => Cc::Sge,
            Cc::Sgt => Cc::Slt,
            Cc::Sge => Cc::Sle,
            Cc::Ult => Cc::Ugt,
            Cc::Ule => Cc::Uge,
            Cc::Ugt => Cc::Ult,
            Cc::Uge => Cc::Ule,
        }
    }

    pub fn eval(self, a: i64, b: i64) -> bool {
        match self {
            Cc::Eq => a == b,
            Cc::Ne => a != b,
            Cc::Slt => a < b,
            Cc::Sle => a <= b,
            Cc::Sgt => a > b,
            Cc::Sge => a >= b,
            Cc::Ult => (a as u64) < (b as u64),
            Cc::Ule => (a as u64) <= (b as u64),
            Cc::Ugt => (a as u64) > (b as u64),
            Cc::Uge => (a as u64) >= (b as u64),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FOp {
    Add,
    Sub,
    Mul,
    Div,
}

/// Float conditions. All are ordered (false for NaN), except `Ne`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FCc {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Conv {
    /// Sign-extends the low n bits.
    Sext(u8),
    /// Zero-extends the low n bits.
    Zext(u8),
    SToF,
    UToF,
    /// Float to signed integer, rounding toward zero.
    FToS,
    FToU,
    /// f32 to f64.
    FExt,
    /// f64 to f32.
    FTrunc,
    /// The bits of an f64 as an integer.
    FBits,
}

/// The width of a checked integer operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IntTy {
    pub bits: u8,
    pub signed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RcKind {
    Str,
    Arr,
    Obj,
}

/// Like a call for escape analysis and memory ordering, but emitted inline.
/// Raw addresses need not belong to any one of the optimizer's typed areas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryOp {
    Load(Mem),
    Store(Mem),
    Copy(u32),
    AtomicLoad,
    AtomicStore,
    AtomicAdd,
    AtomicCas,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Direct(String),
    Indirect(V),
    Memory(MemoryOp),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Inst {
    Iconst {
        d: V,
        v: i64,
    },
    /// The bits of an f64, or of an f32 in the low 32 bits.
    Fconst {
        d: V,
        bits: u64,
    },
    Copy {
        d: V,
        s: V,
    },
    Bin {
        d: V,
        op: IOp,
        a: V,
        b: V,
    },
    /// Add, Sub or Mul at the width of `ty`. Stops the program with `trap`
    /// if the result does not fit.
    Checked {
        d: V,
        op: IOp,
        a: V,
        b: V,
        ty: IntTy,
        trap: u32,
    },
    Cmp {
        d: V,
        cc: Cc,
        a: V,
        b: V,
    },
    FBin {
        d: V,
        op: FOp,
        a: V,
        b: V,
    },
    FNeg {
        d: V,
        s: V,
    },
    FUnary {
        d: V,
        op: FUn,
        s: V,
    },
    FCmp {
        d: V,
        cc: FCc,
        a: V,
        b: V,
    },
    Conv {
        d: V,
        op: Conv,
        s: V,
    },
    Select {
        d: V,
        c: V,
        a: V,
        b: V,
    },
    /// `handle` promises that, wherever the address is valid, the loaded
    /// value is a valid heap pointer. The optimizer may then move loads
    /// through it out of a loop.
    Load {
        d: V,
        ty: Mem,
        addr: V,
        off: i32,
        area: Area,
        handle: bool,
    },
    Store {
        ty: Mem,
        addr: V,
        off: i32,
        v: V,
        area: Area,
    },
    /// `d = addr + index * scale + off`.
    Lea {
        d: V,
        addr: V,
        index: Option<V>,
        scale: u32,
        off: i32,
    },
    SlotAddr {
        d: V,
        slot: SlotId,
    },
    /// The address of a symbol: a function or constant data.
    Global {
        d: V,
        sym: String,
    },
    Call {
        d: Option<V>,
        f: Target,
        args: Vec<V>,
        effect: Effect,
        ret_bits: u8,
    },
    /// Stops the program with `trap` if `c` is not 0.
    TrapIf {
        c: V,
        trap: u32,
    },
    /// Stops the program if `i >= len` as unsigned numbers.
    IndexCheck {
        i: V,
        len: V,
        loc: u32,
    },
    Retain {
        p: V,
        kind: RcKind,
    },
    Release {
        p: V,
        kind: RcKind,
    },
    /// Copy-on-write: gives the array in the cell at `cell` its own buffer.
    Unique {
        cell: V,
        area: Area,
    },
    MemCopy {
        dst: V,
        src: V,
        size: u32,
        dst_area: Area,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Term {
    Jump(BlockId, Vec<V>),
    Br { c: V, t: BlockId, targs: Vec<V>, f: BlockId, fargs: Vec<V> },
    Switch { v: V, cases: Vec<(i64, BlockId)>, default: BlockId },
    Ret(Option<V>),
    Unreachable,
}

impl Term {
    pub fn succs(&self) -> Vec<BlockId> {
        match self {
            Term::Jump(b, _) => vec![*b],
            Term::Br { t, f, .. } => vec![*t, *f],
            Term::Switch { cases, default, .. } => {
                let mut v: Vec<BlockId> = cases.iter().map(|c| c.1).collect();
                v.push(*default);
                v
            }
            Term::Ret(_) | Term::Unreachable => vec![],
        }
    }

    pub fn uses(&self) -> Vec<V> {
        match self {
            Term::Jump(_, a) => a.clone(),
            Term::Br { c, targs, fargs, .. } => {
                let mut v = vec![*c];
                v.extend(targs);
                v.extend(fargs);
                v
            }
            Term::Switch { v, .. } => vec![*v],
            Term::Ret(Some(v)) => vec![*v],
            _ => vec![],
        }
    }

    pub fn map_uses(&mut self, f: &mut impl FnMut(V) -> V) {
        match self {
            Term::Jump(_, a) => a.iter_mut().for_each(|x| *x = f(*x)),
            Term::Br { c, targs, fargs, .. } => {
                *c = f(*c);
                targs.iter_mut().for_each(|x| *x = f(*x));
                fargs.iter_mut().for_each(|x| *x = f(*x));
            }
            Term::Switch { v, .. } => *v = f(*v),
            Term::Ret(Some(v)) => *v = f(*v),
            _ => {}
        }
    }

    pub fn map_succs(&mut self, f: &mut impl FnMut(BlockId) -> BlockId) {
        match self {
            Term::Jump(b, _) => *b = f(*b),
            Term::Br { t, f: fb, .. } => {
                *t = f(*t);
                *fb = f(*fb);
            }
            Term::Switch { cases, default, .. } => {
                cases.iter_mut().for_each(|c| c.1 = f(c.1));
                *default = f(*default);
            }
            _ => {}
        }
    }

    /// The arguments passed to successor `i` of `succs()`.
    pub fn args_to(&self, target: BlockId) -> Vec<V> {
        match self {
            Term::Jump(b, a) if *b == target => a.clone(),
            Term::Br { t, targs, .. } if *t == target => targs.clone(),
            Term::Br { f, fargs, .. } if *f == target => fargs.clone(),
            _ => vec![],
        }
    }
}

impl Inst {
    pub fn def(&self) -> Option<V> {
        match self {
            Inst::Iconst { d, .. }
            | Inst::Fconst { d, .. }
            | Inst::Copy { d, .. }
            | Inst::Bin { d, .. }
            | Inst::Checked { d, .. }
            | Inst::Cmp { d, .. }
            | Inst::FBin { d, .. }
            | Inst::FNeg { d, .. }
            | Inst::FUnary { d, .. }
            | Inst::FCmp { d, .. }
            | Inst::Conv { d, .. }
            | Inst::Select { d, .. }
            | Inst::Load { d, .. }
            | Inst::Lea { d, .. }
            | Inst::SlotAddr { d, .. }
            | Inst::Global { d, .. } => Some(*d),
            Inst::Call { d, .. } => *d,
            _ => None,
        }
    }

    pub fn uses(&self) -> Vec<V> {
        let mut v = Vec::new();
        self.for_uses(&mut |x| v.push(x));
        v
    }

    pub fn for_uses(&self, f: &mut impl FnMut(V)) {
        match self {
            Inst::Copy { s, .. } | Inst::FNeg { s, .. } | Inst::FUnary { s, .. } | Inst::Conv { s, .. } => f(*s),
            Inst::Bin { a, b, .. }
            | Inst::Checked { a, b, .. }
            | Inst::Cmp { a, b, .. }
            | Inst::FBin { a, b, .. }
            | Inst::FCmp { a, b, .. } => {
                f(*a);
                f(*b)
            }
            Inst::Select { c, a, b, .. } => {
                f(*c);
                f(*a);
                f(*b)
            }
            Inst::Load { addr, .. } => f(*addr),
            Inst::Store { addr, v, .. } => {
                f(*addr);
                f(*v)
            }
            Inst::Lea { addr, index, .. } => {
                f(*addr);
                if let Some(i) = index {
                    f(*i)
                }
            }
            Inst::Call { f: callee, args, .. } => {
                if let Target::Indirect(p) = callee {
                    f(*p)
                }
                args.iter().for_each(|a| f(*a))
            }
            Inst::TrapIf { c, .. } => f(*c),
            Inst::IndexCheck { i, len, .. } => {
                f(*i);
                f(*len)
            }
            Inst::Retain { p, .. } | Inst::Release { p, .. } => f(*p),
            Inst::Unique { cell, .. } => f(*cell),
            Inst::MemCopy { dst, src, .. } => {
                f(*dst);
                f(*src)
            }
            _ => {}
        }
    }

    pub fn map_uses(&mut self, f: &mut impl FnMut(V) -> V) {
        match self {
            Inst::Copy { s, .. } | Inst::FNeg { s, .. } | Inst::FUnary { s, .. } | Inst::Conv { s, .. } => *s = f(*s),
            Inst::Bin { a, b, .. }
            | Inst::Checked { a, b, .. }
            | Inst::Cmp { a, b, .. }
            | Inst::FBin { a, b, .. }
            | Inst::FCmp { a, b, .. } => {
                *a = f(*a);
                *b = f(*b)
            }
            Inst::Select { c, a, b, .. } => {
                *c = f(*c);
                *a = f(*a);
                *b = f(*b)
            }
            Inst::Load { addr, .. } => *addr = f(*addr),
            Inst::Store { addr, v, .. } => {
                *addr = f(*addr);
                *v = f(*v)
            }
            Inst::Lea { addr, index, .. } => {
                *addr = f(*addr);
                if let Some(i) = index {
                    *i = f(*i)
                }
            }
            Inst::Call { f: callee, args, .. } => {
                if let Target::Indirect(p) = callee {
                    *p = f(*p)
                }
                args.iter_mut().for_each(|a| *a = f(*a))
            }
            Inst::TrapIf { c, .. } => *c = f(*c),
            Inst::IndexCheck { i, len, .. } => {
                *i = f(*i);
                *len = f(*len)
            }
            Inst::Retain { p, .. } | Inst::Release { p, .. } => *p = f(*p),
            Inst::Unique { cell, .. } => *cell = f(*cell),
            Inst::MemCopy { dst, src, .. } => {
                *dst = f(*dst);
                *src = f(*src)
            }
            _ => {}
        }
    }

    pub fn set_def(&mut self, nd: V) {
        match self {
            Inst::Iconst { d, .. }
            | Inst::Fconst { d, .. }
            | Inst::Copy { d, .. }
            | Inst::Bin { d, .. }
            | Inst::Checked { d, .. }
            | Inst::Cmp { d, .. }
            | Inst::FBin { d, .. }
            | Inst::FNeg { d, .. }
            | Inst::FUnary { d, .. }
            | Inst::FCmp { d, .. }
            | Inst::Conv { d, .. }
            | Inst::Select { d, .. }
            | Inst::Load { d, .. }
            | Inst::Lea { d, .. }
            | Inst::SlotAddr { d, .. }
            | Inst::Global { d, .. } => *d = nd,
            Inst::Call { d: Some(d), .. } => *d = nd,
            _ => {}
        }
    }

    /// True if the instruction has no effect besides its result, so it can
    /// be removed when the result is unused, and moved or merged freely.
    pub fn is_pure(&self) -> bool {
        matches!(
            self,
            Inst::Iconst { .. }
                | Inst::Fconst { .. }
                | Inst::Copy { .. }
                | Inst::Cmp { .. }
                | Inst::FBin { .. }
                | Inst::FNeg { .. }
                | Inst::FUnary { .. }
                | Inst::FCmp { .. }
                | Inst::Select { .. }
                | Inst::Lea { .. }
                | Inst::SlotAddr { .. }
                | Inst::Global { .. }
        ) || matches!(self, Inst::Bin { op, .. } if !matches!(op, IOp::SDiv | IOp::UDiv | IOp::SRem | IOp::URem))
            || matches!(self, Inst::Conv { op, .. } if !matches!(op, Conv::FToS | Conv::FToU))
    }
}

#[derive(Debug, Clone)]
pub struct Bb {
    pub params: Vec<V>,
    pub insts: Vec<Inst>,
    pub term: Term,
}

#[derive(Debug, Clone, Copy)]
pub struct Slot {
    pub size: u32,
    pub align: u32,
}

/// A run-time stop: a message and a source location.
#[derive(Debug, Clone)]
pub struct Trap {
    pub msg: String,
    pub loc: String,
}

#[derive(Debug, Clone)]
pub struct Func {
    pub name: String,
    pub params: Vec<V>,
    pub ret: Option<Cls>,
    pub blocks: Vec<Bb>,
    pub slots: Vec<Slot>,
    pub vcls: Vec<Cls>,
    pub traps: Vec<Trap>,
    pub locs: Vec<String>,
    pub exported: bool,
    /// Parameter numbers that are `inout` pointers.
    pub inout_params: Vec<u32>,
}

impl Func {
    pub fn new_value(&mut self, c: Cls) -> V {
        self.vcls.push(c);
        (self.vcls.len() - 1) as V
    }

    pub fn new_block(&mut self) -> BlockId {
        self.blocks.push(Bb { params: Vec::new(), insts: Vec::new(), term: Term::Unreachable });
        (self.blocks.len() - 1) as BlockId
    }

    pub fn preds(&self) -> Vec<Vec<BlockId>> {
        let mut p = vec![Vec::new(); self.blocks.len()];
        for (i, b) in self.blocks.iter().enumerate() {
            for s in b.term.succs() {
                if !p[s as usize].contains(&(i as BlockId)) {
                    p[s as usize].push(i as BlockId);
                }
            }
        }
        p
    }

    pub fn num_insts(&self) -> usize {
        self.blocks.iter().map(|b| b.insts.len()).sum()
    }
}

/// Constant data in the executable.
#[derive(Debug, Clone)]
pub enum Data {
    /// Raw bytes, 8-byte aligned.
    Bytes(Vec<u8>),
    /// A list of 64-bit words, where `Some(sym)` is the address of a symbol.
    Words(Vec<Result<i64, String>>),
}

#[derive(Debug, Default)]
pub struct Module {
    pub funcs: Vec<Func>,
    pub data: Vec<(String, Data)>,
    /// Apple arm64 packs arguments spilled to the stack by their C widths.
    pub c_params: std::collections::HashMap<String, Vec<Mem>>,
    /// Writable words, keyed by source site rather than by monomorphization.
    pub static_words: std::collections::BTreeSet<String>,
    /// True if the program starts threads. Without threads, reference
    /// counts need no atomic instructions.
    pub threads: bool,
}

impl fmt::Display for Func {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ps: Vec<String> = self.params.iter().map(|p| format!("v{p}")).collect();
        writeln!(f, "fn {}({}) -> {:?} {{", self.name, ps.join(", "), self.ret)?;
        for (i, b) in self.blocks.iter().enumerate() {
            let ps: Vec<String> = b.params.iter().map(|p| format!("v{p}")).collect();
            writeln!(f, "b{i}({}):", ps.join(", "))?;
            for inst in &b.insts {
                writeln!(f, "  {inst:?}")?;
            }
            writeln!(f, "  {:?}", b.term)?;
        }
        writeln!(f, "}}")
    }
}
