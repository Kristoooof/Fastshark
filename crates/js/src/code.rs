//! Compiled code. It never changes and holds nothing that belongs to a page,
//! so tabs can share it.

use crate::ast::{FunctionKind, Name, Units};
pub use crate::source::Source;
use crate::value::{HashMap as Quick, Str, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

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

    /// `o → o bool`: whether a name inside of `with (o)` means a property.
    WithFind(u32),
    /// `o v →`: gives a property found by `WithFind` a value.
    SetWith(u32),
    /// `→ o`: an object for the variables that `eval` adds.
    NewScope,
    /// `o →`: adds a variable to it.
    AddVar(u32),
    /// `f this args… variables → v`
    DirectEval(u32),
    /// `delete name` for a global variable.
    DeleteGlobal(u32),
    /// `v →`: a function declared outside of functions; `true` in `eval`.
    GlobalFunction(u32, bool),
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
    /// `this home k → this base k`
    SuperBase,
    /// `this base k → v`
    GetSuper,
    /// `this base k v → v`
    SetSuper,
    /// `o → v`: a variable that an object of `with` has.
    GetWith(u32),
    /// `o k f → o k f`: `super` in the function starts from `o`.
    SetHome,
    /// Like `Yield`, with the object that another generator gave.
    YieldResult,
    /// Only goes on if `this` is an object that the function belongs to.
    Own,
    /// Asks the function for the prototype of its generator again.
    FindProto,
    /// Everything before it runs when the module is connected.
    ModuleReady,
    /// `o k → o key`: throws if the object is missing.
    BaseKey,
    /// `v list →`: remembers how to give `v` back, perhaps by waiting.
    Use(bool),
    /// `value kind list → value kind promise`, or jumps without the last one
    /// when everything in the list was given back.
    UseNext(u32),
    /// `value kind error → value kind`
    UseFailed,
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

    /// With room for so many properties.
    NewObject(u32),
    /// `… → array` of that many values
    NewArray(u32),
    /// `a v → a`
    Append,
    AppendHole,
    /// `a iterable → a`
    AppendAll,
    /// A list with everything that iterating over the top gives. Usually that
    /// is the list that is there.
    ToList,
    /// `v… → o`: an object with that many properties, whose names begin with
    /// this one.
    MakeObject(u16, u32),
    /// `list → v…`: the first elements of a list, the first one on top. Goes
    /// elsewhere if it is anything but an ordinary list.
    TakeItems(u16, u32),
    /// Turns the order of that many values around.
    Reverse(u32),
    /// Goes on only if nobody has changed how lists are looped over.
    UnlessPlain(u32),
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
    /// `this f → this undefined`: runs the field initializers of the class.
    InitFields,
    /// `→ undefined`: the same for the class of the running constructor.
    InitThis,
    Return,
    ReturnUndefined,
    Throw,
    /// A `ReferenceError` for something that is no place for a value.
    ThrowReference,
    /// A `TypeError` for assigning a constant.
    ThrowConst(u32),

    Closure(u32),
    /// `parent → constructor prototype`; the flag says if there is a parent.
    Class(u32, bool),
    /// `constructor prototype f → constructor prototype`
    SetFields,

    /// `iterable → iterator next`
    GetIterator,
    /// The same, but a plain list may stand for its iterator, with the number
    /// of the next element in place of `next`.
    Iterate,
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
    /// `iterator next → iterator next promise`, or jumps with `undefined` if
    /// there is nothing to call.
    AsyncIterClose(u32),
    /// `r → r`: what `return` of an iterator gave must be an object.
    CheckResult,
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
    /// `v options → promise of v`
    Import,
    ImportMeta,

    // The rest are common sequences in one step, made by `optimize`.
    GetLocals(u16, u16),
    /// `i++` and `i--` of a variable whose value nobody needs.
    StepUp(u32),
    StepDown(u32),
    /// Compares and jumps if that is not true.
    UnlessLt(u32),
    UnlessLe(u32),
    UnlessGt(u32),
    UnlessGe(u32),
    UnlessEq(u32),
    UnlessNe(u32),
    /// A property of a variable.
    GetLocalProp(u16, u16),
    GetThisProp(u32),
    /// `→ f undefined`: a function to call that belongs to nothing.
    GetUpFree(u32),
    /// Jumps if a variable is falsy.
    UnlessLocal(u16, u32),
    /// `v → v`: gives it to a variable as well.
    KeepLocal(u32),
    /// `v → v`: goes to where the entry in `choices` sends this value.
    Choose(u32),
    /// `→ n`: how many arguments there are, without the object for them.
    ArgsLength,
    /// `key → v`: one of them.
    ArgsItem,
}

