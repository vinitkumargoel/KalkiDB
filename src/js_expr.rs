//! Compiles expressions.
use super::*;

impl<'f> Comp<'f> {
    /// Computes something for what it does only.
    pub(super) fn effect(&mut self, e: &'f Node) -> R<()> {
        match &e.e {
            E::Step(inc, _, x) => self.step(*inc, true, x)?,
            E::Paren(x) => return self.effect(x),
            E::Seq(v) => return v.iter().try_for_each(|x| self.effect(x)),
            _ => self.expr(e)?,
        }
        self.emit(Op::Pop);
        Ok(())
    }
    /// The value of a throw, which leaves the place of the statement unless it makes a new one.
    pub(super) fn expr_at(&mut self, e: &'f Node, pos: u32) -> R<()> {
        self.mark(pos);
        self.expr(e)
    }
    pub(super) fn named(&mut self, e: &'f Node, hint: Option<Name>) -> R<()> {
        match &e.e {
            E::Func(f) if f.name.is_none() => self.closure(f, hint),
            E::Class(c) if c.name.is_none() => self.class(c, hint),
            _ => self.expr(e),
        }
    }
    pub(super) fn list(&mut self, v: &'f [Node]) -> R<()> {
        self.emit(Op::NewArr);
        for x in v {
            if let E::Spread(y) = &x.e {
                self.mark(x.pos);
                let x = y;
                self.expr(x)?;
                self.describe(x);
                self.emit(Op::ArrSpread);
            } else {
                self.part(x)?;
                self.emit(Op::ArrPush);
            }
        }
        Ok(())
    }
    /// An argument, or a part of an array.
    pub(super) fn part(&mut self, x: &'f Node) -> R<()> {
        if !matches!(x.e, E::Num(_) | E::Str(_) | E::Bool(_) | E::Null) {
            self.mark(x.pos);
        }
        self.expr(x)
    }
    /// A function to call and its `this`.
    pub(super) fn callee(&mut self, e: &'f Node) -> R<()> {
        match &e.e {
            E::Paren(x) if matches!(x.e, E::Dot(..) | E::Index(..)) => self.callee(x),
            E::Dot(o, k, opt, _) if !matches!(o.e, E::Super) => {
                self.expr(o)?;
                self.optional(*opt);
                self.describe(o);
                self.emit(Op::GetMethod(*k));
                Ok(())
            }
            E::Index(o, k, opt) if !matches!(o.e, E::Super) => {
                self.expr(o)?;
                self.optional(*opt);
                self.expr(k)?;
                self.describe(o);
                self.emit(Op::GetElemMethod);
                Ok(())
            }
            E::Dot(..) | E::Index(..) => {
                self.expr(e)?;
                self.emit(Op::This);
                Ok(())
            }
            _ => {
                self.expr(e)?;
                // eval runs code of the function it stands in
                self.emit(if matches!(e.e, E::Name(2)) { Op::This } else { Op::Undef });
                Ok(())
            }
        }
    }
    pub(super) fn optional(&mut self, opt: bool) {
        if opt {
            let j = self.emit(Op::JmpNone(0));
            self.f().chains.last_mut().unwrap().push(j);
        }
    }
    pub(super) fn step(&mut self, inc: bool, before: bool, x: &'f Node) -> R<()> {
        let o = if inc { Op::Inc } else { Op::Dec };
        match &x.e {
            E::Name(n) => {
                self.load(*n);
                if !before {
                    self.emit(Op::ToNumeric);
                    self.emit(Op::Dup);
                }
                self.emit(o);
                self.store(*n, false);
                if !before {
                    self.emit(Op::Pop);
                }
            }
            E::Dot(ob, k, ..) if !matches!(ob.e, E::Super) => {
                self.expr(ob)?;
                self.describe(ob);
                self.emit(Op::PeekProp(*k));
                if !before {
                    self.emit(Op::ToNumeric);
                    self.emit(Op::Ins2);
                }
                self.emit(o);
                self.emit(Op::SetProp(*k));
                if !before {
                    self.emit(Op::Pop);
                }
            }
            E::Index(ob, k, _) if !matches!(ob.e, E::Super) => {
                self.expr(ob)?;
                self.expr(k)?;
                self.emit(Op::ToKey);
                self.emit(Op::Dup2);
                self.describe(ob);
                self.emit(Op::GetElem);
                if !before {
                    self.emit(Op::ToNumeric);
                    self.emit(Op::Ins3);
                }
                self.emit(o);
                self.emit(Op::SetElem);
                if !before {
                    self.emit(Op::Pop);
                }
            }
            _ => return Err(Bad { msg: "invalid increment/decrement operand".into(), pos: x.pos }),
        }
        Ok(())
    }
    pub(super) fn assign(&mut self, k: Set, t: &'f Node, v: &'f Node) -> R<()> {
        let hint = if let E::Name(n) = t.e { Some(n) } else { None };
        // the target's object and key, then its value when that is needed
        match &t.e {
            E::Name(n) => {
                if k != Set::Plain {
                    self.load(*n);
                }
            }
            E::Dot(o, p, ..) => {
                if matches!(o.e, E::Super) {
                    let l = self.lit(Lit::Str(Text::new(&self.names[*p as usize])));
                    self.emit(Op::Str(l));
                    if k != Set::Plain {
                        self.emit(Op::Dup);
                        self.emit(Op::GetSuper);
                    }
                } else {
                    self.expr(o)?;
                    if k != Set::Plain {
                        self.describe(o);
                        self.emit(Op::PeekProp(*p));
                    }
                }
            }
            E::Index(o, p, _) => {
                if matches!(o.e, E::Super) {
                    self.expr(p)?;
                    self.emit(Op::ToKey);
                    if k != Set::Plain {
                        self.emit(Op::Dup);
                        self.emit(Op::GetSuper);
                    }
                } else {
                    self.expr(o)?;
                    self.expr(p)?;
                    if k != Set::Plain {
                        self.emit(Op::ToKey);
                        self.emit(Op::Dup2);
                        self.describe(o);
                        self.emit(Op::GetElem);
                    }
                }
            }
            _ => return Err(Bad { msg: "invalid assignment left-hand side".into(), pos: t.pos }),
        }
        let mut short = None;
        match k {
            Set::Plain => self.named(v, hint)?,
            Set::Bin(b) => {
                self.expr(v)?;
                self.emit(Op::Bin(b));
            }
            Set::Logic(l) => {
                short = Some(self.emit(match l {
                    Logic::And => Op::JmpFKeep(0),
                    Logic::Or => Op::JmpTKeep(0),
                    Logic::Nullish => Op::JmpValKeep(0),
                }));
                self.named(v, hint)?;
            }
        }
        let under = match &t.e {
            E::Name(n) => {
                self.store(*n, false);
                0
            }
            E::Dot(o, ..) if matches!(o.e, E::Super) => {
                self.emit(Op::SetSuper);
                1
            }
            E::Index(o, ..) if matches!(o.e, E::Super) => {
                self.emit(Op::SetSuper);
                1
            }
            E::Dot(o, p, ..) => {
                self.describe(o);
                self.emit(Op::SetProp(*p));
                1
            }
            E::Index(o, ..) => {
                self.describe(o);
                self.emit(Op::SetElem);
                2
            }
            _ => unreachable!(),
        };
        if let Some(j) = short {
            if under == 0 {
                self.land(j);
            } else {
                let over = self.emit(Op::Jmp(0));
                self.land(j);
                for _ in 0..under {
                    self.emit(Op::Nip);
                }
                self.land(over);
            }
        }
        Ok(())
    }
    pub(super) fn expr(&mut self, n: &'f Node) -> R<()> {
        match &n.e {
            E::Num(d) => {
                if *d as i32 as f64 == *d && !(*d == 0.0 && d.is_sign_negative()) {
                    self.emit(Op::Int(*d as i32));
                } else {
                    let l = self.lit(Lit::Num(*d));
                    self.emit(Op::Num(l));
                }
            }
            E::Big(s) => {
                let l = self.lit(Lit::Str(Text::new(s)));
                self.emit(Op::Big(l));
            }
            E::Str(s) => {
                let l = self.lit(Lit::Str(s.clone()));
                self.emit(Op::Str(l));
            }
            E::Regex(b, f) => {
                if let Err(m) = crate::js_text::regex(b, f) {
                    return Err(Bad { msg: m, pos: n.pos });
                }
                let l = self.lit(Lit::Regex(b.clone(), f.clone()));
                self.emit(Op::Regex(l));
            }
            E::Tpl(t, v) => {
                for (i, (c, _)) in t.iter().enumerate() {
                    let Some(c) = c else { return Err(Bad { msg: "malformed escape sequence in a template".into(), pos: n.pos }) };
                    if i == 0 || c.len() > 0 {
                        let l = self.lit(Lit::Str(c.clone()));
                        self.emit(Op::Str(l));
                        if i > 0 {
                            self.emit(Op::Bin(Bin::Add));
                        }
                    }
                    if let Some(x) = v.get(i) {
                        self.expr(x)?;
                        self.emit(Op::ToStr);
                        self.emit(Op::Bin(Bin::Add));
                    }
                }
            }
            E::Tagged(f, t, v) => {
                self.callee(f)?;
                let l = self.lit(Lit::Tpl(t.clone()));
                self.emit(Op::Tpl(l));
                for x in v {
                    self.expr(x)?;
                }
                self.mark(f.pos);
                self.describe(f);
                self.emit(Op::Call(v.len() as u32 + 1));
            }
            E::Name(x) => self.load(*x),
            E::This => {
                self.emit(Op::This);
            }
            E::Super => return Err(Bad { msg: "unexpected token: keyword 'super'".into(), pos: n.pos }),
            E::NewTarget => {
                self.emit(Op::NewTarget);
            }
            E::Null => {
                self.emit(Op::Null);
            }
            E::Bool(b) => {
                self.emit(Op::Bool(*b));
            }
            E::Paren(x) => self.expr(x)?,
            E::Arr(v) => {
                self.emit(Op::NewArr);
                for x in v {
                    match x {
                        None => {
                            self.emit(Op::ArrHole);
                        }
                        Some(Node { e: E::Spread(x), pos }) => {
                            self.mark(*pos);
                            self.expr(x)?;
                            self.describe(x);
                            self.emit(Op::ArrSpread);
                        }
                        Some(x) => {
                            self.part(x)?;
                            self.emit(Op::ArrPush);
                        }
                    }
                }
            }
            E::Obj(v) => {
                self.emit(Op::NewObj);
                for d in v {
                    self.mark(d.pos);
                    let val = d.val.as_ref().unwrap();
                    match (d.kind, &d.key) {
                        (PKind::Cover, _) => return Err(Bad { msg: "missing : after property id".into(), pos: d.pos }),
                        (PKind::Spread, _) => {
                            self.expr(val)?;
                            self.emit(Op::CopyProps);
                        }
                        (PKind::Value, PKey::Name(k)) => {
                            self.named(val, Some(*k))?;
                            self.emit(Op::InitProp(*k));
                        }
                        (k, key) => {
                            self.key(key)?;
                            self.expr(val)?;
                            self.emit(Op::InitElem(match k {
                                PKind::Get => Def::Get,
                                PKind::Set => Def::Set,
                                PKind::Method => Def::Method,
                                _ => Def::Value,
                            }));
                        }
                    }
                }
            }
            E::Func(f) => self.closure(f, None)?,
            E::Class(c) => self.class(c, None)?,
            E::Un(Un::Delete, x) => {
                let mut x = &**x;
                while let E::Paren(y) = &x.e {
                    x = y;
                }
                let chain = if let E::Chain(y) = &x.e {
                    x = y;
                    self.f().chains.push(vec![]);
                    true
                } else {
                    false
                };
                match &x.e {
                    E::Dot(o, k, opt, _) => {
                        self.expr(o)?;
                        self.optional(*opt);
                        let l = self.lit(Lit::Str(Text::new(&self.names[*k as usize])));
                        self.emit(Op::Str(l));
                        self.describe(o);
                        self.emit(Op::DelElem);
                    }
                    E::Index(o, k, opt) => {
                        self.expr(o)?;
                        self.optional(*opt);
                        self.expr(k)?;
                        self.describe(o);
                        self.emit(Op::DelElem);
                    }
                    _ => {
                        self.effect(x)?;
                        self.emit(Op::Bool(true));
                    }
                }
                if chain {
                    for j in self.f().chains.pop().unwrap() {
                        self.land(j);
                    }
                }
            }
            E::Un(Un::Typeof, x) if matches!(x.e, E::Name(_)) => {
                let E::Name(name) = x.e else { unreachable!() };
                self.load(name);
                let c = &mut self.f().code;
                if let Some(o @ (Op::GetGlobal(_) | Op::Obj)) = c.ops.last_mut() {
                    *o = Op::TypeofGlobal(name);
                } else {
                    self.emit(Op::Typeof);
                }
            }
            E::Un(Un::Neg, x) if matches!(x.e, E::Num(_)) => {
                let E::Num(d) = x.e else { unreachable!() };
                let l = self.lit(Lit::Num(-d));
                self.emit(Op::Num(l));
            }
            E::Un(k, x) => {
                self.expr(x)?;
                match k {
                    Un::Neg => self.emit(Op::Neg),
                    Un::Plus => self.emit(Op::Plus),
                    Un::Not => self.emit(Op::Not),
                    Un::BitNot => self.emit(Op::BitNot),
                    Un::Typeof => self.emit(Op::Typeof),
                    Un::Void => {
                        self.emit(Op::Pop);
                        self.emit(Op::Undef)
                    }
                    Un::Delete => unreachable!(),
                };
            }
            E::Step(inc, before, x) => self.step(*inc, *before, x)?,
            E::Bin(k, a, b) => {
                self.expr(a)?;
                self.expr(b)?;
                if *k == Bin::Inst || *k == Bin::In {
                    self.describe(b);
                }
                self.emit(Op::Bin(*k));
            }
            E::Logic(k, a, b) => {
                self.expr(a)?;
                let j = self.emit(match k {
                    Logic::And => Op::JmpFKeep(0),
                    Logic::Or => Op::JmpTKeep(0),
                    Logic::Nullish => Op::JmpValKeep(0),
                });
                self.expr(b)?;
                self.land(j);
            }
            E::Set(k, t, v) => self.assign(*k, t, v)?,
            E::SetPat(p, v) => {
                self.expr(v)?;
                self.emit(Op::Dup);
                self.describe(v);
                self.pattern(p, false)?;
            }
            E::Cond(c) => {
                self.expr(&c[0])?;
                let j = self.emit(Op::JmpF(0));
                self.expr(&c[1])?;
                let k = self.emit(Op::Jmp(0));
                self.land(j);
                self.expr(&c[2])?;
                self.land(k);
            }
            E::Call(f, a, opt, open) => {
                if matches!(f.e, E::Super) {
                    self.list(a)?;
                    self.mark(n.pos);
                    self.emit(Op::SuperCall);
                    return Ok(());
                }
                self.callee(f)?;
                if *opt {
                    let j = self.emit(Op::JmpNone2(0));
                    self.f().chains.last_mut().unwrap().push(j);
                }
                let spread = a.iter().any(|x| matches!(x.e, E::Spread(_)));
                if spread {
                    self.list(a)?;
                } else {
                    for x in a {
                        self.part(x)?;
                    }
                }
                // where the name of what is called stands
                let starts = self.f().starts;
                self.mark(match &f.e {
                    E::Dot(_, _, _, at) => *at,
                    E::Name(_) if a.is_empty() || f.pos != starts => f.pos,
                    _ => *open,
                });
                self.describe(f);
                self.emit(if spread { Op::CallArr } else { Op::Call(a.len() as u32) });
            }
            E::New(f, a) => {
                self.expr(f)?;
                let spread = a.iter().any(|x| matches!(x.e, E::Spread(_)));
                if spread {
                    self.list(a)?;
                } else {
                    for x in a {
                        self.part(x)?;
                    }
                }
                self.mark(n.pos);
                self.describe(f);
                self.emit(if spread { Op::NewSpread } else { Op::New(a.len() as u32) });
            }
            E::Dot(o, k, opt, _) => {
                if matches!(o.e, E::Super) {
                    let l = self.lit(Lit::Str(Text::new(&self.names[*k as usize])));
                    self.emit(Op::Str(l));
                    self.emit(Op::GetSuper);
                    return Ok(());
                }
                self.expr(o)?;
                self.optional(*opt);
                self.describe(o);
                self.emit(Op::GetProp(*k));
            }
            E::Index(o, k, opt) => {
                if matches!(o.e, E::Super) {
                    self.expr(k)?;
                    self.emit(Op::GetSuper);
                    return Ok(());
                }
                self.expr(o)?;
                self.optional(*opt);
                if let E::Str(t) = &k.e
                    && t.index().is_none()
                    && matches!(t, Text::A(_))
                {
                    let p = self.name(&t.string());
                    self.describe(o);
                    self.emit(Op::GetProp(p));
                    return Ok(());
                }
                self.expr(k)?;
                self.describe(o);
                self.emit(Op::GetElem);
            }
            E::Chain(x) => {
                self.f().chains.push(vec![]);
                self.expr(x)?;
                for j in self.f().chains.pop().unwrap() {
                    self.land(j);
                }
            }
            E::Spread(_) => return Err(Bad { msg: "expected expression, got '...'".into(), pos: n.pos }),
            E::Seq(v) => {
                let (last, first) = v.split_last().unwrap();
                for x in first {
                    self.effect(x)?;
                }
                self.expr(last)?;
            }
            E::Yield(v, all) => {
                match v {
                    Some(v) => self.expr(v)?,
                    None => {
                        self.emit(Op::Undef);
                    }
                }
                if *all {
                    let t = self.slot()?;
                    if let Some(v) = v {
                        self.describe(v);
                    }
                    self.emit(Op::GetIter(t));
                    let top = self.here();
                    let done = self.emit(Op::IterNext(t as u16, 0));
                    self.emit(Op::Yield);
                    self.emit(Op::Pop);
                    self.emit(Op::Jmp(top));
                    self.land(done);
                    self.emit(Op::Ended);
                } else {
                    self.emit(Op::Yield);
                }
            }
            E::Await(x) => {
                self.expr(x)?;
                self.emit(Op::Await);
            }
        }
        Ok(())
    }
}
