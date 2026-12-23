//! Compiled code. It never changes and holds nothing that belongs to a page,
//! so tabs can share it.

use crate::ast::{FunctionKind, Name, Units};
use std::sync::Arc;

/// Values an instruction can use without naming a variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Special {
    This,
    /// The running function itself.
    Function,
    NewTarget,
    /// The object a method was defined in, for `super`.
    Home,
    Arguments,
}

pub const METHOD: u8 = 0;
pub const GETTER: u8 = 1;
pub const SETTER: u8 = 2;

/// Instructions of a stack machine. Comments show the stack before and
/// after, top on the right.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Nop,
    Const(u32),
    Int(i32),
    Undefined,
    Null,
    True,
    False,
    Special(Special),
    Pop,
    Dup,
    /// `a b → a b a b`
    Dup2,
    Swap,
    /// `a b → b`
    Nip,
    /// `a b c → c a b`
    Rot3,
    /// `a b c d → d a b c`
    Rot4,

    /// Sets up what inner functions use; see `Code::boxed` and `specials`.
    Prologue,
    GetLocal(u32),
    /// `v →`
    SetLocal(u32),
    /// Throws if the variable is not declared yet.
    GetLocalCheck(u32),
    SetLocalCheck(u32),
    /// The variable starts to exist, without a value.
    Declare(u32),
    /// The same for a variable inner functions use.
    DeclareCell(u32),
    /// Every round of a loop has its own variables.
    CopyCell(u32),
    GetCell(u32),
    SetCell(u32),
    GetCellCheck(u32),
    SetCellCheck(u32),
    /// Variables of outer functions.
    GetUp(u32),
    SetUp(u32),
    GetUpCheck(u32),
    SetUpCheck(u32),
    /// `this` of a derived constructor, set by `super()` only once.
    BindThisLocal(u32),
    BindThisCell(u32),
    BindThisUp(u32),

    GetGlobal(u32),
    /// `typeof` does not mind missing variables.
    GetGlobalOrUndefined(u32),
    SetGlobal(u32),
    /// First value of a `let`, `const` or `class` outside of functions.
    InitGlobal(u32),

    /// `o → v`
    GetProp(u32),
    /// `o → f o`
    GetMethod(u32),
    /// `o v → v`
    SetProp(u32),
    /// `o k → v`
    GetIndex,
    /// `o k → f o`
    GetIndexMethod,
    /// `o k v → v`
    SetIndex,
    /// `o k → bool`
    Delete,
    /// `this home k → v`
    GetSuper,
    /// `this home k v → v`
    SetSuper,
    /// `o #k → v`
    GetPrivate,
    /// `o #k v → v`
    SetPrivate,
    /// `o #k v → o`
    AddPrivate,
    /// `o #k f → o`: the kind is a method, getter or setter.
    AddPrivateMethod(u8),
    /// `o #k → bool`
    HasPrivate,
    /// `→ #k`
    NewPrivate(u32),

    NewObject,
    /// `… → array` of that many values
    NewArray(u32),
    /// `a v → a`
    Append,
    AppendHole,
    /// `a iterable → a`
    AppendAll,
    /// `o v → o`
    DefineProp(u32),
    /// `o k v → o`
    DefineIndex,
    /// `o k f → o`: kind, and whether it is listed by `for … in`.
    DefineMethod(u8, bool),
    /// `o v → o`
    SetProto,
    /// `o source → o`
    CopyProps,
    /// `array → rest`: the array holds names to leave out, then the source.
    CopyRest,
    /// `k f → k f`: names an anonymous function.
    NameFunction(u8),
    /// `v → v`: throws for `null` and `undefined`.
    RequireObject,
    Template(u32),
    Regex(u32),
    /// `strings and values → string`
    Concat(u32),

    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Exp,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    UShr,
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    Instanceof,
    Neg,
    ToNumeric,
    /// Unary plus.
    ToNumber,
    ToKey,
    Not,
    BitNot,
    Typeof,
    /// Adds 1 or -1 to a number that `ToNumeric` made.
    Step(i8),

    Jump(u32),
    /// Backwards; also the place where long loops can be stopped.
    Loop(u32),
    JumpIfFalse(u32),
    JumpIfTrue(u32),
    /// Keeps the value when jumping, drops it otherwise.
    AndJump(u32),
    OrJump(u32),
    NullishJump(u32),
    /// `v → ` when jumping, `v → v` otherwise.
    JumpIfNullish(u32),
    /// `f this → ` when `f` is missing.
    JumpIfNoFunction(u32),
    /// `v → v` when jumping, `v →` otherwise.
    JumpIfDefined(u32),

    /// `f this args… → v`
    Call(u32),
    /// `f this array → v`
    CallSpread,
    /// `f args… → v`
    New(u32),
    /// `f array → v`
    NewSpread,
    /// `f new.target args… → this`
    SuperCall(u32),
    SuperCallSpread,
    /// `this f → this`: runs the field initializers of the class.
    InitFields,
    Return,
    ReturnUndefined,
    Throw,
    /// A `TypeError` for assigning a constant.
    ThrowConst(u32),

    Closure(u32),
    /// `parent → constructor prototype`; the flag says if there is a parent.
    Class(u32, bool),
    /// `constructor prototype f → constructor prototype`
    SetFields,

    /// `iterable → iterator next`
    GetIterator,
    GetAsyncIterator,
    /// `iterator next → iterator next v`, or jumps when done.
    IterNext(u32),
    /// The same, but gives `undefined` when done and remembers it.
    IterStep,
    /// `iterator next → iterator next array`
    IterRest,
    /// `iterator next →`
    IterClose,
    /// `iterator next v → v`
    IterCloseUnder,
    /// `iterator next error → error`: errors while closing are ignored.
    IterCloseQuiet,
    /// `iterator next → iterator next result`
    IterCall,
    /// `iterator next result → iterator next v`, or jumps when done.
    IterResult(u32),
    /// `iterator next → iterator next promise-or-undefined`
    AsyncIterClose,
    /// `o → names`
    ForInStart,
    /// `names → names name`, or jumps when done.
    ForInNext(u32),

    /// `v k →`: ends a `finally`; `k` says how it was entered.
    EndFinally(u32),

    /// A generator stops here once its parameters are ready.
    InitialYield,
    /// `v → v mode`
    Yield,
    /// `v mode → v`: jumps for `next`, throws for `throw`, goes on for `return`.
    Resume(u32),
    /// `v → v`
    Await,
    /// `iterator next v mode → iterator next result mode`
    DelegateCall,
    /// `iterator next result mode → iterator next v`: jumps when the inner
    /// generator goes on. When it ended by `return`, `true` follows the value.
    DelegateResult(u32),
    /// `v → promise of v`
    Import,
    ImportMeta,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Const {
    Num(f64),
    Str(Name),
    Units(Units),
    BigInt(Name),
}

