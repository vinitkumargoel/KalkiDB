//! What the parser of scripts makes: a tree.
use std::collections::HashSet;
use std::rc::Rc;

/// Text as JavaScript sees it: UTF-16. Text of plain ASCII is kept as bytes, and only that.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Text {
    A(Box<[u8]>),
    W(Box<[u16]>),
}
impl Text {
    pub fn new(s: &str) -> Text {
        if s.is_ascii() { Text::A(s.as_bytes().into()) } else { Text::W(s.encode_utf16().collect()) }
    }
    pub fn wide(u: Vec<u16>) -> Text {
        if u.iter().all(|&c| c < 128) { Text::A(u.iter().map(|&c| c as u8).collect()) } else { Text::W(u.into()) }
    }
    pub fn len(&self) -> usize {
        match self {
            Text::A(b) => b.len(),
            Text::W(b) => b.len(),
        }
    }
    pub fn bytes(&self) -> usize {
        match self {
            Text::A(b) => b.len(),
            Text::W(b) => b.len() * 2,
        }
    }
    pub fn at(&self, i: usize) -> u16 {
        match self {
            Text::A(b) => b[i] as u16,
            Text::W(b) => b[i],
        }
    }
    pub fn string(&self) -> String {
        match self {
            Text::A(b) => String::from_utf8_lossy(b).into_owned(),
            Text::W(b) => String::from_utf16_lossy(b),
        }
    }
    /// An array index written the usual way.
    pub fn index(&self) -> Option<u32> {
        let Text::A(b) = self else { return None };
        if b.is_empty() || b.len() > 9 || b.len() > 1 && b[0] == b'0' {
            return None;
        }
        b.iter().try_fold(0u32, |n, c| c.is_ascii_digit().then(|| n * 10 + (c - b'0') as u32))
    }
}

pub type Name = u32;
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Bin {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Exp,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    Ushr,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    Seq,
    Sne,
    In,
    Inst,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Logic {
    And,
    Or,
    Nullish,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Un {
    Neg,
    Plus,
    Not,
    BitNot,
    Typeof,
    Void,
    Delete,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Set {
    Plain,
    Bin(Bin),
    Logic(Logic),
}
#[derive(Debug)]
pub struct Node {
    pub pos: u32,
    pub e: Expr,
}
#[derive(Debug)]
pub enum Expr {
    Num(f64),
    Big(Box<str>),
    Str(Text),
    /// Pieces of text (as meant, as written) and the values between them.
    Tpl(Vec<(Option<Text>, Text)>, Vec<Node>),
    Tagged(Box<Node>, Vec<(Option<Text>, Text)>, Vec<Node>),
    Regex(Box<str>, Box<str>),
    Name(Name),
    This,
    Super,
    NewTarget,
    Null,
    Bool(bool),
    Arr(Vec<Option<Node>>),
    Obj(Vec<PropDef>),
    Func(Rc<Fun>),
    Class(Box<Class>),
    Un(Un, Box<Node>),
    /// ++ and --: adds one, comes before.
    Step(bool, bool, Box<Node>),
    Bin(Bin, Box<Node>, Box<Node>),
    Logic(Logic, Box<Node>, Box<Node>),
    Set(Set, Box<Node>, Box<Node>),
    SetPat(Box<Pat>, Box<Node>),
    Cond(Box<[Node; 3]>),
    Call(Box<Node>, Vec<Node>, bool, u32),
    New(Box<Node>, Vec<Node>),
    Dot(Box<Node>, Name, bool, u32),
    Index(Box<Node>, Box<Node>, bool),
    /// Where a chain with ?. in it ends.
    Chain(Box<Node>),
    Spread(Box<Node>),
    Seq(Vec<Node>),
    Yield(Option<Box<Node>>, bool),
    Await(Box<Node>),
    Paren(Box<Node>),
}
#[derive(Debug)]
pub enum PKey {
    Name(Name),
    Expr(Box<Node>),
    Private(Name),
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PKind {
    Value,
    Get,
    Set,
    Spread,
    /// `a = 1` in what has to turn out to be a pattern.
    Cover,
    Method,
    Field,
    Static,
}
#[derive(Debug)]
pub struct PropDef {
    pub pos: u32,
    pub key: PKey,
    pub kind: PKind,
    pub is_static: bool,
    pub val: Option<Node>,
}
#[derive(Debug)]
pub struct Class {
    pub name: Option<Name>,
    pub base: Option<Node>,
    pub ctor: Option<Rc<Fun>>,
    pub items: Vec<PropDef>,
    pub src: (u32, u32),
}
#[derive(Debug)]
pub enum Pat {
    /// A variable, or in an assignment anything that can be assigned to.
    To(Node),
    Arr(Vec<Option<(Pat, Option<Node>)>>, Option<Box<Pat>>),
    Obj(Vec<(PKey, Pat, Option<Node>)>, Option<Box<Pat>>),
}
#[derive(Debug, Default)]
pub struct Fun {
    pub name: Option<Name>,
    pub params: Vec<(Pat, Option<Node>)>,
    pub rest: Option<Pat>,
    pub body: Vec<Stmt>,
    pub arrow: bool,
    pub is_async: bool,
    pub gener: bool,
    pub method: bool,
    /// A statement, not a value: its name belongs to the block around it.
    pub decl: bool,
    /// 0: not a constructor, 1: of a base class, 2: of a derived one
    pub ctor: u8,
    pub strict: bool,
    pub src: (u32, u32),
    pub vars: Vec<Name>,
    pub refs: HashSet<Name>,
    /// Names used by functions inside.
    pub inner: HashSet<Name>,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Decl {
    Var,
    Let,
    Const,
}
#[derive(Debug)]
pub struct Stmt {
    pub pos: u32,
    pub s: StmtKind,
}
#[derive(Debug)]
pub enum StmtKind {
    Expr(Node),
    Var(Decl, Vec<(Pat, Option<Node>)>),
    Func(Rc<Fun>),
    Class(Class),
    Return(Option<Node>),
    If(Node, Box<Stmt>, Option<Box<Stmt>>),
    For(Option<Box<Stmt>>, Option<Node>, Option<Node>, Box<Stmt>),
    /// Target (declared or not), what is walked, body, and whether values (of) or names (in) are wanted.
    Each(Option<Decl>, Pat, Node, Box<Stmt>, bool),
    While(Node, Box<Stmt>),
    Do(Box<Stmt>, Node),
    Break(Option<Name>),
    Continue(Option<Name>),
    Throw(Node),
    Try(Vec<Stmt>, Option<(Option<Pat>, Vec<Stmt>)>, Option<Vec<Stmt>>),
    Switch(Node, Vec<(Option<Node>, Vec<Stmt>)>),
    Label(Name, Box<Stmt>),
    Block(Vec<Stmt>),
    Empty,
}
