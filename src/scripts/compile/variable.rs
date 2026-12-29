//! Where variables are: in slots of their function, in cells that functions share, or in the global object.
use crate::scripts::compile::code::Op;
use crate::scripts::compile::{Comp, R, Var};
use crate::scripts::parse::pattern::bound;
use crate::scripts::parse::tree::{Decl, Name, Stmt, StmtKind};
use crate::scripts::parse::{Bad, OBJ, UNDEFINED};

impl<'f> Comp<'f> {
    pub(super) fn slot(&mut self) -> R<u32> {
        let c = &mut self.f().code;
        c.locals += 1;
        if c.locals > 60000 { Err(Bad { msg: "too many local variables".into(), pos: self.f().at }) } else { Ok(c.locals - 1) }
    }
    pub(super) fn declare(&mut self, name: Name, lexical: bool, is_const: bool) -> R<Var> {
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
    pub(super) fn local(&self, f: usize, name: Name) -> Option<&Var> {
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
    pub(super) fn load(&mut self, n: Name) {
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
    pub(super) fn store(&mut self, n: Name, init: bool) {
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
    pub(super) fn enter(&mut self, body: &'f [Stmt]) -> R<()> {
        self.f().scopes.push(vec![]);
        self.lexicals(body)?;
        self.hoist(body)
    }
    pub(super) fn lexicals(&mut self, body: &'f [Stmt]) -> R<()> {
        for s in body {
            let mut names = vec![];
            let mut is_const = false;
            match &s.s {
                StmtKind::Var(k @ (Decl::Let | Decl::Const), v) => {
                    is_const = *k == Decl::Const;
                    v.iter().for_each(|x| bound(&x.0, &mut names));
                }
                StmtKind::Class(c) => names.extend(c.name),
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
    pub(super) fn hoist(&mut self, body: &'f [Stmt]) -> R<()> {
        for s in body {
            if let StmtKind::Func(f) = &s.s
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
    pub(super) fn hoist_global(&mut self, body: &'f [Stmt]) -> R<()> {
        for s in body {
            if let StmtKind::Func(f) = &s.s
                && let Some(n) = f.name
            {
                self.closure(f, None)?;
                self.store(n, false);
                self.emit(Op::Pop);
            }
        }
        Ok(())
    }
    pub(super) fn leave(&mut self) {
        self.f().scopes.pop();
    }
}
