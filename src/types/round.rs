//! Round numbers of $bucketAuto's granularities: series of preferred numbers, repeated for each power of ten, and powers of two.
use crate::types::bson::*;
use crate::types::dec::Dec;
use crate::base::err::*;

#[derive(Clone)]
pub enum Rounder {
    /// The numbers of one decade: from 10 or from 100, which decides about their last digits.
    Series(Vec<f64>),
    Twos,
}
const R5: &[f64] = &[10.0, 16.0, 25.0, 40.0, 63.0];
const R10: &[f64] = &[100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0, 500.0, 630.0, 800.0];
const R20: &[f64] = &[100.0, 112.0, 125.0, 140.0, 160.0, 180.0, 200.0, 224.0, 250.0, 280.0, 315.0, 355.0, 400.0, 450.0, 500.0, 560.0, 630.0, 710.0, 800.0, 900.0];
// 335 is missing here, and R80 has only the numbers that R40 lacks, as in MongoDB
const R40: &[f64] = &[100.0, 106.0, 112.0, 118.0, 125.0, 132.0, 140.0, 150.0, 160.0, 170.0, 180.0, 190.0, 200.0, 212.0, 224.0, 236.0, 250.0, 265.0, 280.0, 300.0, 315.0, 355.0, 375.0, 400.0, 425.0, 450.0, 475.0, 500.0, 530.0, 560.0, 600.0, 630.0, 670.0, 710.0, 750.0, 800.0, 850.0, 900.0, 950.0];
const R80: &[f64] = &[103.0, 109.0, 115.0, 122.0, 128.0, 136.0, 145.0, 155.0, 165.0, 175.0, 185.0, 195.0, 206.0, 218.0, 230.0, 243.0, 258.0, 272.0, 290.0, 307.0, 325.0, 345.0, 365.0, 387.0, 412.0, 437.0, 462.0, 487.0, 515.0, 545.0, 575.0, 615.0, 650.0, 690.0, 730.0, 775.0, 825.0, 875.0, 925.0, 975.0];
const E24: &[f64] = &[10.0, 11.0, 12.0, 13.0, 15.0, 16.0, 18.0, 20.0, 22.0, 24.0, 27.0, 30.0, 33.0, 36.0, 39.0, 43.0, 47.0, 51.0, 56.0, 62.0, 68.0, 75.0, 82.0, 91.0];

impl Rounder {
    pub fn named(s: &str) -> Res<Rounder> {
        let every = |n: usize| E24.iter().step_by(n).copied().collect();
        // the finer E series follow their formula, but for one number
        let fine = |n: usize| (0..n).map(|i| (100.0 * 10f64.powf(i as f64 / n as f64)).round()).map(|x| if x == 919.0 { 920.0 } else { x }).collect();
        Ok(Rounder::Series(match s {
            "R5" => R5.into(),
            "R10" => R10.into(),
            "R20" => R20.into(),
            "R40" => R40.into(),
            "R80" => R80.into(),
            "1-2-5" => vec![10.0, 20.0, 50.0],
            "E6" => every(4),
            "E12" => every(2),
            "E24" => every(1),
            "E48" => fine(48),
            "E96" => fine(96),
            "E192" => fine(192),
            "POWERSOF2" => return Ok(Rounder::Twos),
            _ => return err(40257, format!("Unknown rounding granularity '{s}'")),
        }))
    }
    pub fn check(e: &El) -> Res<()> {
        if !e.is_num() {
            let t = type_name(if e.t == MISSING { NULL } else { e.t });
            return err(40258, format!("$bucketAuto can specify a 'granularity' with numeric boundaries only, but found a value with type: {t}"));
        }
        let x = e.as_f64();
        if x.is_nan() {
            return err(40259, "$bucketAuto can specify a 'granularity' with numeric boundaries only, but found a NaN");
        }
        if x < 0.0 {
            return err(40260, "$bucketAuto can specify a 'granularity' with non-negative numbers only, but found a negative number");
        }
        Ok(())
    }
    /// The next round number above this one.
    pub fn up(&self, e: &El) -> Res<V<'static>> {
        self.round(e, true)
    }
    /// The next round number below this one.
    pub fn down(&self, e: &El) -> Res<V<'static>> {
        self.round(e, false)
    }
    fn round(&self, e: &El, up: bool) -> Res<V<'static>> {
        let x = e.as_f64();
        if x.is_infinite() && matches!(self, Rounder::Twos) && (e.t != DEC || matches!(e.as_dec(), Dec::Inf(_))) {
            return err(11785400, "A granularity rounder can only round finite numbers");
        }
        if x == 0.0 || !x.is_finite() {
            return Ok(V::new(e.t, e.v));
        }
        let v = match self {
            Rounder::Twos if e.t == DEC => {
                let all_digits = Dec::parse("1.000000000000000000000000000000000").unwrap_or(Dec::int(1));
                V::dec(near(e.as_dec(), &[Dec::int(1)], Dec::int(2), up).mul(all_digits))
            }
            Rounder::Twos => match near(x, &[1.0], 2.0, up) {
                p if (1.0..9e18).contains(&p) => V::int(p as i64),
                p => V::f64(p),
            },
            Rounder::Series(s) if e.t == DEC => {
                let s: Vec<Dec> = s.iter().map(|x| V::f64(*x).el().as_dec()).collect();
                V::dec(near(e.as_dec(), &s, Dec::int(10), up))
            }
            Rounder::Series(s) => V::f64(near(x, s, 10.0, up)),
        };
        Ok(v)
    }
}
trait Number: Copy {
    fn below(self, o: Self) -> bool;
    fn times(self, o: Self) -> Self;
    fn over(self, o: Self) -> Self;
}
impl Number for f64 {
    fn below(self, o: f64) -> bool {
        self < o
    }
    fn times(self, o: f64) -> f64 {
        self * o
    }
    fn over(self, o: f64) -> f64 {
        self / o
    }
}
impl Number for Dec {
    fn below(self, o: Dec) -> bool {
        self.order(o).is_lt()
    }
    fn times(self, o: Dec) -> Dec {
        self.mul(o)
    }
    fn over(self, o: Dec) -> Dec {
        self.div(o)
    }
}
/// The number next to x in a series that is repeated with each power of `base`, larger or smaller than x.
fn near<T: Number>(x: T, series: &[T], base: T, up: bool) -> T {
    let (low, high) = (series[0], series[series.len() - 1]);
    let mut m = base.over(base);
    // is x past a number, in the direction of the search?
    let past = |x: T, b: T| if up { !x.below(b) } else { b.below(x) };
    // find the decade whose numbers have x between them, unless x lies between two decades
    while past(x, high.times(m)) {
        let n = m.times(base);
        if n.over(base).below(n) {
            m = n;
        } else {
            return if up { n } else { high.times(m) }; // there is no larger number
        }
    }
    while !past(x, low.times(m)) {
        let end = low.times(m);
        m = m.over(base);
        if past(x, high.times(m)) {
            return if up { end } else { high.times(m) };
        }
    }
    let i = series.partition_point(|s| past(x, s.times(m)));
    if up { series[i.min(series.len() - 1)].times(m) } else { series[i.max(1) - 1].times(m) }
}
