//! Compiles functions and classes.
use crate::scripts::compile::code::{Code, Def, Op};
use crate::scripts::compile::{Comp, R, Var};
use crate::scripts::parse::ARGUMENTS;
use crate::scripts::parse::pattern::bound;
use crate::scripts::parse::tree::{Class, Expr, Fun, Name, Node, PKey, PKind, Pat, PropDef};
use std::rc::Rc;

/// Whether a function or one inside it mentions a name.
fn uses(f: &Fun, n: Name) -> bool {
    f.refs.contains(&n) || f.inner.contains(&n)
}
impl<'f> Comp<'f> {
    pub(super) fn closure(&mut self, f: &'f Rc<Fun>, hint: Option<Name>) -> R<()> {
        let i = self.function(f, hint)?;
        self.emit(Op::Closure(i));
        Ok(())
    }
    fn function(&mut self, f: &'f Fun, hint: Option<Name>) -> R<u32> {
        let own = self.code_of(f, hint);
        self.open(own, Some(&f.inner));
        self.mark(f.src.0);
        if f.gener || f.is_async {
            self.emit(Op::GenStart);
        }
        self.declare_params(f)?;
        self.fill_params(f)?;
        self.own_name(f)?;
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
    /// The start of a function's code: what is known before its instructions.
    fn code_of(&self, f: &Fun, hint: Option<Name>) -> Code {
        let name = f.name.or(hint);
        // how the function is called in stack traces
        let around = self.fns.last().map_or("", |x| &x.code.path);
        let path: Box<str> = match name {
            Some(n) if n > 0 => self.names[n as usize].trim_start_matches('\0').into(),
            _ if self.fns.len() < 2 || around.is_empty() => "".into(),
            _ => format!("{around}/<").into(),
        };
        Code {
            name,
            path,
            params: f.params.len() as u32,
            length: f.params.iter().take_while(|p| p.1.is_none()).count() as u32,
            locals: f.params.len() as u32,
            strict: f.strict,
            arrow: f.arrow,
            gener: f.gener,
            is_async: f.is_async,
            method: f.method,
            ctor: f.ctor,
            src: f.src,
            ..Default::default()
        }
    }
    /// Gives the parameters and `arguments` their variables.
    fn declare_params(&mut self, f: &'f Fun) -> R<()> {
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
        if !f.arrow && uses(f, ARGUMENTS) && !names.contains(&ARGUMENTS) {
            let v = self.declare(ARGUMENTS, false, false)?;
            self.f().code.args = Some(v.slot);
            if v.boxed {
                self.emit(Op::Box(v.slot));
            }
        }
        Ok(())
    }
    /// Puts defaults where nothing was passed, and takes apart what a pattern stands for.
    fn fill_params(&mut self, f: &'f Fun) -> R<()> {
        for (i, (p, d)) in f.params.iter().enumerate() {
            let simple = matches!(p, Pat::To(_));
            if simple && d.is_none() {
                continue;
            }
            match p {
                Pat::To(Node { e: Expr::Name(n), .. }) => {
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
        Ok(())
    }
    /// The function's own name is a variable inside it, when nothing else has that name.
    fn own_name(&mut self, f: &'f Fun) -> R<()> {
        if let Some(n) = f.name.filter(|n| !f.method && !f.decl && !f.arrow && uses(f, *n) && !f.vars.contains(n)) {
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
        Ok(())
    }
    pub(super) fn class(&mut self, c: &'f Class, hint: Option<Name>) -> R<()> {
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
                    let Some(Node { e: Expr::Func(f), .. }) = &d.val else { unreachable!() };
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
                    let Some(Node { e: Expr::Func(f), .. }) = &d.val else { unreachable!() };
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
            Some(Node { e: Expr::Func(f), .. }) => self.closure(f, None)?,
            _ => {
                self.emit(Op::Undef);
            }
        }
        self.emit(Op::Field(d.is_static));
        Ok(())
    }
    /// Puts a property's name on the stack.
    pub(super) fn key(&mut self, k: &'f PKey) -> R<()> {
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
}
