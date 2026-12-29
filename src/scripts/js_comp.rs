//! Syntax trees to instructions for a stack machine. Variables get numbered places here: a slot of the function's own,
//! or, when an inner function uses them, a cell both hold.
use crate::scripts::js_parse::*;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[path = "js_expr.rs"]
mod expr;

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

#[derive(Clone)]
struct Var {
    name: Name,
    slot: u32,
    boxed: bool,
    is_const: bool,
    /// Its declaration has been passed, so no use needs a check.
    ready: bool,
    lexical: bool,
}
enum Ctl {
    /// Names, jumps out, jumps to the next round, and whether it is a loop.
    Loop(Vec<Name>, Vec<usize>, Vec<usize>, bool),
    Iter(u32),
    Finally(u32, Vec<usize>),
}
struct State<'f> {
    code: Code,
    scopes: Vec<Vec<Var>>,
    ups: HashMap<Name, (u32, bool, bool)>,
    inner: Option<&'f HashSet<Name>>,
    ctl: Vec<Ctl>,
    chains: Vec<Vec<usize>>,
    at: u32,
    /// Where the running statement starts, if it is an expression.
    starts: u32,
    labels: Vec<Name>,
}
struct Comp<'f> {
    src: &'f str,
    fns: Vec<State<'f>>,
    codes: Vec<Code>,
    lits: Vec<Lit>,
    names: Vec<Box<str>>,
    find: HashMap<Box<str>, Name>,
    /// Where a program keeps the value of its last statement.
    last: Option<u32>,
}
type R<X> = Result<X, Bad>;

/// Compiles one function expression, or another expression, that is all of src.
pub fn compile(src: &str, hidden: bool) -> R<(Module, bool)> {
    let mut p = Parser::of(src, hidden)?;
    let (e, f) = p.whole()?;
    let (names, find) = (std::mem::take(&mut p.names), std::mem::take(&mut p.find));
    let is_fn = matches!(&e.e, E::Func(_)) || matches!(&e.e, E::Paren(x) if matches!(x.e, E::Func(_)));
    let mut c = Comp { src, fns: vec![], codes: vec![Code::default()], lits: vec![], names, find, last: None };
    c.open(Code::default(), Some(&f.inner));
    c.expr(&e)?;
    c.emit(Op::Ret);
    let s = c.fns.pop().unwrap();
    c.codes[0] = s.code;
    Ok((Module { src: src.into(), names: c.names, lits: c.lits, codes: c.codes, hidden }, is_fn))
}
/// Compiles a program whose declarations are global variables, and gives their names. What it returns is the value of the last
/// statement that has one.
pub fn compile_program(src: &str, hidden: bool) -> R<(Module, Vec<Box<str>>)> {
    let mut p = Parser::of(src, hidden)?;
    p.shell = true;
    let f = p.program()?;
    let (names, find) = (std::mem::take(&mut p.names), std::mem::take(&mut p.find));
    let mut told = f.vars.clone();
    for s in &f.body {
        match &s.s {
            S::Var(_, v) => v.iter().for_each(|x| bound(&x.0, &mut told)),
            S::Func(f) => told.extend(f.name),
            S::Class(c) => told.extend(c.name),
            _ => {}
        }
    }
    let mut c = Comp { src, fns: vec![], codes: vec![Code::default()], lits: vec![], names, find, last: None };
    c.open(Code { strict: f.strict, ..Default::default() }, Some(&f.inner));
    let last = c.slot()?;
    c.last = Some(last);
    c.hoist_global(&f.body)?;
    for s in &f.body {
        c.stmt(s)?;
    }
    c.emit(Op::Get(last));
    c.emit(Op::Ret);
    let s = c.fns.pop().unwrap();
    c.codes[0] = s.code;
    let told = told.into_iter().map(|n| c.names[n as usize].clone()).collect();
    Ok((Module { src: src.into(), names: c.names, lits: c.lits, codes: c.codes, hidden }, told))
}
/// The most a message spells out of one expression. A function or a string is as long as the script makes it, and nested
/// calls would keep a copy of it for every level.
const SPELLED: usize = 1000;

/// Adds as much of `s` as still fits.
fn clip(o: &mut String, s: &str) {
    o.push_str(&s[..s.floor_char_boundary(SPELLED.saturating_sub(o.len()))]);
}

fn id_like(s: &str) -> bool {
    !s.is_empty() && !s.as_bytes()[0].is_ascii_digit() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
}

