//! Names and objects every page starts with.

use crate::value::Key;

macro_rules! names {
    ($($id:ident $text:literal)+ ; $($sym:ident $name:literal)+) => {
        /// Keys the engine itself uses.
        pub mod k {
            use super::Key;
            #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
            #[repr(u32)]
            enum Id { $($id,)+ $($sym),+ }
            $(pub const $id: Key = Key::atom(Id::$id as u32);)+
            $(pub const $sym: Key = Key::atom(Id::$sym as u32);)+
        }
        pub const NAMES: &[&str] = &[$($text),+];
        pub const SYMBOLS: &[&str] = &[$($name),+];
    };
}

names! {
    LENGTH "length" NAME "name" PROTOTYPE "prototype" CONSTRUCTOR "constructor" MESSAGE "message" STACK "stack"
    CAUSE "cause" ERRORS "errors" VALUE "value" DONE "done" NEXT "next" RETURN "return" THROW "throw" THEN "then"
    GET "get" SET "set" WRITABLE "writable" ENUMERABLE "enumerable" CONFIGURABLE "configurable" CALLEE "callee"
    TO_STRING "toString" VALUE_OF "valueOf" TO_JSON "toJSON" INDEX "index" INPUT "input" GROUPS "groups"
    INDICES "indices" LAST_INDEX "lastIndex" RAW "raw" DEFAULT "default" PROTO "__proto__" RESOLVE "resolve"
    HAS "has" DELETE_PROPERTY "deleteProperty" OWN_KEYS "ownKeys" APPLY "apply" CONSTRUCT "construct"
    GET_PROTOTYPE_OF "getPrototypeOf" SET_PROTOTYPE_OF "setPrototypeOf" IS_EXTENSIBLE "isExtensible"
    PREVENT_EXTENSIONS "preventExtensions" GET_OWN_PROPERTY_DESCRIPTOR "getOwnPropertyDescriptor"
    DEFINE_PROPERTY "defineProperty" EXEC "exec" FLAGS "flags" SOURCE "source" GLOBAL "global" UNICODE "unicode"
    PROMISE "promise" REJECT "reject" STATUS "status" REASON "reason" JOIN "join" ADD "add" SIZE "size" KEYS "keys"
    URL "url" ARGUMENTS "arguments" CALLER "caller" ERROR "error" SUPPRESSED "suppressed" SPARSE "\0length"
    ;
    ITERATOR "Symbol.iterator" ASYNC_ITERATOR "Symbol.asyncIterator" HAS_INSTANCE "Symbol.hasInstance"
    TO_PRIMITIVE "Symbol.toPrimitive" TO_STRING_TAG "Symbol.toStringTag" SPECIES "Symbol.species"
    IS_CONCAT_SPREADABLE "Symbol.isConcatSpreadable" UNSCOPABLES "Symbol.unscopables" MATCH "Symbol.match"
    MATCH_ALL "Symbol.matchAll" REPLACE "Symbol.replace" SEARCH "Symbol.search" SPLIT "Symbol.split"
    DISPOSE "Symbol.dispose" ASYNC_DISPOSE "Symbol.asyncDispose"
}

/// Prototypes of built-in objects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    Object,
    Function,
    Array,
    String,
    Number,
    Boolean,
    Symbol,
    BigInt,
    Error,
    TypeError,
    RangeError,
    SyntaxError,
    ReferenceError,
    EvalError,
    UriError,
    AggregateError,
    SuppressedError,
    DisposableStack,
    AsyncDisposableStack,
    Date,
    Duration,
    Instant,
    PlainDate,
    PlainTime,
    PlainDateTime,
    PlainYearMonth,
    PlainMonthDay,
    ZonedDateTime,
    RegExp,
    Map,
    Set,
    WeakMap,
    WeakSet,
    WeakRef,
    FinalizationRegistry,
    Promise,
    Iterator,
    AsyncIterator,
    ArrayIterator,
    MapIterator,
    SetIterator,
    StringIterator,
    RegExpStringIterator,
    IteratorHelper,
    WrappedIterator,
    Generator,
    AsyncGenerator,
    GeneratorFunction,
    AsyncGeneratorFunction,
    AsyncFunction,
    ArrayBuffer,
    SharedArrayBuffer,
    DataView,
    TypedArray,
    I8,
    U8,
    U8Clamped,
    I16,
    U16,
    I32,
    U32,
    F16,
    F32,
    F64,
    I64,
    U64,
    WasmModule,
    WasmInstance,
    WasmMemory,
    WasmTable,
    WasmGlobal,
    WasmTag,
    WasmException,
    WasmCompileError,
    WasmLinkError,
    WasmRuntimeError,
    Count,
}