impl Op {
    /// Where the instruction may jump to.
    pub fn target(&mut self) -> Option<&mut u32> {
        match self {
            Op::Jump(t)
            | Op::Loop(t)
            | Op::JumpIfFalse(t)
            | Op::JumpIfTrue(t)
            | Op::AndJump(t)
            | Op::OrJump(t)
            | Op::NullishJump(t)
            | Op::JumpIfNullish(t)
            | Op::JumpIfNoFunction(t)
            | Op::JumpIfDefined(t)
            | Op::UnlessPlain(t)
            | Op::TakeItems(_, t)
            | Op::IterNext(t)
            | Op::IterResult(t)
            | Op::ForInNext(t)
            | Op::AsyncIterClose(t)
            | Op::UseNext(t)
            | Op::Resume(t)
            | Op::DelegateResult(t)
            | Op::UnlessLt(t)
            | Op::UnlessLe(t)
            | Op::UnlessGt(t)
            | Op::UnlessGe(t)
            | Op::UnlessEq(t)
            | Op::UnlessNe(t)
            | Op::UnlessLocal(_, t) => Some(t),
            _ => None,
        }
    }
}

/// Joins common sequences of instructions and removes those without effect.
pub fn optimize(code: &mut Code) {
    let n = code.ops.len();
    let mut entered = vec![false; n + 1];
    code.ops.iter_mut().filter_map(Op::target).for_each(|t| entered[*t as usize] = true);
    code.exits.iter().flatten().for_each(|t| entered[*t as usize] = true);
    code.choices.iter_mut().flat_map(Choice::targets).for_each(|t| entered[*t as usize] = true);
    for h in &code.handlers {
        [h.start, h.end, h.target].iter().for_each(|t| entered[*t as usize] = true);
    }
    let mut out: Vec<Op> = Vec::with_capacity(n);
    let mut place = vec![0u32; n + 1];
    let small = |v: u32| u16::try_from(v).ok();
    let mut i = 0;
    while i < n {
        place[i] = out.len() as u32;
        let at = |k: usize| code.ops.get(i + k).copied().filter(|_| k == 0 || !entered[i + k]);
        let (op, used) = match (code.ops[i], at(1), at(2), at(3)) {
            (Op::Nop, ..) => {
                i += 1;
                continue;
            }
            // `void 0` and the like.
            (
                Op::Int(_) | Op::Const(_) | Op::Undefined | Op::Null | Op::True | Op::False | Op::GetLocal(_) | Op::Dup,
                Some(Op::Pop),
                ..,
            ) => {
                place[i + 1] = out.len() as u32;
                i += 2;
                continue;
            }
            (Op::GetUp(a), Some(Op::Undefined), ..) => (Op::GetUpFree(a), 2),
            (Op::GetLocal(a), Some(Op::JumpIfFalse(t)), ..) if small(a).is_some() => (Op::UnlessLocal(a as u16, t), 2),
            (Op::SetLocal(a), Some(Op::GetLocal(b)), next, _) if a == b && !matches!(next, Some(Op::GetProp(_))) => {
                (Op::KeepLocal(a), 2)
            }
            (Op::GetLocal(a), Some(Op::ToNumeric), Some(Op::Step(d)), Some(Op::SetLocal(b))) if a == b => {
                (if d > 0 { Op::StepUp(a) } else { Op::StepDown(a) }, 4)
            }
            (Op::Dup, Some(Op::SetLocal(a)), Some(Op::Pop), _) => (Op::SetLocal(a), 3),
            (Op::Dup, Some(Op::SetCell(a)), Some(Op::Pop), _) => (Op::SetCell(a), 3),
            (Op::Dup, Some(Op::SetUp(a)), Some(Op::Pop), _) => (Op::SetUp(a), 3),
            (Op::GetLocal(a), Some(Op::GetProp(p)), ..) if small(a).is_some() && small(p).is_some() => {
                (Op::GetLocalProp(a as u16, p as u16), 2)
            }
            (Op::Special(Special::This), Some(Op::GetProp(p)), ..) => (Op::GetThisProp(p), 2),
            (Op::GetLocal(a), Some(Op::GetLocal(b)), next, _)
                if small(a).is_some()
                    && small(b).is_some()
                    && !matches!(next, Some(Op::GetProp(_) | Op::ToNumeric)) =>
            {
                (Op::GetLocals(a as u16, b as u16), 2)
            }
            (Op::Lt, Some(Op::JumpIfFalse(t)), ..) => (Op::UnlessLt(t), 2),
            (Op::Le, Some(Op::JumpIfFalse(t)), ..) => (Op::UnlessLe(t), 2),
            (Op::Gt, Some(Op::JumpIfFalse(t)), ..) => (Op::UnlessGt(t), 2),
            (Op::Ge, Some(Op::JumpIfFalse(t)), ..) => (Op::UnlessGe(t), 2),
            (Op::StrictEq, Some(Op::JumpIfFalse(t)), ..) => (Op::UnlessEq(t), 2),
            (Op::StrictNe, Some(Op::JumpIfFalse(t)), ..) => (Op::UnlessNe(t), 2),
            (op, ..) => (op, 1),
        };
        (1..used).for_each(|k| place[i + k] = out.len() as u32);
        out.push(op);
        i += used;
    }
    place[n] = out.len() as u32;
    out.iter_mut().filter_map(Op::target).for_each(|t| *t = place[*t as usize]);
    code.exits.iter_mut().flatten().for_each(|t| *t = place[*t as usize]);
    code.choices.iter_mut().flat_map(Choice::targets).for_each(|t| *t = place[*t as usize]);
    for h in &mut code.handlers {
        (h.start, h.end, h.target) = (place[h.start as usize], place[h.end as usize], place[h.target as usize]);
    }
    code.positions.iter_mut().for_each(|p| p.0 = place[p.0 as usize]);
    code.positions.dedup_by(|b, a| {
        let same = a.0 == b.0;
        if same {
            a.1 = b.1;
        }
        same
    });
    out.shrink_to_fit();
    code.ops = out;
}

