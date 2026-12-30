//! The AArch64 backend: instruction selection, register allocation and
//! assembly text for macOS on Apple silicon.
//!
//! Register use:
//! - x0-x7, d0-d7: arguments and results. Only moves around calls use them.
//! - x8: unused. x18: reserved by the platform.
//! - x9-x12, d16-d27: allocatable, not saved across calls.
//! - x19-x28, d8-d15: allocatable, saved by the callee.
//! - x13-x17, d28-d31: scratch for spill code and multi-instruction patterns.
//!
//! The allocator is linear scan over one live range per value. A value
//! that lives across a call gets a callee-saved register or a stack slot.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use crate::mir::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum R {
    V(u32),
    X(u8),
    D(u8),
    Sp,
}

#[derive(Debug, Clone)]
enum K {
    /// Assembly lines with placeholders {d0} {u0} {u1} ... A suffix picks
    /// the register view: {u0:w} for the 32-bit view.
    Asm(String),
    Mov,
    Jump(u32),
    Bcc(&'static str, u32),
    Cbnz(u32),
    Cbz(u32),
    /// Test one bit and branch: `tbnz` when `nz`, else `tbz`.
    Tb {
        nz: bool,
        bit: u8,
        l: u32,
    },
    /// A call. `uses` holds the argument values, `defs` the result.
    Call {
        target: CallTarget,
        float_args: Vec<bool>,
        ret: Option<Cls>,
        ret_bits: u8,
    },
    /// Out-of-line stop: TrapIf (uses[0]) or IndexCheck (uses[0], uses[1]).
    Trap {
        kind: TrapKind,
        id: u32,
    },
    Ret,
}

#[derive(Debug, Clone)]
enum CallTarget {
    Sym(String),
    /// The function pointer is the last use.
    Reg,
}

#[derive(Debug, Clone, Copy)]
enum TrapKind {
    If,
    Index,
    /// Stops when the flags meet the condition, set by the instruction before.
    Cc(&'static str),
}

#[derive(Debug, Clone)]
struct MI {
    k: K,
    defs: Vec<R>,
    uses: Vec<R>,
}

#[derive(Clone)]
struct MBlock {
    label: u32,
    insts: Vec<MI>,
    succs: Vec<u32>,
    /// Loop depth, for spill weights.
    depth: u32,
}

const ALLOC_X_CALLER: [u8; 4] = [9, 10, 11, 12];
const ALLOC_X_CALLEE: [u8; 10] = [19, 20, 21, 22, 23, 24, 25, 26, 27, 28];
const ALLOC_D_CALLER: [u8; 12] = [16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27];
const ALLOC_D_CALLEE: [u8; 8] = [8, 9, 10, 11, 12, 13, 14, 15];
const SCRATCH_X: [u8; 3] = [15, 16, 17];
const SCRATCH_D: [u8; 3] = [29, 30, 31];

pub struct Emitter<'m> {
    pub out: String,
    c_params: &'m HashMap<String, Vec<Mem>>,
    standalone: bool,
    func_index: usize,
    threads: bool,
    literals: Vec<(String, u64)>,
    // Only referenced slow paths may introduce runtime dependencies.
    trampolines: std::collections::BTreeSet<String>,
}

/// Incoming and outgoing arguments follow the same Apple arm64 convention:
/// independent integer and floating-point banks, then naturally packed slots.
#[derive(Default)]
struct Arguments {
    integers: u8,
    floats: u8,
    stack: u32,
}

enum Argument {
    Reg(R),
    Stack(u32, Mem),
}

impl Arguments {
    fn next(&mut self, cls: Cls, width: Option<&Mem>) -> Argument {
        let integer = cls == Cls::I;
        let bank = if integer { &mut self.integers } else { &mut self.floats };
        if *bank < 8 {
            let reg = if integer { R::X(*bank) } else { R::D(*bank) };
            *bank += 1;
            return Argument::Reg(reg);
        }
        let mem = width.copied().unwrap_or(match cls {
            Cls::I => Mem::I64,
            Cls::F32 => Mem::F32,
            Cls::F64 => Mem::F64,
        });
        let offset = self.stack.div_ceil(mem.size()) * mem.size();
        self.stack = offset + mem.size();
        Argument::Stack(offset, mem)
    }
}

/// Where a value lives after register allocation.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Loc {
    Reg(R),
    Stack(u32),
}

struct FuncCtx<'a> {
    f: &'a Func,
    vcls: Vec<Cls>,
    consts: HashMap<V, i64>,
    slot_addr: HashMap<V, SlotId>,
    lea_base: HashMap<V, (V, i32)>,
    slot_off: Vec<u32>,
    out_args: u32,
    blocks: Vec<MBlock>,
    cur: usize,
    next_label: u32,
    label_base: u32,
    /// Quotients already emitted in the current block, keyed by signedness
    /// and SSA operands. A remainder can also produce the first quotient.
    quotients: HashMap<(bool, R, R), R>,
    /// Comparisons that only feed the branch at the end of their block.
    fused: HashSet<V>,
    fused_def: HashMap<V, Inst>,
    /// Fused tests of one bit: comparison -> (value, bit).
    tbit: HashMap<V, (V, u8)>,
    /// Instructions folded into a branch, not emitted.
    folded: HashSet<V>,
    /// Element addresses whose users are all loads and stores that can use
    /// the `[base, index, lsl #k]` form: value -> (base, index, scale).
    indexed: HashMap<V, (V, V, u32)>,
    /// Loop depth of each block of the function.
    depth: Vec<u32>,
    cur_depth: u32,
}

impl<'m> Emitter<'m> {
    pub fn new(module: &'m Module, standalone: bool) -> Self {
        Emitter {
            out: String::new(),
            func_index: 0,
            threads: module.threads,
            standalone,
            literals: Vec::new(),
            trampolines: Default::default(),
            c_params: &module.c_params,
        }
    }

    pub fn module(&mut self, m: &Module) {
        // Each function, trampoline and constant is independent. Let Mach-O ld
        // discard the unused parts of a runtime object, not just whole files.
        self.out.push_str("\t.subsections_via_symbols\n\t.section __TEXT,__text,regular,pure_instructions\n");
        for f in &m.funcs {
            self.func(f);
            self.func_index += 1;
        }
        self.trampolines();
        if !m.static_words.is_empty() {
            self.out.push_str("\t.section __DATA,__data\n");
            for name in &m.static_words {
                let _ = writeln!(self.out, "\t.p2align 3\n{name}:\n\t.quad 0");
            }
        }
        self.out.push_str("\t.section __DATA,__const\n");
        for (name, d) in &m.data {
            let _ = writeln!(self.out, "\t.p2align 3\n{name}:");
            match d {
                Data::Bytes(b) => {
                    for chunk in b.chunks(16) {
                        let bytes: Vec<String> = chunk.iter().map(|x| x.to_string()).collect();
                        let _ = writeln!(self.out, "\t.byte {}", bytes.join(","));
                    }
                }
                Data::Words(ws) => {
                    for w in ws {
                        match w {
                            Ok(v) => {
                                let _ = writeln!(self.out, "\t.quad {v}");
                            }
                            Err(s) => {
                                let _ = writeln!(self.out, "\t.quad {s}");
                            }
                        }
                    }
                }
            }
        }
        for (name, bits) in std::mem::take(&mut self.literals) {
            let _ = writeln!(self.out, "\t.p2align 3\n{name}:\n\t.quad {bits}");
        }
    }

    /// Slow paths that keep every allocatable register intact, so inline
    /// reference counting does not count as a call.
    fn trampolines(&mut self) {
        for name in &self.trampolines {
            let o = &mut self.out;
            let _ = writeln!(o, "\t.p2align 2\nl_gale_tramp_{name}:");
            o.push_str("\tstp x29, x30, [sp, #-176]!\n\tmov x29, sp\n");
            o.push_str("\tstp x9, x10, [sp, #16]\n\tstp x11, x12, [sp, #32]\n");
            o.push_str("\tstp d16, d17, [sp, #48]\n\tstp d18, d19, [sp, #64]\n\tstp d20, d21, [sp, #80]\n");
            o.push_str("\tstp d22, d23, [sp, #96]\n\tstp d24, d25, [sp, #112]\n\tstp d26, d27, [sp, #128]\n");
            o.push_str("\tstp x13, x14, [sp, #144]\n\tstr x15, [sp, #160]\n");
            let _ = writeln!(o, "\tbl _gale_{name}");
            o.push_str("\tldp x9, x10, [sp, #16]\n\tldp x11, x12, [sp, #32]\n");
            o.push_str("\tldp d16, d17, [sp, #48]\n\tldp d18, d19, [sp, #64]\n\tldp d20, d21, [sp, #80]\n");
            o.push_str("\tldp d22, d23, [sp, #96]\n\tldp d24, d25, [sp, #112]\n\tldp d26, d27, [sp, #128]\n");
            o.push_str("\tldp x13, x14, [sp, #144]\n\tldr x15, [sp, #160]\n");
            o.push_str("\tldp x29, x30, [sp], #176\n\tret\n");
        }
    }

    fn func(&mut self, f: &Func) {
        let mut cx = FuncCtx {
            f,
            vcls: f.vcls.clone(),
            consts: HashMap::new(),
            slot_addr: HashMap::new(),
            lea_base: HashMap::new(),
            slot_off: Vec::new(),
            out_args: 0,
            blocks: Vec::new(),
            cur: 0,
            next_label: f.blocks.len() as u32,
            label_base: 0,
            quotients: HashMap::new(),
            fused: HashSet::new(),
            fused_def: HashMap::new(),
            tbit: HashMap::new(),
            folded: HashSet::new(),
            indexed: HashMap::new(),
            depth: loop_depths(f),
            cur_depth: 0,
        };
        cx.label_base = 0;
        for b in &f.blocks {
            for i in &b.insts {
                match i {
                    Inst::Iconst { d, v } => {
                        cx.consts.insert(*d, *v);
                    }
                    Inst::SlotAddr { d, slot } => {
                        cx.slot_addr.insert(*d, *slot);
                    }
                    Inst::Lea { d, addr, index: None, off, .. } => {
                        cx.lea_base.insert(*d, (*addr, *off));
                    }
                    Inst::Call { args, .. } => {
                        let ints = args.iter().filter(|a| f.vcls[**a as usize] == Cls::I).count();
                        let floats = args.len() - ints;
                        // Eight bytes per overflow argument is an upper bound
                        // even when a C signature packs narrower arguments.
                        let slots = ints.saturating_sub(8) + floats.saturating_sub(8);
                        cx.out_args = cx.out_args.max(slots as u32 * 8);
                    }
                    _ => {}
                }
            }
        }
        analyze(&mut cx);
        // Slot offsets, after the area for outgoing stack arguments.
        let mut off = cx.out_args;
        for s in &f.slots {
            off = off.div_ceil(s.align.max(1)) * s.align.max(1);
            cx.slot_off.push(off);
            off += s.size;
        }
        let slots_end = off.div_ceil(8) * 8;

        self.select(&mut cx);
        remove_dead(&mut cx);
        let (locs, spill_count, used_callee) = allocate(&cx);
        self.emit(&cx, &locs, slots_end, spill_count, &used_callee);
    }

    // ---------- Instruction selection ----------

