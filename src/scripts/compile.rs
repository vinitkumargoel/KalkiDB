//! Syntax trees to instructions for a stack machine. Variables get numbered places here: a slot of the function's own,
//! or, when an inner function uses them, a cell both hold.
use crate::scripts::compile::code::{Code, Lit, Module, Op};
use crate::scripts::parse::pattern::bound;
use crate::scripts::parse::tree::{Expr, Name, StmtKind, Text};
use crate::scripts::parse::{Bad, Parser};
use std::collections::{HashMap, HashSet};

pub mod code;
mod describe;
mod expression;
mod function;
mod pattern;
mod statement;
mod variable;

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
    let is_fn = matches!(&e.e, Expr::Func(_)) || matches!(&e.e, Expr::Paren(x) if matches!(x.e, Expr::Func(_)));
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
            StmtKind::Var(_, v) => v.iter().for_each(|x| bound(&x.0, &mut told)),
            StmtKind::Func(f) => told.extend(f.name),
            StmtKind::Class(c) => told.extend(c.name),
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
}