/// Where a `switch` goes for each value, if all of them are known in advance.
/// Comparing with one after the other takes long: some have hundreds.
#[derive(Debug, Default)]
pub struct Choice {
    /// Everything the instruction may jump to; the first is for other values.
    pub targets: Vec<u32>,
    /// Small whole numbers from this one on: the place in `targets`.
    first: i32,
    whole: Box<[u16]>,
    numbers: Quick<u64, u16>,
    /// By the hash of the text.
    texts: Quick<u32, (Name, u16)>,
}

impl Choice {
    /// `None` if comparing one after the other is better, or if there is
    /// something else than numbers and texts.
    pub fn new(cases: &[Const]) -> Option<Choice> {
        if cases.len() < 3 || cases.len() > 60_000 {
            return None;
        }
        let mut c = Choice { targets: vec![0; cases.len() + 1], ..Choice::default() };
        for (i, v) in cases.iter().enumerate() {
            let place = i as u16 + 1;
            match v {
                // Both zeros are the same. The first case wins.
                Const::Num(n) if !n.is_nan() => {
                    c.numbers.entry((n + 0.0).to_bits()).or_insert(place);
                }
                Const::Num(_) => {}
                Const::Str(s) => {
                    let known = c.texts.entry(Str::new(s).quick_hash()).or_insert_with(|| (s.clone(), place));
                    if known.0 != *s {
                        return None;
                    }
                }
                _ => return None,
            }
        }
        let small = |b: &u64| Some(f64::from_bits(*b)).filter(|n| n.fract() == 0.0 && n.abs() < 1e9).map(|n| n as i32);
        let all: Vec<i32> = c.numbers.keys().filter_map(small).collect();
        if let (Some(min), Some(max)) = (all.iter().min(), all.iter().max())
            && (max - min) as usize <= all.len() * 8 + 32
        {
            c.first = *min;
            c.whole = (*min..=*max).map(|n| *c.numbers.get(&f64::from(n).to_bits()).unwrap_or(&0)).collect();
        }
        Some(c)
    }

    /// Small whole numbers with their places, if there is nothing else.
    pub fn small(&self) -> Option<impl Iterator<Item = (i32, u16)>> {
        let known = self.whole.iter().filter(|p| **p > 0).count();
        let all = known > 0 && known == self.numbers.len() && self.texts.is_empty();
        all.then(|| (self.first..).zip(self.whole.iter().copied()).filter(|p| p.1 > 0))
    }

