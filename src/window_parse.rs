//! Reading $setWindowFields.
use crate::acc::{AccDef, Op};
use crate::acc_parse::{constant, operator};
use crate::agg::{Stage, place};
use crate::bson::*;
use crate::date::Unit;
use crate::dec::Dec;
use crate::err::*;
use crate::expr::{self, Ex, SortSpec, json};
use crate::query::{Path, key_str};
use crate::slide::Pair;
use crate::work;

/// The rows around the current one that a function sees. None is unbounded.
#[derive(Clone, Copy, PartialEq)]
pub enum Rows {
    Docs(Option<i64>, Option<i64>),
    Range,
}
/// One end of a window.
#[derive(Clone)]
pub enum Bound {
    Open,
    /// The current row itself, not those with the same sort value.
    Current,
    By(V<'static>),
}
impl Bound {
    fn number(&self) -> Option<V<'static>> {
        match self {
            Bound::Open => None,
            Bound::Current => Some(V::i32(0)),
            Bound::By(v) => Some(v.clone()),
        }
    }
}
/// Bounds that are distances from the value the rows are sorted by.
#[derive(Clone)]
pub struct Range {
    pub lo: Bound,
    pub hi: Bound,
    pub unit: Option<Unit>,
}
/// What is made of the rows; `Win::acc` has the argument.
#[derive(Clone)]
pub enum Fun {
    Acc,
    Pair(Pair),
    Edge {
        last: bool,
    },
    Rank,
    DenseRank,
    Number,
    Shift(i64, V<'static>),
    /// Change of the argument, whose items are [sort value, input], in a unit of so many milliseconds.
    Derivative(Option<i64>),
    /// The weight of a new value.
    Moving(Dec),
    Keep,
    Fill,
    /// To between two values.
    Scale(V<'static>, V<'static>),
}
#[derive(Clone)]
pub struct Win {
    pub to: Path,
    pub acc: AccDef,
    pub fun: Fun,
    pub rows: Rows,
    pub range: Option<Range>,
    /// The value the rows are sorted by.
    pub key: Ex,
}
impl Win {
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        self.acc.bind(vars);
    }
    /// Does the window start with the partition?
    pub fn grows(&self) -> bool {
        match &self.range {
            Some(r) => matches!(r.lo, Bound::Open),
            None => matches!(self.rows, Rows::Docs(None, _)),
        }
    }
}

const UNITS: [(&str, i64); 9] = [("millisecond", 1), ("second", 1000), ("minute", 60_000), ("hour", 3_600_000), ("day", 86_400_000), ("week", 604_800_000), ("month", 0), ("quarter", 0), ("year", 0)];

fn parse<T>(m: impl Into<String>) -> Res<T> {
    err(PARSE, m)
}
fn wrong<T>(at: &str, e: &El, want: &str) -> Res<T> {
    err(TYPE, format!("BSON field '{at}' is the wrong type '{}', expected type '{want}'", type_name(e.t)))
}
pub fn stage(e: &El) -> Res<Stage> {
    if e.t != DOC {
        return parse(format!("the $setWindowFields stage specification must be an object, found {}", type_name(e.t)));
    }
    let (mut by, mut sort, mut out) = (Ex::Const(V::null()), vec![], None);
    for x in iter(e.v) {
        crate::stage::single("$setWindowFields", e.v, &x)?;
        match key_str(x.key)? {
            "partitionBy" => by = partition(&x)?,
            "sortBy" | "output" if x.t == NULL => {}
            k @ ("sortBy" | "output") if x.t != DOC => return wrong(&format!("$setWindowFields.{k}"), &x, "object"),
            "sortBy" => sort = crate::stage::sort_spec(&x)?,
            "output" => out = Some(x),
            k => return err(40415, format!("BSON field '$setWindowFields.{k}' is an unknown field.")),
        }
    }
    let Some(out) = out else { return err(40414, "BSON field '$setWindowFields.output' is missing but a required field") };
    let sorted = get(e.v, b"sortBy").is_some_and(|s| s.t == DOC);
    let out = iter(out.v).map(|x| window(&x, sorted, &sort)).collect::<Res<Vec<Win>>>()?;
    let inside = |a: &Win, b: &Win| b.to.segs.starts_with(&a.to.segs);
    if out.iter().enumerate().any(|(i, a)| out[..i].iter().any(|b| inside(a, b) || inside(b, a))) {
        return err(6307900, "$setWindowFields 'output' specification contains two conflicting paths");
    }
    if out.iter().any(|w| w.acc.op == Op::Merge && !w.grows()) {
        return err(5461500, "Window function $mergeObjects is not supported with a removable window");
    }
    Ok(Stage::Window { by, sort, out })
}
fn partition(e: &El) -> Res<Ex> {
    if constant(e)?.is_some_and(|v| v.t == ARRAY) {
        return array_partition();
    }
    expr::parse(e)
}
pub fn array_partition<T>() -> Res<T> {
    err(TYPE, "An expression used to partition cannot evaluate to value of type array")
}

