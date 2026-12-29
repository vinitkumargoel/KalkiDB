//! Works out expressions on whole numbers, dates and booleans without making values of them. This does for most of what
//! reports compute in front of a $group. Whatever turns out to be of another type, or too large, is left to `expr`.
use crate::language::acc::AccDef;
use crate::pipeline::groups::Key;
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::Ex;
use crate::language::logic::Rel;
use crate::base::work;
use std::cmp::Ordering;

/// Fields and values that are looked at or computed for a document. Pipelines with more go the usual way.
const MOST: usize = 48;

/// An int, long, date or boolean. Other types have no number here, only their own type.
#[derive(Clone, Copy, Debug)]
pub struct Num {
    t: u8,
    n: i64,
}
impl Num {
    #[inline]
    fn of(e: &El) -> Num {
        let n = match e.t {
            I32 => rd32(e.v) as i32 as i64,
            I64 | DATE => rd64(e.v) as i64,
            BOOL => (e.v[0] != 0) as i64,
            _ => 0,
        };
        Num { t: e.t, n }
    }
    fn known(self) -> Option<Num> {
        matches!(self.t, I32 | I64 | DATE | BOOL).then_some(self)
    }
    fn is_int(self) -> bool {
        matches!(self.t, I32 | I64)
    }
    #[inline]
    fn value(self) -> V<'static> {
        match self.t {
            I32 => V::i32(self.n as i32),
            I64 => V::i64(self.n),
            DATE => V::date(self.n),
            _ => V::bool(self.n != 0),
        }
    }
    /// The result of an operation on two numbers: an int if both were and it still fits.
    #[inline]
    fn made(a: Num, b: Num, n: Option<i64>) -> Option<Num> {
        let n = n?;
        Some(Num { t: if a.t == I32 && b.t == I32 && n as i32 as i64 == n { I32 } else { I64 }, n })
    }
    #[inline]
    fn cmp(self, o: Num) -> Option<Ordering> {
        (self.t == o.t || self.is_int() && o.is_int()).then(|| self.n.cmp(&o.n))
    }
}