    fn targets(&mut self) -> impl Iterator<Item = &mut u32> {
        self.targets.iter_mut()
    }

    /// The place in `targets` for a value.
    #[inline]
    pub fn find(&self, v: &Value) -> u16 {
        match v {
            Value::Num(n) => {
                let whole = *n as i32;
                if f64::from(whole) == *n
                    && let Some(place) = self.whole.get(i64::from(whole).wrapping_sub(self.first.into()) as usize)
                {
                    return *place;
                }
                if self.numbers.is_empty() { 0 } else { self.numbers.get(&(n + 0.0).to_bits()).copied().unwrap_or(0) }
            }
            Value::Str(s) if !self.texts.is_empty() => {
                self.texts.get(&s.quick_hash()).filter(|t| s.is(&t.0)).map_or(0, |t| t.1)
            }
            _ => 0,
        }
    }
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

/// How a program declares a global name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalKind {
    Var,
    Function,
    /// A function in a block, which is left out if there is a problem.
    Hoisted,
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
    /// It has an `await` outside of functions.
    pub waits: bool,
}

/// A function, or a whole script.
#[derive(Debug)]
pub struct Code {
    pub name: Name,
    pub kind: FunctionKind,
    pub is_async: bool,
    pub is_generator: bool,
    pub strict: bool,
    pub params: u32,
    /// The `length` of the function.
    pub length: u32,
    pub captures: Vec<Capture>,
    pub capture_names: Vec<Name>,
    pub source: Arc<Source>,
    pub range: (u32, u32),
    /// Set for the variables that a direct `eval` can see.
    pub scope: Option<Box<EvalScope>>,
    /// Set if this only describes the function until its first call.
    pub lazy: Option<Box<Lazy>>,
    /// Missing in functions that only are described.
    pub body: Option<Box<Body>>,
}

/// What it takes to run a function. A page has tens of thousands of them, and
/// most are small, so what few need is elsewhere.
#[derive(Debug, Default)]
pub struct Body {
    pub ops: Vec<Op>,
    pub consts: Vec<Const>,
    /// Names of properties and globals, one entry per place that uses one.
    pub names: Vec<Name>,
    pub children: Vec<Arc<Code>>,
    /// The positions once the function is finished: the differences to the
    /// entry before, in as few bytes as they need.
    places: Box<[u8]>,
    /// Variables including parameters.
    pub locals: u32,
    /// Values on the stack above them at most.
    pub height: u32,
    /// Gets all further arguments as an array.
    pub rest: Option<u32>,
    /// Wants to see its arguments as an object.
    pub wants_arguments: bool,
    /// Something about the parameters is newer than `arguments`, which then
    /// is as in strict code.
    pub odd_params: bool,
    /// The constructor of a derived class that has none: it hands everything
    /// on to the parent.
    pub forwards: bool,
    more: Option<Box<More>>,
}

/// What most functions have nothing of.
#[derive(Debug, Default)]
pub struct More {
    pub handlers: Vec<Handler>,
    /// Targets of `EndFinally`.
    pub exits: Vec<Vec<u32>>,
    pub choices: Vec<Choice>,
    pub templates: Vec<Vec<(Option<Units>, Units)>>,
    pub regexes: Vec<(Name, Name)>,
    pub local_names: Vec<Name>,
    /// Parameters and `var` variables used by inner functions.
    pub boxed: Vec<u32>,
    pub specials: Vec<(Special, u32)>,
    /// Instruction and position in the source, ascending. Gone once the
    /// function is finished.
    pub positions: Vec<(u32, u32)>,
    /// Outside of functions: `var` and function names, and lexical names with
    /// whether they are constant.
    pub global_vars: Vec<(Name, GlobalKind)>,
    pub global_lexicals: Vec<(Name, bool)>,
    pub module: Option<Box<ModuleInfo>>,
    /// Parameters that `arguments` has in common with the variables.
    pub mapped: Vec<u32>,
}

impl std::ops::Deref for Body {
    type Target = More;
    fn deref(&self) -> &More {
        static EMPTY: OnceLock<More> = OnceLock::new();
        match &self.more {
            Some(m) => m,
            None => EMPTY.get_or_init(More::default),
        }
    }
}

impl std::ops::DerefMut for Body {
    fn deref_mut(&mut self) -> &mut More {
        self.more.get_or_insert_default()
    }
}