impl<'f> Comp<'f> {
    fn f(&mut self) -> &mut State<'f> {
        self.fns.last_mut().unwrap()
    }
    fn open(&mut self, code: Code, inner: Option<&'f HashSet<Name>>) {
        self.fns.push(State { code, scopes: vec![vec![]], ups: HashMap::new(), inner, ctl: vec![], chains: vec![], at: 0, starts: u32::MAX, labels: vec![] });
    }
    fn emit(&mut self, o: Op) -> usize {
        let f = self.f();
        let n = f.code.ops.len();
        if f.code.pos.last().is_none_or(|p| p.1 != f.at) {
            f.code.pos.push((n as u32, f.at));
        }
        f.code.ops.push(o);
        n
    }
    fn here(&mut self) -> u32 {
        self.f().code.ops.len() as u32
    }
    fn mark(&mut self, pos: u32) {
        self.f().at = pos;
    }
    /// Says what the next instruction works on.
    fn describe(&mut self, n: &Node) {
        let mut s = String::new();
        self.desc(n, &mut s, 0);
        let at = self.here();
        self.f().code.desc.push((at, s.into()));
    }
    /// An expression as SpiderMonkey spells it in messages.
    fn desc(&self, n: &Node, o: &mut String, depth: u32) {
        let other = "(intermediate value)";
        if depth > 8 || o.len() > 200 {
            return o.push_str(other);
        }
        match &n.e {
            E::Name(x) => clip(
                o,
                match &*self.names[*x as usize] {
                    "NaN" | "Infinity" => other,
                    n => n,
                },
            ),
            E::This => o.push_str("this"),
            E::Super => o.push_str("super"),
            E::Null => o.push_str("null"),
            E::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
            E::Num(d) => o.push_str(&if d.fract() == 0.0 { crate::scripts::js_num::show(*d) } else { other.into() }),
            E::Un(Un::Neg, x) if matches!(x.e, E::Num(d) if d.fract() == 0.0) => {
                o.push('-');
                self.desc(x, o, depth + 1);
            }
            E::Big(_) => o.push_str("[bigint]"),
            E::Regex(s, f) => clip(o, &format!("/{s}/{f}")),
            E::Str(t) => {
                o.push('"');
                for c in t.string().encode_utf16() {
                    if o.len() >= SPELLED {
                        break;
                    }
                    match c {
                        32..127 => o.push(c as u8 as char),
                        _ => o.push_str(&format!("\\u{c:04X}")),
                    }
                }
                o.push('"');
            }
            E::Paren(x) | E::Chain(x) => self.desc(x, o, depth),
            E::Seq(v) => self.desc(&v[v.len() - 1], o, depth),
            E::Arr(v) => o.push_str(if v.is_empty() { "[]" } else { "[...]" }),
            E::Func(f) if depth == 0 => clip(o, self.src.get(f.src.0 as usize..f.src.1 as usize).unwrap_or(other)),
            E::Obj(v) if v.is_empty() && depth == 0 => o.push_str("({})"),
            E::Dot(x, k, ..) => {
                self.desc(x, o, depth + 1);
                o.push('.');
                clip(o, &self.names[*k as usize]);
            }
            E::Index(x, k, _) => {
                self.desc(x, o, depth + 1);
                match &k.e {
                    E::Str(t) if id_like(&t.string()) => clip(o, &format!(".{}", t.string())),
                    E::Str(t) => clip(o, &format!("['{}']", t.string())),
                    _ => {
                        o.push('[');
                        self.desc(k, o, depth + 1);
                        o.push(']');
                    }
                }
            }
            E::Call(x, a, ..) => {
                self.desc(x, o, depth + 1);
                o.push_str(if a.is_empty() { "()" } else { "(...)" });
            }
            E::New(x, a) => {
                o.push_str("(new ");
                self.desc(x, o, depth + 1);
                o.push_str(if a.is_empty() { "())" } else { "(...))" });
            }
            E::Un(k, x) => {
                let w = match k {
                    Un::Neg => "-",
                    Un::Plus => "+",
                    Un::Not => "!",
                    Un::BitNot => "~",
                    Un::Typeof => "typeof ",
                    Un::Void => "void ",
                    Un::Delete => return o.push_str(other),
                };
                o.push('(');
                o.push_str(w);
                self.desc(x, o, depth + 1);
                o.push(')');
            }
            E::Bin(k, a, b) => {
                let w = match k {
                    Bin::Add => "+",
                    Bin::Sub => "-",
                    Bin::Mul => "*",
                    Bin::Div => "/",
                    Bin::Mod => "%",
                    Bin::Exp => "**",
                    Bin::And => "&",
                    Bin::Or => "|",
                    Bin::Xor => "^",
                    Bin::Shl => "<<",
                    Bin::Shr => ">>",
                    Bin::Ushr => ">>>",
                    Bin::Lt => "<",
                    Bin::Le => "<=",
                    Bin::Gt => ">",
                    Bin::Ge => ">=",
                    Bin::Eq => "==",
                    Bin::Ne => "!=",
                    Bin::Seq => "===",
                    Bin::Sne => "!==",
                    Bin::In => "in",
                    Bin::Inst => "instanceof",
                };
                o.push('(');
                self.desc(a, o, depth + 1);
                o.push_str(&format!(" {w} "));
                self.desc(b, o, depth + 1);
                o.push(')');
            }
            _ => o.push_str(other),
        }
    }
    /// Points an earlier jump at this place.
    fn land(&mut self, at: usize) {
        let to = self.here();
        self.aim(at, to);
    }
    fn aim(&mut self, at: usize, to: u32) {
        match &mut self.f().code.ops[at] {
            Op::Jmp(t) | Op::JmpF(t) | Op::JmpT(t) | Op::JmpFKeep(t) | Op::JmpTKeep(t) | Op::JmpValKeep(t) | Op::JmpDef(t) | Op::JmpNone(t) | Op::JmpNone2(t) | Op::Gosub(_, t) | Op::IterNext(_, t) => *t = to,
            _ => unreachable!(),
        }
    }
    /// Marks a variable as not declared yet.
    fn hole(&mut self, v: &Var) {
        self.emit(if v.boxed { Op::BoxHole(v.slot) } else { Op::Hole(v.slot) });
    }
    /// Puts a name on the stack as text.
    pub(super) fn push_name(&mut self, n: Name) {
        let l = self.lit(Lit::Str(Text::new(&self.names[n as usize])));
        self.emit(Op::Str(l));
    }
    fn lit(&mut self, l: Lit) -> u32 {
        self.lits.push(l);
        self.lits.len() as u32 - 1
    }
    fn name(&mut self, s: &str) -> Name {
        if let Some(&n) = self.find.get(s) {
            return n;
        }
        let n = self.names.len() as Name;
        self.names.push(s.into());
        self.find.insert(s.into(), n);
        n
    }

    // ---- variables ----

    fn slot(&mut self) -> R<u32> {
        let c = &mut self.f().code;
        c.locals += 1;
        if c.locals > 60000 { Err(Bad { msg: "too many local variables".into(), pos: self.f().at }) } else { Ok(c.locals - 1) }
    }
    fn declare(&mut self, name: Name, lexical: bool, is_const: bool) -> R<Var> {
        let (pos, params) = (self.f().at, self.f().code.params);
        if let Some(v) = self.f().scopes.last().unwrap().iter().find(|v| v.name == name) {
            if lexical || v.lexical {
                return Err(Bad {
                    msg: format!(
                        "redeclaration of {} {}",
                        if v.is_const {
                            "const"
                        } else if v.lexical {
                            "let"
                        } else if v.slot < params {
                            "formal parameter"
                        } else {
                            "var"
                        },
                        self.names[name as usize]
                    ),
                    pos,
                });
            }
            return Ok(v.clone());
        }
        let boxed = self.f().inner.is_some_and(|i| i.contains(&name));
        let v = Var { name, slot: self.slot()?, boxed, is_const, ready: !lexical, lexical };
        self.f().scopes.last_mut().unwrap().push(v.clone());
        Ok(v)
    }
    /// The variable is declared from here on.
    fn ready(&mut self, name: Name) {
        for s in self.f().scopes.iter_mut().rev() {
            if let Some(v) = s.iter_mut().find(|v| v.name == name) {
                v.ready = true;
                return;
            }
        }
    }
    fn local(&self, f: usize, name: Name) -> Option<&Var> {
        self.fns[f].scopes.iter().rev().find_map(|s| s.iter().rev().find(|v| v.name == name))
    }
    /// Finds the cell of a variable of a function around function f. Gives its number, whether it can be used without a
    /// check, and whether it is constant.
    fn up(&mut self, f: usize, name: Name) -> Option<(u32, bool, bool)> {
        if let Some(u) = self.fns[f].ups.get(&name) {
            return Some(*u);
        }
        if f == 0 {
            return None;
        }
        let (from, i, ready, is_const) = match self.local(f - 1, name) {
            Some(v) => (true, v.slot, v.ready, v.is_const),
            None => {
                let u = self.up(f - 1, name)?;
                (false, u.0, u.1, u.2)
            }
        };
        let c = &mut self.fns[f].code.ups;
        c.push((from, i));
        let u = (c.len() as u32 - 1, ready, is_const);
        self.fns[f].ups.insert(name, u);
        Some(u)
    }
    fn load(&mut self, n: Name) {
        let f = self.fns.len() - 1;
        if let Some(v) = self.local(f, n) {
            let o = match (v.boxed, v.ready) {
                (false, true) => Op::Get(v.slot),
                (false, false) => Op::GetCk(v.slot),
                (true, true) => Op::GetCell(v.slot),
                (true, false) => Op::GetCellCk(v.slot),
            };
            if !v.ready {
                self.about(n);
            }
            self.emit(o);
            return;
        }
        if let Some((i, ready, _)) = self.up(f, n) {
            if !ready {
                self.about(n);
            }
            self.emit(if ready { Op::GetUp(i) } else { Op::GetUpCk(i) });
            return;
        }
        self.emit(match n {
            UNDEFINED => Op::Undef,
            OBJ => Op::Obj,
            _ => Op::GetGlobal(n),
        });
    }
    fn about(&mut self, n: Name) {
        let at = self.here();
        let s = self.names[n as usize].clone();
        self.f().code.desc.push((at, s));
    }
    /// Stores the top of the stack and leaves it there. `init`: this is the declaration.
    fn store(&mut self, n: Name, init: bool) {
        let f = self.fns.len() - 1;
        if let Some(v) = self.local(f, n).cloned() {
            if v.is_const && !init {
                self.emit(Op::ConstErr(n));
                return;
            }
            let o = match (v.boxed, v.ready || init) {
                (false, true) => Op::Set(v.slot),
                (false, false) => Op::SetCk(v.slot),
                (true, true) => Op::SetCell(v.slot),
                (true, false) => Op::SetCellCk(v.slot),
            };
            if !(v.ready || init) {
                self.about(n);
            }
            self.emit(o);
            if init {
                self.ready(n);
            }
            return;
        }
        if let Some((i, ready, is_const)) = self.up(f, n) {
            if is_const {
                self.emit(Op::ConstErr(n));
            } else {
                if !ready {
                    self.about(n);
                }
                self.emit(if ready { Op::SetUp(i) } else { Op::SetUpCk(i) });
            }
            return;
        }
        self.emit(Op::SetGlobal(n));
    }
    /// Enters a block: its let, const, class and function declarations.
    fn enter(&mut self, body: &'f [Stmt]) -> R<()> {
        self.f().scopes.push(vec![]);
        self.lexicals(body)?;
        self.hoist(body)
    }
    fn lexicals(&mut self, body: &'f [Stmt]) -> R<()> {
        for s in body {
            let mut names = vec![];
            let mut is_const = false;
            match &s.s {
                S::Var(k @ (Decl::Let | Decl::Const), v) => {
                    is_const = *k == Decl::Const;
                    v.iter().for_each(|x| bound(&x.0, &mut names));
                }
                S::Class(c) => names.extend(c.name),
                _ => continue,
            }
            let at = self.f().at;
            self.mark(s.pos);
            for n in names {
                let v = self.declare(n, true, is_const)?;
                self.hole(&v);
            }
            self.mark(at);
        }
        Ok(())
    }
    /// Functions declared in a block are there from its start.
    fn hoist(&mut self, body: &'f [Stmt]) -> R<()> {
        for s in body {
            if let S::Func(f) = &s.s
                && let Some(n) = f.name
            {
                if self.f().code.strict {
                    let v = self.declare(n, false, false)?;
                    if v.boxed {
                        self.emit(Op::Box(v.slot));
                    }
                }
            }
        }
        self.hoist_global(body)
    }
    /// The same where functions are global variables, which nobody has to declare.
    fn hoist_global(&mut self, body: &'f [Stmt]) -> R<()> {
        for s in body {
            if let S::Func(f) = &s.s
                && let Some(n) = f.name
            {
                self.closure(f, None)?;
                self.store(n, false);
                self.emit(Op::Pop);
            }
        }
        Ok(())
    }
    fn leave(&mut self) {
        self.f().scopes.pop();
    }

    // ---- functions ----

    fn closure(&mut self, f: &'f Rc<Fun>, hint: Option<Name>) -> R<()> {
        let i = self.function(f, hint)?;
        self.emit(Op::Closure(i));
        Ok(())
    }
    fn function(&mut self, f: &'f Fun, hint: Option<Name>) -> R<u32> {
        let length = f.params.iter().take_while(|p| p.1.is_none()).count() as u32;
        let name = f.name.or(hint);
        // how the function is called in stack traces
        let around = self.fns.last().map_or("", |x| &x.code.path);
        let path: Box<str> = match name {
            Some(n) if n > 0 => self.names[n as usize].trim_start_matches('\0').into(),
            _ if self.fns.len() < 2 || around.is_empty() => "".into(),
            _ => format!("{around}/<").into(),
        };
        let own = Code {
            name,
            path,
            params: f.params.len() as u32,
            length,
            locals: f.params.len() as u32,
            strict: f.strict,
            arrow: f.arrow,
            gener: f.gener,
            is_async: f.is_async,
            method: f.method,
            ctor: f.ctor,
            src: f.src,
            ..Default::default()
        };
        self.open(own, Some(&f.inner));
        self.mark(f.src.0);
        let uses = |n: Name| f.refs.contains(&n) || f.inner.contains(&n);
        if f.gener || f.is_async {
            self.emit(Op::GenStart);
        }
        // parameters
        let mut names = vec![];
        for (i, (p, _)) in f.params.iter().enumerate() {
            let mut own = vec![];
            bound(p, &mut own);
            let simple = matches!(p, Pat::To(_));
            for n in own {
                let boxed = f.inner.contains(&n);
                let slot = if simple { i as u32 } else { self.slot()? };
                self.f().scopes[0].retain(|v| v.name != n); // the last of two with one name counts
                self.f().scopes[0].push(Var { name: n, slot, boxed, is_const: false, ready: true, lexical: false });
                if boxed {
                    self.emit(Op::Box(slot));
                }
                names.push(n);
            }
        }
        if let Some(p) = &f.rest {
            let slot = self.slot()?;
            self.f().code.rest = Some(slot);
            let mut own = vec![];
            bound(p, &mut own);
            for n in own {
                let v = self.declare(n, false, false)?;
                if v.boxed {
                    self.emit(Op::Box(v.slot));
                }
            }
        }
        if !f.arrow && uses(ARGUMENTS) && !names.contains(&ARGUMENTS) {
            let v = self.declare(ARGUMENTS, false, false)?;
            self.f().code.args = Some(v.slot);
            if v.boxed {
                self.emit(Op::Box(v.slot));
            }
        }
        for (i, (p, d)) in f.params.iter().enumerate() {
            let simple = matches!(p, Pat::To(_));
            if simple && d.is_none() {
                continue;
            }
            match p {
                Pat::To(Node { e: E::Name(n), .. }) => {
                    let d = d.as_ref().unwrap();
                    self.load(*n);
                    let j = self.emit(Op::JmpDef(0));
                    self.named(d, Some(*n))?;
                    self.land(j);
                    self.store(*n, false);
                    self.emit(Op::Pop);
                }
                _ => {
                    self.emit(Op::Get(i as u32));
                    self.default(d, None)?;
                    let at = self.here();
                    self.f().code.desc.push((at, "(destructured parameter)".into()));
                    self.pattern(p, false)?;
                }
            }
        }
        if let Some(p) = &f.rest {
            let slot = self.f().code.rest.unwrap();
            self.emit(Op::Get(slot));
            self.pattern(p, false)?;
        }
        // the function's own name, when nothing else has it
        if let Some(n) = f.name.filter(|n| !f.method && !f.decl && !f.arrow && uses(*n) && !f.vars.contains(n)) {
            if self.local(self.fns.len() - 1, n).is_none() {
                let v = self.declare(n, false, false)?;
                if v.boxed {
                    self.emit(Op::Box(v.slot));
                }
                self.emit(Op::Callee);
                self.store(n, false);
                self.emit(Op::Pop);
            }
        }
        for &n in &f.vars {
            let old = self.f().scopes[0].len();
            let v = self.declare(n, false, false)?;
            if v.boxed && self.f().scopes[0].len() > old {
                self.emit(Op::Box(v.slot));
            }
        }
        self.lexicals(&f.body)?;
        self.hoist(&f.body)?;
        for s in &f.body {
            self.stmt(s)?;
        }
        if f.ctor == 2 {
            self.emit(Op::This);
            self.emit(Op::Ret);
        } else {
            self.emit(Op::RetUndef);
        }
        let s = self.fns.pop().unwrap();
        self.codes.push(s.code);
        Ok(self.codes.len() as u32 - 1)
    }
    fn class(&mut self, c: &'f Class, hint: Option<Name>) -> R<()> {
        self.f().scopes.push(vec![]);
        if let Some(n) = c.name {
            let v = self.declare(n, true, true)?;
            self.hole(&v);
        }
        if let Some(b) = &c.base {
            self.expr(b)?;
        }
        let i = match &c.ctor {
            Some(f) => self.function(f, c.name.or(hint))?,
            None => {
                // a class always has a constructor
                let name = c.name.or(hint);
                let code = Code { name, path: name.map_or("".into(), |n| self.names[n as usize].clone()), ctor: 3 + c.base.is_some() as u8, strict: true, src: c.src, ..Default::default() };
                self.codes.push(code);
                self.codes.len() as u32 - 1
            }
        };
        self.codes[i as usize].src = c.src;
        self.emit(Op::Class(i, c.base.is_some()));
        for d in &c.items {
            match d.kind {
                PKind::Method | PKind::Get | PKind::Set => {
                    self.key(&d.key)?;
                    let Some(Node { e: E::Func(f), .. }) = &d.val else { unreachable!() };
                    self.closure(f, None)?;
                    self.emit(Op::Member(
                        match d.kind {
                            PKind::Get => Def::Get,
                            PKind::Set => Def::Set,
                            _ => Def::Method,
                        },
                        d.is_static,
                    ));
                }
                PKind::Field if !d.is_static => self.field(d)?,
                _ => {}
            }
        }
        if let Some(n) = c.name {
            self.emit(Op::Swap);
            self.store(n, true);
            self.emit(Op::Swap);
        }
        for d in c.items.iter().filter(|d| d.is_static) {
            match d.kind {
                PKind::Static => {
                    let Some(Node { e: E::Func(f), .. }) = &d.val else { unreachable!() };
                    self.closure(f, None)?;
                    self.emit(Op::Static);
                }
                PKind::Field => self.field(d)?,
                _ => {}
            }
        }
        self.emit(Op::Pop);
        self.leave();
        Ok(())
    }
    fn field(&mut self, d: &'f PropDef) -> R<()> {
        self.key(&d.key)?;
        match &d.val {
            Some(Node { e: E::Func(f), .. }) => self.closure(f, None)?,
            _ => {
                self.emit(Op::Undef);
            }
        }
        self.emit(Op::Field(d.is_static));
        Ok(())
    }
    /// Puts a property's name on the stack.
    fn key(&mut self, k: &'f PKey) -> R<()> {
        match k {
            PKey::Name(n) | PKey::Private(n) => {
                self.push_name(*n);
            }
            PKey::Expr(e) => {
                self.expr(e)?;
                self.emit(Op::ToKey);
            }
        }
        Ok(())
    }

    // ---- patterns ----

    fn default(&mut self, d: &'f Option<Node>, hint: Option<Name>) -> R<()> {
        if let Some(d) = d {
            let j = self.emit(Op::JmpDef(0));
            self.named(d, hint)?;
            self.land(j);
        }
        Ok(())
    }
    /// Takes the top of the stack apart. `init`: the pattern declares its names.
    fn pattern(&mut self, p: &'f Pat, init: bool) -> R<()> {
        match p {
            Pat::To(n) => match &n.e {
                E::Name(x) => {
                    self.store(*x, init);
                    self.emit(Op::Pop);
                }
                E::Dot(o, k, ..) if !matches!(o.e, E::Super) => {
                    self.expr(o)?;
                    self.emit(Op::Swap);
                    self.describe(o);
                    self.emit(Op::SetProp(*k));
                    self.emit(Op::Pop);
                }
                E::Index(o, k, _) if !matches!(o.e, E::Super) => {
                    let t = self.slot()?;
                    self.emit(Op::Put(t));
                    self.expr(o)?;
                    self.expr(k)?;
                    self.emit(Op::Get(t));
                    self.describe(o);
                    self.emit(Op::SetElem);
                    self.emit(Op::Pop);
                }
                _ => return Err(Bad { msg: "invalid destructuring target".into(), pos: n.pos }),
            },
            Pat::Arr(v, rest, _) => {
                let t = self.slot()?;
                self.emit(Op::GetIter(t));
                for x in v {
                    self.emit(Op::IterStep(t));
                    match x {
                        None => {
                            self.emit(Op::Pop);
                        }
                        Some((p, d)) => {
                            self.default(d, target_name(p))?;
                            self.pattern(p, init)?;
                        }
                    }
                }
                if let Some(r) = rest {
                    self.emit(Op::IterRest(t));
                    self.pattern(r, init)?;
                }
                self.emit(Op::IterClose(t));
            }
            Pat::Obj(v, rest, _) => {
                let from = {
                    let at = self.here();
                    let c = &self.f().code;
                    c.desc.last().filter(|d| d.0 == at).map(|d| d.1.clone())
                };
                self.emit(Op::NeedObj);
                let mut keys = vec![];
                for (k, p, d) in v {
                    self.emit(Op::Dup);
                    match k {
                        PKey::Name(n) | PKey::Private(n) => {
                            self.emit(Op::GetProp(*n));
                            if rest.is_some() {
                                keys.push(Err(*n));
                            }
                        }
                        PKey::Expr(e) => {
                            self.expr(e)?;
                            self.emit(Op::ToKey);
                            if rest.is_some() {
                                let t = self.slot()?;
                                self.emit(Op::Set(t));
                                keys.push(Ok(t));
                            }
                            self.emit(Op::GetElem);
                        }
                    }
                    self.default(d, target_name(p))?;
                    if let (Pat::Obj(..), PKey::Name(n)) = (p, k) {
                        let at = self.here();
                        let s = format!("{}.{}", from.as_deref().unwrap_or("(intermediate value)"), self.names[*n as usize]);
                        self.f().code.desc.push((at, s.into()));
                    }
                    self.pattern(p, init)?;
                }
                if let Some(r) = rest {
                    let n = keys.len() as u32;
                    for k in keys {
                        match k {
                            Ok(t) => {
                                self.emit(Op::Get(t));
                            }
                            Err(n) => {
                                self.push_name(n);
                            }
                        }
                    }
                    self.emit(Op::ObjRest(n));
                    self.pattern(r, init)?;
                }
                self.emit(Op::Pop);
            }
        }
        Ok(())
    }

    // ---- statements ----

    fn block(&mut self, b: &'f [Stmt]) -> R<()> {
        self.enter(b)?;
        for s in b {
            self.stmt(s)?;
        }
        self.leave();
        Ok(())
    }
    /// Starts a loop or something else that `break` can leave.
    fn begin(&mut self, is_loop: bool) {
        let l = std::mem::take(&mut self.f().labels);
        self.f().ctl.push(Ctl::Loop(l, vec![], vec![], is_loop));
    }
    /// Ends it: `next` is where the next round starts.
    fn end(&mut self, next: u32) {
        let Some(Ctl::Loop(_, out, again, _)) = self.f().ctl.pop() else { unreachable!() };
        for j in out {
            self.land(j);
        }
        for j in again {
            self.aim(j, next);
        }
    }
    /// Leaves everything above a place in the list of what is open.
    fn unwind(&mut self, to: usize) {
        for i in (to..self.f().ctl.len()).rev() {
            match self.f().ctl[i] {
                Ctl::Iter(t) => {
                    self.emit(Op::IterClose(t));
                }
                Ctl::Finally(t, _) => {
                    let j = self.emit(Op::Gosub(t as u16, 0));
                    let Ctl::Finally(_, v) = &mut self.f().ctl[i] else { unreachable!() };
                    v.push(j);
                }
                _ => {}
            }
        }
    }
    fn jump_out(&mut self, l: Option<Name>, next: bool) -> R<()> {
        let found = self.f().ctl.iter().rposition(|c| match c {
            Ctl::Loop(names, _, _, is_loop) => match l {
                Some(l) => names.contains(&l) && (*is_loop || !next),
                None => *is_loop || !next && names.is_empty(),
            },
            _ => false,
        });
        let Some(i) = found else {
            let pos = self.f().at;
            let msg = match (l, next) {
                (Some(_), _) => "label not found",
                (None, true) => "continue must be inside loop",
                _ => "unlabeled break must be inside loop or switch",
            };
            return Err(Bad { msg: msg.into(), pos });
        };
        self.unwind(i + 1);
        let j = self.emit(Op::Jmp(0));
        let Ctl::Loop(_, out, again, _) = &mut self.f().ctl[i] else { unreachable!() };
        if next {
            again.push(j)
        } else {
            out.push(j)
        }
        Ok(())
    }
    fn stmt(&mut self, s: &'f Stmt) -> R<()> {
        self.mark(s.pos);
        if !matches!(s.s, S::Label(..) | S::For(..) | S::Each(..) | S::While(..) | S::Do(..) | S::Switch(..) | S::Block(_)) {
            self.f().labels.clear();
        }
        match &s.s {
            S::Empty | S::Func(_) => {}
            S::Expr(e) => {
                self.f().starts = e.pos;
                match self.last.filter(|_| self.fns.len() == 1) {
                    Some(t) => {
                        self.expr(e)?;
                        self.emit(Op::Put(t));
                    }
                    None => self.effect(e)?,
                }
            }
            S::Var(k, v) => {
                for (p, init) in v {
                    let named = target_name(p);
                    match init {
                        Some(e) => {
                            self.mark(e.pos);
                            self.named(e, named)?;
                            if matches!(p, Pat::Arr(..)) || matches!(p, Pat::Obj(..)) {
                                self.describe(e);
                            }
                        }
                        None if *k == Decl::Var => continue,
                        None => {
                            self.emit(Op::Undef);
                        }
                    }
                    self.pattern(p, *k != Decl::Var)?;
                }
            }
            S::Class(c) => {
                self.class(c, None)?;
                self.store(c.name.unwrap_or(0), true);
                self.emit(Op::Pop);
            }
            S::Return(v) => {
                match v {
                    Some(e) => self.expr(e)?,
                    None if self.f().code.ctor == 2 => {
                        self.emit(Op::This);
                    }
                    None => {
                        self.emit(Op::Undef);
                    }
                }
                if self.f().ctl.iter().any(|c| !matches!(c, Ctl::Loop(..))) {
                    let t = self.slot()?;
                    self.emit(Op::Put(t));
                    self.unwind(0);
                    self.emit(Op::Get(t));
                }
                self.emit(Op::Ret);
            }
            S::If(c, a, b) => {
                self.mark(c.pos);
                self.expr(c)?;
                let j = self.emit(Op::JmpF(0));
                self.scoped(a)?;
                if let Some(b) = b {
                    let k = self.emit(Op::Jmp(0));
                    self.land(j);
                    self.scoped(b)?;
                    self.land(k);
                } else {
                    self.land(j);
                }
            }
            S::While(c, b) => {
                self.begin(true);
                let top = self.here();
                self.mark(c.pos);
                self.expr(c)?;
                let j = self.emit(Op::JmpF(0));
                self.scoped(b)?;
                self.emit(Op::Jmp(top));
                self.land(j);
                self.end(top);
            }
            S::Do(b, c) => {
                self.begin(true);
                let top = self.here();
                self.scoped(b)?;
                let next = self.here();
                self.mark(c.pos);
                self.expr(c)?;
                self.emit(Op::JmpT(top));
                self.end(next);
            }
            S::For(init, c, u, b) => {
                let labels = std::mem::take(&mut self.f().labels);
                self.f().scopes.push(vec![]);
                let mut each = vec![];
                if let Some(i) = init {
                    self.lexicals(std::slice::from_ref(i))?;
                    each = self.f().scopes.last().unwrap().iter().filter(|v| v.boxed && !v.is_const).map(|v| v.slot).collect();
                    self.stmt(i)?;
                }
                self.f().labels = labels;
                self.begin(true);
                // closures made in one round keep that round's variables
                for &s in &each {
                    self.emit(Op::CopyCell(s));
                }
                let top = self.here();
                let j = match c {
                    Some(c) => {
                        self.mark(c.pos);
                        self.expr(c)?;
                        Some(self.emit(Op::JmpF(0)))
                    }
                    None => None,
                };
                self.scoped(b)?;
                let next = self.here();
                for &s in &each {
                    self.emit(Op::CopyCell(s));
                }
                if let Some(u) = u {
                    self.mark(u.pos);
                    self.effect(u)?;
                }
                self.emit(Op::Jmp(top));
                if let Some(j) = j {
                    self.land(j);
                }
                self.end(next);
                self.leave();
            }
            S::Each(k, p, e, b, of) => {
                let labels = std::mem::take(&mut self.f().labels);
                let t = self.slot()?;
                self.mark(e.pos);
                self.expr(e)?;
                self.describe(e);
                self.emit(if *of { Op::GetIter(t) } else { Op::ForIn(t) });
                self.f().ctl.push(Ctl::Iter(t));
                self.f().labels = labels;
                self.begin(true);
                let top = self.here();
                let done = self.emit(Op::IterNext(t as u16, 0));
                let from = self.here();
                self.f().scopes.push(vec![]);
                let decl = matches!(k, Some(Decl::Let | Decl::Const));
                if decl {
                    let mut names = vec![];
                    bound(p, &mut names);
                    for n in names {
                        let v = self.declare(n, true, *k == Some(Decl::Const))?;
                        self.hole(&v);
                    }
                }
                self.pattern(p, decl)?;
                self.scoped(b)?;
                self.leave();
                self.emit(Op::Jmp(top));
                if *of {
                    let to = self.here();
                    self.emit(Op::IterAbort(t));
                    self.f().code.tries.push((from, to, to));
                }
                self.end(top);
                self.emit(Op::IterClose(t));
                self.land(done);
                self.f().ctl.pop();
            }
            S::Break(l) => self.jump_out(*l, false)?,
            S::Continue(l) => self.jump_out(*l, true)?,
            S::Throw(e) => {
                self.expr_at(e, s.pos)?;
                self.emit(Op::Throw);
            }
            S::Try(b, c, f) => self.try_stmt(b, c, f)?,
            S::Switch(v, cases) => {
                self.expr(v)?;
                let t = self.slot()?;
                self.emit(Op::Put(t));
                self.begin(false);
                self.f().scopes.push(vec![]);
                for (_, b) in cases {
                    self.lexicals(b)?;
                }
                for (_, b) in cases {
                    self.hoist(b)?;
                }
                let mut jumps = vec![];
                for (c, _) in cases {
                    if let Some(c) = c {
                        self.emit(Op::Get(t));
                        self.expr(c)?;
                        self.emit(Op::Bin(Bin::Seq));
                        jumps.push(Some(self.emit(Op::JmpT(0))));
                    } else {
                        jumps.push(None);
                    }
                }
                let other = self.emit(Op::Jmp(0));
                let mut has = false;
                for ((_, b), j) in cases.iter().zip(jumps) {
                    match j {
                        Some(j) => self.land(j),
                        None => {
                            has = true;
                            self.land(other);
                        }
                    }
                    for s in b {
                        self.stmt(s)?;
                    }
                    // another case can be entered without passing this one's declarations
                    self.f().scopes.last_mut().unwrap().iter_mut().filter(|v| v.lexical).for_each(|v| v.ready = false);
                }
                if !has {
                    self.land(other);
                }
                self.leave();
                self.end(0);
            }
            S::Label(n, b) => {
                self.f().labels.push(*n);
                if matches!(b.s, S::For(..) | S::Each(..) | S::While(..) | S::Do(..) | S::Label(..)) {
                    self.stmt(b)?;
                } else {
                    self.begin(false);
                    self.stmt(b)?;
                    self.end(0);
                }
            }
            S::Block(b) => self.block(b)?,
        }
        Ok(())
    }
    /// The body of an if or a loop.
    fn scoped(&mut self, s: &'f Stmt) -> R<()> {
        match &s.s {
            S::Func(_) => self.block(std::slice::from_ref(s)),
            S::Var(Decl::Let | Decl::Const, _) | S::Class(_) => Err(Bad { msg: "lexical declaration in a single-statement context".into(), pos: s.pos }),
            _ => self.stmt(s),
        }
    }
    fn try_stmt(&mut self, b: &'f [Stmt], c: &'f Option<(Option<Pat>, Vec<Stmt>)>, f: &'f Option<Vec<Stmt>>) -> R<()> {
        let back = self.slot()?;
        if f.is_some() {
            self.f().ctl.push(Ctl::Finally(back, vec![]));
        }
        let outer = self.here();
        self.block(b)?;
        let mut end = vec![self.emit(Op::Jmp(0))];
        if let Some((p, h)) = c {
            let to = self.here();
            self.f().code.tries.push((outer, to, to));
            self.emit(Op::Catch);
            self.f().scopes.push(vec![]);
            match p {
                Some(p) => {
                    let mut names = vec![];
                    bound(p, &mut names);
                    for n in names {
                        let v = self.declare(n, true, false)?;
                        self.hole(&v);
                    }
                    self.pattern(p, true)?;
                }
                None => {
                    self.emit(Op::Pop);
                }
            }
            self.block(h)?;
            self.leave();
            end.push(self.emit(Op::Jmp(0)));
        }
        let Some(f) = f else {
            for j in end {
                self.land(j);
            }
            return Ok(());
        };
        // thrown: run the block, then throw on
        let to = self.here();
        self.f().code.tries.push((outer, to, to));
        let kept = self.slot()?;
        self.emit(Op::Put(kept));
        let Some(Ctl::Finally(_, mut calls)) = self.f().ctl.pop() else { unreachable!() };
        calls.push(self.emit(Op::Gosub(back as u16, 0)));
        self.emit(Op::Get(kept));
        self.emit(Op::Throw);
        for j in end {
            self.land(j);
        }
        calls.push(self.emit(Op::Gosub(back as u16, 0)));
        let over = self.emit(Op::Jmp(0));
        for j in calls {
            self.land(j);
        }
        self.block(f)?;
        self.emit(Op::RetSub(back));
        self.land(over);
        Ok(())
    }
}
/// The name a function assigned through this pattern gets.
fn target_name(p: &Pat) -> Option<Name> {
    if let Pat::To(Node { e: E::Name(n), .. }) = p { Some(*n) } else { None }
}