    fn select(&mut self, cx: &mut FuncCtx) {
        let f = cx.f;
        let lb = |b: BlockId| b;
        // Entry: move parameters out of argument registers.
        cx.blocks.push(MBlock { label: lb(0), insts: Vec::new(), succs: Vec::new(), depth: cx.depth[0] });
        cx.cur = 0;
        let widths = self.c_params.get(&f.name);
        let mut args = Arguments::default();
        for (i, &p) in f.params.iter().enumerate() {
            match args.next(f.vcls[p as usize], widths.and_then(|w| w.get(i))) {
                Argument::Reg(reg) => push(cx, MI { k: K::Mov, defs: vec![R::V(p)], uses: vec![reg] }),
                Argument::Stack(off, mem) => {
                    let view = if matches!(mem, Mem::U8 | Mem::U16 | Mem::U32) { "{d0:w}" } else { "{d0}" };
                    let text = mem_line(load_op(mem).0, view, "x29", 16 + off as i32, mem.size());
                    push(cx, asm(&text, vec![R::V(p)], vec![]));
                }
            }
        }
        for (bi, b) in f.blocks.iter().enumerate() {
            if bi > 0 {
                cx.cur_depth = cx.depth[bi];
                cx.blocks.push(MBlock {
                    label: lb(bi as u32),
                    insts: Vec::new(),
                    succs: Vec::new(),
                    depth: cx.cur_depth,
                });
                cx.cur = cx.blocks.len() - 1;
            }
            cx.quotients.clear();
            for inst in &b.insts {
                self.inst(cx, inst);
            }
            self.term(cx, &b.term);
        }
    }

