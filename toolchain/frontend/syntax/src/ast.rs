//! Syntax tree produced by the parser.
//!
//! The tree only records what the program says. Name lookup, types and
//! ownership rules are checked by later compiler passes.

use crate::token::Span;

#[derive(Debug, Clone, PartialEq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub items: Vec<Item>,
}

// ---------- Items ----------

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Import(Import),
    Const { exported: bool, decl: Let },
    Function(Function),
    Type(TypeDecl),
    Interface(Interface),
    Impl(Impl),
    Extern(Extern),
}

/// `import { a, b } from "std/io"`
#[derive(Debug, Clone, PartialEq)]
pub struct Import {
    /// With a namespace, names are the members referenced in this file.
    pub namespace: Option<Ident>,
    pub names: Vec<Ident>,
    pub path: String,
    pub span: Span,
}

/// A function, a method, or a signature without a body
/// (in an `interface` or an `extern` block).
#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    pub exported: bool,
    pub name: Ident,
    pub generics: Vec<GenericParam>,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub throws: Option<TypeExpr>,
    pub body: Option<Block>,
    pub span: Span,
}

/// `T` or `T: Shape + Clone`
#[derive(Debug, Clone, PartialEq)]
pub struct GenericParam {
    pub name: Ident,
    pub bounds: Vec<TypeExpr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ParamMode {
    /// The function gets its own copy of the value.
    Value,
    /// The function can change the caller's value. The caller writes `&x`.
    Inout,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub mode: ParamMode,
    pub name: Ident,
    /// `None` for `self`, and for lambda parameters whose type is inferred.
    pub ty: Option<TypeExpr>,
    pub is_self: bool,
    pub span: Span,
}

/// `type Point = { x: float, y: float }`
#[derive(Debug, Clone, PartialEq)]
pub struct TypeDecl {
    pub exported: bool,
    /// `type Header = extern "C" { ... }`: require a native, plain-data layout.
    pub c_layout: bool,
    pub name: Ident,
    pub generics: Vec<GenericParam>,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Interface {
    pub exported: bool,
    pub name: Ident,
    pub generics: Vec<GenericParam>,
    pub methods: Vec<Function>,
    pub span: Span,
}

/// `impl Point { ... }`
#[derive(Debug, Clone, PartialEq)]
pub struct Impl {
    pub generics: Vec<GenericParam>,
    pub target: TypeExpr,
    pub methods: Vec<Function>,
    pub span: Span,
}

/// `extern "C" { function memcpy(...): *u8 }`
#[derive(Debug, Clone, PartialEq)]
pub struct Extern {
    pub exported: bool,
    pub abi: String,
    pub functions: Vec<Function>,
    /// `type Channel<T>`: a type that the compiler implements.
    /// Only the standard library declares these.
    pub types: Vec<OpaqueType>,
    /// `impl<T> Channel<T> { ... }` with signatures only.
    /// Only the standard library declares these.
    pub impls: Vec<Impl>,
    pub span: Span,
}

/// `type Channel<T>` inside `extern "intrinsic" { }`.
#[derive(Debug, Clone, PartialEq)]
pub struct OpaqueType {
    pub name: Ident,
    pub generics: Vec<GenericParam>,
    pub span: Span,
}

// ---------- Types ----------

#[derive(Debug, Clone, PartialEq)]
pub struct TypeExpr {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeKind {
    /// `int`, `Point`, `Pool<Node>`. `T[N]` desugars to `Inline<T, "N">`.
    Named {
        name: Ident,
        args: Vec<TypeExpr>,
    },
    /// `int[]`
    Array(Box<TypeExpr>),
    /// `A | B | null`
    Union(Vec<TypeExpr>),
    /// `{ x: float, y: float }`
    Object(Vec<FieldType>),
    /// `"red"`, used as a tag in unions
    StrLit(String),
    Null,
    /// `*u8`, only usable in `unsafe` code
    Pointer(Box<TypeExpr>),
    /// `(x: int, inout acc: float) => bool`
    Function {
        params: Vec<FnTypeParam>,
        ret: Box<TypeExpr>,
    },
}

/// One parameter of a function type. The name is optional and has no meaning.
#[derive(Debug, Clone, PartialEq)]
pub struct FnTypeParam {
    pub mode: ParamMode,
    pub name: Option<Ident>,
    pub ty: TypeExpr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldType {
    pub name: Ident,
    pub ty: TypeExpr,
}

// ---------- Statements ----------

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StmtKind {
    Let(Let),
    Destructure {
        mutable: bool,
        names: Vec<Ident>,
        init: Expr,
    },
    Expr(Expr),
    Return(Option<Expr>),
    If {
        cond: Expr,
        then: Box<Stmt>,
        else_: Option<Box<Stmt>>,
    },
    While {
        cond: Expr,
        body: Box<Stmt>,
    },
    /// `for (const x of items) ...`
    ForOf {
        mutable: bool,
        binding: Ident,
        iter: Expr,
        body: Box<Stmt>,
    },
    /// `for (let i = 0; i < n; i++) ...`
    For {
        init: Option<Box<Stmt>>,
        cond: Option<Expr>,
        step: Option<Expr>,
        body: Box<Stmt>,
    },
    Break,
    Continue,
    Throw(Expr),
    Block(Block),
    Unsafe(Block),
}

/// `let x: int = 1` or `const x = 1`
#[derive(Debug, Clone, PartialEq)]
pub struct Let {
    pub mutable: bool,
    pub name: Ident,
    pub ty: Option<TypeExpr>,
    pub init: Option<Expr>,
    pub span: Span,
}

// ---------- Expressions ----------

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Str(String),
    Template(Vec<TemplateSegment>),
    Bool(bool),
    Null,
    SelfValue,
    Ident(Ident),
    Array(Vec<Expr>),
    Object(Vec<ObjField>),
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// Also produced by `i++` and `i--`, which are statements in Gale.
    Assign {
        op: AssignOp,
        target: Box<Expr>,
        value: Box<Expr>,
    },
    Ternary {
        cond: Box<Expr>,
        then: Box<Expr>,
        else_: Box<Expr>,
    },
    Call {
        callee: Box<Expr>,
        args: CallArgs,
    },
    Member {
        object: Box<Expr>,
        name: Ident,
        optional: bool,
    },
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
    },
    Lambda {
        params: Vec<Param>,
        body: LambdaBody,
    },
    New {
        ty: TypeExpr,
        args: Vec<Expr>,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    /// `catch (expr) { pattern => handler, ... }`
    Catch {
        body: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    /// A block used as a value, for example a `match` arm body.
    /// Its value is the last expression statement.
    Block(Block),
}

/// The two argument lists in `f<A, B>(x, y)`. Without `<...>` the checker
/// infers the type arguments; the list in the syntax tree is empty.
#[derive(Debug, Clone, PartialEq)]
pub struct CallArgs {
    pub type_args: Vec<TypeExpr>,
    pub values: Vec<Expr>,
}

impl CallArgs {
    /// The argument expressions, in evaluation order.
    pub fn iter(&self) -> std::slice::Iter<'_, Expr> {
        self.values.iter()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
    Neg,
    /// `&x`: pass `x` to an `inout` parameter.
    Ref,
    /// `try f()`: pass the error of `f` to the caller.
    Try,
    Await,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Coalesce,
    Or,
    And,
    BitOr,
    BitAnd,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TemplateSegment {
    Text(String),
    Expr(Expr),
}

/// `x: 1` or the shorthand `x`
#[derive(Debug, Clone, PartialEq)]
pub struct ObjField {
    pub name: Ident,
    pub value: Option<Expr>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LambdaBody {
    Expr(Box<Expr>),
    Block(Block),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PatternKind {
    /// `_`
    Wildcard,
    /// `x`: matches anything and names it.
    Binding(Ident),
    /// `"red"`, `0`, `null`
    Literal(Expr),
    /// `{ kind: "bool", value }`
    Object(Vec<FieldPattern>),
    /// `e as IoError`: matches only values of that type.
    Typed { inner: Box<Pattern>, ty: TypeExpr },
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldPattern {
    pub name: Ident,
    /// `None` for the shorthand `{ value }`, which binds the field to a name.
    pub pattern: Option<Pattern>,
}
