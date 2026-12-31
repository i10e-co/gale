//! The checked program.
//!
//! The checker turns each function body into this tree. Every expression
//! has a type, every name points to its definition, and every implicit
//! conversion is an explicit node. Code generation reads only this tree.

use syntax::token::Span;

use crate::types::Ty;

pub type LocalId = usize;
pub type FnId = usize;
pub type ConstId = usize;
pub type LambdaId = usize;

#[derive(Debug, Clone)]
pub struct Local {
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
    /// An `inout` parameter. The local holds the address of the caller's value.
    pub by_ref: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Body {
    pub locals: Vec<Local>,
    /// Parameters in order, `self` first for methods.
    pub params: Vec<LocalId>,
    pub block: Block,
}

#[derive(Debug, Clone, Default)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    /// The value of a block that is used as an expression.
    pub tail: Option<Box<Expr>>,
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Let(LocalId, Expr),
    Expr(Expr),
    Return(Option<Expr>),
    If {
        cond: Expr,
        then: Block,
        else_: Option<Block>,
    },
    /// `step` runs after the body and after `continue`.
    While {
        cond: Expr,
        body: Block,
        step: Option<Expr>,
    },
    /// Loops over a copy of the array. `local` holds each element.
    ForOf {
        local: LocalId,
        iter: Expr,
        body: Block,
    },
    Break,
    Continue,
    Throw(Expr),
    Block(Block),
}

#[derive(Debug, Clone)]
pub struct Expr {
    pub kind: ExprKind,
    pub ty: Ty,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    BitAnd,
    BitOr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    Int(i128),
    Float(f64),
    Bool(bool),
    Str(String),
    /// A value of a type with no data: `void`, `null` or a string literal type.
    Unit,
    /// Reads a value from a place. The result is a copy.
    Read(Place),
    Const(ConstId),
    /// A named function used as a value.
    FnValue(Callee),
    Array(Vec<Expr>),
    /// The fields in the order of `Program::fields(ty)`.
    Struct(Vec<Expr>),
    Unary(UnOp, Box<Expr>),
    /// Both operands have the same type, except for string `+`.
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Assign {
        place: Place,
        op: Option<BinOp>,
        value: Box<Expr>,
    },
    Call {
        callee: Callee,
        args: Vec<Arg>,
    },
    /// A field of a value that is not a place, such as a call result.
    Field(Box<Expr>, usize),
    /// An element of an array that is not a place.
    Index(Box<Expr>, Box<Expr>),
    Lambda(LambdaId),
    /// Puts a value into a union. `variant` indexes `Program::variants(ty)`.
    Inject {
        value: Box<Expr>,
        variant: usize,
    },
    /// Moves a union value into a union with more variants, or with the
    /// same variants in another order.
    Widen(Box<Expr>),
    /// Takes a union value whose variant is known to be in `ty`. If `ty` is
    /// not a union, the result is the payload.
    Narrow(Box<Expr>),
    /// True if the union value holds the variant.
    IsVariant {
        value: Box<Expr>,
        variant: usize,
    },
    /// Converts a number to another number type. Checks the range.
    Cast(Box<Expr>),
    /// Converts any value to text, as `print` shows it.
    ToString(Box<Expr>),
    /// Template parts, formatted left to right into one builder. Keep each
    /// expression's type so formatting does not need an intermediate string.
    Concat(Vec<Expr>),
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<Arm>,
    },
    /// Calls a function that can fail. If it fails, the function that
    /// contains `try` returns the error.
    Try(Box<Expr>),
    /// Calls a function that can fail and handles its error with the arms.
    Catch {
        body: Box<Expr>,
        arms: Vec<Arm>,
    },
    Block(Block),
    If {
        cond: Box<Expr>,
        then: Box<Expr>,
        else_: Box<Expr>,
    },
    /// `a ?? b`. `a` is a union with `null`.
    Coalesce(Box<Expr>, Box<Expr>),
    /// Reads the value inside a `Shared<T>`.
    SharedGet(Box<Expr>),
    /// The length of an array or a string.
    Len(Box<Expr>),
}