    fn inst(&mut self, cx: &mut FuncCtx, inst: &Inst) {
        let f = cx.f;
        let c = |v: V| f.vcls[v as usize];
        match inst {
            Inst::Cmp { d, .. } | Inst::FCmp { d, .. } if cx.fused.contains(d) => {}
            Inst::Bin { d, .. } if cx.folded.contains(d) => {}
            // Each use gets its own copy of a short constant, in `push`.
            Inst::Iconst { d, v } => {
                if mov_imm("x0", *v).len() > 1 {
                    let text = mov_imm("{d0}", *v).join("\n\t");
                    cx.blocks[cx.cur].insts.push(asm(&text, vec![R::V(*d)], vec![]));
                }
            }
            Inst::Fconst { d, bits } => {
                let x = if c(*d) == Cls::F32 { f32::from_bits(*bits as u32) as f64 } else { f64::from_bits(*bits) };
                if *bits == 0 {
                    let z = if c(*d) == Cls::F32 { "fmov {d0}, wzr" } else { "fmov {d0}, xzr" };
                    push(cx, asm(z, vec![R::V(*d)], vec![]));
                } else if fmov_imm(x) {
                    push(cx, asm(&format!("fmov {{d0}}, #{x:?}"), vec![R::V(*d)], vec![]));
                } else {
                    let name = format!("Lfc{}_{}", self.func_index, self.literals.len());
                    self.literals.push((name.clone(), *bits));
                    push(
                        cx,
                        asm(
                            &format!("adrp x14, {name}@PAGE\n\tldr {{d0}}, [x14, {name}@PAGEOFF]"),
                            vec![R::V(*d)],
                            vec![],
                        ),
                    );
                }
            }
            Inst::Copy { d, s } => push(cx, MI { k: K::Mov, defs: vec![R::V(*d)], uses: vec![R::V(*s)] }),
            Inst::Bin { d, op, a, b } => {
                let imm = cx.consts.get(b).copied();
                let (d, a, b) = (R::V(*d), R::V(*a), R::V(*b));
                match op {
                    IOp::Add | IOp::Sub if imm.is_some_and(|i| (0..4096).contains(&i)) => {
                        let m = if *op == IOp::Add { "add" } else { "sub" };
                        push(cx, asm(&format!("{m} {{d0}}, {{u0}}, #{}", imm.unwrap()), vec![d], vec![a]));
                    }
                    IOp::Shl | IOp::LShr | IOp::AShr if imm.is_some_and(|i| (0..64).contains(&i)) => {
                        let m = match op {
                            IOp::Shl => "lsl",
                            IOp::LShr => "lsr",
                            _ => "asr",
                        };
                        push(cx, asm(&format!("{m} {{d0}}, {{u0}}, #{}", imm.unwrap()), vec![d], vec![a]));
                    }
                    IOp::And if imm.is_some_and(|i| i > 0 && ((i as u64) + 1).is_power_of_two()) => {
                        push(cx, asm(&format!("and {{d0}}, {{u0}}, #{}", imm.unwrap()), vec![d], vec![a]));
                    }
                    IOp::SDiv | IOp::UDiv | IOp::SRem | IOp::URem => {
                        // The MIR's zero and overflow traps stay in place. Only
                        // share the non-trapping machine divide, in either order.
                        let signed = matches!(op, IOp::SDiv | IOp::SRem);
                        let rem = matches!(op, IOp::SRem | IOp::URem);
                        let key = (signed, a, b);
                        let q = if let Some(&q) = cx.quotients.get(&key) {
                            q
                        } else {
                            let q = if rem { R::V(new_vreg(cx, Cls::I)) } else { d };
                            let m = if signed { "sdiv" } else { "udiv" };
                            push(cx, asm(&format!("{m} {{d0}}, {{u0}}, {{u1}}"), vec![q], vec![a, b]));
                            cx.quotients.insert(key, q);
                            q
                        };
                        if rem {
                            push(cx, asm("msub {d0}, {u0}, {u1}, {u2}", vec![d], vec![q, b, a]));
                        } else if q != d {
                            push(cx, MI { k: K::Mov, defs: vec![d], uses: vec![q] });
                        }
                    }
                    _ => {
                        let m = match op {
                            IOp::Add => "add",
                            IOp::Sub => "sub",
                            IOp::Mul => "mul",
                            IOp::And => "and",
                            IOp::Or => "orr",
                            IOp::Xor => "eor",
                            IOp::Shl => "lsl",
                            IOp::LShr => "lsr",
                            IOp::AShr => "asr",
                            IOp::MulHS => "smulh",
                            IOp::MulHU => "umulh",
                            _ => unreachable!(),
                        };
                        push(cx, asm(&format!("{m} {{d0}}, {{u0}}, {{u1}}"), vec![d], vec![a, b]));
                    }
                }
            }
            Inst::Checked { d, op, a, b, ty, trap } => {
                let imm = cx.consts.get(b).copied();
                let (dv, av, bv) = (R::V(*d), R::V(*a), R::V(*b));
                let tl = self.trap_label(*trap);
                if ty.bits == 64 {
                    match op {
                        IOp::Add | IOp::Sub => {
                            let m = if *op == IOp::Add { "adds" } else { "subs" };
                            let cond = match (ty.signed, op) {
                                (true, _) => "vs",
                                (false, IOp::Add) => "hs",
                                (false, _) => "lo",
                            };
                            if let Some(i) = imm.filter(|i| (0..4096).contains(i)) {
                                push(cx, asm(&format!("{m} {{d0}}, {{u0}}, #{i}"), vec![dv], vec![av]));
                            } else {
                                push(cx, asm(&format!("{m} {{d0}}, {{u0}}, {{u1}}"), vec![dv], vec![av, bv]));
                            }
                            push(cx, MI { k: K::Bcc(cond, 0), defs: vec![], uses: vec![] });
                            set_trap_target(cx, *trap);
                        }
                        _ => {
                            if ty.signed {
                                push(
                                    cx,
                                    asm(
                                        "smulh x14, {u0}, {u1}\n\tmul {d0}, {u0}, {u1}\n\tcmp x14, {d0}, asr #63",
                                        vec![dv],
                                        vec![av, bv],
                                    ),
                                );
                                push(cx, MI { k: K::Bcc("ne", 0), defs: vec![], uses: vec![] });
                            } else {
                                push(
                                    cx,
                                    asm(
                                        "umulh x14, {u0}, {u1}\n\tmul {d0}, {u0}, {u1}\n\tcmp x14, #0",
                                        vec![dv],
                                        vec![av, bv],
                                    ),
                                );
                                push(cx, MI { k: K::Bcc("ne", 0), defs: vec![], uses: vec![] });
                            }
                            set_trap_target(cx, *trap);
                        }
                    }
                } else {
                    let m = match op {
                        IOp::Add => "add",
                        IOp::Sub => "sub",
                        _ => "mul",
                    };
                    push(cx, asm(&format!("{m} {{d0}}, {{u0}}, {{u1}}"), vec![dv], vec![av, bv]));
                    if ty.signed {
                        let ext = match ty.bits {
                            8 => "sxtb",
                            16 => "sxth",
                            _ => "sxtw",
                        };
                        push(cx, asm(&format!("cmp {{u0}}, {{u0:w}}, {ext}"), vec![], vec![dv]));
                        push(cx, MI { k: K::Bcc("ne", 0), defs: vec![], uses: vec![] });
                    } else {
                        push(cx, asm(&format!("lsr x14, {{u0}}, #{}\n\tcmp x14, #0", ty.bits), vec![], vec![dv]));
                        push(cx, MI { k: K::Bcc("ne", 0), defs: vec![], uses: vec![] });
                    }
                    set_trap_target(cx, *trap);
                }
                let _ = tl;
            }

            Inst::Cmp { d, cc, a, b } => {
                let imm = cx.consts.get(b).copied();
                if let Some(i) = imm.filter(|i| (0..4096).contains(i)) {
                    push(
                        cx,
                        asm(
                            &format!("cmp {{u0}}, #{i}\n\tcset {{d0}}, {}", cc_name(*cc)),
                            vec![R::V(*d)],
                            vec![R::V(*a)],
                        ),
                    );
                } else {
                    push(
                        cx,
                        asm(
                            &format!("cmp {{u0}}, {{u1}}\n\tcset {{d0}}, {}", cc_name(*cc)),
                            vec![R::V(*d)],
                            vec![R::V(*a), R::V(*b)],
                        ),
                    );
                }
            }
            Inst::FBin { d, op, a, b } => {
                let m = match op {
                    FOp::Add => "fadd",
                    FOp::Sub => "fsub",
                    FOp::Mul => "fmul",
                    FOp::Div => "fdiv",
                };
                push(cx, asm(&format!("{m} {{d0}}, {{u0}}, {{u1}}"), vec![R::V(*d)], vec![R::V(*a), R::V(*b)]));
            }
            Inst::FNeg { d, s } => push(cx, asm("fneg {d0}, {u0}", vec![R::V(*d)], vec![R::V(*s)])),
            Inst::FUnary { d, op, s } => {
                let m = match op {
                    FUn::Sqrt => "fsqrt",
                    FUn::Abs => "fabs",
                    FUn::Floor => "frintm",
                    FUn::Ceil => "frintp",
                    FUn::Round => "frinta",
                };
                push(cx, asm(&format!("{m} {{d0}}, {{u0}}"), vec![R::V(*d)], vec![R::V(*s)]));
            }
            Inst::FCmp { d, cc, a, b } => {
                let cond = fcc_name(*cc);
                push(
                    cx,
                    asm(
                        &format!("fcmp {{u0}}, {{u1}}\n\tcset {{d0}}, {cond}"),
                        vec![R::V(*d)],
                        vec![R::V(*a), R::V(*b)],
                    ),
                );
            }
            Inst::Conv { d, op, s } => {
                let t = match op {
                    Conv::Sext(8) => "sxtb {d0}, {u0:w}".to_string(),
                    Conv::Sext(16) => "sxth {d0}, {u0:w}".to_string(),
                    Conv::Sext(_) => "sxtw {d0}, {u0:w}".to_string(),
                    Conv::Zext(8) => "and {d0}, {u0}, #0xff".to_string(),
                    Conv::Zext(16) => "and {d0}, {u0}, #0xffff".to_string(),
                    Conv::Zext(_) => "mov {d0:w}, {u0:w}".to_string(),
                    Conv::SToF => "scvtf {d0}, {u0}".to_string(),
                    Conv::UToF => "ucvtf {d0}, {u0}".to_string(),
                    Conv::FToS => "fcvtzs {d0}, {u0}".to_string(),
                    Conv::FToU => "fcvtzu {d0}, {u0}".to_string(),
                    Conv::FExt | Conv::FTrunc => "fcvt {d0}, {u0}".to_string(),
                    Conv::FBits => "fmov {d0}, {u0}".to_string(),
                };
                push(cx, asm(&t, vec![R::V(*d)], vec![R::V(*s)]));
            }
            Inst::Select { d, c: cond, a, b } => {
                let sel = if c(*d) == Cls::I { "csel" } else { "fcsel" };
                push(
                    cx,
                    asm(
                        &format!("cmp {{u0}}, #0\n\t{sel} {{d0}}, {{u1}}, {{u2}}, ne"),
                        vec![R::V(*d)],
                        vec![R::V(*cond), R::V(*a), R::V(*b)],
                    ),
                );
            }
            Inst::Load { d, ty, addr, off: 0, .. } if cx.indexed.contains_key(addr) => {
                let (b, i, _) = cx.indexed[addr];
                let (m, _) = load_op(*ty);
                let dview = if matches!(ty, Mem::U8 | Mem::U16 | Mem::U32) { "{d0:w}" } else { "{d0}" };
                let k = ty.size().trailing_zeros();
                let sh = if k == 0 { String::new() } else { format!(", lsl #{k}") };
                push(cx, asm(&format!("{m} {dview}, [{{u0}}, {{u1}}{sh}]"), vec![R::V(*d)], vec![R::V(b), R::V(i)]));
            }
            Inst::Store { ty, addr, off: 0, v, .. } if cx.indexed.contains_key(addr) => {
                let (b, i, _) = cx.indexed[addr];
                let (m, _) = store_op(*ty);
                let narrow = matches!(ty, Mem::U8 | Mem::S8 | Mem::U16 | Mem::S16 | Mem::U32 | Mem::S32);
                let k = ty.size().trailing_zeros();
                let sh = if k == 0 { String::new() } else { format!(", lsl #{k}") };
                if cx.consts.get(v) == Some(&0) {
                    let z = if narrow { "wzr" } else { "xzr" };
                    push(cx, asm(&format!("{m} {z}, [{{u0}}, {{u1}}{sh}]"), vec![], vec![R::V(b), R::V(i)]));
                } else {
                    let vview = if narrow { "{u0:w}" } else { "{u0}" };
                    push(
                        cx,
                        asm(&format!("{m} {vview}, [{{u1}}, {{u2}}{sh}]"), vec![], vec![R::V(*v), R::V(b), R::V(i)]),
                    );
                }
            }
            Inst::Lea { d, .. } if cx.indexed.contains_key(d) => {}
            Inst::Load { d, ty, addr, off, .. } => {
                let (base, off) = self.addr(cx, *addr, *off);
                let (m, um) = load_op(*ty);
                let dview = if matches!(ty, Mem::U8 | Mem::U16 | Mem::U32) { "{d0:w}" } else { "{d0}" };
                mem_op(cx, m, um, dview, base, off, ty.size(), vec![R::V(*d)], vec![]);
            }
            Inst::Store { ty, addr, off, v, .. } => {
                let (base, off) = self.addr(cx, *addr, *off);
                let (m, um) = store_op(*ty);
                let narrow = matches!(ty, Mem::U8 | Mem::S8 | Mem::U16 | Mem::S16 | Mem::U32 | Mem::S32);
                if cx.consts.get(v) == Some(&0) && !matches!(ty, Mem::F32 | Mem::F64) {
                    mem_op(cx, m, um, if narrow { "wzr" } else { "xzr" }, base, off, ty.size(), vec![], vec![]);
                } else {
                    let vview = if narrow { "{v:w}" } else { "{v}" };
                    mem_op(cx, m, um, vview, base, off, ty.size(), vec![], vec![R::V(*v)]);
                }
            }
            Inst::Lea { d, addr, index, scale, off } => {
                // Small constant indexes have already been folded. Keep other
                // indexed bases in registers, including inline arrays in stack
                // slots: madd cannot take sp, and add with sp limits the shift.
                if let Some(i) = index {
                    let text = if scale.is_power_of_two() {
                        format!("add {{d0}}, {{u0}}, {{u1}}, lsl #{}", scale.trailing_zeros())
                    } else {
                        let stride = mov_imm("x14", *scale as i64).join("\n\t");
                        format!("{stride}\n\tmadd {{d0}}, {{u1}}, x14, {{u0}}")
                    };
                    push(cx, asm(&text, vec![R::V(*d)], vec![R::V(*addr), R::V(*i)]));
                    if *off != 0 {
                        add_off(cx, R::V(*d), R::V(*d), *off);
                    }
                } else {
                    let (base, boff) = self.addr(cx, *addr, *off);
                    add_off(cx, R::V(*d), base, boff);
                }
            }
            Inst::SlotAddr { d, slot } => {
                let off = cx.slot_off[*slot as usize];
                add_off(cx, R::V(*d), R::Sp, off as i32);
            }
            Inst::Global { d, sym } => {
                push(
                    cx,
                    asm(
                        &format!("adrp {{d0}}, {sym}@PAGE\n\tadd {{d0}}, {{d0}}, {sym}@PAGEOFF"),
                        vec![R::V(*d)],
                        vec![],
                    ),
                );
            }
            Inst::Call { d, f: callee, args, ret_bits, .. } => {
                let mut uses: Vec<R> = args.iter().map(|a| R::V(*a)).collect();
                let float_args: Vec<bool> = args.iter().map(|a| c(*a) != Cls::I).collect();
                let target = match callee {
                    Target::Direct(s) => CallTarget::Sym(s.clone()),
                    Target::Memory(op) => {
                        // Reuse ordinary access selection only now, after all
                        // alias-sensitive optimization has finished.
                        let area = Area::Heap;
                        let text = match *op {
                            MemoryOp::Load(ty) => {
                                return self.inst(
                                    cx,
                                    &Inst::Load { d: d.unwrap(), ty, addr: args[0], off: 0, area, handle: false },
                                );
                            }
                            MemoryOp::Store(ty) => {
                                return self.inst(cx, &Inst::Store { ty, addr: args[0], off: 0, v: args[1], area });
                            }
                            MemoryOp::Copy(size) => {
                                return self
                                    .inst(cx, &Inst::MemCopy { dst: args[0], src: args[1], size, dst_area: area });
                            }
                            MemoryOp::AtomicLoad => "ldar {d0}, [{u0}]",
                            MemoryOp::AtomicStore => "stlr {u1}, [{u0}]",
                            MemoryOp::AtomicAdd => "ldaddal {u1}, {d0}, [{u0}]",
                            // CASAL overwrites its expected operand. Use scratch
                            // so neither a live input nor a spill reload is lost.
                            MemoryOp::AtomicCas => "mov x14, {u1}\n\tcasal x14, {u2}, [{u0}]\n\tmov {d0}, x14",
                        };
                        push(cx, asm(text, d.iter().map(|x| R::V(*x)).collect(), uses));
                        return;
                    }
                    Target::Indirect(p) => {
                        uses.push(R::V(*p));
                        CallTarget::Reg
                    }
                };
                let ret = d.map(c);
                push(
                    cx,
                    MI {
                        k: K::Call { target, float_args, ret, ret_bits: *ret_bits },
                        defs: d.iter().map(|x| R::V(*x)).collect(),
                        uses,
                    },
                );
            }
            Inst::TrapIf { c: cond, trap } => match cx.fused_def.get(cond).cloned() {
                Some(Inst::Cmp { cc, a, b, .. }) => {
                    match cx.consts.get(&b).copied().filter(|i| (0..4096).contains(i)) {
                        Some(i) => push(cx, asm(&format!("cmp {{u0}}, #{i}"), vec![], vec![R::V(a)])),
                        None => push(cx, asm("cmp {u0}, {u1}", vec![], vec![R::V(a), R::V(b)])),
                    }
                    push(
                        cx,
                        MI { k: K::Trap { kind: TrapKind::Cc(cc_name(cc)), id: *trap }, defs: vec![], uses: vec![] },
                    );
                }
                Some(Inst::FCmp { cc, a, b, .. }) => {
                    push(cx, asm("fcmp {u0}, {u1}", vec![], vec![R::V(a), R::V(b)]));
                    push(
                        cx,
                        MI { k: K::Trap { kind: TrapKind::Cc(fcc_name(cc)), id: *trap }, defs: vec![], uses: vec![] },
                    );
                }
                _ => {
                    push(cx, MI { k: K::Trap { kind: TrapKind::If, id: *trap }, defs: vec![], uses: vec![R::V(*cond)] })
                }
            },
            Inst::IndexCheck { i, len, loc } => {
                push(
                    cx,
                    MI {
                        k: K::Trap { kind: TrapKind::Index, id: *loc },
                        defs: vec![],
                        uses: vec![R::V(*i), R::V(*len)],
                    },
                );
            }
            Inst::Retain { p, kind } => {
                let skip = new_label(cx);
                let null_check = if *kind == RcKind::Obj {
                    format!("cbz {{u0}}, L{}_{skip}\n\t", self.func_index)
                } else {
                    String::new()
                };
                let body = if self.threads {
                    format!(
                        "{null_check}ldr x16, [{{u0}}]\n\ttbnz x16, #63, L{fi}_{skip}\n\tmov x17, #1\n\tstadd x17, [{{u0}}]\nL{fi}_{skip}:",
                        fi = self.func_index
                    )
                } else {
                    format!(
                        "{null_check}ldr x16, [{{u0}}]\n\ttbnz x16, #63, L{fi}_{skip}\n\tadd x16, x16, #1\n\tstr x16, [{{u0}}]\nL{fi}_{skip}:",
                        fi = self.func_index
                    )
                };
                push(cx, asm(&body, vec![], vec![R::V(*p)]));
            }
            Inst::Release { p, kind } => {
                let skip = new_label(cx);
                let fi = self.func_index;
                let name = match kind {
                    RcKind::Str => "str",
                    RcKind::Arr => "array",
                    RcKind::Obj => "obj",
                };
                let null_check =
                    if *kind == RcKind::Obj { format!("cbz {{u0}}, L{fi}_{skip}\n\t") } else { String::new() };
                let body = if self.threads {
                    self.trampolines.insert(format!("{name}_release"));
                    format!(
                        "{null_check}ldr x16, [{{u0}}]\n\ttbnz x16, #63, L{fi}_{skip}\n\tmov x0, {{u0}}\n\tbl l_gale_tramp_{name}_release\nL{fi}_{skip}:"
                    )
                } else {
                    self.trampolines.insert(format!("{name}_free"));
                    let free = new_label(cx);
                    format!(
                        "{null_check}ldr x16, [{{u0}}]\n\tsubs x16, x16, #1\n\tb.lt L{fi}_{skip}\n\tb.eq L{fi}_{free}\n\tstr x16, [{{u0}}]\n\tb L{fi}_{skip}\nL{fi}_{free}:\n\tmov x0, {{u0}}\n\tbl l_gale_tramp_{name}_free\nL{fi}_{skip}:"
                    )
                };
                push(cx, asm(&body, vec![], vec![R::V(*p)]));
            }
            Inst::Unique { cell, .. } => {
                let skip = new_label(cx);
                let fi = self.func_index;
                self.trampolines.insert("array_unique".into());
                let body = format!(
                    "ldr x16, [{{u0}}]\n\tldr x16, [x16]\n\tcmp x16, #1\n\tb.eq L{fi}_{skip}\n\tmov x0, {{u0}}\n\tbl l_gale_tramp_array_unique\nL{fi}_{skip}:"
                );
                push(cx, asm(&body, vec![], vec![R::V(*cell)]));
            }
            Inst::MemCopy { dst, src, size, .. } => {
                let (db, doff) = self.addr(cx, *dst, 0);
                let (sb, soff) = self.addr(cx, *src, 0);
                if *size > 256 {
                    let n = R::V(new_vreg(cx, Cls::I));
                    for line in mov_imm("{d0}", *size as i64) {
                        push(cx, asm(&line, vec![n], vec![]));
                    }
                    let d2 = R::V(new_vreg(cx, Cls::I));
                    add_off(cx, d2, db, doff);
                    let s2 = R::V(new_vreg(cx, Cls::I));
                    add_off(cx, s2, sb, soff);
                    push(
                        cx,
                        MI {
                            k: K::Call {
                                target: CallTarget::Sym("_memcpy".into()),
                                float_args: vec![false; 3],
                                ret: None,
                                ret_bits: 64,
                            },
                            defs: vec![],
                            uses: vec![d2, s2, n],
                        },
                    );
                    return;
                }
                let mut o = 0u32;
                let mut lines = String::new();
                for (w, reg, ld, st) in [
                    (8u32, "x13", "ldr", "str"),
                    (4, "w13", "ldr", "str"),
                    (2, "w13", "ldrh", "strh"),
                    (1, "w13", "ldrb", "strb"),
                ] {
                    while o + w <= *size {
                        let so = soff + o as i32;
                        let dof = doff + o as i32;
                        let _ = write!(
                            lines,
                            "{}\n\t{}\n\t",
                            mem_line(ld, reg, "{u1}", so, w),
                            mem_line(st, reg, "{u0}", dof, w)
                        );
                        o += w;
                    }
                }
                if !lines.is_empty() {
                    push(cx, asm(lines.trim_end(), vec![], vec![db, sb]));
                }
            }
        }
    }