/// One field of 'output'.
fn window(e: &El, sorted: bool, sort: &SortSpec) -> Res<Win> {
    if e.key.is_empty() {
        return err(40352, "FieldPath cannot be constructed with empty string");
    }
    let name = key_str(e.key)?;
    let to = place(name)?;
    if e.t != DOC {
        return parse(format!("The field '{name}' must be an object"));
    }
    let Some(f) = iter(e.v).find(|x| x.key.starts_with(b"$")) else {
        return parse(match iter(e.v).next() {
            Some(x) => format!("Expected a $-prefixed window function, {}", key_str(x.key)?),
            None => "Expected a $-prefixed window function".into(),
        });
    };
    let key = Ex::Path(None, sort.first().map_or(vec![], |s| s.0.segs.clone()));
    let acc = AccDef::new("", Op::Push, Ex::Const(V::null()));
    let mut w = Win { to, acc, fun: Fun::Acc, rows: Rows::Docs(None, None), range: None, key };
    let f = Spec { name: key_str(f.key)?, f, all: *e, sorted, sort };
    if f.name == "$minMaxScaler" {
        work::stable(f.name)?;
    }
    match f.name {
        "$rank" | "$denseRank" | "$documentNumber" => f.rank(&mut w)?,
        "$shift" => f.shift(&mut w)?,
        "$expMovingAvg" => f.moving(&mut w)?,
        "$locf" | "$linearFill" => f.fill(&mut w)?,
        "$derivative" | "$integral" => f.slope(&mut w)?,
        "$minMaxScaler" => f.scale(&mut w)?,
        _ => f.function(&mut w)?,
    }
    Ok(w)
}
struct Spec<'a> {
    name: &'a str,
    /// The function with its argument.
    f: El<'a>,
    /// All of {$function: argument, window: ...}.
    all: El<'a>,
    /// Is there a sortBy? It may be empty.
    sorted: bool,
    sort: &'a SortSpec,
}
impl<'a> Spec<'a> {
    fn rank(&self, w: &mut Win) -> Res<()> {
        let k = self.name;
        if iter(self.all.v).count() > 1 {
            return err(5371601, "Rank style window functions take no other arguments");
        }
        if self.f.t != DOC || !is_empty(self.f.v) {
            return err(5371603, format!("{k} must be specified with '{{}}' as the value"));
        }
        self.one_sort(5371602)?;
        w.fun = match k {
            "$rank" => Fun::Rank,
            "$denseRank" => Fun::DenseRank,
            _ => Fun::Number,
        };
        Ok(())
    }
    fn one_sort(&self, code: i32) -> Res<()> {
        if self.sort.len() == 1 { Ok(()) } else { err(code, format!("{} must be specified with a top level sortBy expression with exactly one element", self.name)) }
    }
    fn shift(&self, w: &mut Win) -> Res<()> {
        for x in iter(self.all.v) {
            match key_str(x.key)? {
                "$shift" => {}
                "window" => return parse("$shift does not accept a 'window' field"),
                k => return parse(format!("$shift got unexpected argument: {k}")),
            }
        }
        if self.f.t != DOC {
            return parse("Argument to $shift must be an object");
        }
        let (mut by, mut default, mut output) = (None, V::null(), None);
        for x in iter(self.f.v) {
            match x.key {
                b"by" => by = Some(x),
                b"output" => output = Some(expr::parse(&x)?),
                b"default" => {
                    let Some(v) = constant(&x)? else { return parse("'$shift:default' expression must yield a constant value.") };
                    default = v;
                }
                _ => return parse("Unknown argument in $shift"),
            }
        }
        if self.sort.is_empty() {
            return parse("'$shift' requires a sortBy");
        }
        let Some(output) = output else { return parse("$shift requires an 'output' expression.") };
        let Some(by) = by else { return parse("$shift requires 'by' as an integer value.") };
        let Some(n) = by.as_i64().filter(|n| i32::try_from(*n).is_ok()) else { return parse(format!("'$shift:by' field must be an integer, but found  by: {}", json(&by))) };
        w.acc.arg = output;
        w.fun = Fun::Shift(n, default);
        Ok(())
    }
    fn moving(&self, w: &mut Win) -> Res<()> {
        if iter(self.all.v).count() != 1 || self.f.t != DOC {
            return parse("$expMovingAvg must have exactly one argument that is an object");
        }
        if self.sort.is_empty() {
            return parse("$expMovingAvg requires an explicit 'sortBy'");
        }
        let d = self.f.v;
        let (input, n, alpha) = (get(d, b"input"), get(d, b"N"), get(d, b"alpha"));
        let (Some(input), true, true) = (input, iter(d).count() == 2, n.is_some() != alpha.is_some()) else {
            let other = iter(d).any(|x| !matches!(x.key, b"input" | b"N" | b"alpha"));
            let first = if other && input.is_some() && n.is_none() && alpha.is_none() { "Got unrecognized field in $expMovingAvg" } else { "" };
            return parse(format!("{first}$expMovingAvg sub object must have exactly two fields: An 'input' field, and either an 'N' field or an 'alpha' field"));
        };
        let weight = if let Some(n) = n {
            if !n.is_num() {
                return parse(format!("'N' field must be an integer, but found type {}", type_name(n.t)));
            }
            let Some(i) = n.as_i64() else { return parse(format!("'N' field must be an integer, but found  N: {}. To use a non-integer, use the 'alpha' argument instead", json(&n))) };
            if i <= 0 {
                return parse(format!("'N' must be greater than zero. Got {i}"));
            }
            Dec::int(2).div(Dec::int(i.saturating_add(1)))
        } else {
            let a = alpha.unwrap_or(El::MISSING);
            if !a.is_num() {
                return parse("'alpha' must be a number");
            }
            let x = a.as_f64();
            if !(x > 0.0 && x < 1.0) {
                return parse(format!("'alpha' must be between 0 and 1 (exclusive), found alpha: {}", json(&a)));
            }
            a.as_dec()
        };
        w.acc.arg = expr::parse(&input)?;
        w.fun = Fun::Moving(weight);
        Ok(())
    }
    fn fill(&self, w: &mut Win) -> Res<()> {
        let linear = self.name == "$linearFill";
        self.others(|k| if k == "window" { format!("'window' field is not allowed in {}", self.name) } else { format!("Window function found an unknown argument: {k}") })?;
        if linear {
            self.one_sort(605001)?;
        }
        w.acc.arg = expr::parse(&self.f)?;
        w.fun = if linear { Fun::Fill } else { Fun::Keep };
        Ok(())
    }
    /// Refuses all fields next to the function.
    fn others(&self, say: impl Fn(&str) -> String) -> Res<()> {
        match iter(self.all.v).find(|x| x.key != self.f.key) {
            Some(x) => parse(say(key_str(x.key)?)),
            None => Ok(()),
        }
    }
    fn slope(&self, w: &mut Win) -> Res<()> {
        let k = self.name;
        self.sole()?;
        if self.f.t != DOC {
            return parse(format!("{k} expects an object, but got a {}: {k}: {}", type_name(self.f.t), json(&self.f)));
        }
        let (mut input, mut ms) = (None, None);
        for x in iter(self.f.v) {
            match key_str(x.key)? {
                "input" => input = Some(expr::parse(&x)?),
                "unit" => {
                    let Some(u) = x.as_str() else { return parse(format!("unit' must be a string, but got {}", type_name(x.t))) };
                    ms = Some(match unit(u)?.1 {
                        0 => return err(5490710, "unit must be 'week' or smaller"),
                        n => n,
                    });
                }
                n => return parse(format!("{k} got unexpected argument: {n}")),
            }
        }
        let Some(input) = input else { return parse(format!("{k} requires an 'input' expression")) };
        match self.sort.len() {
            0 => return parse(format!("{k} requires a sortBy")),
            1 => {}
            _ => return parse(format!("{k} requires a non-compound sortBy")),
        }
        if k == "$derivative" && get(self.all.v, b"window").is_none() {
            return parse("$derivative requires explicit window bounds");
        }
        self.bounds(w)?;
        w.acc.arg = Ex::Arr(vec![w.key.clone(), input]);
        w.fun = if k == "$derivative" { Fun::Derivative(ms) } else { Fun::Pair(Pair::Integral { unit: ms }) };
        Ok(())
    }
    fn scale(&self, w: &mut Win) -> Res<()> {
        let at = "root.$minMaxScaler";
        for x in iter(self.all.v) {
            match key_str(x.key)? {
                "$minMaxScaler" | "window" if x.t == NULL => {}
                k @ ("$minMaxScaler" | "window") if x.t != DOC => return wrong(&format!("root.{k}"), &x, "object"),
                "$minMaxScaler" | "window" => {}
                k => return err(40415, format!("BSON field 'root.{k}' is an unknown field.")),
            }
        }
        if self.f.t == NULL {
            return err(40414, format!("BSON field '{at}' is missing but a required field"));
        }
        let (mut input, mut min, mut max) = (None, None, None);
        for x in iter(self.f.v) {
            crate::stage::single(at, self.f.v, &x)?;
            match key_str(x.key)? {
                "input" => input = Some(expr::parse(&x)?),
                "min" => min = Some(limit(&x)?),
                "max" => max = Some(limit(&x)?),
                k => return err(40415, format!("BSON field '{at}.{k}' is an unknown field.")),
            }
        }
        let Some(input) = input else { return err(40414, format!("BSON field '{at}.input' is missing but a required field")) };
        w.fun = match (min, max) {
            (None, None) => Fun::Scale(V::i32(0), V::i32(1)),
            (Some(a), Some(b)) if a.el().cmp(&b.el()).is_lt() => Fun::Scale(a, b),
            (Some(_), Some(_)) => return parse("the 'max' must be strictly greater than 'min', as arguments to $minMaxScaler"),
            _ => return parse("Only one of 'min' and 'max' were specified as an argument to $minMaxScaler. Neither or both must be specified"),
        };
        w.acc.arg = input;
        self.bounds(w)?;
        holds_current(w)
    }
    /// The functions that take only an argument and a window.
    fn sole(&self) -> Res<()> {
        for x in iter(self.all.v) {
            if x.key != b"window" && x.key != self.f.key {
                return parse(format!("{} got unexpected argument: {}", self.name, key_str(x.key)?));
            }
        }
        Ok(())
    }
    fn function(&self, w: &mut Win) -> Res<()> {
        match self.name {
            "$first" | "$last" => {
                w.acc.arg = expr::parse(&self.f)?;
                w.fun = Fun::Edge { last: self.name == "$last" };
            }
            "$covariancePop" | "$covarianceSamp" => {
                w.acc.arg = expr::parse(&self.f)?;
                w.fun = Fun::Pair(Pair::Covariance { sample: self.name == "$covarianceSamp" });
            }
            "$count" if self.f.t == DOC && is_empty(self.f.v) => w.acc = AccDef::count(""),
            "$count" => return parse("$count only accepts an empty object as input"),
            "$accumulator" => return parse("Unrecognized window function, $accumulator"),
            _ => match operator("", &self.f)? {
                Some(a) if a.op != Op::Js => w.acc = a,
                _ => return parse(format!("Unrecognized window function, {}", self.name)),
            },
        }
        if w.acc.n.is_some() || matches!(w.acc.op, Op::Top | Op::Bottom | Op::Median | Op::Percentile) || matches!(w.fun, Fun::Edge { .. }) {
            self.sole()?;
            w.acc.limit(&V::null())?;
        } else if let Some(x) = iter(self.all.v).find(|x| x.key != b"window" && x.key != self.f.key) {
            return parse(if x.key.starts_with(b"$") { "Cannot specify two functions in window function spec".into() } else { format!("Window function found an unknown argument: {}", key_str(x.key)?) });
        }
        self.bounds(w)
    }
    /// Reads the field 'window'.
    fn bounds(&self, w: &mut Win) -> Res<()> {
        let Some(b) = get(self.all.v, b"window") else { return Ok(()) };
        if b.t != DOC {
            return if b.t == NULL && self.name == "$minMaxScaler" { Ok(()) } else { parse("'window' field must be an object") };
        }
        let (docs, range, unit) = (get(b.v, b"documents"), get(b.v, b"range"), get(b.v, b"unit"));
        let more = iter(b.v).any(|x| !matches!(x.key, b"documents" | b"range" | b"unit"));
        match (docs, range, unit) {
            _ if is_empty(b.v) => Ok(()),
            (Some(_), Some(_), _) => parse("Window bounds can specify either 'documents' or 'unit', not both."),
            (Some(_), _, Some(_)) => parse("Window bounds can only specify 'unit' with range-based bounds."),
            (Some(_), ..) if more => parse("'window' field that specifies documents cannot have other fields"),
            (_, Some(_), _) if more => parse("'window' field that specifies range cannot have other fields besides 'unit'"),
            (_, None, Some(_)) => parse("'window' field that specifies unit cannot have other fields besides 'range'"),
            (Some(d), ..) => self.documents(w, &d),
            (_, Some(r), u) => self.range(w, &r, u),
            _ => parse("'window' field can only contain 'documents' as the only argument or 'range' with an optional 'unit' field"),
        }
    }
    fn documents(&self, w: &mut Win, e: &El) -> Res<()> {
        let number = |v: &V| match v.el().as_i64().filter(|n| v.el().is_num() && i32::try_from(*n).is_ok()) {
            Some(_) => Ok(()),
            None => parse("Numeric document-based bounds must be an integer"),
        };
        let (lo, hi) = two(e, "documents", number)?;
        let at = |v: &V| v.el().as_i64().unwrap_or(0);
        w.rows = Rows::Docs(lo.number().as_ref().map(at), hi.number().as_ref().map(at));
        if !self.sorted && w.rows != Rows::Docs(None, None) {
            return err(5339901, "Document-based bounds require a sortBy");
        }
        Ok(())
    }
    fn range(&self, w: &mut Win, e: &El, u: Option<El>) -> Res<()> {
        let u = match u {
            None => None,
            Some(u) => match u.as_str() {
                Some(s) => Some(Unit::parse(unit(s)?.0)?),
                None => return parse("'unit' must be a string"),
            },
        };
        let number = |v: &V| match v.el() {
            e if !e.is_num() => parse("Range-based bounds expression must be a number"),
            e if u.is_some() && e.as_i64().is_none() => parse("With 'unit', range-based bounds must be an integer"),
            _ => Ok(()),
        };
        let (lo, hi) = two(e, "range", number)?;
        if self.sort.len() != 1 {
            return err(5339902, "Range-based bounds require sortBy a single field");
        }
        if self.sort[0].1 {
            return err(8947401, "Range-based bounds require an ascending sortBy");
        }
        w.rows = Rows::Range;
        w.range = Some(Range { lo, hi, unit: u });
        Ok(())
    }
}
/// 'min' and 'max' of $minMaxScaler.
fn limit(e: &El) -> Res<V<'static>> {
    let name = String::from_utf8_lossy(e.key);
    match constant(e)? {
        None => parse(format!("'{name}' argument to $minMaxScaler must be a constant")),
        Some(v) if !v.el().is_num() => parse(format!("'{name}' argument to $minMaxScaler must be a numeric type")),
        Some(v) => Ok(v),
    }
}
/// A value can only be scaled among those it belongs to.
fn holds_current(w: &Win) -> Res<()> {
    let (lo, hi) = match (&w.range, w.rows) {
        (Some(r), _) => (r.lo.number().map(|v| v.el().as_f64()), r.hi.number().map(|v| v.el().as_f64())),
        (_, Rows::Docs(a, b)) => (a.map(|x| x as f64), b.map(|x| x as f64)),
        _ => (None, None),
    };
    let say = |which: &str, not: &str, x: f64| {
        parse(format!(
            "{which} specified bound cannot be {not} than 0 (the current doc), as $minMaxScaler must ensure that the current document being processed is always within the configured window. {which} specified bound = {x:.6}"
        ))
    };
    match (lo, hi) {
        (Some(x), _) if x > 0.0 => say("Lower", "greater", x),
        (_, Some(x)) if x < 0.0 => say("Upper", "less", x),
        _ => Ok(()),
    }
}
fn unit(s: &str) -> Res<(&'static str, i64)> {
    UNITS.iter().find(|u| u.0 == s).copied().map_or_else(|| parse(format!("unknown time unit value: {s}")), Ok)
}
/// Reads [lower, upper].
fn two(e: &El, name: &str, number: impl Fn(&V) -> Res<()>) -> Res<(Bound, Bound)> {
    let mut i = if e.t == ARRAY { iter(e.v) } else { iter(EMPTY) };
    let (Some(a), Some(b), None) = (i.next(), i.next(), i.next()) else { return parse(format!("Window bounds must be a 2-element array: {name}: {}", json(e))) };
    let one = |x: El| match x.as_str() {
        Some("unbounded") => Ok(Bound::Open),
        Some("current") => Ok(Bound::Current),
        _ => {
            let v = if x.t == STR { None } else { constant(&x)? };
            let Some(v) = v else { return parse("Window bounds must be 'unbounded', 'current', or a number.") };
            number(&v)?;
            Ok(Bound::By(v))
        }
    };
    let (lo, hi) = (one(a)?, one(b)?);
    if let (Some(l), Some(h)) = (lo.number(), hi.number())
        && l.el().cmp(&h.el()).is_gt()
    {
        return err(5339900, format!("Lower bound must not exceed upper bound: [{}, {}]", json(&l.el()), json(&h.el())));
    }
    Ok((lo, hi))
}
