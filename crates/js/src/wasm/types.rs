//! Types of values and of everything that a module can have.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ValType {
    I32,
    I64,
    F32,
    F64,
    V128,
    /// A function, or nothing.
    Func,
    /// Any value of a script, or nothing.
    Extern,
    /// An exception, or nothing.
    Exn,
}

impl ValType {
    pub fn is_ref(self) -> bool {
        matches!(self, ValType::Func | ValType::Extern | ValType::Exn)
    }

    pub fn name(self) -> &'static str {
        match self {
            ValType::I32 => "i32",
            ValType::I64 => "i64",
            ValType::F32 => "f32",
            ValType::F64 => "f64",
            ValType::V128 => "v128",
            ValType::Func => "funcref",
            ValType::Extern => "externref",
            ValType::Exn => "exnref",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct FuncType {
    pub params: Box<[ValType]>,
    pub results: Box<[ValType]>,
}

impl FuncType {
    /// The same number for the same type everywhere in the process, so that
    /// comparing two is quick.
    pub fn number(&self) -> u32 {
        static ALL: LazyLock<Mutex<HashMap<FuncType, u32>>> = LazyLock::new(Mutex::default);
        let mut all = ALL.lock().unwrap_or_else(PoisonError::into_inner);
        let next = all.len() as u32 + 1;
        *all.entry(self.clone()).or_insert(next)
    }
}

/// Sizes of tables and memories. Those with large addresses count in 64 bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub min: u64,
    pub max: Option<u64>,
    pub wide: bool,
}

impl Limits {
    /// Whether something with this size now may stand for one that needs `self`.
    pub fn takes(&self, now: u64, max: Option<u64>, wide: bool) -> bool {
        self.wide == wide && now >= self.min && self.max.is_none_or(|m| max.is_some_and(|x| x <= m))
    }

    pub fn index(&self) -> ValType {
        if self.wide { ValType::I64 } else { ValType::I32 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableType {
    pub of: ValType,
    pub limits: Limits,
    /// Elements that are something from the start, as `ref.func` or nothing.
    pub never_null: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlobalType {
    pub of: ValType,
    pub mutable: bool,
}

pub const PAGE: usize = 65536;
/// Pages of a memory with short addresses.
pub const MAX_PAGES: u64 = 65536;
/// What a script may really have, like in other browsers.
pub const MAX_TABLE: u64 = 10_000_000;