impl std::ops::Deref for Code {
    type Target = Body;
    fn deref(&self) -> &Body {
        static EMPTY: OnceLock<Body> = OnceLock::new();
        match &self.body {
            Some(b) => b,
            None => EMPTY.get_or_init(Body::default),
        }
    }
}

impl std::ops::DerefMut for Code {
    fn deref_mut(&mut self) -> &mut Body {
        self.body.get_or_insert_default()
    }
}

impl Body {
    /// Growing lists have room to spare, which nobody needs any more.
    fn shrink(&mut self) {
        fit(&mut self.ops);
        fit(&mut self.consts);
        fit(&mut self.names);
        fit(&mut self.children);
        let Some(mut m) = self.more.take() else { return };
        self.places = pack(&std::mem::take(&mut m.positions));
        let is_empty = m.handlers.is_empty()
            && m.exits.is_empty()
            && m.choices.is_empty()
            && m.templates.is_empty()
            && m.regexes.is_empty()
            && m.local_names.is_empty()
            && m.boxed.is_empty()
            && m.specials.is_empty()
            && m.global_vars.is_empty()
            && m.global_lexicals.is_empty()
            && m.module.is_none()
            && m.mapped.is_empty();
        if !is_empty {
            fit(&mut m.handlers);
            fit(&mut m.exits);
            fit(&mut m.choices);
            fit(&mut m.regexes);
            fit(&mut m.local_names);
            fit(&mut m.boxed);
            fit(&mut m.specials);
            fit(&mut m.mapped);
            self.more = Some(m);
        }
    }
}

/// Moves finished code to new places.
///
/// While a script is read, what stays and the syntax tree, which does not,
/// come to lie next to each other, and afterwards holes are everywhere: for a
/// large script they take as much memory as the code. On a thread that has done
/// nothing else before, everything lies side by side again.
#[derive(Default)]
struct Mover {
    /// The old one and the new one, by the address of the old one, which
    /// therefore has to stay until the end.
    names: HashMap<*const u8, (Name, Name)>,
}

impl Mover {
    fn name(&mut self, n: &mut Name) {
        *n = self.names.entry(n.as_ptr()).or_insert_with(|| (n.clone(), Name::from(&**n))).1.clone();
    }

    fn list<T>(v: &mut Vec<T>) {
        let mut new = Vec::with_capacity(v.len());
        new.append(v);
        *v = new;
    }

    fn names(&mut self, v: &mut Vec<Name>) {
        v.iter_mut().for_each(|n| self.name(n));
        Self::list(v);
    }

    fn code(&mut self, c: Arc<Code>) -> Arc<Code> {
        // Somebody uses it already.
        let mut c = match Arc::try_unwrap(c) {
            Ok(c) => c,
            Err(c) => return c,
        };
        self.name(&mut c.name);
        Self::list(&mut c.captures);
        self.names(&mut c.capture_names);
        if let Some(mut l) = c.lazy.take() {
            self.names(&mut l.skipped.free);
            l.skipped.inner = l.skipped.inner.map(|i| Arc::from(&*i));
            Self::list(&mut l.kinds);
            c.lazy = Some(Box::new(*l));
        }
        if let Some(mut b) = c.body.take() {
            Self::list(&mut b.ops);
            for k in &mut b.consts {
                match k {
                    Const::Str(n) | Const::BigInt(n) => self.name(n),
                    Const::Units(u) => *u = Units::from(&**u),
                    Const::Num(_) => {}
                }
            }
            Self::list(&mut b.consts);
            self.names(&mut b.names);
            let children = std::mem::take(&mut b.children);
            b.children = Vec::with_capacity(children.len());
            for child in children {
                let child = self.code(child);
                b.children.push(child);
            }
            b.places = Box::from(&*b.places);
            c.body = Some(Box::new(*b));
        }
        Arc::new(c)
    }
}

/// Without room for more. Allocators often leave a block as it is if it only
/// gets a bit smaller, so what is left moves to a new one.
fn fit<T>(v: &mut Vec<T>) {
    if v.capacity() > v.len() {
        let mut new = Vec::with_capacity(v.len());
        new.append(v);
        *v = new;
    }
}