    /// Splits an address into a base register and an offset, folding slot
    /// addresses and constant offsets.
    fn addr(&self, cx: &FuncCtx, a: V, off: i32) -> (R, i32) {
        if let Some(s) = cx.slot_addr.get(&a) {
            return (R::Sp, cx.slot_off[*s as usize] as i32 + off);
        }
        if let Some((b, o)) = cx.lea_base.get(&a) {
            if let Some(s) = cx.slot_addr.get(b) {
                return (R::Sp, cx.slot_off[*s as usize] as i32 + o + off);
            }
            return (R::V(*b), o + off);
        }
        (R::V(a), off)
    }

    fn trap_label(&self, _t: u32) -> String {
        String::new()
    }

    fn term(&mut self, cx: &mut FuncCtx, t: &Term) {
        let f = cx.f;
        match t {
            Term::Jump(b, args) => {
                edge_moves(cx, *b, args);
                push(cx, MI { k: K::Jump(*b), defs: vec![], uses: vec![] });
                cx.blocks[cx.cur].succs.push(*b);
            }
            Term::Br { c, t, targs, f: fb, fargs } => {
                let (tl, fl) = if targs.is_empty() {
                    (*t, None)
                } else {
                    let l = new_label(cx);
                    (l, Some(()))
                };
                match cx.fused_def.get(c).cloned() {
                    Some(Inst::Cmp { cc, a, .. }) if cx.tbit.contains_key(c) => {
                        let (x, bit) = cx.tbit[c];
                        let _ = a;
                        push(cx, MI { k: K::Tb { nz: cc == Cc::Ne, bit, l: tl }, defs: vec![], uses: vec![R::V(x)] });
                    }
                    Some(Inst::Cmp { cc: cc @ (Cc::Eq | Cc::Ne), a, b, .. }) if cx.consts.get(&b) == Some(&0) => {
                        let k = if cc == Cc::Ne { K::Cbnz(tl) } else { K::Cbz(tl) };
                        push(cx, MI { k, defs: vec![], uses: vec![R::V(a)] });
                    }
                    Some(Inst::Cmp { cc, a, b, .. }) => {
                        match cx.consts.get(&b).copied().filter(|i| (0..4096).contains(i)) {
                            Some(i) => push(cx, asm(&format!("cmp {{u0}}, #{i}"), vec![], vec![R::V(a)])),
                            None => push(cx, asm("cmp {u0}, {u1}", vec![], vec![R::V(a), R::V(b)])),
                        }
                        push(cx, MI { k: K::Bcc(cc_name(cc), tl), defs: vec![], uses: vec![] });
                    }
                    Some(Inst::FCmp { cc, a, b, .. }) => {
                        push(cx, asm("fcmp {u0}, {u1}", vec![], vec![R::V(a), R::V(b)]));
                        push(cx, MI { k: K::Bcc(fcc_name(cc), tl), defs: vec![], uses: vec![] });
                    }
                    _ => push(cx, MI { k: K::Cbnz(tl), defs: vec![], uses: vec![R::V(*c)] }),
                }
                cx.blocks[cx.cur].succs.push(tl);
                // When both edges carry values, each gets its own block of
                // moves. Then the moves of one edge do not hold registers
                // that the other edge needs, and an edge whose moves the
                // allocator removes becomes a direct branch.
                let f_stub = if fl.is_some() && !fargs.is_empty() { Some(new_label(cx)) } else { None };
                match f_stub {
                    Some(l) => {
                        push(cx, MI { k: K::Jump(l), defs: vec![], uses: vec![] });
                        cx.blocks[cx.cur].succs.push(l);
                    }
                    None => {
                        edge_moves(cx, *fb, fargs);
                        push(cx, MI { k: K::Jump(*fb), defs: vec![], uses: vec![] });
                        cx.blocks[cx.cur].succs.push(*fb);
                    }
                }
                if fl.is_some() {
                    cx.blocks.push(MBlock { label: tl, insts: Vec::new(), succs: Vec::new(), depth: cx.cur_depth });
                    cx.cur = cx.blocks.len() - 1;
                    edge_moves(cx, *t, targs);
                    push(cx, MI { k: K::Jump(*t), defs: vec![], uses: vec![] });
                    cx.blocks[cx.cur].succs.push(*t);
                }
                if let Some(l) = f_stub {
                    cx.blocks.push(MBlock { label: l, insts: Vec::new(), succs: Vec::new(), depth: cx.cur_depth });
                    cx.cur = cx.blocks.len() - 1;
                    edge_moves(cx, *fb, fargs);
                    push(cx, MI { k: K::Jump(*fb), defs: vec![], uses: vec![] });
                    cx.blocks[cx.cur].succs.push(*fb);
                }
            }
            Term::Switch { v, cases, default } => {
                for (val, b) in cases {
                    if (0..4096).contains(val) {
                        push(cx, asm(&format!("cmp {{u0}}, #{val}"), vec![], vec![R::V(*v)]));
                    } else {
                        let lines = mov_imm("x14", *val).join("\n\t");
                        push(cx, asm(&format!("{lines}\n\tcmp {{u0}}, x14"), vec![], vec![R::V(*v)]));
                    }
                    push(cx, MI { k: K::Bcc("eq", *b), defs: vec![], uses: vec![] });
                    cx.blocks[cx.cur].succs.push(*b);
                }
                push(cx, MI { k: K::Jump(*default), defs: vec![], uses: vec![] });
                cx.blocks[cx.cur].succs.push(*default);
            }
            Term::Ret(v) => {
                if let Some(v) = v {
                    let dst = if f.vcls[*v as usize] == Cls::I { R::X(0) } else { R::D(0) };
                    push(cx, MI { k: K::Mov, defs: vec![dst], uses: vec![R::V(*v)] });
                }
                push(cx, MI { k: K::Ret, defs: vec![], uses: vec![] });
            }
            Term::Unreachable => push(cx, asm("brk #1", vec![], vec![])),
        }
    }

    // ---------- Emission ----------

