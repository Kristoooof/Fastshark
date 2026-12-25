//! The syntax tree. It only lives between parsing and compiling.

use std::sync::Arc;

pub type Name = Arc<str>;
/// Strings are UTF-16 in JavaScript and may contain unpaired halves.
pub type Units = Arc<[u16]>;

#[derive(Clone, Debug, PartialEq)]
pub enum Key {
    Named(Name),
    /// A string that is not valid Unicode.
    Units(Units),
    Num(f64),
    Computed(Box<Expr>),
    Private(Name),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Prop {
    Init(Key, Expr),
    Shorthand(Name),
    /// `{a = 1}`, which only makes sense as a pattern.
    CoverInit(Name, Expr),
    Spread(Expr),
    Method(Key, Box<Function>),
    Getter(Key, Box<Function>),
    Setter(Key, Box<Function>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unary {
    Minus,
    Plus,
    Not,
    BitNot,
    Typeof,
    Void,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binary {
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Logical {
    And,
    Or,
    Nullish,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Plain,
    Binary(Binary),
    Logical(Logical),
}

/// The fixed parts of a template: value (absent for invalid escapes) and source.
pub type Quasi = (Option<Units>, Units);

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Undefined,
    Null,
    This,
    /// Only as the object of a member or the callee of a call.
    Super,
    NewTarget,
    ImportMeta,
    Bool(bool),
    Num(f64),
    Str(Units),
    BigInt(Name),
    Regex(Name, Name),
    Template(Vec<Quasi>, Vec<Expr>),
    Tagged(Box<Expr>, Vec<Quasi>, Vec<Expr>),
    Ident(Name, u32),
    /// Holes are `None`.
    Array(Vec<Option<Expr>>),
    Object(Vec<Prop>),
    Function(Box<Function>),
    Class(Box<Class>),
    Unary(Unary, Box<Expr>),
    Update {
        prefix: bool,
        delta: f64,
        target: Box<Pattern>,
        pos: u32,
    },
    Binary(Binary, Box<Expr>, Box<Expr>, u32),
    Logical(Logical, Box<Expr>, Box<Expr>),
    Assign(AssignOp, Box<Pattern>, Box<Expr>, u32),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
        optional: bool,
        pos: u32,
    },
    /// A call of `eval` by its name, which can see the variables around it.
    Eval(Box<DirectEval>),
    New(Box<Expr>, Vec<Expr>, u32),
    Member {
        object: Box<Expr>,
        key: Key,
        optional: bool,
        pos: u32,
    },
    /// Where a `?.` inside stops skipping.
    Chain(Box<Expr>),
    /// `#x in object`
    PrivateIn(Name, Box<Expr>),
    Sequence(Vec<Expr>),
    /// In arrays, calls and arrow parameters.
    Spread(Box<Expr>),
    Yield(Option<Box<Expr>>, bool),
    Await(Box<Expr>),
    /// With its options.
    Import(Box<Expr>, Option<Box<Expr>>),
    /// Something for which the parentheses may matter.
    Paren(Box<Expr>),
    /// `(a, b)` in front of `=>`; never leaves the parser.
    ArrowParams(Vec<Expr>),
}

/// What a program inside of `eval` may use besides variables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Around {
    pub new_target: bool,
    /// `super.x`
    pub super_member: bool,
    /// `super()`
    pub super_call: bool,
    /// In the value of a field, where `arguments` means nothing.
    pub field: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DirectEval {
    pub args: Vec<Expr>,
    pub around: Around,
    pub pos: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    pub target: Pattern,
    pub default: Option<Expr>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Pattern {
    Name(Name, u32),
    /// `a.b` or `a[b]`
    Member(Expr),
    Array(Vec<Option<Element>>, Option<Box<Pattern>>),
    Object(Vec<(Key, Element)>, Option<Box<Pattern>>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FunctionKind {
    Normal,
    Arrow,
    Method,
    Getter,
    Setter,
    Constructor,
    DerivedConstructor,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Function {
    pub name: Option<Name>,
    pub kind: FunctionKind,
    pub is_async: bool,
    pub is_generator: bool,
    pub strict: bool,
    pub params: Vec<Element>,
    pub rest: Option<Pattern>,
    pub body: Vec<Stmt>,
    /// Range in the source, for `toString`.
    pub source: (u32, u32),
    /// Whether the parameters and the body call `eval` directly.
    pub evals: (bool, bool),
    /// Set if the parameters and the body were left out.
    pub lazy: Option<Box<Skipped>>,
}

/// What is known about a function whose syntax tree is gone.
#[derive(Clone, Debug, PartialEq)]
pub struct Skipped {
    /// Names from the surroundings.
    pub free: Vec<Name>,
    pub params: u32,
    pub length: u32,
    pub module: bool,
    /// Functions inside of it are skipped as well from this length on.
    pub lazy_from: u32,
    /// Those functions, see `parser::pack`.
    pub inner: Option<std::sync::Arc<[u8]>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MemberKind {
    Method(Box<Function>),
    Getter(Box<Function>),
    Setter(Box<Function>),
    Field(Option<Expr>),
    /// `static { … }`
    Block(Vec<Stmt>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub is_static: bool,
    pub key: Key,
    pub kind: MemberKind,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Class {
    pub name: Option<Name>,
    pub parent: Option<Expr>,
    pub constructor: Option<Box<Function>>,
    pub members: Vec<Member>,
    pub source: (u32, u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarKind {
    Var,
    Let,
    Const,
    Using,
    AwaitUsing,
}

impl VarKind {
    /// Whether it only exists in its block.
    pub fn is_lexical(self) -> bool {
        self != VarKind::Var
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ForHead {
    Declare(VarKind, Pattern),
    Assign(Pattern),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Each {
    In,
    Of,
    AwaitOf,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Try {
    pub block: Vec<Stmt>,
    /// `catch` with its optional parameter.
    pub handler: Option<(Option<Pattern>, Vec<Stmt>)>,
    pub finalizer: Option<Vec<Stmt>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StmtKind {
    Empty,
    Expr(Expr),
    Var(VarKind, Vec<(Pattern, Option<Expr>)>),
    Function(Box<Function>),
    Class(Box<Class>),
    Return(Option<Expr>),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    For {
        init: Option<Box<Stmt>>,
        test: Option<Expr>,
        update: Option<Expr>,
        body: Box<Stmt>,
    },
    ForEach {
        kind: Each,
        head: ForHead,
        object: Expr,
        body: Box<Stmt>,
    },
    While(Expr, Box<Stmt>),
    DoWhile(Box<Stmt>, Expr),
    Break(Option<Name>),
    Continue(Option<Name>),
    Throw(Expr),
    Try(Box<Try>),
    /// The default case has no test.
    Switch(Expr, Vec<(Option<Expr>, Vec<Stmt>)>),
    Labeled(Name, Box<Stmt>),
    With(Expr, Box<Stmt>),
    Block(Vec<Stmt>),
    /// Imported name (`None` for everything) and local name.
    Import(Vec<(Option<Name>, Name)>, Name),
    /// Local and exported names, or names of another module.
    ExportNames(Vec<(Name, Name)>, Option<Name>),
    /// `export *`, optionally `as` something.
    ExportAll(Option<Name>, Name),
    ExportDefault(Expr),
    /// A declaration whose names are exported.
    ExportDeclaration(Box<Stmt>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stmt {
    pub pos: u32,
    pub kind: StmtKind,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    pub body: Vec<Stmt>,
    pub strict: bool,
    pub module: bool,
}