/// Where a closure finds a variable of an outer function when it is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capture {
    Local(u32),
    Up(u32),
}

/// Errors between `start` and `end` continue at `target`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handler {
    pub start: u32,
    pub end: u32,
    pub target: u32,
    /// Number of values on the stack above the variables.
    pub depth: u32,
}

#[derive(Debug, Default)]
pub struct Source {
    pub name: String,
    pub text: Arc<str>,
}

impl Source {
    /// Line and column, from 1.
    pub fn place(&self, pos: u32) -> (usize, usize) {
        let before = self.text.get(..pos as usize).unwrap_or_default();
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().unwrap_or_default().chars().count() + 1;
        (line, column)
    }
}

/// Imports and exports of a module.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModuleInfo {
    /// Other modules, in order.
    pub requests: Vec<Name>,
    /// Module, name in it (`None` for all of it) and the local variable.
    pub imports: Vec<(Name, Option<Name>, u32)>,
    /// Exported name and local variable.
    pub exports: Vec<(Name, u32)>,
    /// Exported name, module, name in it (`None` for all of it).
    pub indirect: Vec<(Name, Name, Option<Name>)>,
    pub stars: Vec<Name>,
    /// Variables without a value until their declaration has run.
    pub lexicals: Vec<u32>,
}

#[derive(Debug)]
pub struct Code {
    pub name: Name,
    pub kind: FunctionKind,
    pub is_async: bool,
    pub is_generator: bool,
    pub strict: bool,
    pub ops: Vec<Op>,
    pub consts: Vec<Const>,
    /// Names of properties and globals, one entry per place that uses one.
    pub names: Vec<Name>,
    pub children: Vec<Arc<Code>>,
    pub handlers: Vec<Handler>,
    /// Targets of `EndFinally`.
    pub exits: Vec<Vec<u32>>,
    pub templates: Vec<Vec<(Option<Units>, Units)>>,
    pub regexes: Vec<(Name, Name)>,
    /// Variables including parameters.
    pub locals: u32,
    pub params: u32,
    /// The `length` of the function.
    pub length: u32,
    /// Gets all further arguments as an array.
    pub rest: Option<u32>,
    pub captures: Vec<Capture>,
    pub capture_names: Vec<Name>,
    pub local_names: Vec<Name>,
    /// Parameters and `var` variables used by inner functions.
    pub boxed: Vec<u32>,
    pub specials: Vec<(Special, u32)>,
    /// Instruction and position in the source, ascending.
    pub positions: Vec<(u32, u32)>,
    pub source: Arc<Source>,
    pub range: (u32, u32),
    /// Outside of functions: `var` and function names, and lexical names with
    /// whether they are constant.
    pub global_vars: Vec<Name>,
    pub global_lexicals: Vec<(Name, bool)>,
    pub module: Option<Box<ModuleInfo>>,
}

impl Code {
    /// Position in the source of the instruction at `pc`.
    pub fn position(&self, pc: usize) -> u32 {
        let i = self.positions.partition_point(|p| p.0 as usize <= pc);
        i.checked_sub(1).map_or(self.range.0, |i| self.positions[i].1)
    }

    pub fn is_arrow(&self) -> bool {
        self.kind == FunctionKind::Arrow
    }

    pub fn memory(&self) -> usize {
        size_of::<Code>()
            + self.ops.len() * size_of::<Op>()
            + self.names.len() * 16
            + self.consts.len() * size_of::<Const>()
            + self.positions.len() * 8
            + self.children.iter().map(|c| c.memory()).sum::<usize>()
    }
}
