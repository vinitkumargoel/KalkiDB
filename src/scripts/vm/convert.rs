//! Conversions between values, and operators.
use crate::scripts::library::{Class, number};
use crate::scripts::number_text;
use crate::scripts::parse::tree::{Bin, Text};
use crate::scripts::vm::name::{HAS_INSTANCE, Key, TO_PRIMITIVE, key};
use crate::scripts::vm::text::Chars;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{EN, Id, Kind, LAZY};
use crate::scripts::vm::{Js, R};
use std::collections::HashSet;

impl Js<'_> {
    pub fn type_of(&self, v: Val) -> &'static str {
        match v {
            Undef | Hole | Cell(_) => "undefined",
            Null => "object",
            Bool(_) => "boolean",
            Num(_) => "number",
            Str(_) => "string",
            Sym(_) => "symbol",
            Big(_) => "bigint",
            Obj(_) if self.callable(v) => "function",
            Obj(_) => "object",
        }
    }
    #[inline]
    pub fn truthy(&self, v: Val) -> bool {
        match v {
            Undef | Null | Hole => false,
            Bool(b) => b,
            Num(d) => d != 0.0 && !d.is_nan(),
            Str(s) => self.len(s) > 0,
            Big(b) => self.big(b) != 0,
            _ => true,
        }
    }
    pub fn big(&self, b: Id) -> i128 {
        if let Kind::Big(b) = &self.o(b).kind { **b } else { 0 }
    }
    pub fn new_big(&mut self, n: Option<i128>) -> R<Val> {
        match n {
            Some(n) => Ok(Big(self.make(Kind::Big(Box::new(n)), 0)?)),
            None => self.range_error("BigInt is too large to allocate"),
        }
    }
    /// An object as a plain value; `hint` says what is wanted: string, number or default.
    pub fn primitive(&mut self, v: Val, hint: &str) -> R<Val> {
        let Obj(o) = v else { return Ok(v) };
        let f = self.get(v, TO_PRIMITIVE)?;
        if !matches!(f, Undef | Null) {
            let h = self.str(hint)?;
            let r = self.call(f, v, &[h])?;
            if !matches!(r, Obj(_)) {
                return Ok(r);
            }
            return self.type_error("can't convert object to primitive type");
        }
        let text = hint == "string" || hint == "default" && matches!(self.o(o).kind, Kind::Date(_));
        for k in if text { [key::TO_STRING, key::VALUE_OF] } else { [key::VALUE_OF, key::TO_STRING] } {
            let f = self.get(v, k)?;
            if self.callable(f) {
                let r = self.call(f, v, &[])?;
                if !matches!(r, Obj(_)) {
                    return Ok(r);
                }
            }
        }
        let a = self.about();
        self.type_error(format!(
            "can't convert {} to {}",
            if a.is_empty() { "object" } else { &a },
            if text {
                "string"
            } else if hint == "number" {
                "number"
            } else {
                "primitive type"
            }
        ))
    }
    pub fn to_string(&mut self, v: Val) -> R<Id> {
        let s = match v {
            Str(s) => return Ok(s),
            Num(d) if (0.0..10.0).contains(&d) && d.fract() == 0.0 => return self.text(Text::A(Box::new([b'0' + d as u8]))),
            Num(d) => number_text::show(d),
            Undef | Hole | Cell(_) => "undefined".into(),
            Null => "null".into(),
            Bool(b) => b.to_string(),
            Big(b) => self.big(b).to_string(),
            Sym(_) => return self.type_error("can't convert symbol to string"),
            Obj(_) => {
                let p = self.primitive(v, "string")?;
                return self.to_string(p);
            }
        };
        self.text(Text::A(s.into_bytes().into()))
    }
    pub fn to_number(&mut self, v: Val) -> R<f64> {
        Ok(match v {
            Num(d) => d,
            Undef | Hole | Cell(_) => f64::NAN,
            Null => 0.0,
            Bool(b) => b as u8 as f64,
            Str(s) => number_text::read(&self.string(s)?),
            Sym(_) => return self.type_error("can't convert symbol to number"),
            Big(_) => return self.type_error("can't convert BigInt to number"),
            Obj(_) => {
                let p = self.primitive(v, "number")?;
                return self.to_number(p);
            }
        })
    }
    pub fn to_int(&mut self, v: Val) -> R<f64> {
        let d = self.to_number(v)?;
        Ok(if d.is_nan() { 0.0 } else { d.trunc() + 0.0 })
    }
    pub fn to_key(&mut self, v: Val) -> R<Key> {
        Ok(match v {
            Num(d) if (0.0..1e9).contains(&d) && d.fract() == 0.0 => Key::index(d as u32),
            Sym(k) => k,
            Str(s) => {
                self.reads(s)?;
                self.flat(s);
                let Chars::Flat(t) = &self.vm.strs[s as usize].s else { unreachable!() };
                if let Some(i) = t.index() {
                    return Ok(Key::index(i));
                }
                // spares a copy when the name is known
                if let Some(&i) = self.vm.find.get(t) {
                    return Ok(Key(i));
                }
                let t = t.clone();
                self.vm.key(&t)
            }
            Obj(_) => {
                let p = self.primitive(v, "string")?;
                return self.to_key(p);
            }
            v => {
                let s = self.to_string(v)?;
                return self.to_key(Str(s));
            }
        })
    }
    pub fn to_object(&mut self, v: Val) -> R<Id> {
        let c = match v {
            Obj(o) => return Ok(o),
            Undef | Null | Hole | Cell(_) => return self.type_error(format!("can't convert {} to object", if v == Null { "null" } else { "undefined" })),
            Str(_) => Class::String,
            Num(_) => Class::Number,
            Bool(_) => Class::Boolean,
            Sym(_) => Class::Symbol,
            Big(_) => Class::BigInt,
        };
        let p = self.proto(c)?;
        self.make(Kind::Boxed(v), p)
    }
    pub fn strict_eq(&mut self, a: Val, b: Val) -> R<bool> {
        Ok(match (a, b) {
            (Str(x), Str(y)) => self.same_text(x, y)?,
            (Big(x), Big(y)) => self.big(x) == self.big(y),
            _ => a == b,
        })
    }
    pub fn loose_eq(&mut self, a: Val, b: Val) -> R<bool> {
        Ok(match (a, b) {
            (Undef | Null, Undef | Null) => true,
            (Undef | Null, _) | (_, Undef | Null) => false,
            (Num(_), Num(_)) | (Str(_), Str(_)) | (Obj(_), Obj(_)) | (Bool(_), Bool(_)) | (Big(_), Big(_)) | (Sym(_), Sym(_)) => self.strict_eq(a, b)?,
            (Obj(_), _) => {
                let p = self.primitive(a, "default")?;
                self.loose_eq(p, b)?
            }
            (_, Obj(_)) => {
                let p = self.primitive(b, "default")?;
                self.loose_eq(a, p)?
            }
            (Sym(_), _) | (_, Sym(_)) => false,
            (Big(x), y) | (y, Big(x)) => self.big(x) as f64 == self.to_number(y)?,
            _ => self.to_number(a)? == self.to_number(b)?,
        })
    }
    pub(super) fn less(&mut self, k: Bin, a: Val, b: Val) -> R<bool> {
        let (a, b) = (self.primitive(a, "number")?, self.primitive(b, "number")?);
        let o = match (a, b) {
            (Str(x), Str(y)) => Some(self.cmp_text(x, y)?),
            (Big(x), Big(y)) => Some(self.big(x).cmp(&self.big(y))),
            (Big(x), y) => (self.big(x) as f64).partial_cmp(&self.to_number(y)?),
            (x, Big(y)) => {
                let x = self.to_number(x)?;
                x.partial_cmp(&(self.big(y) as f64))
            }
            _ => {
                let (x, y) = (self.to_number(a)?, self.to_number(b)?);
                x.partial_cmp(&y)
            }
        };
        Ok(o.is_some_and(|o| match k {
            Bin::Lt => o.is_lt(),
            Bin::Gt => o.is_gt(),
            Bin::Le => o.is_le(),
            _ => o.is_ge(),
        }))
    }
    pub fn add(&mut self, a: Val, b: Val) -> R<Val> {
        let (a, b) = (self.primitive(a, "default")?, self.primitive(b, "default")?);
        if matches!(a, Str(_)) || matches!(b, Str(_)) {
            let (x, y) = (self.to_string(a)?, self.to_string(b)?);
            return Ok(Str(self.concat(x, y)?));
        }
        self.arith(Bin::Add, a, b)
    }
    pub(super) fn arith(&mut self, k: Bin, a: Val, b: Val) -> R<Val> {
        let (a, b) = (self.primitive(a, "number")?, self.primitive(b, "number")?);
        if let (Big(x), Big(y)) = (a, b) {
            return self.big_arith(k, self.big(x), self.big(y));
        }
        let (x, y) = (self.to_number(a)?, self.to_number(b)?);
        let i = number_text::int32;
        Ok(Num(match k {
            Bin::Add => x + y,
            Bin::Sub => x - y,
            Bin::Mul => x * y,
            Bin::Div => x / y,
            Bin::Mod => x % y,
            Bin::Exp => number::pow(x, y),
            Bin::And => (i(x) & i(y)) as f64,
            Bin::Or => (i(x) | i(y)) as f64,
            Bin::Xor => (i(x) ^ i(y)) as f64,
            Bin::Shl => i(x).wrapping_shl(i(y) as u32) as f64,
            Bin::Shr => i(x).wrapping_shr(i(y) as u32) as f64,
            _ => (i(x) as u32).wrapping_shr(i(y) as u32) as f64,
        }))
    }
    pub(super) fn big_arith(&mut self, k: Bin, x: i128, y: i128) -> R<Val> {
        let r = match k {
            Bin::Add => x.checked_add(y),
            Bin::Sub => x.checked_sub(y),
            Bin::Mul => x.checked_mul(y),
            Bin::Div | Bin::Mod if y == 0 => return self.range_error("BigInt division by zero"),
            Bin::Div => x.checked_div(y),
            Bin::Mod => x.checked_rem(y),
            Bin::Exp if y < 0 => return self.range_error("BigInt negative exponent"),
            Bin::Exp => match x {
                0 | 1 => Some(if y == 0 { 1 } else { x }),
                -1 => Some(if y % 2 == 0 { 1 } else { -1 }),
                _ => u32::try_from(y).ok().and_then(|y| x.checked_pow(y)),
            },
            Bin::And => Some(x & y),
            Bin::Or => Some(x | y),
            Bin::Xor => Some(x ^ y),
            Bin::Shl | Bin::Shr => {
                let n = if k == Bin::Shl { y } else { y.saturating_neg() };
                if n < 0 {
                    Some(x >> n.unsigned_abs().min(127))
                } else if x == 0 {
                    Some(0)
                } else {
                    u32::try_from(n).ok().filter(|n| *n < 127).and_then(|n| x.checked_mul(1i128 << n))
                }
            }
            _ => return self.type_error("BigInts have no unsigned right shift, use >> instead"),
        };
        self.new_big(r)
    }
    pub fn binary(&mut self, k: Bin, a: Val, b: Val) -> R<Val> {
        Ok(match k {
            Bin::Add => self.add(a, b)?,
            Bin::Lt | Bin::Le | Bin::Gt | Bin::Ge => Bool(self.less(k, a, b)?),
            Bin::Eq => Bool(self.loose_eq(a, b)?),
            Bin::Ne => Bool(!self.loose_eq(a, b)?),
            Bin::Seq => Bool(self.strict_eq(a, b)?),
            Bin::Sne => Bool(!self.strict_eq(a, b)?),
            Bin::In => {
                let Obj(o) = b else {
                    let (x, y) = (self.show(a), self.show(b));
                    let t = if b == Null { "null" } else { self.type_of(b) };
                    return self.type_error(if matches!(b, Str(_)) { format!("cannot use 'in' operator to search for {x} in {y}") } else { format!("right-hand side of 'in' should be an object, got {t}") });
                };
                let k = self.to_key(a)?;
                Bool(self.has(o, k)?)
            }
            Bin::Inst => Bool(self.instance_of(a, b)?),
            _ => self.arith(k, a, b)?,
        })
    }
    pub fn instance_of(&mut self, v: Val, c: Val) -> R<bool> {
        let mut c = c;
        // a bound function stands for the one it is bound to, which may be bound itself
        let f = loop {
            let Obj(f) = c else { return self.no_class() };
            let h = self.get(c, HAS_INSTANCE)?;
            if h != Undef {
                let r = self.call(h, c, &[v])?;
                return Ok(self.truthy(r));
            }
            let Kind::Bound(b) = &self.o(f).kind else { break f };
            c = b.0;
            self.work(1)?;
        };
        if !self.callable(c) {
            let a = self.about();
            return self.type_error(format!("{a} is not a function"));
        }
        let Obj(o) = v else { return Ok(false) };
        if o == f && matches!(self.o(o).kind, Kind::Native(_, Some(Class::MinKey | Class::MaxKey))) {
            return Ok(true); // both are their own only instance
        }
        let Obj(p) = self.get(c, key::PROTOTYPE)? else { return self.type_error("'prototype' property of (intermediate value) is not an object") };
        let mut at = self.o(o).proto;
        while at != 0 {
            if at == p {
                return Ok(true);
            }
            self.vm.ticks += 1;
            at = self.o(at).proto;
        }
        Ok(false)
    }
    pub(super) fn no_class(&mut self) -> R<bool> {
        let a = self.about();
        self.type_error(format!("invalid 'instanceof' operand {a}"))
    }
    /// Distinct names, for walking an object and all it inherits from.
    pub fn all_keys(&mut self, v: Val) -> R<Vec<Key>> {
        let (mut names, mut seen) = (vec![], HashSet::new());
        let mut o = self.to_object(v)?;
        while o != 0 {
            // the library's own properties are never shown
            if self.o(o).flags & LAZY == 0 || o == self.global {
                for k in self.keys(o, true, false)? {
                    if seen.insert(k) && self.own(o, k)?.is_some_and(|p| p.flags & EN != 0) {
                        names.push(k);
                    }
                }
            }
            o = self.o(o).proto;
        }
        Ok(names)
    }
}