#[derive(Clone, Copy)]
enum Math {
    Add,
    Subtract,
    Multiply,
    Min,
    Max,
}
enum Calc {
    Const(Num),
    /// A field or a value computed before.
    At(usize),
    Math(Math, Vec<Calc>),
    Cond(Box<[Calc; 3]>),
    /// $ifNull, where only fields and values computed before may turn out to be null.
    Either(Vec<Calc>),
    Compare(Rel, Box<[Calc; 2]>),
    And(Vec<Calc>),
    Or(Vec<Calc>),
}
impl Calc {
    /// `at` tells where a held value is.
    fn new(e: &Ex, at: &dyn Fn(u32, u32) -> Option<usize>) -> Option<Calc> {
        let all = |v: &[Ex]| v.iter().map(|x| Calc::new(x, at)).collect::<Option<Vec<_>>>();
        Some(match e {
            Ex::Const(v) => Calc::Const(Num::of(&v.el()).known()?),
            Ex::Held(up, i, rest) if rest.is_empty() => Calc::At(at(*up, *i)?),
            Ex::And(v) => Calc::And(all(v)?),
            Ex::Or(v) => Calc::Or(all(v)?),
            Ex::Compare(r, a) if *r != Rel::Cmp => Calc::Compare(*r, Box::new(all(&a[..])?.try_into().ok()?)),
            Ex::Call(f) => {
                let math = match f.name() {
                    "$cond" => return Some(Calc::Cond(Box::new(all(&f.args)?.try_into().ok()?))),
                    "$ifNull" => return Some(Calc::Either(all(&f.args)?)),
                    "$add" => Math::Add,
                    "$subtract" => Math::Subtract,
                    "$multiply" => Math::Multiply,
                    "$min" => Math::Min,
                    "$max" => Math::Max,
                    _ => return None,
                };
                Calc::Math(math, all(&f.args).filter(|v| !v.is_empty())?)
            }
            _ => return None,
        })
    }
    /// None: it takes more than whole numbers.
    fn run(&self, held: &[Num]) -> Option<Num> {
        match self {
            Calc::Const(n) => Some(*n),
            Calc::At(i) => held[*i].known(),
            Calc::Cond(a) => a[if a[0].test(held)? { 1 } else { 2 }].run(held),
            Calc::Either(v) => v.iter().find(|x| !matches!(x, Calc::At(i) if matches!(held[*i].t, NULL | MISSING | UNDEF)))?.run(held),
            Calc::Math(m, v) => {
                let (first, rest) = v.split_first()?;
                let mut a = first.run(held)?;
                if a.t == BOOL || matches!(m, Math::Multiply) && !a.is_int() {
                    return None;
                }
                for x in rest {
                    let b = x.run(held)?;
                    a = match m {
                        _ if b.t == BOOL => return None,
                        Math::Min | Math::Max => {
                            let better = if matches!(m, Math::Min) { Ordering::Less } else { Ordering::Greater };
                            if b.cmp(a)? == better { b } else { a }
                        }
                        Math::Add if a.is_int() && b.is_int() => Num::made(a, b, a.n.checked_add(b.n))?,
                        Math::Add if a.t != b.t || a.t != DATE => Num { t: DATE, n: a.n.checked_add(b.n)? },
                        Math::Subtract if a.t == b.t || a.is_int() && b.is_int() => Num::made(a, b, a.n.checked_sub(b.n))?,
                        Math::Subtract if a.t == DATE => Num { t: DATE, n: a.n.checked_sub(b.n)? },
                        Math::Multiply if a.is_int() && b.is_int() => Num::made(a, b, a.n.checked_mul(b.n))?,
                        _ => return None,
                    };
                }
                Some(a)
            }
            _ => Some(Num { t: BOOL, n: self.test(held)? as i64 }),
        }
    }
    fn test(&self, held: &[Num]) -> Option<bool> {
        Some(match self {
            Calc::Compare(r, a) => r.holds(a[0].run(held)?.cmp(a[1].run(held)?)?),
            Calc::And(v) => {
                for x in v {
                    if !x.test(held)? {
                        return Some(false);
                    }
                }
                true
            }
            Calc::Or(v) => {
                for x in v {
                    if x.test(held)? {
                        return Some(true);
                    }
                }
                false
            }
            _ => {
                let n = self.run(held)?;
                n.t == DATE || n.n != 0
            }
        })
    }
}
/// The key of a group or what an accumulator reads.
enum Part {
    Const(V<'static>),
    /// A field of any type, as it is.
    Field(usize),
    Calc(Calc),
}

/// Takes the number of a group stage and what gives its values.
pub type Given<'f> = dyn for<'v> FnMut(usize, &(dyn Fn(usize) -> V<'v> + 'v)) -> Res<()> + 'f;

/// What `held::Fast` computes, when all of it can be done on whole numbers.
pub struct Whole {
    fields: usize,
    /// The computed values, each from those before it.
    made: Vec<Calc>,
    /// For each group stage its key and then what its accumulators read, all in one list, and where the next one begins.
    parts: Vec<Part>,
    ends: Vec<usize>,
}
impl Whole {
    pub fn new(fields: usize, steps: &[Vec<Ex>], groups: &[(Key, Vec<AccDef>)]) -> Option<Whole> {
        // where the values of each step begin
        let mut from = vec![];
        let mut n = fields;
        for s in steps {
            from.push(n);
            n += s.len();
        }
        // `step` is the one that reads: so many steps up from the last one are the document's fields
        let place = |step: usize, up: u32, i: u32| match step.checked_sub(up as usize)? {
            0 => ((i as usize) < fields).then_some(i as usize),
            s => ((i as usize) < steps[s - 1].len()).then(|| from[s - 1] + i as usize),
        };
        let mut made = vec![];
        for (s, step) in steps.iter().enumerate() {
            for e in step {
                made.push(Calc::new(e, &|up, i| place(s, up, i))?);
            }
        }
        let at = |up, i| place(steps.len(), up, i);
        let part = |e: &Ex| {
            Some(match e {
                Ex::Const(v) => Part::Const(v.clone()),
                Ex::Held(up, i, rest) if rest.is_empty() && at(*up, *i)? < fields => Part::Field(at(*up, *i)?),
                e => Part::Calc(Calc::new(e, &at)?),
            })
        };
        let (mut parts, mut ends) = (vec![], vec![]);
        for (key, accs) in groups {
            let Key::Ex(key) = key else { return None };
            parts.push(part(key)?);
            for a in accs {
                parts.push(part(&a.arg)?);
            }
            ends.push(parts.len());
        }
        if n + parts.len() > MOST {
            return None;
        }
        Some(Whole { fields, made, parts, ends })
    }
    /// Does it compute anything?
    pub fn works(&self) -> bool {
        !self.made.is_empty() || self.parts.iter().any(|p| matches!(p, Part::Calc(_)))
    }
    /// Works out everything for a document with these fields. Then `f` gets, for each group stage, what gives the group's
    /// key as value 0 and what the accumulators read after it. False: this document needs more than whole numbers, and `f`
    /// has not been called.
    #[inline]
    pub fn each(&self, fields: &[V], f: &mut Given) -> Res<bool> {
        work::spend(1 + 4 * self.made.len() + self.parts.len())?;
        let mut held = [Num { t: MISSING, n: 0 }; MOST];
        for (h, v) in held.iter_mut().zip(&fields[..self.fields]) {
            *h = Num::of(&v.el());
        }
        let mut n = self.fields;
        for c in &self.made {
            let Some(x) = c.run(&held) else { return Ok(false) };
            held[n] = x;
            n += 1;
        }
        for (i, p) in self.parts.iter().enumerate() {
            if let Part::Calc(c) = p {
                let Some(x) = c.run(&held) else { return Ok(false) };
                held[n + i] = x;
            }
        }
        let mut from = 0;
        for (i, end) in self.ends.iter().enumerate() {
            f(i, &|k| match &self.parts[from + k] {
                Part::Const(v) => V::of(v.el()),
                Part::Field(i) => V::of(fields[*i].el()),
                Part::Calc(_) => held[n + from + k].value(),
            })?;
            from = *end;
        }
        Ok(true)
    }
}