    fn emit(&mut self, cx: &FuncCtx, locs: &HashMap<u32, Loc>, slots_end: u32, spill_count: u32, used_callee: &[R]) {
        let fi = self.func_index;
        let f = cx.f;
        let spill_base = slots_end;
        let save_base = spill_base + spill_count * 8;
        let frame = (save_base + used_callee.len() as u32 * 8).div_ceil(16) * 16;
        let o = &mut self.out;
        if f.exported {
            let _ = writeln!(o, "\t.globl {}", f.name);
        }
        let _ = writeln!(o, "\t.p2align 2\n{}:", f.name);
        // A function that calls nothing and keeps nothing on the stack
        // needs no frame.
        let uses_fp = cx.blocks.iter().flat_map(|b| &b.insts).any(|mi| matches!(&mi.k, K::Asm(t) if t.contains("x29")));
        let calls = cx.blocks.iter().flat_map(|b| &b.insts).any(|mi| match &mi.k {
            K::Call { .. } => true,
            K::Asm(t) => t.contains("bl ") || t.contains("x29"),
            _ => false,
        });
        let needs_frame = calls || frame > 0;
        // The frame record (x29, x30) sits at the top of the frame.
        let combined = frame > 0 && frame <= 496;
        if needs_frame {
            if combined {
                emit_sp_adjust(o, "sub", frame + 16);
                let _ = writeln!(o, "\tstp x29, x30, [sp, #{frame}]");
                if uses_fp {
                    let _ = writeln!(o, "\tadd x29, sp, #{frame}");
                }
            } else {
                o.push_str("\tstp x29, x30, [sp, #-16]!\n\tmov x29, sp\n");
                emit_sp_adjust(o, "sub", frame);
            }
        }
        save_restore(o, "stp", "str", used_callee, save_base);
        let mut epilogue = String::new();
        save_restore(&mut epilogue, "ldp", "ldr", used_callee, save_base);
        if needs_frame {
            if combined {
                let _ = writeln!(epilogue, "\tldp x29, x30, [sp, #{frame}]");
                emit_sp_adjust(&mut epilogue, "add", frame + 16);
            } else {
                emit_sp_adjust(&mut epilogue, "add", frame);
                epilogue.push_str("\tldp x29, x30, [sp], #16\n");
            }
        }
        epilogue.push_str("\tret\n");
        let inline_epilogue = epilogue.lines().count() <= 5;
        // A value made by one instruction and then only moved into an
        // argument register is made in that register.
        let mut retarget: HashMap<u32, R> = HashMap::new();
        let mut skip_mov: HashSet<(u32, usize)> = HashSet::new();
        {
            let mut nuse: HashMap<u32, u32> = HashMap::new();
            let mut ndef: HashMap<u32, u32> = HashMap::new();
            for b in &cx.blocks {
                for mi in &b.insts {
                    for u in &mi.uses {
                        if let R::V(v) = u {
                            *nuse.entry(*v).or_default() += 1;
                        }
                    }
                    for d in &mi.defs {
                        if let R::V(v) = d {
                            *ndef.entry(*v).or_default() += 1;
                        }
                    }
                }
            }
            let low = |r: &R| matches!(r, R::X(n) | R::D(n) if *n < 8);
            for b in &cx.blocks {
                for k in 0..b.insts.len() {
                    let a = &b.insts[k];
                    // A call result used once, right after the call, stays in x0 or d0.
                    if let (K::Call { ret: Some(c), .. }, [R::V(v)]) = (&a.k, a.defs.as_slice())
                        && nuse.get(v) == Some(&1)
                        && ndef.get(v) == Some(&1)
                        && matches!(locs.get(v), Some(Loc::Reg(_)))
                        && let Some(m) = b.insts.get(k + 1)
                        && m.uses.contains(&R::V(*v))
                        && match &m.k {
                            K::Asm(t) => !t.contains("bl ") && !m.uses.iter().any(|u| *u != R::V(*v) && low(u)),
                            K::Mov => true,
                            _ => false,
                        }
                    {
                        retarget.insert(*v, if *c == Cls::I { R::X(0) } else { R::D(0) });
                        continue;
                    }
                    let (K::Asm(t), [R::V(v)]) = (&a.k, a.defs.as_slice()) else { continue };
                    if nuse.get(v) != Some(&1)
                        || ndef.get(v) != Some(&1)
                        || t.contains("bl ")
                        || !matches!(locs.get(v), Some(Loc::Reg(_)))
                        || a.uses.iter().any(low)
                    {
                        continue;
                    }
                    // Find the use. Code in between must not touch the low registers.
                    let mut j = k + 1;
                    while j < b.insts.len() {
                        let m = &b.insts[j];
                        if m.uses.contains(&R::V(*v)) {
                            break;
                        }
                        let safe = match &m.k {
                            K::Asm(t) => !t.contains("bl ") && !m.defs.iter().chain(&m.uses).any(low),
                            K::Bcc(..) => true,
                            _ => false,
                        };
                        if !safe {
                            j = usize::MAX;
                            break;
                        }
                        j += 1;
                    }
                    let Some(m) = b.insts.get(j) else { continue };
                    match &m.k {
                        K::Mov if m.uses == [R::V(*v)] && m.defs.len() == 1 && low(&m.defs[0]) => {
                            retarget.insert(*v, m.defs[0]);
                            skip_mov.insert((b.label, j));
                        }
                        K::Call { float_args, target, .. } => {
                            let Some(i) = m.uses.iter().position(|u| *u == R::V(*v)) else { continue };
                            if i >= float_args.len()
                                || (matches!(target, CallTarget::Sym(s) if s == "_gale_array_push_slot"))
                            {
                                continue;
                            }
                            let xi = float_args[..i].iter().filter(|f| !**f).count();
                            let di = float_args[..i].iter().filter(|f| **f).count();
                            let r = if float_args[i] { R::D(di as u8) } else { R::X(xi as u8) };
                            if (float_args[i] && di < 8) || (!float_args[i] && xi < 8) {
                                retarget.insert(*v, r);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        let loc_of = |r: R| -> Loc {
            match r {
                R::V(v) => match retarget.get(&v) {
                    Some(p) => Loc::Reg(*p),
                    None => locs.get(&v).copied().unwrap_or(Loc::Reg(R::X(14))),
                },
                other => Loc::Reg(other),
            }
        };
        let mut traps: Vec<String> = Vec::new();
        // Keep all safety checks when no runtime is linked. An explicitly
        // supplied handler gets the usual arguments before the hard stop.
        let panic = !self.standalone || self.c_params.contains_key("_gale_panic");
        let fail_index = !self.standalone || self.c_params.contains_key("_gale_index_fail");
        let panic_stub = |tr: &Trap| {
            if panic {
                format!(
                    "\tadrp x0, {m}@PAGE\n\tadd x0, x0, {m}@PAGEOFF\n\tadrp x1, {l}@PAGE\n\tadd x1, x1, {l}@PAGEOFF\n\tbl _gale_panic\n\tbrk #1\n",
                    m = cstr_sym(&tr.msg),
                    l = cstr_sym(&tr.loc)
                )
            } else {
                "\tbrk #1\n".to_string()
            }
        };
        let mut pushes = 0u32;
        // A block that only holds moves the allocator made empty, then a
        // jump, is skipped: branches to it go to the jump's target.
        let mut blocks = cx.blocks.clone();
        {
            let mut alias: HashMap<u32, u32> = HashMap::new();
            for b in &blocks {
                if let Some((last, moves)) = b.insts.split_last()
                    && let K::Jump(l) = last.k
                    && moves.iter().all(|m| matches!(m.k, K::Mov) && loc_of(m.defs[0]) == loc_of(m.uses[0]))
                    && l != b.label
                {
                    alias.insert(b.label, l);
                }
            }
            let resolve = |mut l: u32| {
                for _ in 0..16 {
                    match alias.get(&l) {
                        Some(&n) if n != l => l = n,
                        _ => break,
                    }
                }
                l
            };
            for b in &mut blocks {
                for mi in &mut b.insts {
                    match &mut mi.k {
                        K::Jump(l) | K::Cbnz(l) | K::Cbz(l) | K::Tb { l, .. } => *l = resolve(*l),
                        K::Bcc(_, l) if *l != u32::MAX => *l = resolve(*l),
                        _ => {}
                    }
                }
            }
            // An aliased block that nothing falls into is not emitted.
            let mut kept: Vec<MBlock> = Vec::with_capacity(blocks.len());
            for b in &blocks {
                let falls_in = kept
                    .last()
                    .is_none_or(|p| !matches!(p.insts.last().map(|m| &m.k), Some(K::Jump(_)) | Some(K::Ret)));
                if alias.contains_key(&b.label) && !falls_in {
                    continue;
                }
                kept.push(b.clone());
            }
            blocks = kept;
        }
        for (bi, b) in blocks.iter().enumerate() {
            let _ = writeln!(o, "L{fi}_{}:", b.label);
            let next = blocks.get(bi + 1).map(|x| x.label);
            let mut skip_next = false;
            for (k, mi) in b.insts.iter().enumerate() {
                if skip_next {
                    skip_next = false;
                    continue;
                }
                if skip_mov.contains(&(b.label, k)) {
                    continue;
                }
                // A conditional branch to the next block, then a jump:
                // branch on the opposite condition to the jump's target.
                let then_jump = match b.insts.get(k + 1).map(|m| &m.k) {
                    Some(K::Jump(l2)) if k + 2 == b.insts.len() => Some(*l2),
                    _ => None,
                };
                match (&mi.k, then_jump) {
                    (K::Bcc(cond, l), Some(l2)) if Some(*l) == next && !invert_cond(cond).is_empty() => {
                        let _ = writeln!(o, "\tb.{} L{fi}_{l2}", invert_cond(cond));
                        skip_next = true;
                        continue;
                    }
                    (K::Cbnz(l) | K::Cbz(l), Some(l2)) if Some(*l) == next => {
                        let m = if matches!(mi.k, K::Cbnz(_)) { "cbz" } else { "cbnz" };
                        let r = load_use(o, loc_of(mi.uses[0]), Cls::I, 0, spill_base);
                        let _ = writeln!(o, "\t{m} {}, L{fi}_{l2}", reg_name(r, Some(Cls::I)));
                        skip_next = true;
                        continue;
                    }
                    (K::Tb { nz, bit, l }, Some(l2)) if Some(*l) == next => {
                        let m = if *nz { "tbz" } else { "tbnz" };
                        let r = load_use(o, loc_of(mi.uses[0]), Cls::I, 0, spill_base);
                        let _ = writeln!(o, "\t{m} {}, #{bit}, L{fi}_{l2}", reg_name(r, Some(Cls::I)));
                        skip_next = true;
                        continue;
                    }
                    (K::Jump(l), _) if Some(*l) == next => continue,
                    _ => {}
                }
                match &mi.k {
                    K::Mov => {
                        let (d, s) = (mi.defs[0], mi.uses[0]);
                        let cls = reg_cls(cx, d).or(reg_cls(cx, s)).unwrap_or(Cls::I);
                        mov_loc(o, loc_of(d), loc_of(s), cls, spill_base);
                    }
                    K::Asm(t) => {
                        let mut text = t.replace("{fi}", &fi.to_string());
                        let mut post = String::new();
                        for (i, u) in mi.uses.iter().enumerate() {
                            let cls = reg_cls(cx, *u).unwrap_or(Cls::I);
                            let reg = match loc_of(*u) {
                                Loc::Reg(r) => r,
                                Loc::Stack(s) => {
                                    let sr = scratch(cls, i);
                                    let _ = writeln!(
                                        o,
                                        "\t{}",
                                        mem_line(
                                            ld_mn(cls),
                                            &reg_name(sr, Some(cls)),
                                            "sp",
                                            (spill_base + s * 8) as i32,
                                            8
                                        )
                                    );
                                    sr
                                }
                            };
                            text = subst(&text, &format!("u{i}"), reg, cls);
                            if i == 0 {
                                text = subst(&text, "v", reg, cls);
                            }
                        }
                        for (i, d) in mi.defs.iter().enumerate() {
                            let cls = reg_cls(cx, *d).unwrap_or(Cls::I);
                            let reg = match loc_of(*d) {
                                Loc::Reg(r) => r,
                                Loc::Stack(s) => {
                                    let sr = if cls == Cls::I { R::X(16) } else { R::D(29) };
                                    let _ = writeln!(
                                        post,
                                        "\t{}",
                                        mem_line(
                                            st_mn(cls),
                                            &reg_name(sr, Some(cls)),
                                            "sp",
                                            (spill_base + s * 8) as i32,
                                            8
                                        )
                                    );
                                    sr
                                }
                            };
                            text = subst(&text, &format!("d{i}"), reg, cls);
                        }
                        for line in text.split('\n') {
                            let line = line.trim_start_matches('\t');
                            if line.ends_with(':') {
                                let _ = writeln!(o, "{line}");
                            } else {
                                let _ = writeln!(o, "\t{line}");
                            }
                        }
                        o.push_str(&post);
                    }
                    K::Jump(l) => {
                        let _ = writeln!(o, "\tb L{fi}_{l}");
                    }
                    K::Bcc(cond, l) => {
                        let target = if *l == u32::MAX { "LTRAP".to_string() } else { format!("L{fi}_{l}") };
                        let _ = writeln!(o, "\tb.{cond} {target}");
                    }
                    K::Cbnz(l) | K::Cbz(l) => {
                        let m = if matches!(mi.k, K::Cbnz(_)) { "cbnz" } else { "cbz" };
                        let r = load_use(o, loc_of(mi.uses[0]), Cls::I, 0, spill_base);
                        let _ = writeln!(o, "\t{m} {}, L{fi}_{l}", reg_name(r, Some(Cls::I)));
                    }
                    K::Tb { nz, bit, l } => {
                        let m = if *nz { "tbnz" } else { "tbz" };
                        let r = load_use(o, loc_of(mi.uses[0]), Cls::I, 0, spill_base);
                        let _ = writeln!(o, "\t{m} {}, #{bit}, L{fi}_{l}", reg_name(r, Some(Cls::I)));
                    }
                    K::Trap { kind, id } => {
                        let label = format!("L{fi}_t{}", traps.len());
                        match kind {
                            TrapKind::If | TrapKind::Cc(_) => {
                                if let TrapKind::Cc(cond) = kind {
                                    let _ = writeln!(o, "\tb.{cond} {label}");
                                } else {
                                    let r = load_use(o, loc_of(mi.uses[0]), Cls::I, 0, spill_base);
                                    let _ = writeln!(o, "\tcbnz {}, {label}", reg_name(r, Some(Cls::I)));
                                }
                                let tr = &f.traps[*id as usize];
                                traps.push(format!("{label}:\n{}", panic_stub(tr)));
                            }
                            TrapKind::Index => {
                                let a = load_use(o, loc_of(mi.uses[0]), Cls::I, 0, spill_base);
                                let b = load_use(o, loc_of(mi.uses[1]), Cls::I, 1, spill_base);
                                let _ = writeln!(
                                    o,
                                    "\tcmp {}, {}\n\tb.hs {label}",
                                    reg_name(a, Some(Cls::I)),
                                    reg_name(b, Some(Cls::I))
                                );
                                let mut stub = format!("{label}:\n");
                                for (i, u) in mi.uses.iter().enumerate() {
                                    match loc_of(*u) {
                                        Loc::Reg(r) => {
                                            let _ = writeln!(stub, "\tmov x{i}, {}", reg_name(r, Some(Cls::I)));
                                        }
                                        Loc::Stack(s) => {
                                            let _ = writeln!(
                                                stub,
                                                "\t{}",
                                                mem_line("ldr", &format!("x{i}"), "sp", (spill_base + s * 8) as i32, 8)
                                            );
                                        }
                                    }
                                }
                                if fail_index {
                                    let loc = &f.locs[*id as usize];
                                    let _ = write!(
                                        stub,
                                        "\tadrp x2, {l}@PAGE\n\tadd x2, x2, {l}@PAGEOFF\n\tbl _gale_index_fail\n",
                                        l = cstr_sym(loc)
                                    );
                                }
                                stub.push_str("\tbrk #1\n");
                                traps.push(stub);
                            }
                        }
                    }
                    K::Call { target, float_args, ret, ret_bits, .. } => {
                        let push_done = if matches!(target, CallTarget::Sym(s) if s == "_gale_array_push_slot" && !self.c_params.contains_key(s))
                        {
                            // Fast path: a unique array with room for one more value.
                            pushes += 1;
                            let (slow, done) = (format!("L{fi}_ps{pushes}"), format!("L{fi}_pd{pushes}"));
                            let cell = load_use(o, loc_of(mi.uses[0]), Cls::I, 0, spill_base);
                            let c = reg_name(cell, Some(Cls::I));
                            let _ = writeln!(
                                o,
                                "\tldr x16, [{c}]\n\tldr x17, [x16]\n\tcmp x17, #1\n\tb.ne {slow}\n\tldp x17, x14, [x16, #8]\n\tcmp x17, x14\n\tb.hs {slow}\n\tadd x14, x17, #1\n\tstr x14, [x16, #8]\n\tldr x14, [x16, #24]\n\tmadd x16, x17, x14, x16\n\tadd x16, x16, #48"
                            );
                            mov_loc(o, loc_of(mi.defs[0]), Loc::Reg(R::X(16)), Cls::I, spill_base);
                            let _ = writeln!(o, "\tb {done}\n{slow}:");
                            Some(done)
                        } else {
                            None
                        };
                        let widths = match target {
                            CallTarget::Sym(s) => self.c_params.get(s),
                            CallTarget::Reg => None,
                        };
                        let mut args = Arguments::default();
                        for (i, &u) in mi.uses.iter().take(float_args.len()).enumerate() {
                            let cls = reg_cls(cx, u).unwrap_or(Cls::I);
                            match args.next(cls, widths.and_then(|w| w.get(i))) {
                                Argument::Reg(reg) => mov_loc(o, Loc::Reg(reg), loc_of(u), cls, spill_base),
                                Argument::Stack(off, mem) => {
                                    let r = load_use(o, loc_of(u), cls, 0, spill_base);
                                    let view = match r {
                                        R::X(n) if mem.size() < 8 => format!("w{n}"),
                                        _ => reg_name(r, Some(cls)),
                                    };
                                    let _ = writeln!(
                                        o,
                                        "\t{}",
                                        mem_line(store_op(mem).0, &view, "sp", off as i32, mem.size())
                                    );
                                }
                            }
                        }
                        match target {
                            CallTarget::Sym(s) => {
                                let _ = writeln!(o, "\tbl {s}");
                            }
                            CallTarget::Reg => {
                                let p = *mi.uses.last().unwrap();
                                let r = load_use(o, loc_of(p), Cls::I, 2, spill_base);
                                let _ = writeln!(o, "\tblr {}", reg_name(r, Some(Cls::I)));
                            }
                        }
                        if let (Some(c), Some(d)) = (ret, mi.defs.first()) {
                            if *c == Cls::I {
                                if *ret_bits == 8 {
                                    o.push_str("\tand x0, x0, #0xff\n");
                                }
                                mov_loc(o, loc_of(*d), Loc::Reg(R::X(0)), Cls::I, spill_base);
                            } else {
                                mov_loc(o, loc_of(*d), Loc::Reg(R::D(0)), *c, spill_base);
                            }
                        }
                        if let Some(done) = push_done {
                            let _ = writeln!(o, "{done}:");
                        }
                    }
                    K::Ret if inline_epilogue => o.push_str(&epilogue),
                    K::Ret => {
                        let _ = writeln!(o, "\tb L{fi}_ret");
                    }
                }
            }
        }
        let _ = writeln!(o, "L{fi}_ret:");
        o.push_str(&epilogue);
        for t in traps {
            o.push_str(&t);
        }
        // Trap targets for overflow checks.
        for (i, tr) in f.traps.iter().enumerate() {
            let _ = write!(o, "L{fi}_ov{i}:\n{}", panic_stub(tr));
        }
    }
}

/// The symbol of a C string constant in the module, made by `Lower::cstr`.
/// Trap messages and locations are emitted as their own data.
/// Whether `fmov` can make `x` in one instruction: x = ±(16..=31)/16 * 2^r
/// with r in -3..=4.
fn fmov_imm(x: f64) -> bool {
    (16..=31).any(|n| (-3..=4).any(|r| (n as f64 / 16.0) * 2f64.powi(r) == x.abs())) && x != 0.0
}

fn cstr_sym(s: &str) -> String {
    let mut h: u64 = 1469598103934665603;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    format!("_g_trapstr_{h:016x}")
}

/// Every trap string that a module needs, as data.
pub fn trap_strings(m: &Module) -> Vec<(String, Data)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for f in &m.funcs {
        let all = f.traps.iter().flat_map(|t| [t.msg.clone(), t.loc.clone()]).chain(f.locs.iter().cloned());
        for s in all {
            let name = cstr_sym(&s);
            if seen.insert(name.clone()) {
                let mut b = s.into_bytes();
                b.push(0);
                out.push((name, Data::Bytes(b)));
            }
        }
    }
    out
}

/// Finds comparisons to fuse into branches, and element addresses that
/// fit the indexed addressing mode.
fn analyze(cx: &mut FuncCtx) {
    let f = cx.f;
    let mut uses: HashMap<V, usize> = HashMap::new();
    for b in &f.blocks {
        for i in &b.insts {
            i.for_uses(&mut |u| *uses.entry(u).or_default() += 1);
        }
        for u in b.term.uses() {
            *uses.entry(u).or_default() += 1;
        }
    }
    for b in &f.blocks {
        for i in &b.insts {
            if let Inst::TrapIf { c, .. } = i
                && uses.get(c) == Some(&1)
                && let Some(d) = b.insts.iter().find(|x| x.def() == Some(*c))
                && matches!(d, Inst::Cmp { .. } | Inst::FCmp { .. })
            {
                cx.fused.insert(*c);
                cx.fused_def.insert(*c, d.clone());
            }
        }
        if let Term::Br { c, .. } = &b.term
            && uses.get(c) == Some(&1)
            && let Some(i) = b.insts.iter().find(|i| i.def() == Some(*c))
            && matches!(i, Inst::Cmp { .. } | Inst::FCmp { .. })
        {
            // The operands must not change between the comparison and the
            // branch: values are SSA, so they cannot.
            cx.fused.insert(*c);
            cx.fused_def.insert(*c, i.clone());
        }
    }
    // `(x & 2^k) == 0` and `!= 0` branch on one bit.
    let defs: HashMap<V, &Inst> =
        f.blocks.iter().flat_map(|b| &b.insts).filter_map(|i| i.def().map(|d| (d, i))).collect();
    let fused: Vec<(V, Inst)> = cx.fused_def.iter().map(|(k, v)| (*k, v.clone())).collect();
    for (c, i) in fused {
        if let Inst::Cmp { cc: Cc::Eq | Cc::Ne, a, b, .. } = i
            && cx.consts.get(&b) == Some(&0)
            && uses.get(&a) == Some(&1)
            && let Some(Inst::Bin { op: IOp::And, a: x, b: m, .. }) = defs.get(&a)
            && let Some(&mv) = cx.consts.get(m)
            && mv > 0
            && (mv as u64).is_power_of_two()
        {
            cx.tbit.insert(c, (*x, mv.trailing_zeros() as u8));
            cx.folded.insert(a);
        }
    }
    // Element addresses used only by loads and stores of the element size.
    let mut lea: HashMap<V, (V, V, u32)> = HashMap::new();
    for b in &f.blocks {
        for i in &b.insts {
            if let Inst::Lea { d, addr, index: Some(ix), scale, off: 0 } = i
                && !cx.slot_addr.contains_key(addr)
            {
                lea.insert(*d, (*addr, *ix, *scale));
            }
        }
    }
    let mut ok: HashMap<V, bool> = lea.keys().map(|k| (*k, uses.contains_key(k))).collect();
    for b in &f.blocks {
        for i in &b.insts {
            match i {
                Inst::Cmp { d, .. } | Inst::FCmp { d, .. } if cx.fused.contains(d) => {}
                Inst::Bin { d, .. } if cx.folded.contains(d) => {}
                Inst::Load { addr, off, ty, .. } if lea.contains_key(addr) => {
                    let s = lea[addr].2;
                    if *off != 0 || (s != 1 && s != ty.size()) || (s == 1 && ty.size() != 1) {
                        ok.insert(*addr, false);
                    }
                }
                Inst::Store { addr, off, ty, v, .. } if lea.contains_key(addr) => {
                    let s = lea[addr].2;
                    if *off != 0 || (s != 1 && s != ty.size()) || (s == 1 && ty.size() != 1) || lea.contains_key(v) {
                        ok.insert(*addr, false);
                    }
                    if lea.contains_key(v) {
                        ok.insert(*v, false);
                    }
                }
                other => other.for_uses(&mut |u| {
                    if lea.contains_key(&u) {
                        ok.insert(u, false);
                    }
                }),
            }
        }
        for u in b.term.uses() {
            if lea.contains_key(&u) {
                ok.insert(u, false);
            }
        }
    }
    for (v, good) in ok {
        if good {
            cx.indexed.insert(v, lea[&v]);
        }
    }
}

fn push(cx: &mut FuncCtx, mut mi: MI) {
    // Rematerialize constants: a constant never holds a register for long.
    let short = |v: i64| mov_imm("x0", v).len() == 1;
    if let K::Mov = mi.k
        && let R::V(s) = mi.uses[0]
        && let Some(&v) = cx.consts.get(&s)
        && short(v)
        && !matches!(mi.defs[0], R::D(_))
    {
        let text = mov_imm("{d0}", v).join("\n\t");
        mi = asm(&text, mi.defs.clone(), vec![]);
    }
    for i in 0..mi.uses.len() {
        if let R::V(u) = mi.uses[i]
            && let Some(&v) = cx.consts.get(&u)
            && short(v)
            && cx.vcls[u as usize] == Cls::I
        {
            let t = new_vreg(cx, Cls::I);
            let text = mov_imm("{d0}", v).join("\n\t");
            cx.blocks[cx.cur].insts.push(asm(&text, vec![R::V(t)], vec![]));
            mi.uses[i] = R::V(t);
        }
    }
    cx.blocks[cx.cur].insts.push(mi);
}

/// Deletes pure instructions whose results nothing reads. Addresses that
/// the selection folded into `[sp, #n]` forms are the common case.
fn remove_dead(cx: &mut FuncCtx) {
    const PURE: &[&str] = &[
        "add", "sub", "mov", "movz", "movn", "movk", "madd", "msub", "mul", "smulh", "umulh", "lsl", "lsr", "asr",
        "and", "orr", "eor", "neg", "ldr", "ldrb", "ldrh", "ldrsb", "ldrsh", "ldrsw", "fmov", "fadd", "fsub", "fmul",
        "fdiv", "fneg", "fabs", "fsqrt", "scvtf", "ucvtf", "fcvtzs", "fcvtzu", "fcvt", "cset", "csel", "sxtb", "sxth",
        "sxtw", "uxtb", "uxth", "ubfx", "sbfx", "adrp", "frintm", "frintp", "frinta",
    ];
    let pure = |t: &str| {
        t.split('\n').all(|line| {
            let line = line.trim();
            let m = line.split_whitespace().next().unwrap_or("");
            !line.ends_with(':') && PURE.contains(&m)
        })
    };
    loop {
        let mut used: HashSet<u32> = HashSet::new();
        for b in &cx.blocks {
            for mi in &b.insts {
                for u in &mi.uses {
                    if let R::V(v) = u {
                        used.insert(*v);
                    }
                }
            }
        }
        let mut changed = false;
        for b in &mut cx.blocks {
            b.insts.retain(|mi| {
                let dead = match &mi.k {
                    K::Asm(t) => {
                        !mi.defs.is_empty()
                            && mi.defs.iter().all(|d| matches!(d, R::V(v) if !used.contains(v)))
                            && pure(t)
                    }
                    K::Mov => matches!(mi.defs.as_slice(), [R::V(v)] if !used.contains(v)),
                    _ => false,
                };
                changed |= dead;
                !dead
            });
        }
        if !changed {
            break;
        }
    }
}

/// The loop depth of each block.
fn loop_depths(f: &Func) -> Vec<u32> {
    let cfg = crate::opt::cfg::Cfg::new(f);
    let mut d = vec![0u32; f.blocks.len()];
    for l in crate::opt::cfg::loops(&cfg) {
        for b in l.blocks {
            d[b as usize] += 1;
        }
    }
    d
}

fn asm(t: &str, defs: Vec<R>, uses: Vec<R>) -> MI {
    MI { k: K::Asm(t.to_string()), defs, uses }
}

fn new_label(cx: &mut FuncCtx) -> u32 {
    cx.next_label += 1;
    cx.next_label + 100000
}

fn new_vreg(cx: &mut FuncCtx, c: Cls) -> u32 {
    cx.vcls.push(c);
    (cx.vcls.len() - 1) as u32
}

/// Points the last branch at the overflow stub of `trap`.
fn set_trap_target(cx: &mut FuncCtx, trap: u32) {
    let last = cx.blocks[cx.cur].insts.last_mut().unwrap();
    if let K::Bcc(c, _) = last.k {
        last.k = K::Asm(format!("b.{c} L{{fi}}_ov{trap}"));
    }
}

fn reg_cls(cx: &FuncCtx, r: R) -> Option<Cls> {
    match r {
        R::V(v) => Some(cx.vcls[v as usize]),
        R::X(_) | R::Sp => Some(Cls::I),
        R::D(_) => None,
    }
}

fn scratch(c: Cls, i: usize) -> R {
    if c == Cls::I { R::X(SCRATCH_X[i.min(2)]) } else { R::D(SCRATCH_D[i.min(2)]) }
}

fn ld_mn(_c: Cls) -> &'static str {
    "ldr"
}

fn st_mn(_c: Cls) -> &'static str {
    "str"
}

fn reg_name(r: R, c: Option<Cls>) -> String {
    match r {
        R::X(n) => format!("x{n}"),
        R::D(n) => match c {
            Some(Cls::F32) => format!("s{n}"),
            _ => format!("d{n}"),
        },
        R::Sp => "sp".into(),
        R::V(v) => format!("v{v}"),
    }
}

fn subst(text: &str, name: &str, r: R, c: Cls) -> String {
    let w = match r {
        R::X(n) => format!("w{n}"),
        R::D(n) => format!("s{n}"),
        R::Sp => "wsp".into(),
        R::V(_) => unreachable!(),
    };
    let full = reg_name(r, Some(c));
    text.replace(&format!("{{{name}:w}}"), &w).replace(&format!("{{{name}}}"), &full)
}

fn load_use(o: &mut String, l: Loc, c: Cls, i: usize, spill_base: u32) -> R {
    match l {
        Loc::Reg(r) => r,
        Loc::Stack(s) => {
            let sr = scratch(c, i);
            let _ = writeln!(o, "\t{}", mem_line("ldr", &reg_name(sr, Some(c)), "sp", (spill_base + s * 8) as i32, 8));
            sr
        }
    }
}

fn mov_loc(o: &mut String, d: Loc, s: Loc, c: Cls, spill_base: u32) {
    match (d, s) {
        (Loc::Reg(a), Loc::Reg(b)) => {
            if a != b {
                let is_float = matches!(a, R::D(_)) || matches!(b, R::D(_));
                if is_float {
                    let _ = writeln!(o, "\tfmov {}, {}", reg_name(a, Some(c)), reg_name(b, Some(c)));
                } else {
                    let _ = writeln!(o, "\tmov {}, {}", reg_name(a, Some(c)), reg_name(b, Some(c)));
                }
            }
        }
        (Loc::Reg(a), Loc::Stack(s)) => {
            let _ = writeln!(o, "\t{}", mem_line("ldr", &reg_name(a, Some(c)), "sp", (spill_base + s * 8) as i32, 8));
        }
        (Loc::Stack(s), Loc::Reg(b)) => {
            let _ = writeln!(o, "\t{}", mem_line("str", &reg_name(b, Some(c)), "sp", (spill_base + s * 8) as i32, 8));
        }
        (Loc::Stack(a), Loc::Stack(b)) => {
            if a != b {
                let t = if c == Cls::I {
                    "x16"
                } else if c == Cls::F32 {
                    "s29"
                } else {
                    "d29"
                };
                let _ = writeln!(o, "\t{}", mem_line("ldr", t, "sp", (spill_base + b * 8) as i32, 8));
                let _ = writeln!(o, "\t{}", mem_line("str", t, "sp", (spill_base + a * 8) as i32, 8));
            }
        }
    }
}

/// Saves or restores callee-saved registers, in pairs where two of one kind follow each other.
fn save_restore(o: &mut String, pair: &str, single: &str, regs: &[R], base: u32) {
    let mut i = 0;
    while i < regs.len() {
        let off = base + i as u32 * 8;
        let same_kind = i + 1 < regs.len() && matches!((regs[i], regs[i + 1]), (R::X(_), R::X(_)) | (R::D(_), R::D(_)));
        if same_kind && off.is_multiple_of(8) && off / 8 < 64 {
            let _ = writeln!(o, "\t{pair} {}, {}, [sp, #{off}]", reg_name(regs[i], None), reg_name(regs[i + 1], None));
            i += 2;
        } else {
            let _ = writeln!(o, "\t{}", mem_line(single, &reg_name(regs[i], None), "sp", off as i32, 8));
            i += 1;
        }
    }
}

fn emit_sp_adjust(o: &mut String, op: &str, n: u32) {
    if n == 0 {
        return;
    }
    if n < 4096 {
        let _ = writeln!(o, "\t{op} sp, sp, #{n}");
    } else {
        for line in mov_imm("x16", n as i64) {
            let _ = writeln!(o, "\t{line}");
        }
        let _ = writeln!(o, "\t{op} sp, sp, x16");
    }
}

/// One load or store line, with an offset form the instruction accepts.
fn mem_line(mn: &str, reg: &str, base: &str, off: i32, size: u32) -> String {
    let scaled_ok = off >= 0 && off % size as i32 == 0 && off / (size as i32) < 4096;
    if scaled_ok {
        if off == 0 { format!("{mn} {reg}, [{base}]") } else { format!("{mn} {reg}, [{base}, #{off}]") }
    } else if (-256..256).contains(&off) {
        let umn = match mn {
            "ldr" => "ldur",
            "str" => "stur",
            "ldrb" => "ldurb",
            "strb" => "sturb",
            "ldrh" => "ldurh",
            "strh" => "sturh",
            "ldrsb" => "ldursb",
            "ldrsh" => "ldursh",
            "ldrsw" => "ldursw",
            other => other,
        };
        format!("{umn} {reg}, [{base}, #{off}]")
    } else {
        let lines = mov_imm("x17", off as i64).join("\n\t");
        format!("{lines}\n\tadd x17, {base}, x17\n\t{mn} {reg}, [x17]")
    }
}

#[allow(clippy::too_many_arguments)]
fn mem_op(
    cx: &mut FuncCtx,
    mn: &str,
    _umn: &str,
    view: &str,
    base: R,
    off: i32,
    size: u32,
    defs: Vec<R>,
    mut uses: Vec<R>,
) {
    let base_s = if base == R::Sp {
        "sp".to_string()
    } else {
        uses.push(base);
        format!("{{u{}}}", uses.len() - 1)
    };
    let view = view.replace("{v", "{u0");
    let line = mem_line(mn, &view, &base_s, off, size);
    push(cx, MI { k: K::Asm(line), defs, uses });
}

fn load_op(m: Mem) -> (&'static str, &'static str) {
    match m {
        Mem::U8 => ("ldrb", "ldurb"),
        Mem::S8 => ("ldrsb", "ldursb"),
        Mem::U16 => ("ldrh", "ldurh"),
        Mem::S16 => ("ldrsh", "ldursh"),
        Mem::U32 => ("ldr", "ldur"),
        Mem::S32 => ("ldrsw", "ldursw"),
        Mem::I64 | Mem::F32 | Mem::F64 => ("ldr", "ldur"),
    }
}

fn store_op(m: Mem) -> (&'static str, &'static str) {
    match m {
        Mem::U8 | Mem::S8 => ("strb", "sturb"),
        Mem::U16 | Mem::S16 => ("strh", "sturh"),
        _ => ("str", "stur"),
    }
}

fn add_off(cx: &mut FuncCtx, d: R, base: R, off: i32) {
    let (bs, uses) = if base == R::Sp { ("sp".to_string(), vec![]) } else { ("{u0}".to_string(), vec![base]) };
    if off == 0 {
        if base == R::Sp {
            push(cx, asm("mov {d0}, sp", vec![d], vec![]));
        } else {
            push(cx, MI { k: K::Mov, defs: vec![d], uses: vec![base] });
        }
    } else if (0..4096).contains(&off) {
        push(cx, asm(&format!("add {{d0}}, {bs}, #{off}"), vec![d], uses));
    } else if (-4095..0).contains(&off) {
        push(cx, asm(&format!("sub {{d0}}, {bs}, #{}", -off), vec![d], uses));
    } else {
        let lines = mov_imm("x14", off as i64).join("\n\t");
        push(cx, asm(&format!("{lines}\n\tadd {{d0}}, {bs}, x14"), vec![d], uses));
    }
}

fn fcc_name(c: FCc) -> &'static str {
    match c {
        FCc::Eq => "eq",
        FCc::Ne => "ne",
        FCc::Lt => "mi",
        FCc::Le => "ls",
        FCc::Gt => "gt",
        FCc::Ge => "ge",
    }
}

fn invert_cond(c: &str) -> &'static str {
    match c {
        "eq" => "ne",
        "ne" => "eq",
        "lt" => "ge",
        "ge" => "lt",
        "le" => "gt",
        "gt" => "le",
        "lo" => "hs",
        "hs" => "lo",
        "ls" => "hi",
        "hi" => "ls",
        "mi" => "pl",
        "pl" => "mi",
        "vs" => "vc",
        "vc" => "vs",
        _ => "",
    }
}

fn cc_name(c: Cc) -> &'static str {
    match c {
        Cc::Eq => "eq",
        Cc::Ne => "ne",
        Cc::Slt => "lt",
        Cc::Sle => "le",
        Cc::Sgt => "gt",
        Cc::Sge => "ge",
        Cc::Ult => "lo",
        Cc::Ule => "ls",
        Cc::Ugt => "hi",
        Cc::Uge => "hs",
    }
}