#[derive(Debug, Clone)]
pub struct Place {
    pub root: LocalId,
    pub projs: Vec<Proj>,
    pub ty: Ty,
}

#[derive(Debug, Clone)]
pub enum Proj {
    Field(usize),
    Index(Box<Expr>),
    /// `pool[handle]`: the value in a pool slot, after the generation check.
    PoolSlot(Box<Expr>),
}

#[derive(Debug, Clone)]
pub enum Arg {
    Value(Expr),
    Inout(Place),
}

#[derive(Debug, Clone)]
pub enum Callee {
    /// A function with a body, or an extern C function. `targs` gives the
    /// type arguments in the order of the function's generic parameters.
    Fn { id: FnId, targs: Vec<Ty> },
    /// A method found through a generic parameter's interface bound. Code
    /// generation finds the real method once it knows the type.
    Interface { self_ty: Ty, name: String, method_targs: Vec<Ty> },
    /// A function value.
    Value(Box<Expr>),
}

#[derive(Debug, Clone)]
pub struct Arm {
    pub pat: Pat,
    pub body: Expr,
}

#[derive(Debug, Clone)]
pub enum Pat {
    Wild,
    Bind(LocalId),
    Int(i128),
    Float(f64),
    Str(String),
    Bool(bool),
    /// Matches one variant of a union, then the inner pattern on its payload.
    Variant(usize, Box<Pat>),
    /// Field patterns by field index.
    Struct(Vec<(usize, Pat)>),
}

#[derive(Debug, Clone)]
pub struct LambdaDef {
    pub file: crate::program::FileId,
    pub body: Body,
    /// Each captured value: the local inside the lambda, and the expression
    /// in the enclosing function that gives its value.
    pub captures: Vec<(LocalId, Expr)>,
    pub ty: Ty,
    pub span: Span,
}

impl Place {
    /// In `s = s + x`, reading `s` after evaluating `x` is safe only when
    /// `x` cannot change it. Keep projected destinations on the normal path.
    pub fn append_rhs<'a>(&self, op: Option<BinOp>, value: &'a Expr) -> Option<&'a Expr> {
        fn read_only(e: &Expr) -> bool {
            match &e.kind {
                ExprKind::Str(_) | ExprKind::Int(_) | ExprKind::Unit => true,
                ExprKind::Read(p) => p.projs.iter().all(|pr| match pr {
                    Proj::Field(_) => true,
                    Proj::Index(i) | Proj::PoolSlot(i) => read_only(i),
                }),
                ExprKind::Field(x, _) => read_only(x),
                ExprKind::Index(x, i) => read_only(x) && read_only(i),
                _ => false,
            }
        }
        if !self.projs.is_empty() {
            return None;
        }
        match (op, &value.kind) {
            (Some(BinOp::Add), _) if read_only(value) => Some(value),
            (None, ExprKind::Binary(BinOp::Add, l, r))
                if matches!(&l.kind, ExprKind::Read(p) if p.root == self.root && p.projs.is_empty())
                    && read_only(r) =>
            {
                Some(r)
            }
            _ => None,
        }
    }
}

impl Expr {
    pub fn new(kind: ExprKind, ty: Ty, span: Span) -> Expr {
        Expr { kind, ty, span }
    }

    pub fn unit(ty: Ty, span: Span) -> Expr {
        Expr { kind: ExprKind::Unit, ty, span }
    }

    pub fn error(span: Span) -> Expr {
        Expr { kind: ExprKind::Unit, ty: Ty::Error, span }
    }
}

impl Block {
    /// True if running the block always leaves it early, by `return`,
    /// `throw`, `break`, `continue` or an expression of type `never`.
    pub fn diverges(&self) -> bool {
        self.stmts.iter().any(Stmt::diverges) || self.tail.as_ref().is_some_and(|e| e.ty == Ty::Never)
    }
}

