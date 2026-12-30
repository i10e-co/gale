//! The types that the checker works with.
//!
//! Syntax trees name types with text. The checker turns that text into
//! `Ty` values. Two `Ty` values are the same type when they are equal.

use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use syntax::ast::ParamMode;

/// Index of a `type` declaration, or of a built-in opaque type, in `Program::types`.
pub type TypeId = usize;
/// Index of a type parameter in `Program::generics`.
pub type GenericId = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum IntTy {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    Isize,
    Usize,
}

impl IntTy {
    pub fn bits(self) -> u32 {
        match self {
            IntTy::I8 | IntTy::U8 => 8,
            IntTy::I16 | IntTy::U16 => 16,
            IntTy::I32 | IntTy::U32 => 32,
            IntTy::I64 | IntTy::U64 | IntTy::Isize | IntTy::Usize => 64,
        }
    }

    pub fn signed(self) -> bool {
        matches!(self, IntTy::I8 | IntTy::I16 | IntTy::I32 | IntTy::I64 | IntTy::Isize)
    }

    /// The smallest and largest value of the type.
    pub fn range(self) -> (i128, i128) {
        let bits = self.bits();
        if self.signed() { (-(1i128 << (bits - 1)), (1i128 << (bits - 1)) - 1) } else { (0, (1i128 << bits) - 1) }
    }

