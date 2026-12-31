//! Where Gale values live in memory, and in which register class.

use std::cell::RefCell;
use std::collections::HashMap;

use check::Program;
use check::program::TypeDefKind;
use check::types::{FloatTy, IntTy, Ty};

use crate::mir::{Cls, Mem};

/// Offsets inside runtime objects. They must match runtime/core.gl and runtime/values.gl.
#[allow(dead_code)] // Part of the layout; the runtime uses it.
pub const RC: i32 = 0;
pub const LEN: i32 = 8;
#[allow(dead_code)] // Part of the layout; the runtime uses it.
pub const CAP: i32 = 16;
#[allow(dead_code)] // Part of the layout; the runtime uses it.
pub const ELEM_SIZE: i32 = 24;
pub const ARR_DATA: i32 = 48;
pub const STR_BYTES: i32 = 16;
pub const OBJ_DATA: i32 = 16;
/// Union layout: a 32-bit tag at 0, the payload at 8.
pub const TAG: i32 = 0;
pub const PAYLOAD: i32 = 8;

#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub size: u32,
    pub align: u32,
    /// The offset of each field, for structs and objects.
    pub fields: Vec<u32>,
}

/// How a value of a type is held in code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// No data: `void`, `null`, `never`, string literal types.
    Unit,
    /// One register, loaded and stored with this access.
    Scalar(Mem),
    /// In memory. Code holds its address.
    Mem,
}

pub struct Layouts<'p> {
    pub prog: &'p Program,
    cache: RefCell<HashMap<Ty, Layout>>,
    rc: RefCell<HashMap<Ty, bool>>,
}

impl<'p> Layouts<'p> {
    pub fn new(prog: &'p Program) -> Self {
        Layouts { prog, cache: RefCell::new(HashMap::new()), rc: RefCell::new(HashMap::new()) }
    }

    pub fn is_opaque(&self, t: &Ty) -> bool {
        matches!(t, Ty::Adt(id, _) if matches!(self.prog.types[*id].kind, TypeDefKind::Opaque))
    }

    /// True for types held as one pointer to a counted heap object.
    pub fn is_handle(&self, t: &Ty) -> bool {
        matches!(t, Ty::Str | Ty::Array(_)) || self.is_opaque(t)
    }

    pub fn rc_kind(&self, t: &Ty) -> crate::mir::RcKind {
        match t {
            Ty::Str => crate::mir::RcKind::Str,
            Ty::Array(_) => crate::mir::RcKind::Arr,
            _ => crate::mir::RcKind::Obj,
        }
    }

    pub fn shape(&self, t: &Ty) -> Shape {
        match t {
            Ty::Void | Ty::Never | Ty::Null | Ty::Lit(_) | Ty::Error | Ty::Param(_) => Shape::Unit,
            Ty::Int(k) => Shape::Scalar(int_mem(*k)),
            Ty::Float(FloatTy::F64) => Shape::Scalar(Mem::F64),
            Ty::Float(FloatTy::F32) => Shape::Scalar(Mem::F32),
            Ty::Bool => Shape::Scalar(Mem::U8),
            Ty::Str | Ty::Array(_) | Ty::Ptr(_) => Shape::Scalar(Mem::I64),
            _ if self.is_opaque(t) => Shape::Scalar(Mem::I64),
            _ => {
                if self.layout(t).size == 0 {
                    Shape::Unit
                } else {
                    Shape::Mem
                }
            }
        }
    }

    pub fn cls(&self, t: &Ty) -> Option<Cls> {
        match self.shape(t) {
            Shape::Scalar(m) => Some(m.cls()),
            Shape::Mem => Some(Cls::I),
            Shape::Unit => None,
        }
    }

    pub fn layout(&self, t: &Ty) -> Layout {
        if let Some(l) = self.cache.borrow().get(t) {
            return l.clone();
        }
        let l = match t {
            Ty::Void | Ty::Never | Ty::Null | Ty::Lit(_) | Ty::Error | Ty::Param(_) => {
                Layout { size: 0, align: 1, fields: vec![] }
            }
            Ty::Int(k) => {
                let s = k.bits() / 8;
                Layout { size: s, align: s, fields: vec![] }
            }
            Ty::Float(FloatTy::F64) => Layout { size: 8, align: 8, fields: vec![] },
            Ty::Float(FloatTy::F32) => Layout { size: 4, align: 4, fields: vec![] },
            Ty::Bool => Layout { size: 1, align: 1, fields: vec![] },
            Ty::Str | Ty::Array(_) | Ty::Ptr(_) => Layout { size: 8, align: 8, fields: vec![] },
            Ty::Inline(elem, count) => {
                let el = self.layout(elem);
                Layout { size: el.size * count, align: el.align, fields: vec![] }
            }
            Ty::Fn(_) => Layout { size: 16, align: 8, fields: vec![0, 8] },
            _ if self.is_opaque(t) => Layout { size: 8, align: 8, fields: vec![] },
            _ if self.prog.variants(t).is_some() => {
                let vs = self.prog.variants(t).unwrap();
                let payload = vs.iter().map(|v| self.layout(v).size).max().unwrap_or(0);
                if payload == 0 {
                    Layout { size: 4, align: 4, fields: vec![] }
                } else {
                    Layout { size: PAYLOAD as u32 + payload.div_ceil(8) * 8, align: 8, fields: vec![] }
                }
            }
            _ => {
                let fields = self.prog.fields(t).unwrap_or_default();
                let mut off = 0u32;
                let mut align = 1u32;
                let mut offs = Vec::new();
                for (_, ft) in &fields {
                    let fl = self.layout(ft);
                    off = off.div_ceil(fl.align.max(1)) * fl.align.max(1);
                    offs.push(off);
                    off += fl.size;
                    align = align.max(fl.align);
                }
                Layout { size: off.div_ceil(align) * align, align, fields: offs }
            }
        };
        self.cache.borrow_mut().insert(t.clone(), l.clone());
        l
    }

    /// True if values of the type hold reference-counted heap data.
    pub fn needs_rc(&self, t: &Ty) -> bool {
        if let Some(v) = self.rc.borrow().get(t) {
            return *v;
        }
        let v = match t {
            Ty::Str | Ty::Array(_) | Ty::Fn(_) => true,
            _ if self.is_opaque(t) => true,
            _ => {
                self.rc.borrow_mut().insert(t.clone(), false);
                let mut parts: Vec<Ty> = self.prog.fields(t).unwrap_or_default().into_iter().map(|f| f.1).collect();
                parts.extend(self.prog.variants(t).unwrap_or_default());
                parts.iter().any(|p| self.needs_rc(p))
            }
        };
        self.rc.borrow_mut().insert(t.clone(), v);
        v
    }
}

pub fn int_mem(k: IntTy) -> Mem {
    match (k.bits(), k.signed()) {
        (8, true) => Mem::S8,
        (8, false) => Mem::U8,
        (16, true) => Mem::S16,
        (16, false) => Mem::U16,
        (32, true) => Mem::S32,
        (32, false) => Mem::U32,
        _ => Mem::I64,
    }
}
