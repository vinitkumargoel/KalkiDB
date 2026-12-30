//! What the compiler makes: instructions for a stack machine, and what belongs to them.
use crate::scripts::parse::tree::{Bin, Name, Text};

/// One instruction. Comments show what it takes from the stack and what it leaves there.
#[derive(Debug, Clone, Copy)]
pub enum Op {
    Undef,
    /// The value the last iterator ended with.
    Ended,
    Null,
    Bool(bool),
    Num(u32),
    Int(i32),
    Str(u32),
    Regex(u32),
    Big(u32),
    Tpl(u32),
    This,
    Obj,
    Callee,
    NewTarget,
    Pop,
    Dup,
    Dup2,
    Swap,
    /// a b -> b
    Nip,
    /// a b -> b a b
    Ins2,
    /// a b c -> c a b c
    Ins3,
    Get(u32),
    /// Keeps the value on the stack, as every Set does.
    Set(u32),
    Put(u32),
    GetCk(u32),
    SetCk(u32),
    GetCell(u32),
    SetCell(u32),
    GetCellCk(u32),
    SetCellCk(u32),
    GetUp(u32),
    SetUp(u32),
    GetUpCk(u32),
    SetUpCk(u32),
    /// Not to be used before its declaration is reached.
    Hole(u32),
    /// Turns a slot into a cell holding its value.
    Box(u32),
    /// A cell for a variable not declared yet.
    BoxHole(u32),
    CopyCell(u32),
    GetGlobal(u32),
    SetGlobal(u32),
    TypeofGlobal(u32),
    ConstErr(u32),
    /// obj -> val
    GetProp(u32),
    /// obj -> val obj
    GetMethod(u32),
    /// obj -> obj val
    PeekProp(u32),
    /// obj val -> val
    SetProp(u32),
    /// obj key -> val
    GetElem,
    /// obj key -> val obj
    GetElemMethod,
    /// obj key val -> val
    SetElem,
    /// obj key -> bool
    DelElem,
    /// key -> val
    GetSuper,
    /// key val -> val
    SetSuper,
    NewObj,
    /// obj val -> obj
    InitProp(u32),
    /// obj key val -> obj; what kind of property, and whether for..in shows it
    InitElem(Def),
    /// obj val -> obj
    CopyProps,
    /// val key.. -> val obj: what is left of an object
    ObjRest(u32),
    NewArr,
    ArrPush,
    ArrHole,
    ArrSpread,
    Bin(Bin),
    Neg,
    Plus,
    Not,
    BitNot,
    Typeof,
    Inc,
    Dec,
    ToNumeric,
    ToStr,
    ToKey,
    Jmp(u32),
    JmpF(u32),
    JmpT(u32),
    /// Jumps and keeps the value, or drops it and goes on.
    JmpFKeep(u32),
    JmpTKeep(u32),
    JmpValKeep(u32),
    /// Jumps when the value is not undefined, or drops it and goes on.
    JmpDef(u32),
    /// The end of an optional chain when the value is missing.
    JmpNone(u32),
    /// The same with a function and its `this` on the stack.
    JmpNone2(u32),
    /// fn this args.. -> val
    Call(u32),
    CallArr,
    New(u32),
    NewSpread,
    SuperCall,
    Ret,
    RetUndef,
    Throw,
    /// Goes on throwing when a generator is being ended, which no catch may see.
    Catch,
    Gosub(u16, u32),
    RetSub(u32),
    GetIter(u32),
    IterNext(u16, u32),
    /// -> val, undefined at the end
    IterStep(u32),
    IterRest(u32),
    IterClose(u32),
    /// error -> (throws it)
    IterAbort(u32),
    ForIn(u32),
    Closure(u32),
    /// base -> class prototype
    Class(u32, bool),
    /// class prototype key fn -> class prototype
    Member(Def, bool),
    Field(bool),
    /// class prototype fn -> class prototype: runs a static block
    Static,
    /// val -> val: refuses null and undefined
    NeedObj,
    Yield,
    Await,
    GenStart,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Def {
    Value,
    Method,
    Get,
    Set,
}
#[derive(Debug, Default)]
pub struct Code {
    pub ops: Vec<Op>,
    /// Places in the source: from instruction, position. The same places MongoDB's messages give.
    pub pos: Vec<(u32, u32)>,
    /// What an instruction works on, in words for messages.
    pub desc: Vec<(u32, Box<str>)>,
    /// From, to, where to go on when something is thrown between.
    pub tries: Vec<(u32, u32, u32)>,
    pub name: Option<Name>,
    pub path: Box<str>,
    pub params: u32,
    /// Parameters before the first with a default, as Function.length counts.
    pub length: u32,
    pub locals: u32,
    pub rest: Option<u32>,
    pub args: Option<u32>,
    pub ups: Vec<(bool, u32)>,
    pub strict: bool,
    pub arrow: bool,
    pub gener: bool,
    pub is_async: bool,
    pub method: bool,
    /// 1 and 2: the constructor of a base or derived class; 3 and 4: the one such a class has when it writes none.
    pub ctor: u8,
    pub src: (u32, u32),
}
#[derive(Debug)]
pub enum Lit {
    Num(f64),
    Str(Text),
    Regex(Box<str>, Box<str>),
    Tpl(Vec<(Option<Text>, Text)>),
}
/// A compiled program. Its first function is the program itself.
#[derive(Debug)]
pub struct Module {
    pub src: Box<str>,
    pub names: Vec<Box<str>>,
    pub lits: Vec<Lit>,
    pub codes: Vec<Code>,
    /// Built in: not shown in stack traces.
    pub hidden: bool,
}
