//! Numbers that are worked out for each row: arithmetic on columns, and the time between two dates.
use crate::language::expr::Ex;
use crate::pipeline::gather::{BATCH, Rows, named};
use crate::storage::cols::{Field, Moments, Store};
use crate::types::bson::*;

/// Arithmetic that gives a double for every row.
pub(super) enum Calc<'a> {
    Fixed(f64),
    Real(&'a [u64]),
    Whole(&'a [u64]),
    Table(&'a [u16], Vec<f64>),
    Mul(Box<[Calc<'a>; 2]>),
    Add(Box<[Calc<'a>; 2]>),
    Sub(Box<[Calc<'a>; 2]>),
}
impl<'a> Calc<'a> {
    fn field(f: Field<'a>) -> Option<(Calc<'a>, bool)> {
        if let Some(v) = f.reals() {
            return Some((Calc::Real(v), true));
        }
        if let Some((v, _)) = f.wholes() {
            return Some((Calc::Whole(v), false));
        }
        let all: Vec<V> = (2..f.numbered()?).map(|c| f.of_code(c)).collect();
        if all.is_empty() || !all.iter().all(|v| matches!(v.t, I32 | I64 | DOUBLE)) {
            return None;
        }
        let of = [0.0; 2].into_iter().chain(all.iter().map(|v| v.el().as_f64())).collect();
        let real = all.iter().all(|v| v.t == DOUBLE);
        // what is a sum of both kinds has its own rules
        (real || all.iter().all(|v| v.t != DOUBLE)).then_some((Calc::Table(f.codes()?, of), real))
    }
    /// With whether it is a double by itself; whole numbers become one only next to a double.
    pub(super) fn new(e: &Ex, s: &'a Store) -> Option<(Calc<'a>, bool)> {
        match e {
            Ex::Const(v) if matches!(v.t, DOUBLE | I32) => Some((Calc::Fixed(v.el().as_f64()), v.t == DOUBLE)),
            Ex::Path(None, _) => Calc::field(s.field(&named(e).pop()?)?),
            Ex::Call(c) => {
                let kind = c.name();
                if !(matches!(kind, "$multiply" | "$add") && c.args.len() >= 2 || kind == "$subtract") {
                    return None;
                }
                let mut args = c.args.iter();
                let (mut all, mut real) = Calc::new(args.next()?, s)?;
                if kind == "$add" && real {
                    // it begins with a zero, which matters to a negative one
                    all = Calc::Add(Box::new([Calc::Fixed(0.0), all]));
                }
                for e in args {
                    let (x, r) = Calc::new(e, s)?;
                    if !real && !r {
                        return None;
                    }
                    real = true;
                    let two = Box::new([all, x]);
                    all = match kind {
                        "$multiply" => Calc::Mul(two),
                        "$add" => Calc::Add(two),
                        _ => Calc::Sub(two),
                    };
                }
                Some((all, real))
            }
            _ => None,
        }
    }
    /// The bytes it takes, with those for the rows it works on.
    pub(super) fn held(&self) -> usize {
        match self {
            Calc::Mul(x) | Calc::Add(x) | Calc::Sub(x) => x[0].held() + x[1].held() + BATCH * 8,
            Calc::Table(_, v) => v.len() * 8,
            _ => 0,
        }
    }
    pub(super) fn run(&self, rows: Rows, out: &mut Vec<f64>) {
        let mut two = |x: &[Calc; 2], f: fn(f64, f64) -> f64| {
            // one of them is often the same for all
            if let Calc::Fixed(b) = x[1] {
                x[0].run(rows, out);
                return out.iter_mut().for_each(|a| *a = f(*a, b));
            }
            if let Calc::Fixed(a) = x[0] {
                x[1].run(rows, out);
                return out.iter_mut().for_each(|b| *b = f(a, *b));
            }
            x[0].run(rows, out);
            let mut b = Vec::with_capacity(rows.len());
            x[1].run(rows, &mut b);
            out.iter_mut().zip(b).for_each(|(a, b)| *a = f(*a, b));
        };
        match self {
            Calc::Mul(x) => two(x, |a, b| a * b),
            Calc::Add(x) => two(x, |a, b| a + b),
            Calc::Sub(x) => two(x, |a, b| a - b),
            Calc::Fixed(x) => {
                out.clear();
                out.resize(rows.len(), *x);
            }
            Calc::Real(v) => rows.copy(v, out, f64::from_bits),
            Calc::Whole(v) => rows.copy(v, out, |x| x as i64 as f64),
            Calc::Table(c, v) => rows.copy(c, out, |c| v[c as usize]),
        }
    }
}

/// How many times a unit of time begins between two dates of each row, as $dateDiff counts. None where one of them is missing or null.
pub(super) struct Lapse<'a> {
    pub(super) from: Moments<'a>,
    pub(super) to: Moments<'a>,
    unit: i64,
}
impl<'a> Lapse<'a> {
    pub(super) fn new(e: &Ex, s: &'a Store) -> Option<Lapse<'a>> {
        let Ex::Call(c) = e else { return None };
        let unit = crate::language::date_ops::span(c)?;
        let date = |i: usize| match &c.args[i] {
            e @ Ex::Path(None, _) => s.field(&named(e).pop()?)?.moments(),
            _ => None,
        };
        Some(Lapse { from: date(0)?, to: date(1)?, unit })
    }
    #[inline(always)]
    pub(super) fn of(&self, row: usize) -> Option<i64> {
        let (a, b) = (self.from.of(row)?, self.to.of(row)?);
        Some(b.div_euclid(self.unit) - a.div_euclid(self.unit))
    }
}
