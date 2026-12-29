//! Compiles statements.
use crate::scripts::compile::code::Op;
use crate::scripts::compile::pattern::target_name;
use crate::scripts::compile::{Comp, Ctl, R};
use crate::scripts::parse::Bad;
use crate::scripts::parse::pattern::bound;
use crate::scripts::parse::tree::{Bin, Decl, Name, Pat, S, Stmt};

impl<'f> Comp<'f> {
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
    pub(super) fn stmt(&mut self, s: &'f Stmt) -> R<()> {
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