impl Stmt {
    pub fn diverges(&self) -> bool {
        match self {
            Stmt::Return(_) | Stmt::Throw(_) | Stmt::Break | Stmt::Continue => true,
            Stmt::Expr(e) | Stmt::Let(_, e) => e.ty == Ty::Never,
            Stmt::If { cond, then, else_ } => {
                cond.ty == Ty::Never || (then.diverges() && else_.as_ref().is_some_and(Block::diverges))
            }
            Stmt::Block(b) => b.diverges(),
            Stmt::While { cond, body, .. } => matches!(cond.kind, ExprKind::Bool(true)) && !contains_break(body),
            Stmt::ForOf { iter, .. } => iter.ty == Ty::Never,
        }
    }
}

/// True if the block has a `break` for its own loop. Breaks inside
/// nested loops do not count.
fn contains_break(b: &Block) -> bool {
    b.stmts.iter().any(|s| match s {
        Stmt::Break => true,
        Stmt::If { then, else_, .. } => contains_break(then) || else_.as_ref().is_some_and(contains_break),
        Stmt::Block(b) => contains_break(b),
        _ => false,
    })
}

/// A fresh scalar array initialized by a counted loop of identical pushes.
/// Neither the array nor the loop counter can escape before the fill ends.
pub struct ArrayFill<'a> {
    pub local: LocalId,
    pub bound: &'a Expr,
    pub inclusive: bool,
    pub stride: i64,
    pub byte: u8,
}

impl<'a> ArrayFill<'a> {
    /// Match exactly two statements. No calls, projections or effects in the
    /// bound, no extra statements in the loop, and no managed element types.
    pub fn recognize(prog: &crate::Program, stmts: &'a [Stmt]) -> Option<(Self, &'a [Stmt])> {
        use crate::program::FnKind;
        use crate::types::{FloatTy, INT};
        let [Stmt::Let(local, init), Stmt::Block(loop_), rest @ ..] = stmts else { return None };
        let Ty::Array(elem) = &init.ty else { return None };
        if !matches!(&init.kind, ExprKind::Array(items) if items.is_empty()) || loop_.tail.is_some() {
            return None;
        }
        let [Stmt::Let(i, start), Stmt::While { cond, body, step: Some(step) }] = loop_.stmts.as_slice() else {
            return None;
        };
        let ExprKind::Binary(op @ (BinOp::Lt | BinOp::Le), lhs, bound) = &cond.kind else { return None };
        let ExprKind::Assign { place, op: Some(BinOp::Add), value } = &step.kind else { return None };
        if start.ty != INT
            || !matches!(start.kind, ExprKind::Int(0))
            || !matches!(&lhs.kind, ExprKind::Read(p) if p.root == *i && p.projs.is_empty())
            || place.root != *i
            || !place.projs.is_empty()
            || !matches!(value.kind, ExprKind::Int(1))
            || bound.ty != INT
            || body.tail.is_some()
        {
            return None;
        }
        match &bound.kind {
            ExprKind::Int(_) => {}
            ExprKind::Read(p) if p.projs.is_empty() && p.root != *i && p.root != *local => {}
            _ => return None,
        }
        let [Stmt::Expr(push)] = body.stmts.as_slice() else { return None };
        let ExprKind::Call { callee: Callee::Fn { id, .. }, args } = &push.kind else { return None };
        let [Arg::Inout(dst), Arg::Value(item)] = args.as_slice() else { return None };
        if dst.root != *local || !dst.projs.is_empty() || dst.ty != init.ty || item.ty != **elem {
            return None;
        }
        if !matches!(&prog.fns[*id].kind, FnKind::Intrinsic(key) if key == "array.push") {
            return None;
        }
        let (stride, byte) = match (&**elem, &item.kind) {
            (Ty::Bool, ExprKind::Bool(b)) => (1, *b as u8),
            (Ty::Int(k), ExprKind::Int(v)) => {
                let width = k.bits() as usize / 8;
                let bytes = v.to_le_bytes();
                if !bytes[..width].iter().all(|&b| b == bytes[0]) {
                    return None;
                }
                (width as i64, bytes[0])
            }
            (Ty::Float(k), ExprKind::Float(v)) if v.to_bits() == 0 => (if *k == FloatTy::F32 { 4 } else { 8 }, 0),
            _ => return None,
        };
        Some((Self { local: *local, bound, inclusive: *op == BinOp::Le, stride, byte }, rest))
    }
}