/// Lines that put a 64-bit constant in a register.
fn mov_imm(reg: &str, v: i64) -> Vec<String> {
    if (-65536 < v) && (v < 65536) {
        return vec![format!("mov {reg}, #{v}")];
    }
    let u = v as u64;
    let mut out = Vec::new();
    let mut first = true;
    for shift in [0, 16, 32, 48] {
        let part = (u >> shift) & 0xffff;
        if part == 0 && !(first && shift == 48) {
            continue;
        }
        if first {
            out.push(format!("movz {reg}, #{part}, lsl #{shift}"));
            first = false;
        } else {
            out.push(format!("movk {reg}, #{part}, lsl #{shift}"));
        }
    }
    if out.is_empty() {
        out.push(format!("mov {reg}, #0"));
    }
    out
}

/// Moves for block arguments. They are a parallel copy: when a target
/// parameter is also a source, all sources go through new values first.
fn edge_moves(cx: &mut FuncCtx, target: BlockId, args: &[V]) {
    let params = cx.f.blocks[target as usize].params.clone();
    if params.is_empty() {
        return;
    }
    let overlap = args.iter().any(|a| params.contains(a));
    if overlap {
        let temps: Vec<u32> = args.iter().map(|a| new_vreg(cx, cx.vcls[*a as usize])).collect();
        for (t, a) in temps.iter().zip(args) {
            push(cx, MI { k: K::Mov, defs: vec![R::V(*t)], uses: vec![R::V(*a)] });
        }
        for (p, t) in params.iter().zip(&temps) {
            push(cx, MI { k: K::Mov, defs: vec![R::V(*p)], uses: vec![R::V(*t)] });
        }
    } else {
        for (p, a) in params.iter().zip(args) {
            if p != a {
                push(cx, MI { k: K::Mov, defs: vec![R::V(*p)], uses: vec![R::V(*a)] });
            }
        }
    }
}

