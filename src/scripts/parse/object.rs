//! Reads objects and classes.
use crate::scripts::number_text;
use crate::scripts::parse::lex::Token;
use crate::scripts::parse::tree::{Class, Expr, Fun, Node, PKey, PKind, PropDef, Set, Stmt, StmtKind};
use crate::scripts::parse::{CONSTRUCTOR, Ctx, Parser, R, RESERVED};
use std::rc::Rc;

impl<'a> Parser<'a> {
    /// The name of a property as it is written in objects, classes and patterns.
    pub(super) fn prop_key(&mut self) -> R<PKey> {
        Ok(match self.t.clone() {
            Token::Id(n, _) => {
                self.next()?;
                PKey::Name(n)
            }
            Token::Private(n) => {
                self.next()?;
                PKey::Private(n)
            }
            Token::Str(s) => {
                let s = s.string();
                self.next()?;
                PKey::Name(self.name(&s))
            }
            Token::Num(d) => {
                self.next()?;
                PKey::Name(self.name(&number_text::show(d)))
            }
            Token::Big(d) => {
                self.next()?;
                PKey::Name(self.name(&d))
            }
            Token::P("[") => {
                self.next()?;
                let e = self.assign(true)?;
                if !self.is("]") {
                    return self.fail("missing ] in computed property name");
                }
                self.next()?;
                PKey::Expr(Box::new(e))
            }
            _ => return self.fail(format!("expected property name, got {}", self.show())),
        })
    }
    /// Words before a name: get, set, async, static and *. Gives (kind, async, generator).
    fn prefix(&mut self) -> R<(PKind, bool, bool)> {
        let (mut k, mut a) = (PKind::Value, false);
        if let Token::Id(n, true) = self.t {
            let after = self.ahead(false);
            let name = !after.starts_with(['(', ',', ':', '=', ';', '}']);
            match self.text(n) {
                "get" if name => k = PKind::Get,
                "set" if name => k = PKind::Set,
                "async" if name => a = true,
                _ => {}
            }
            if k != PKind::Value || a {
                self.next()?;
            }
        }
        let g = self.eat("*")?;
        Ok((k, a, g))
    }
    pub(super) fn object(&mut self) -> R<Vec<PropDef>> {
        self.next()?;
        let mut v = vec![];
        while !self.is("}") {
            let pos = self.at;
            if self.eat("...")? {
                let x = self.assign(true)?;
                v.push(PropDef { pos, key: PKey::Name(0), kind: PKind::Spread, is_static: false, val: Some(x) });
            } else {
                let (kind, is_async, gener) = self.prefix()?;
                let short = matches!(self.t, Token::Id(n, _) if !RESERVED.contains(&self.text(n)));
                let key = self.prop_key()?;
                let d = if kind != PKind::Value || is_async || gener || self.is("(") {
                    let name = if let PKey::Name(n) = key { Some(n) } else { None };
                    let f = self.function(Fun { name, method: true, is_async, gener, ..Default::default() }, pos)?;
                    PropDef { pos, key, kind: if kind == PKind::Value { PKind::Method } else { kind }, is_static: false, val: Some(Node { pos, e: Expr::Func(f) }) }
                } else if self.eat(":")? {
                    PropDef { pos, key, kind, is_static: false, val: Some(self.assign(true)?) }
                } else {
                    let (PKey::Name(n), true) = (&key, short) else { return self.fail("missing : after property id") };
                    let n = *n;
                    self.used(n);
                    let x = Node { pos, e: Expr::Name(n) };
                    if self.eat("=")? {
                        let i = self.assign(true)?;
                        PropDef { pos, key, kind: PKind::Cover, is_static: false, val: Some(Node { pos, e: Expr::Set(Set::Plain, Box::new(x), Box::new(i)) }) }
                    } else {
                        PropDef { pos, key, kind, is_static: false, val: Some(x) }
                    }
                };
                v.push(d);
            }
            if !self.is("}") {
                self.want(",", "missing } after property list")?;
            }
        }
        self.next()?;
        Ok(v)
    }
    pub(super) fn class(&mut self) -> R<Class> {
        self.deeper()?;
        let from = self.at;
        self.next()?;
        let mut c = Class { name: None, base: None, ctor: None, items: vec![], src: (0, 0) };
        if !self.is("{") && !self.is_word("extends") {
            c.name = Some(self.binding()?);
        }
        if self.eat_word("extends")? {
            c.base = Some(self.postfix()?);
        }
        if !self.is("{") {
            return self.fail("missing { before class body");
        }
        self.next()?;
        let was = std::mem::replace(&mut self.funs.last_mut().unwrap().strict, true);
        while !self.is("}") {
            if self.eat(";")? {
                continue;
            }
            if self.t == Token::Eof {
                return self.fail("missing } after class body");
            }
            let pos = self.at;
            let mut is_static = false;
            if self.is_word("static") && !self.ahead(false).starts_with(['(', '=', ';', '}']) {
                self.next()?;
                is_static = true;
                if self.is("{") {
                    let f = self.thunk(|p| p.body())?;
                    c.items.push(PropDef { pos, key: PKey::Name(0), kind: PKind::Static, is_static, val: Some(f) });
                    continue;
                }
            }
            let (kind, is_async, gener) = self.prefix()?;
            let key = self.prop_key()?;
            if kind != PKind::Value || is_async || gener || self.is("(") {
                let name = if let PKey::Name(n) | PKey::Private(n) = key { Some(n) } else { None };
                let ctor = matches!(key, PKey::Name(CONSTRUCTOR)) && !is_static && kind == PKind::Value;
                let f = Fun { name: if ctor { c.name } else { name }, method: true, is_async, gener, ctor: if ctor { 1 + c.base.is_some() as u8 } else { 0 }, ..Default::default() };
                let f = self.function(f, pos)?;
                if ctor {
                    if c.ctor.replace(f).is_some() {
                        return self.fail("a class may only have one constructor");
                    }
                    continue;
                }
                c.items.push(PropDef { pos, key, kind: if kind == PKind::Value { PKind::Method } else { kind }, is_static, val: Some(Node { pos, e: Expr::Func(f) }) });
            } else {
                // a field: its value is computed by a function of its own, with the new object as `this`
                let val = if self.is("=") {
                    self.next()?;
                    Some(self.thunk(|p| {
                        let e = p.assign(true)?;
                        Ok(vec![Stmt { pos: e.pos, s: StmtKind::Return(Some(e)) }])
                    })?)
                } else {
                    None
                };
                self.semi()?;
                c.items.push(PropDef { pos, key, kind: PKind::Field, is_static, val });
            }
        }
        self.next()?;
        self.funs.last_mut().unwrap().strict = was;
        c.src = (from, self.end);
        self.depth -= 1;
        Ok(c)
    }
    fn thunk(&mut self, f: impl FnOnce(&mut Self) -> R<Vec<Stmt>>) -> R<Node> {
        let pos = self.at;
        self.funs.push(Ctx { seen: self.captured.len(), strict: true, ..Default::default() });
        let body = f(self)?;
        let f = Fun { body, method: true, src: (pos, self.end), ..Default::default() };
        Ok(Node { pos, e: Expr::Func(Rc::new(self.close(f))) })
    }
}
