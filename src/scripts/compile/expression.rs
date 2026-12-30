//! Compiles expressions.
use crate::scripts::compile::code::{Def, Lit, Op};
use crate::scripts::compile::{Comp, R};
use crate::scripts::library::regexp;
use crate::scripts::parse::Bad;
use crate::scripts::parse::tree::{Bin, Expr, Logic, Name, Node, PKey, PKind, PropDef, Set, Text, Un};

impl<'f> Comp<'f> {
    /// Computes something for what it does only.
    pub(super) fn effect(&mut self, e: &'f Node) -> R<()> {
        match &e.e {
            Expr::Step(inc, _, x) => self.step(*inc, true, x)?,
            Expr::Paren(x) => return self.effect(x),
            Expr::Seq(v) => return v.iter().try_for_each(|x| self.effect(x)),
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
            Expr::Func(f) if f.name.is_none() => self.closure(f, hint),
            Expr::Class(c) if c.name.is_none() => self.class(c, hint),
            _ => self.expr(e),
        }
    }
    pub(super) fn list(&mut self, v: &'f [Node]) -> R<()> {
        self.emit(Op::NewArr);
        for x in v {
            self.element(x)?;
        }
        Ok(())
    }
    /// Adds one thing written in an array or a list of arguments to the array on the stack.
    fn element(&mut self, x: &'f Node) -> R<()> {
        if let Expr::Spread(y) = &x.e {
            self.mark(x.pos);
            self.expr(y)?;
            self.describe(y);
            self.emit(Op::ArrSpread);
        } else {
            self.part(x)?;
            self.emit(Op::ArrPush);
        }
        Ok(())
    }
    /// The arguments of a call, one by one. True: one of them is spread, so all are in one array.
    fn args(&mut self, a: &'f [Node]) -> R<bool> {
        let spread = a.iter().any(|x| matches!(x.e, Expr::Spread(_)));
        if spread {
            self.list(a)?;
        } else {
            a.iter().try_for_each(|x| self.part(x))?;
        }
        Ok(spread)
    }
    /// An argument, or a part of an array.
    pub(super) fn part(&mut self, x: &'f Node) -> R<()> {
        if !matches!(x.e, Expr::Num(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Null) {
            self.mark(x.pos);
        }
        self.expr(x)
    }
    /// A function to call and its `this`.
    pub(super) fn callee(&mut self, e: &'f Node) -> R<()> {
        match &e.e {
            Expr::Paren(x) if matches!(x.e, Expr::Dot(..) | Expr::Index(..)) => self.callee(x),
            Expr::Dot(o, k, opt, _) if !matches!(o.e, Expr::Super) => {
                self.expr(o)?;
                self.optional(*opt);
                self.describe(o);
                self.emit(Op::GetMethod(*k));
                Ok(())
            }
            Expr::Index(o, k, opt) if !matches!(o.e, Expr::Super) => {
                self.expr(o)?;
                self.optional(*opt);
                self.expr(k)?;
                self.describe(o);
                self.emit(Op::GetElemMethod);
                Ok(())
            }
            Expr::Dot(..) | Expr::Index(..) => {
                self.expr(e)?;
                self.emit(Op::This);
                Ok(())
            }
            _ => {
                self.expr(e)?;
                // eval runs code of the function it stands in
                self.emit(if matches!(e.e, Expr::Name(2)) { Op::This } else { Op::Undef });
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
            Expr::Name(n) => {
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
            Expr::Dot(ob, k, ..) if !matches!(ob.e, Expr::Super) => {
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
            Expr::Index(ob, k, _) if !matches!(ob.e, Expr::Super) => {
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
        let hint = if let Expr::Name(n) = t.e { Some(n) } else { None };
        self.assigned(k != Set::Plain, t)?;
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
            Expr::Name(n) => {
                self.store(*n, false);
                0
            }
            Expr::Dot(o, ..) if matches!(o.e, Expr::Super) => {
                self.emit(Op::SetSuper);
                1
            }
            Expr::Index(o, ..) if matches!(o.e, Expr::Super) => {
                self.emit(Op::SetSuper);
                1
            }
            Expr::Dot(o, p, ..) => {
                self.describe(o);
                self.emit(Op::SetProp(*p));
                1
            }
            Expr::Index(o, ..) => {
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
    /// Puts the object and key of what is assigned to on the stack, and its value when that is read first.
    fn assigned(&mut self, read: bool, t: &'f Node) -> R<()> {
        match &t.e {
            Expr::Name(n) => {
                if read {
                    self.load(*n);
                }
            }
            Expr::Dot(o, p, ..) => {
                if matches!(o.e, Expr::Super) {
                    self.push_name(*p);
                    if read {
                        self.emit(Op::Dup);
                        self.emit(Op::GetSuper);
                    }
                } else {
                    self.expr(o)?;
                    if read {
                        self.describe(o);
                        self.emit(Op::PeekProp(*p));
                    }
                }
            }
            Expr::Index(o, p, _) => {
                if matches!(o.e, Expr::Super) {
                    self.expr(p)?;
                    self.emit(Op::ToKey);
                    if read {
                        self.emit(Op::Dup);
                        self.emit(Op::GetSuper);
                    }
                } else {
                    self.expr(o)?;
                    self.expr(p)?;
                    if read {
                        self.emit(Op::ToKey);
                        self.emit(Op::Dup2);
                        self.describe(o);
                        self.emit(Op::GetElem);
                    }
                }
            }
            _ => return Err(Bad { msg: "invalid assignment left-hand side".into(), pos: t.pos }),
        }
        Ok(())
    }
    pub(super) fn expr(&mut self, n: &'f Node) -> R<()> {
        match &n.e {
            Expr::Num(_) | Expr::Big(_) | Expr::Str(_) | Expr::Regex(..) | Expr::Null | Expr::Bool(_) => self.literal(n)?,
            Expr::Tpl(t, v) => self.template(t, v, n.pos)?,
            Expr::Tagged(f, t, v) => self.tagged(f, t, v)?,
            Expr::Name(x) => self.load(*x),
            Expr::This => {
                self.emit(Op::This);
            }
            Expr::Super => return Err(Bad { msg: "unexpected token: keyword 'super'".into(), pos: n.pos }),
            Expr::NewTarget => {
                self.emit(Op::NewTarget);
            }
            Expr::Paren(x) => self.expr(x)?,
            Expr::Arr(v) => {
                self.emit(Op::NewArr);
                for x in v {
                    match x {
                        None => {
                            self.emit(Op::ArrHole);
                        }
                        Some(x) => self.element(x)?,
                    }
                }
            }
            Expr::Obj(v) => self.object(v)?,
            Expr::Func(f) => self.closure(f, None)?,
            Expr::Class(c) => self.class(c, None)?,
            Expr::Un(Un::Delete, x) => self.delete(x)?,
            Expr::Un(k, x) => self.unary(*k, x)?,
            Expr::Step(inc, before, x) => self.step(*inc, *before, x)?,
            Expr::Bin(k, a, b) => {
                self.expr(a)?;
                self.expr(b)?;
                if *k == Bin::Inst || *k == Bin::In {
                    self.describe(b);
                }
                self.emit(Op::Bin(*k));
            }
            Expr::Logic(k, a, b) => self.logic(*k, a, b)?,
            Expr::Set(k, t, v) => self.assign(*k, t, v)?,
            Expr::SetPat(p, v) => {
                self.expr(v)?;
                self.emit(Op::Dup);
                self.describe(v);
                self.pattern(p, false)?;
            }
            Expr::Cond(c) => {
                self.expr(&c[0])?;
                let j = self.emit(Op::JmpF(0));
                self.expr(&c[1])?;
                let k = self.emit(Op::Jmp(0));
                self.land(j);
                self.expr(&c[2])?;
                self.land(k);
            }
            Expr::Call(f, a, opt, open) => self.call(n.pos, f, a, *opt, *open)?,
            Expr::New(f, a) => self.new_object(n.pos, f, a)?,
            Expr::Dot(o, k, opt, _) => {
                if matches!(o.e, Expr::Super) {
                    self.push_name(*k);
                    self.emit(Op::GetSuper);
                    return Ok(());
                }
                self.expr(o)?;
                self.optional(*opt);
                self.describe(o);
                self.emit(Op::GetProp(*k));
            }
            Expr::Index(o, k, opt) => self.index(o, k, *opt)?,
            Expr::Chain(x) => {
                self.f().chains.push(vec![]);
                self.expr(x)?;
                for j in self.f().chains.pop().unwrap() {
                    self.land(j);
                }
            }
            Expr::Spread(_) => return Err(Bad { msg: "expected expression, got '...'".into(), pos: n.pos }),
            Expr::Seq(v) => {
                let (last, first) = v.split_last().unwrap();
                for x in first {
                    self.effect(x)?;
                }
                self.expr(last)?;
            }
            Expr::Yield(v, all) => self.yield_expr(v, *all)?,
            Expr::Await(x) => {
                self.expr(x)?;
                self.emit(Op::Await);
            }
        }
        Ok(())
    }
    /// The second value is computed only when the first does not decide.
    fn logic(&mut self, k: Logic, a: &'f Node, b: &'f Node) -> R<()> {
        self.expr(a)?;
        let j = self.emit(match k {
            Logic::And => Op::JmpFKeep(0),
            Logic::Or => Op::JmpTKeep(0),
            Logic::Nullish => Op::JmpValKeep(0),
        });
        self.expr(b)?;
        self.land(j);
        Ok(())
    }
    fn tagged(&mut self, f: &'f Node, t: &'f [(Option<Text>, Text)], v: &'f [Node]) -> R<()> {
        self.callee(f)?;
        let l = self.lit(Lit::Tpl(t.to_vec()));
        self.emit(Op::Tpl(l));
        for x in v {
            self.expr(x)?;
        }
        self.mark(f.pos);
        self.describe(f);
        self.emit(Op::Call(v.len() as u32 + 1));
        Ok(())
    }
    fn index(&mut self, o: &'f Node, k: &'f Node, opt: bool) -> R<()> {
        if matches!(o.e, Expr::Super) {
            self.expr(k)?;
            self.emit(Op::GetSuper);
            return Ok(());
        }
        self.expr(o)?;
        self.optional(opt);
        if let Expr::Str(t) = &k.e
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
        Ok(())
    }
    fn template(&mut self, t: &'f [(Option<Text>, Text)], v: &'f [Node], pos: u32) -> R<()> {
        for (i, (c, _)) in t.iter().enumerate() {
            let Some(c) = c else { return Err(Bad { msg: "malformed escape sequence in a template".into(), pos }) };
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
        Ok(())
    }
    fn object(&mut self, v: &'f [PropDef]) -> R<()> {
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
        Ok(())
    }
    fn delete(&mut self, x: &'f Node) -> R<()> {
        let mut x = x;
        while let Expr::Paren(y) = &x.e {
            x = y;
        }
        let chain = if let Expr::Chain(y) = &x.e {
            x = y;
            self.f().chains.push(vec![]);
            true
        } else {
            false
        };
        match &x.e {
            Expr::Dot(o, k, opt, _) => {
                self.expr(o)?;
                self.optional(*opt);
                self.push_name(*k);
                self.describe(o);
                self.emit(Op::DelElem);
            }
            Expr::Index(o, k, opt) => {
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
        Ok(())
    }
    fn literal(&mut self, n: &'f Node) -> R<()> {
        match &n.e {
            Expr::Num(d) => {
                if *d as i32 as f64 == *d && !(*d == 0.0 && d.is_sign_negative()) {
                    self.emit(Op::Int(*d as i32));
                } else {
                    let l = self.lit(Lit::Num(*d));
                    self.emit(Op::Num(l));
                }
            }
            Expr::Big(s) => {
                let l = self.lit(Lit::Str(Text::new(s)));
                self.emit(Op::Big(l));
            }
            Expr::Str(s) => {
                let l = self.lit(Lit::Str(s.clone()));
                self.emit(Op::Str(l));
            }
            Expr::Regex(b, f) => {
                if let Err(m) = regexp::regex(b, f) {
                    return Err(Bad { msg: m, pos: n.pos });
                }
                let l = self.lit(Lit::Regex(b.clone(), f.clone()));
                self.emit(Op::Regex(l));
            }
            Expr::Null => {
                self.emit(Op::Null);
            }
            Expr::Bool(b) => {
                self.emit(Op::Bool(*b));
            }
            _ => unreachable!(),
        }
        Ok(())
    }
    fn unary(&mut self, k: Un, x: &'f Node) -> R<()> {
        match (k, &x.e) {
            (Un::Typeof, &Expr::Name(name)) => {
                self.load(name);
                let c = &mut self.f().code;
                if let Some(o @ (Op::GetGlobal(_) | Op::Obj)) = c.ops.last_mut() {
                    *o = Op::TypeofGlobal(name);
                } else {
                    self.emit(Op::Typeof);
                }
                return Ok(());
            }
            (Un::Neg, &Expr::Num(d)) => {
                let l = self.lit(Lit::Num(-d));
                self.emit(Op::Num(l));
                return Ok(());
            }
            _ => {}
        }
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
        Ok(())
    }
    /// `pos`: where the call starts, `open`: where its bracket stands.
    fn call(&mut self, pos: u32, f: &'f Node, a: &'f [Node], opt: bool, open: u32) -> R<()> {
        if matches!(f.e, Expr::Super) {
            self.list(a)?;
            self.mark(pos);
            self.emit(Op::SuperCall);
            return Ok(());
        }
        self.callee(f)?;
        if opt {
            let j = self.emit(Op::JmpNone2(0));
            self.f().chains.last_mut().unwrap().push(j);
        }
        let spread = self.args(a)?;
        // where the name of what is called stands
        let starts = self.f().starts;
        self.mark(match &f.e {
            Expr::Dot(_, _, _, at) => *at,
            Expr::Name(_) if a.is_empty() || f.pos != starts => f.pos,
            _ => open,
        });
        self.describe(f);
        self.emit(if spread { Op::CallArr } else { Op::Call(a.len() as u32) });
        Ok(())
    }
    fn new_object(&mut self, pos: u32, f: &'f Node, a: &'f [Node]) -> R<()> {
        self.expr(f)?;
        let spread = self.args(a)?;
        self.mark(pos);
        self.describe(f);
        self.emit(if spread { Op::NewSpread } else { Op::New(a.len() as u32) });
        Ok(())
    }
    /// `all`: hands on everything that another iterator gives.
    fn yield_expr(&mut self, v: &'f Option<Box<Node>>, all: bool) -> R<()> {
        match v {
            Some(v) => self.expr(v)?,
            None => {
                self.emit(Op::Undef);
            }
        }
        if all {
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
        Ok(())
    }
}