// ---------- Register allocation ----------
//
// Positions: instruction k reads its uses at 2k and writes its defs at
// 2k + 1. A value that dies at an instruction can give its register to
// that instruction's result. Every pattern writes its result last.

struct Interval {
    v: u32,
    /// Half-open ranges, sorted and disjoint.
    ranges: Vec<(usize, usize)>,
    cross_call: bool,
    weight: f64,
    cls: Cls,
}

impl Interval {
    fn start(&self) -> usize {
        self.ranges[0].0
    }

    fn overlaps(&self, other: &[(usize, usize)]) -> bool {
        let (mut i, mut j) = (0, 0);
        while i < self.ranges.len() && j < other.len() {
            let (a, b) = (self.ranges[i], other[j]);
            if a.0 < b.1 && b.0 < a.1 {
                return true;
            }
            if a.1 <= b.1 {
                i += 1;
            } else {
                j += 1;
            }
        }
        false
    }
}

fn add_range(ranges: &mut Vec<(usize, usize)>, from: usize, to: usize) {
    // Ranges are built from the end backward, so new ranges come first.
    if let Some(first) = ranges.first_mut()
        && to >= first.0
    {
        first.0 = first.0.min(from);
        first.1 = first.1.max(to);
        return;
    }
    ranges.insert(0, (from, to));
}

