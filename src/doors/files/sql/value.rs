//! The values that a query on a file works with. Text and numbers stay where they stand in the record that they were read from, and a number
//! keeps its digits as they were written until somebody reckons with it.
use super::time::Time;
use super::{Bad, Done, bad};
use crate::types::dec::{Dec, Round};
use crate::types::show::dec_string;
use std::borrow::Cow;
use std::cmp::Ordering;

#[derive(Clone, Debug)]
pub enum Val<'a> {
    /// There is no such field.
    Missing,
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Dec(Dec),
    /// A number of a JSON file, as it is written there.
    Num(&'a str),
    Str(Cow<'a, str>),
    Time(Time),
    List(Vec<Val<'a>>),
    Obj(Vec<(Cow<'a, str>, Val<'a>)>),
}
use Val::*;

/// A number that can be reckoned with.
#[derive(Clone, Copy, Debug)]
pub enum Number {
    Int(i64),
    Dec(Dec),
    Float(f64),
}
impl Number {
    pub fn read(s: &str) -> Option<Number> {
        let s = s.trim();
        if !s.bytes().any(|c| c.is_ascii_digit()) || s.bytes().any(|c| c.is_ascii_alphabetic() && !matches!(c, b'e' | b'E')) {
            return None;
        }
        s.parse().map(Number::Int).ok().or_else(|| Dec::parse(s).map(Number::Dec))
    }
    pub fn dec(self) -> Dec {
        match self {
            Number::Int(i) => Dec::int(i),
            Number::Dec(d) => d,
            Number::Float(f) => Dec::from_f64(f),
        }
    }
    pub fn float(self) -> f64 {
        match self {
            Number::Int(i) => i as f64,
            Number::Dec(d) => d.to_f64(),
            Number::Float(f) => f,
        }
    }
    pub fn order(self, o: Number) -> Option<Ordering> {
        match (self, o) {
            (Number::Int(a), Number::Int(b)) => Some(a.cmp(&b)),
            (Number::Float(a), b) => a.partial_cmp(&b.float()),
            (a, Number::Float(b)) => a.float().partial_cmp(&b),
            (a, b) => Some(a.dec().order(b.dec())),
        }
    }
    /// `op`: one of + - * / %. Whole numbers stay whole, as long as they fit.
    pub fn reckon(self, op: u8, o: Number) -> Done<Number> {
        if matches!(op, b'/' | b'%') && o.float() == 0.0 {
            return bad("ExternalEvalException", "The query divides by zero.");
        }
        if let (Number::Int(a), Number::Int(b)) = (self, o) {
            let r = match op {
                b'+' => a.checked_add(b),
                b'-' => a.checked_sub(b),
                b'*' => a.checked_mul(b),
                b'/' => a.checked_div(b),
                _ => Some(a.wrapping_rem(b)),
            };
            if let Some(r) = r {
                return Ok(Number::Int(r));
            }
        }
        if matches!(self, Number::Float(_)) || matches!(o, Number::Float(_)) {
            let (a, b) = (self.float(), o.float());
            return Ok(Number::Float(match op {
                b'+' => a + b,
                b'-' => a - b,
                b'*' => a * b,
                b'/' => a / b,
                _ => a % b,
            }));
        }
        let (a, b) = (self.dec(), o.dec());
        Ok(Number::Dec(match op {
            b'+' => a.add(b),
            b'-' => a.sub(b),
            b'*' => a.mul(b),
            b'/' => a.div(b),
            _ => a.rem(b),
        }))
    }
    pub fn val<'a>(self) -> Val<'a> {
        match self {
            Number::Int(i) => Int(i),
            Number::Dec(d) => Val::Dec(d),
            Number::Float(f) => Float(f),
        }
    }
    /// Without what stands behind the point. None: it is too large, or no number.
    pub fn whole(self) -> Option<i64> {
        match self {
            Number::Int(i) => Some(i),
            n => n.dec().round(0, Round::Zero).to_i64().filter(|n| n.1).map(|n| n.0),
        }
    }
}
fn dec_text(d: Dec) -> String {
    match d {
        // (1E+2 is right, and nobody expects it)
        Dec::Num { neg, coef, exp: exp @ 1..=20 } if coef != 0 => format!("{}{coef}{}", if neg { "-" } else { "" }, "0".repeat(exp as usize)),
        d => dec_string(&d.bytes()),
    }
}
impl<'a> Val<'a> {
    pub fn str(s: impl Into<Cow<'a, str>>) -> Val<'a> {
        Str(s.into())
    }
    pub fn none(&self) -> bool {
        matches!(self, Missing | Null)
    }
    /// The number that this is, or that this text stands for: all that a CSV file has is text.
    pub fn number(&self) -> Option<Number> {
        match self {
            Int(i) => Some(Number::Int(*i)),
            Float(f) => Some(Number::Float(*f)),
            Val::Dec(d) => Some(Number::Dec(*d)),
            Num(s) => Number::read(s),
            Str(s) => Number::read(s),
            _ => None,
        }
    }
    pub fn is_number(&self) -> bool {
        matches!(self, Int(_) | Float(_) | Val::Dec(_) | Num(_))
    }
    /// The text of it, as a CSV file would have it. Nothing for what is not there.
    pub fn text(&self) -> Cow<'_, str> {
        match self {
            Missing | Null => "".into(),
            Bool(b) => if *b { "true" } else { "false" }.into(),
            Num(s) => (*s).into(),
            Str(s) => (&**s).into(),
            Time(t) => t.text().into(),
            Int(i) => i.to_string().into(),
            Float(f) => format!("{f:?}").into(),
            Val::Dec(d) => dec_text(*d).into(),
            List(_) | Obj(_) => {
                let mut o = vec![];
                self.json(&mut o);
                String::from_utf8(o).unwrap_or_default().into()
            }
        }
    }
    /// The order of two values. None: they can't be compared, or one is not there.
    pub fn order(&self, o: &Val) -> Option<Ordering> {
        match (self, o) {
            (Str(a), Str(b)) => Some(a.cmp(b)),
            (Bool(a), Bool(b)) => Some(a.cmp(b)),
            (Time(a), Time(b)) => Some(a.ms.cmp(&b.ms)),
            (Time(a), Str(b)) => super::time::Time::read(b).map(|b| a.ms.cmp(&b.ms)),
            (Bool(a), Str(b)) => truth(b).map(|b| a.cmp(&b)),
            (Str(_), Time(_) | Bool(_)) => o.order(self).map(Ordering::reverse),
            (a, b) if a.is_number() || b.is_number() => a.number()?.order(b.number()?),
            (List(a), List(b)) => {
                if a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.order(b) == Some(Ordering::Equal)) {
                    Some(Ordering::Equal)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
    /// Writes it as JSON. What is missing should not come here, and is null.
    pub fn json(&self, o: &mut Vec<u8>) {
        match self {
            Str(s) => quote(s, o),
            Time(t) => quote(&t.text(), o),
            Float(f) if !f.is_finite() => o.extend(b"null"),
            Val::Dec(Dec::Nan | Dec::Inf(_)) | Missing | Null => o.extend(b"null"),
            List(l) => {
                o.push(b'[');
                for (i, v) in l.iter().enumerate() {
                    if i > 0 {
                        o.push(b',');
                    }
                    v.json(o);
                }
                o.push(b']');
            }
            Obj(l) => {
                o.push(b'{');
                for (i, (k, v)) in l.iter().enumerate() {
                    if i > 0 {
                        o.push(b',');
                    }
                    quote(k, o);
                    o.push(b':');
                    v.json(o);
                }
                o.push(b'}');
            }
            _ => o.extend(self.text().as_bytes()),
        }
    }
}
pub fn truth(s: &str) -> Option<bool> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("true") { Some(true) } else { s.eq_ignore_ascii_case("false").then_some(false) }
}
/// A text as JSON has it.
pub fn quote(s: &str, o: &mut Vec<u8>) {
    o.push(b'"');
    let (b, mut from) = (s.as_bytes(), 0);
    for (i, c) in b.iter().enumerate().filter(|(_, c)| **c < 0x20 || matches!(**c, b'"' | b'\\')) {
        o.extend(&b[from..i]);
        from = i + 1;
        match c {
            b'"' => o.extend(b"\\\""),
            b'\\' => o.extend(b"\\\\"),
            b'\n' => o.extend(b"\\n"),
            b'\r' => o.extend(b"\\r"),
            b'\t' => o.extend(b"\\t"),
            c => o.extend(format!("\\u{c:04x}").as_bytes()),
        }
    }
    o.extend(&b[from..]);
    o.push(b'"');
}
/// What a cast makes of it. What is not there stays so.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Bool,
    Int,
    Str,
    Float,
    /// So many digits stay behind the point.
    Dec(Option<i32>),
    Time,
}
pub fn cast<'a>(v: Val<'a>, to: Kind) -> Done<Val<'a>> {
    if v.none() {
        return Ok(v);
    }
    let r = match (to, &v) {
        (Kind::Str, Str(_)) => return Ok(v),
        (Kind::Str, _) => Some(Val::str(v.text().into_owned())),
        (Kind::Bool, Bool(b)) => Some(Bool(*b)),
        (Kind::Bool, Str(s)) => truth(s).map(Bool),
        (Kind::Bool, _) => v.number().map(|n| Bool(n.float() != 0.0)),
        (Kind::Time, Time(t)) => Some(Time(*t)),
        (Kind::Time, Str(s)) => super::time::Time::read(s).map(Time),
        (Kind::Time, _) => None,
        (_, Bool(b)) => Some(Int(*b as i64)),
        // (a text has to be a whole number itself; a number loses what is behind its point)
        (Kind::Int, Str(s)) => s.trim().parse().ok().map(Int),
        (Kind::Int, _) => v.number().and_then(Number::whole).map(Int),
        (Kind::Float, _) => v.number().map(Number::float).filter(|f| f.is_finite() || !v.text().bytes().any(|c| c.is_ascii_digit())).map(Float),
        (Kind::Dec(None), _) => v.number().map(|n| Val::Dec(n.dec())),
        (Kind::Dec(Some(p)), _) => v.number().map(|n| Val::Dec(n.dec().round(p, Round::Even))),
    };
    r.ok_or_else(|| {
        let text: String = v.text().chars().take(40).collect();
        let name = match to {
            Kind::Bool => "BOOL",
            Kind::Int => "INTEGER",
            Kind::Float => "FLOAT",
            Kind::Dec(_) => "DECIMAL",
            Kind::Str => "STRING",
            Kind::Time => "TIMESTAMP",
        };
        Bad::new("CastFailed", format!("\"{text}\" can't be made a value of the type {name}."))
    })
}