    pub fn name(self) -> &'static str {
        match self {
            IntTy::I8 => "i8",
            IntTy::I16 => "i16",
            IntTy::I32 => "i32",
            IntTy::I64 => "int",
            IntTy::U8 => "u8",
            IntTy::U16 => "u16",
            IntTy::U32 => "u32",
            IntTy::U64 => "u64",
            IntTy::Isize => "isize",
            IntTy::Usize => "usize",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FloatTy {
    F32,
    F64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FnTy {
    pub params: Vec<(ParamMode, Ty)>,
    pub ret: Ty,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Ty {
    Int(IntTy),
    Float(FloatTy),
    Bool,
    Str,
    Void,
    /// The type of an expression that never produces a value, such as `panic(...)`.
    Never,
    Null,
    /// A string literal type such as `"circle"`. It holds no data at run time.
    Lit(String),
    Array(Box<Ty>),
    /// `T[N]`: consecutive plain-data values with no header or indirection.
    Inline(Box<Ty>, u32),
    /// A declared struct or union, or a built-in opaque type, with its type arguments.
    Adt(TypeId, Vec<Ty>),
    /// An object type without a name. Fields are sorted by name.
    Object(Vec<(String, Ty)>),
    /// A union without a name. It has two or more variants, sorted, with `null` last.
    Union(Vec<Ty>),
    Fn(Rc<FnTy>),
    Param(GenericId),
    Ptr(Box<Ty>),
    /// The type of an expression that already has an error. It matches every type,
    /// so one mistake gives one message.
    Error,
}

pub const INT: Ty = Ty::Int(IntTy::I64);
pub const FLOAT: Ty = Ty::Float(FloatTy::F64);

pub type Subst = HashMap<GenericId, Ty>;

impl Ty {
    pub fn array_element(&self) -> Option<&Ty> {
        match self {
            Ty::Array(elem) | Ty::Inline(elem, _) => Some(elem),
            _ => None,
        }
    }

    pub fn is_numeric(&self) -> bool {
        matches!(self, Ty::Int(_) | Ty::Float(_))
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Ty::Error)
    }

    /// True if the type has a generic parameter anywhere inside.
    pub fn has_params(&self) -> bool {
        let mut found = false;
        self.walk(&mut |t| found |= matches!(t, Ty::Param(_)));
        found
    }

    pub fn has_error(&self) -> bool {
        let mut found = false;
        self.walk(&mut |t| found |= matches!(t, Ty::Error));
        found
    }

    pub fn walk(&self, f: &mut impl FnMut(&Ty)) {
        f(self);
        match self {
            Ty::Array(t) | Ty::Inline(t, _) | Ty::Ptr(t) => t.walk(f),
            Ty::Adt(_, args) | Ty::Union(args) => args.iter().for_each(|t| t.walk(f)),
            Ty::Object(fields) => fields.iter().for_each(|(_, t)| t.walk(f)),
            Ty::Fn(ft) => {
                ft.params.iter().for_each(|(_, t)| t.walk(f));
                ft.ret.walk(f);
            }
            _ => {}
        }
    }

    pub fn subst(&self, s: &Subst) -> Ty {
        if s.is_empty() {
            return self.clone();
        }
        match self {
            Ty::Param(g) => s.get(g).cloned().unwrap_or(Ty::Param(*g)),
            Ty::Array(t) => Ty::Array(Box::new(t.subst(s))),
            Ty::Inline(t, n) => Ty::Inline(Box::new(t.subst(s)), *n),
            Ty::Ptr(t) => Ty::Ptr(Box::new(t.subst(s))),
            Ty::Adt(id, args) => Ty::Adt(*id, args.iter().map(|t| t.subst(s)).collect()),
            Ty::Object(fields) => Ty::Object(fields.iter().map(|(n, t)| (n.clone(), t.subst(s))).collect()),
            Ty::Union(vs) => Ty::Union(vs.iter().map(|t| t.subst(s)).collect()),
            Ty::Fn(ft) => Ty::Fn(Rc::new(FnTy {
                params: ft.params.iter().map(|(m, t)| (*m, t.subst(s))).collect(),
                ret: ft.ret.subst(s),
            })),
            other => other.clone(),
        }
    }
}

/// Builds an object type with its fields in canonical order.
pub fn object(mut fields: Vec<(String, Ty)>) -> Ty {
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    Ty::Object(fields)
}

/// Builds the type of a function value.
pub fn fn_ty(params: Vec<(ParamMode, Ty)>, ret: Ty) -> Ty {
    Ty::Fn(Rc::new(FnTy { params, ret }))
}

/// Prints types the way a programmer writes them. Declared types need
/// their names, so printing goes through `Program::display`.
pub struct Display<'a> {
    pub ty: &'a Ty,
    pub type_name: &'a dyn Fn(TypeId) -> String,
    pub generic_name: &'a dyn Fn(GenericId) -> String,
}

impl<'a> fmt::Display for Display<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sub = |ty: &'a Ty| Display { ty, type_name: self.type_name, generic_name: self.generic_name };
        match self.ty {
            Ty::Int(i) => write!(f, "{}", i.name()),
            Ty::Float(FloatTy::F64) => write!(f, "float"),
            Ty::Float(FloatTy::F32) => write!(f, "f32"),
            Ty::Bool => write!(f, "bool"),
            Ty::Str => write!(f, "string"),
            Ty::Void => write!(f, "void"),
            Ty::Never => write!(f, "never"),
            Ty::Null => write!(f, "null"),
            Ty::Lit(s) => write!(f, "{s:?}"),
            Ty::Array(t) => match **t {
                Ty::Union(_) | Ty::Fn(_) => write!(f, "({})[]", sub(t)),
                _ => write!(f, "{}[]", sub(t)),
            },
            Ty::Inline(t, n) => write!(f, "{}[{n}]", sub(t)),
            Ty::Adt(id, args) => {
                write!(f, "{}", (self.type_name)(*id))?;
                if !args.is_empty() {
                    write!(f, "<")?;
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            write!(f, ", ")?;
                        }
                        write!(f, "{}", sub(a))?;
                    }
                    write!(f, ">")?;
                }
                Ok(())
            }
            Ty::Object(fields) => {
                if fields.is_empty() {
                    return write!(f, "{{}}");
                }
                write!(f, "{{ ")?;
                for (i, (n, t)) in fields.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{n}: {}", sub(t))?;
                }
                write!(f, " }}")
            }
            Ty::Union(vs) => {
                for (i, v) in vs.iter().enumerate() {
                    if i > 0 {
                        write!(f, " | ")?;
                    }
                    match v {
                        Ty::Fn(_) => write!(f, "({})", sub(v))?,
                        _ => write!(f, "{}", sub(v))?,
                    }
                }
                Ok(())
            }
            Ty::Fn(ft) => {
                write!(f, "(")?;
                for (i, (m, t)) in ft.params.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    if *m == ParamMode::Inout {
                        write!(f, "inout ")?;
                    }
                    write!(f, "{}", sub(t))?;
                }
                write!(f, ") => {}", sub(&ft.ret))
            }
            Ty::Param(g) => write!(f, "{}", (self.generic_name)(*g)),
            Ty::Ptr(t) => write!(f, "*{}", sub(t)),
            Ty::Error => write!(f, "{{unknown}}"),
        }
    }
}