#[allow(clippy::type_complexity)]
fn allocate(cx: &FuncCtx) -> (HashMap<u32, Loc>, u32, Vec<R>) {
    let n = cx.blocks.len();
    let mut pos = 0usize;
    let mut bounds = Vec::new();
    let mut calls = Vec::new();
    for b in &cx.blocks {
        let start = pos;
        for mi in &b.insts {
            if matches!(mi.k, K::Call { .. }) {
                calls.push(pos);
            }
            pos += 2;
        }
        bounds.push((start, pos));
    }
    let label_index: HashMap<u32, usize> = cx.blocks.iter().enumerate().map(|(i, b)| (b.label, i)).collect();
    // Liveness by blocks.
    let mut gen_: Vec<HashSet<u32>> = vec![HashSet::new(); n];
    let mut kill: Vec<HashSet<u32>> = vec![HashSet::new(); n];
    for (i, b) in cx.blocks.iter().enumerate() {
        for mi in &b.insts {
            for u in &mi.uses {
                if let R::V(v) = u
                    && !kill[i].contains(v)
                {
                    gen_[i].insert(*v);
                }
            }
            for d in &mi.defs {
                if let R::V(v) = d {
                    kill[i].insert(*v);
                }
            }
        }
    }
    let succs: Vec<Vec<usize>> = cx
        .blocks
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let mut s: Vec<usize> = b.succs.iter().filter_map(|l| label_index.get(l).copied()).collect();
            if s.is_empty() && i + 1 < n && !matches!(b.insts.last().map(|m| &m.k), Some(K::Jump(_)) | Some(K::Ret)) {
                s.push(i + 1);
            }
            s
        })
        .collect();
    let mut live_in: Vec<HashSet<u32>> = vec![HashSet::new(); n];
    let mut live_out: Vec<HashSet<u32>> = vec![HashSet::new(); n];
    let mut changed = true;
    while changed {
        changed = false;
        for i in (0..n).rev() {
            let mut out = HashSet::new();
            for &s in &succs[i] {
                out.extend(live_in[s].iter().copied());
            }
            let mut inn: HashSet<u32> = gen_[i].clone();
            for v in &out {
                if !kill[i].contains(v) {
                    inn.insert(*v);
                }
            }
            if inn != live_in[i] || out != live_out[i] {
                live_in[i] = inn;
                live_out[i] = out;
                changed = true;
            }
        }
    }
    // Ranges, built backward per block.
    let mut ranges: HashMap<u32, Vec<(usize, usize)>> = HashMap::new();
    let mut weight: HashMap<u32, f64> = HashMap::new();
    for i in (0..n).rev() {
        let (from, to) = bounds[i];
        let b = &cx.blocks[i];
        let w = 10f64.powi(b.depth.min(6) as i32);
        for v in &live_out[i] {
            add_range(ranges.entry(*v).or_default(), from, to);
        }
        for (k, mi) in b.insts.iter().enumerate().rev() {
            let p = from + 2 * k;
            for d in &mi.defs {
                if let R::V(v) = d {
                    let r = ranges.entry(*v).or_default();
                    match r.first_mut() {
                        Some(first) if first.0 <= p + 1 && p + 1 < first.1 => first.0 = p + 1,
                        _ => r.insert(0, (p + 1, p + 2)),
                    }
                    *weight.entry(*v).or_default() += w;
                }
            }
            for u in &mi.uses {
                if let R::V(v) = u {
                    add_range(ranges.entry(*v).or_default(), from, p + 1);
                    *weight.entry(*v).or_default() += w;
                }
            }
        }
    }
    let mut intervals: Vec<Interval> = ranges
        .into_iter()
        .filter(|(_, r)| !r.is_empty())
        .map(|(v, r)| {
            let cross_call = calls.iter().any(|&c| r.iter().any(|&(a, b)| a <= c && c + 1 < b));
            Interval {
                v,
                ranges: r,
                cross_call,
                weight: weight.get(&v).copied().unwrap_or(1.0),
                cls: cx.vcls[v as usize],
            }
        })
        .collect();
    intervals.sort_by_key(|i| (i.start(), i.v));
    let index_of: HashMap<u32, usize> = intervals.iter().enumerate().map(|(i, it)| (it.v, i)).collect();

    let mut hints: HashMap<u32, Vec<u32>> = HashMap::new();
    for b in &cx.blocks {
        for mi in &b.insts {
            if let (K::Mov, Some(R::V(d)), Some(R::V(s))) = (&mi.k, mi.defs.first(), mi.uses.first()) {
                hints.entry(*d).or_default().push(*s);
                hints.entry(*s).or_default().push(*d);
            }
        }
    }

    // Groups of values joined by copies, and whether a value of the group
    // lives across a call.
    let mut group_of: HashMap<u32, u32> = HashMap::new();
    for it in &intervals {
        if group_of.contains_key(&it.v) {
            continue;
        }
        let mut stack = vec![it.v];
        group_of.insert(it.v, it.v);
        while let Some(v) = stack.pop() {
            for h in hints.get(&v).into_iter().flatten() {
                if !group_of.contains_key(h) {
                    group_of.insert(*h, it.v);
                    stack.push(*h);
                }
            }
        }
    }
    let mut copy_group_cross: HashMap<u32, bool> = HashMap::new();
    for it in &intervals {
        *copy_group_cross.entry(group_of[&it.v]).or_default() |= it.cross_call && hints.contains_key(&it.v);
    }

    let mut locs: HashMap<u32, Loc> = HashMap::new();
    // For each register, the intervals assigned to it.
    let mut assigned: HashMap<R, Vec<usize>> = HashMap::new();
    let mut spills = 0u32;
    let mut used_callee: Vec<R> = Vec::new();
    let conflicts = |it: &Interval, r: R, assigned: &HashMap<R, Vec<usize>>, intervals: &[Interval]| -> Vec<usize> {
        assigned
            .get(&r)
            .map_or(Vec::new(), |list| list.iter().copied().filter(|&j| it.overlaps(&intervals[j].ranges)).collect())
    };
    for idx in 0..intervals.len() {
        let it = &intervals[idx];
        // A value joined by copies to a value that lives across a call
        // takes a callee-saved register first, so that both can share it.
        let callee_first = it.cross_call || copy_group_cross[&group_of[&it.v]];
        let pools: Vec<R> = if it.cls == Cls::I {
            let callee = ALLOC_X_CALLEE.iter().map(|&n| R::X(n));
            if it.cross_call {
                callee.collect()
            } else if callee_first {
                callee.chain(ALLOC_X_CALLER.iter().map(|&n| R::X(n))).collect()
            } else {
                ALLOC_X_CALLER.iter().map(|&n| R::X(n)).chain(callee).collect()
            }
        } else {
            let callee = ALLOC_D_CALLEE.iter().map(|&n| R::D(n));
            if it.cross_call {
                callee.collect()
            } else if callee_first {
                callee.chain(ALLOC_D_CALLER.iter().map(|&n| R::D(n))).collect()
            } else {
                ALLOC_D_CALLER.iter().map(|&n| R::D(n)).chain(callee).collect()
            }
        };
        let mut order: Vec<R> = hints
            .get(&it.v)
            .into_iter()
            .flatten()
            .filter_map(|h| match locs.get(h) {
                Some(Loc::Reg(r)) if pools.contains(r) => Some(*r),
                _ => None,
            })
            .collect();
        let hinted = order.len();
        order.extend(pools.iter().copied());
        // A free register that a later value wants for its copy partner
        // comes last, so that the copy can go away.
        let blocks_hint = |r: R| -> bool {
            assigned.get(&r).is_some_and(|list| {
                list.iter().any(|&j| {
                    hints.get(&intervals[j].v).into_iter().flatten().any(|h| {
                        !locs.contains_key(h)
                            && *h != it.v
                            && index_of.get(h).is_some_and(|&hi| it.overlaps(&intervals[hi].ranges))
                    })
                })
            })
        };
        let is_free = |r: &R| conflicts(it, *r, &assigned, &intervals).is_empty();
        let free = order[..hinted]
            .iter()
            .copied()
            .find(is_free)
            .or_else(|| order[hinted..].iter().copied().find(|r| is_free(r) && !blocks_hint(*r)))
            .or_else(|| order[hinted..].iter().copied().find(is_free));
        let chosen = match free {
            Some(r) => Some(r),
            None => {
                // Evict the cheapest set of conflicts in one register, if
                // it weighs less than this interval.
                let mut best: Option<(R, f64, Vec<usize>)> = None;
                for &r in &pools {
                    let c = conflicts(it, r, &assigned, &intervals);
                    let w: f64 = c.iter().map(|&j| intervals[j].weight).sum();
                    if best.as_ref().is_none_or(|b| w < b.1) {
                        best = Some((r, w, c));
                    }
                }
                match best {
                    Some((r, w, c)) if w < it.weight => {
                        for j in c {
                            locs.insert(intervals[j].v, Loc::Stack(spills));
                            spills += 1;
                            assigned.get_mut(&r).unwrap().retain(|x| *x != j);
                        }
                        Some(r)
                    }
                    _ => None,
                }
            }
        };
        match chosen {
            Some(r) => {
                locs.insert(it.v, Loc::Reg(r));
                assigned.entry(r).or_default().push(idx);
                if (ALLOC_X_CALLEE.iter().any(|&n| r == R::X(n)) || ALLOC_D_CALLEE.iter().any(|&n| r == R::D(n)))
                    && !used_callee.contains(&r)
                {
                    used_callee.push(r);
                }
            }
            None => {
                locs.insert(it.v, Loc::Stack(spills));
                spills += 1;
            }
        }
    }
    used_callee.sort_by_key(|r| match r {
        R::X(n) => *n as u32,
        R::D(n) => 100 + *n as u32,
        _ => 0,
    });
    (locs, spills, used_callee)
}