fn pack(all: &[(u32, u32)]) -> Box<[u8]> {
    let mut out = Vec::with_capacity(all.len() * 3);
    let mut put = |mut v: u32| {
        while v >= 128 {
            out.push(v as u8 | 128);
            v >>= 7;
        }
        out.push(v as u8);
    };
    let mut last = (0u32, 0u32);
    for p in all {
        let d = p.1.wrapping_sub(last.1) as i32;
        put(p.0 - last.0);
        put(((d << 1) ^ (d >> 31)) as u32);
        last = *p;
    }
    out.as_slice().into()
}

/// The entries that `pack` made.
fn unpack(places: &[u8]) -> impl Iterator<Item = (u32, u32)> {
    let mut b = places.iter();
    let mut get = move || {
        let (mut v, mut shift) = (0u32, 0);
        loop {
            let n = *b.next()?;
            v |= u32::from(n & 127) << shift;
            shift += 7;
            if n & 128 == 0 {
                return Some(v);
            }
        }
    };
    let mut last = (0u32, 0u32);
    std::iter::from_fn(move || {
        let (pc, d) = (get()?, get()?);
        last = (last.0 + pc, last.1.wrapping_add(d >> 1 ^ (d & 1).wrapping_neg()));
        Some(last)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingKind {
    Var,
    Let,
    Const,
    /// The name of a function expression: assignments have no effect.
    Own,
}

/// The variables around a direct `eval`, all of which its closure takes along.
#[derive(Debug, Default)]
pub struct EvalScope {
    /// From the outside in.
    pub levels: Vec<Level>,
    pub around: crate::ast::Around,
    pub strict: bool,
    /// Among the parameters of a function that is not an arrow.
    pub in_params: bool,
}

#[derive(Debug, Default)]
pub struct Level {
    /// Name, number of the captured variable, kind, and whether it has a value
    /// for sure.
    pub names: Vec<(Name, u32, BindingKind, bool)>,
    /// The variable with the object of a `with`, or of the variables that
    /// `eval` has added.
    pub with: Option<Name>,
    /// `var` in the program goes here.
    pub is_function: bool,
    /// The parameter of a `catch`.
    pub is_catch: bool,
}

/// How to make the code of a function that nobody has called yet.
#[derive(Debug)]
pub struct Lazy {
    pub skipped: crate::ast::Skipped,
    /// Where the function starts; `range` may be that of its class.
    pub start: u32,
    /// Kinds of the captured variables, and whether they have a value for sure.
    pub kinds: Vec<(BindingKind, bool)>,
    /// The name is visible inside, as in an expression.
    pub own: bool,
    /// All tabs that share the script share this as well.
    pub full: OnceLock<Arc<Code>>,
    /// When it was called first, as a number that grows; 0 is never.
    pub used: AtomicU32,
}

/// Which kind of `prototype` a function has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FunctionShape {
    /// None: arrow functions, methods and `async` functions.
    Plain,
    Constructor,
    Generator,
    AsyncGenerator,
}

impl FunctionShape {
    pub fn of(c: &Code) -> FunctionShape {
        match (c.is_generator, c.is_async) {
            (true, false) => FunctionShape::Generator,
            (true, true) => FunctionShape::AsyncGenerator,
            (false, true) => FunctionShape::Plain,
            _ if c.kind == FunctionKind::Normal => FunctionShape::Constructor,
            _ => FunctionShape::Plain,
        }
    }
}

impl Code {
    pub(crate) fn finished(mut self) -> Code {
        if let Some(b) = &mut self.body {
            // Names of variables are only for saying that one has no value yet.
            let has = |f: fn(&Op) -> bool| b.ops.iter().any(f);
            let own = has(|o| {
                matches!(o, Op::GetLocalCheck(_) | Op::SetLocalCheck(_) | Op::GetCellCheck(_) | Op::SetCellCheck(_))
            });
            let outer = self.scope.is_some() || has(|o| matches!(o, Op::GetUpCheck(_) | Op::SetUpCheck(_)));
            if !own && b.more.is_some() {
                b.local_names = Vec::new();
            }
            if !outer {
                self.capture_names = Vec::new();
            }
            b.shrink();
        }
        self.captures.shrink_to_fit();
        self.capture_names.shrink_to_fit();
        self
    }

    /// The same code without holes in between, see [`Mover`]. To be called on a
    /// new thread, before the code is used.
    pub fn moved(self: Arc<Code>) -> Arc<Code> {
        Mover::default().code(self)
    }

    /// Position in the source of the instruction at `pc`.
    pub fn position(&self, pc: usize) -> u32 {
        unpack(&self.places).take_while(|p| p.0 as usize <= pc).last().map_or(self.range.0, |p| p.1)
    }

    /// The code that runs, made at the first call.
    pub fn full(self: &Arc<Code>) -> Arc<Code> {
        match &self.lazy {
            Some(l) => l.full.get_or_init(|| crate::compiler::compile_skipped(self, l)).clone(),
            None => self.clone(),
        }
    }

    /// Notes the first call.
    pub fn mark_used(&self) {
        static LAST: AtomicU32 = AtomicU32::new(0);
        if let Some(l) = self.lazy.as_ref().filter(|l| l.used.load(Ordering::Relaxed) == 0) {
            l.used.store(LAST.fetch_add(1, Ordering::Relaxed).saturating_add(1), Ordering::Relaxed);
        }
    }

    /// Where the functions start that were called, in the order of that.
    pub fn used(&self) -> Vec<u32> {
        let (mut open, mut out): (Vec<&Code>, _) = (vec![self], Vec::new());
        while let Some(c) = open.pop() {
            open.extend(c.children.iter().map(|c| &**c));
            if let Some(l) = &c.lazy {
                open.extend(l.full.get().map(|c| &**c));
                out.extend(Some(l.used.load(Ordering::Relaxed)).filter(|n| *n > 0).map(|n| (n, l.start)));
            }
        }
        out.sort_unstable();
        out.into_iter().map(|u| u.1).collect()
    }

    /// Makes the code of functions that start at these places ahead of their
    /// first call. For a thread that has nothing better to do.
    pub fn prepare(self: &Arc<Code>, starts: &[u32], go_on: impl Fn() -> bool) {
        let wanted: HashSet<u32> = starts.iter().copied().collect();
        let mut known: HashMap<u32, Vec<Arc<Code>>> = HashMap::new();
        let mut open = vec![self.clone()];
        for start in starts {
            while let Some(c) = open.pop() {
                open.extend(c.children.iter().cloned());
                if let Some(l) = c.lazy.as_ref().filter(|l| wanted.contains(&l.start)) {
                    known.entry(l.start).or_default().push(c.clone());
                }
            }
            for c in known.remove(start).into_iter().flatten() {
                if !go_on() {
                    return;
                }
                open.push(c.full());
            }
        }
    }

    /// Not the outermost part of a script.
    pub fn kind_is_function(&self) -> bool {
        self.global_vars.is_empty() && self.global_lexicals.is_empty() && self.module.is_none()
    }

    pub fn is_arrow(&self) -> bool {
        self.kind == FunctionKind::Arrow
    }

    pub fn memory(&self) -> usize {
        size_of::<Code>()
            + size_of_val(&*self.captures)
            + self.body.as_ref().map_or(0, |_| size_of::<Body>())
            + self.ops.len() * size_of::<Op>()
            + self.names.len() * 16
            + self.consts.len() * size_of::<Const>()
            + self.places.len()
            + self.children.iter().map(|c| c.memory()).sum::<usize>()
            + self.lazy.as_ref().and_then(|l| l.full.get()).map_or(0, |c| c.memory())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything is there again, and only once.
    #[test]
    fn moving() {
        let text = "let a = 1n, b = 'x'; class C { m(p) { return p.long_name + b } static long_name = /r/g }
            switch (b) { case 'x': case 'y': try { f`t${a}` } finally { g(long_name) } }
            (function () { var big = [1.5, '\\ud800', () => eval('big')]; return big })()";
        let source = Source::new("t", text);
        let parsed = crate::parser::parse(&source.text(), false).expect("script");
        let code = crate::compiler::compile(&parsed, source).expect("code");
        let before = format!("{code:?}");
        let moved = std::thread::spawn(move || code.moved()).join().expect("thread");
        assert_eq!(format!("{moved:?}"), before);
        // Somebody else has it: it stays.
        let other = moved.clone();
        assert!(Arc::ptr_eq(&other, &moved.moved()));
    }

    #[test]
    fn positions() {
        let all = [(0, 7), (1, 5), (1, 300_000), (90_000, 0), (90_001, u32::MAX), (90_300, 12)];
        let packed = pack(&all);
        assert_eq!(unpack(&packed).collect::<Vec<_>>(), all);
        assert!(packed.len() < 30 && unpack(&pack(&[])).next().is_none());
    }
}
