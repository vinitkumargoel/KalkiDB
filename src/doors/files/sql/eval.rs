//! Works out the expressions of a query for one record.
use super::parse::{Cmp, Expr, Func, Step, Sum, parts};
use super::time::Time;
use super::value::{Number, Val, cast};
use super::{Bad, Done, MOST_RECORD, bad};
use crate::base::clock::now_ms;
use crate::types::dec::Dec;
use std::borrow::Cow;
use std::cell::Cell;
use std::cmp::Ordering;
use std::time::{Duration, Instant};

/// A record, as an expression sees it.
pub enum Row<'a> {
    /// The fields of a line, and the names in the head of the file.
    Csv(&'a [&'a str], &'a [String]),
    Json(Val<'a>),
}
pub struct Eval<'a> {
    pub row: &'a Row<'a>,
    /// What the sums have come to, once all records have been seen.
    pub sums: &'a [Val<'static>],
    pub clock: &'a Clock,
}
/// One record may take so long.
const RECORD: Duration = Duration::from_secs(20);
/// The time that a query may take. Comparing long texts with patterns can take long within one record.
pub struct Clock {
    pub until: Instant,
    /// The moment for UTCNOW: the same for all records.
    now: i64,
    steps: Cell<u32>,
    /// When the record that is looked at has had its time.
    record: Cell<Instant>,
}
impl Clock {
    pub fn new(until: Instant) -> Clock {
        Clock { until, now: now_ms(), steps: Cell::new(0), record: Cell::new(until) }
    }
    /// Another record comes. Only between two of them is it seen whether anybody still waits for the answer, so none may take for ever.
    pub fn next(&self) {
        self.record.set(Instant::now() + RECORD);
    }
    pub fn look(&self) -> Done<()> {
        let now = Instant::now();
        if now >= self.record.get() && self.record.get() < self.until {
            return bad("Busy", "The query took too long for one line or document of the file, and was stopped. A simpler pattern for LIKE helps.");
        }
        if now < self.until { Ok(()) } else { bad("Busy", "The query took too long and was stopped. Look at less with a scan range, or at a smaller file.") }
    }
    fn spend(&self, n: usize) -> Done<()> {
        let all = self.steps.get().saturating_add(n.min(1 << 30) as u32);
        self.steps.set(if all > 1 << 22 { 0 } else { all });
        if all > 1 << 22 { self.look() } else { Ok(()) }
    }
}
/// The field `_3` is the third.
pub fn numbered(name: &str) -> Option<usize> {
    name.strip_prefix('_')?.parse::<usize>().ok().filter(|n| *n > 0 && !name.starts_with("_+")).map(|n| n - 1)
}
/// Finds the column with this name, among those of the head.
fn column(head: &[String], name: &str, just: bool) -> Done<usize> {
    let mut all = head.iter().enumerate().filter(|(_, h)| if just { *h == name } else { h.eq_ignore_ascii_case(name) || h.to_lowercase() == name.to_lowercase() });
    if let Some((i, first)) = all.next() {
        return if all.any(|(_, h)| h != first) { ambiguous(name) } else { Ok(i) };
    }
    let Some(i) = numbered(name) else {
        let name: String = name.chars().take(100).collect();
        return bad("MissingHeaders", format!("The file has no column \"{name}\". Columns are called _1, _2 and so on, or by the names in its first line if FileHeaderInfo is USE."));
    };
    Ok(i)
}
/// Puts the numbers of columns in the place of their names, once the head of a CSV file is known.
pub fn resolve(e: &mut Expr, head: &[String]) -> Done<()> {
    if let Expr::Path(p) = e {
        match &p[..] {
            [] => {}
            [Step::Key(k, just)] => *p = vec![Step::Index(column(head, k, *just)?)],
            _ => return bad("InvalidKeyPath", "A column of a CSV file has nothing inside it that a path could lead to."),
        }
    }
    let mut r = Ok(());
    parts(e, &mut |x| {
        if r.is_ok() {
            r = resolve(x, head);
        }
    });
    r
}
fn ambiguous<T>(name: &str) -> Done<T> {
    bad("AmbiguousFieldName", format!("Several fields are called \"{name}\" but for small and capital letters. Write the one that is meant in double quotes."))
}
/// Finds a field of an object.
fn field<'v, 'a>(all: &'v [(Cow<'a, str>, Val<'a>)], name: &str, just: bool) -> Done<Option<&'v Val<'a>>> {
    if just {
        return Ok(all.iter().find(|f| f.0 == name).map(|f| &f.1));
    }
    let same = |k: &str| k.eq_ignore_ascii_case(name) || !k.is_ascii() && k.to_lowercase() == name.to_lowercase();
    let mut some = all.iter().filter(|f| same(&f.0));
    let first = some.next();
    if first.is_some_and(|a| some.any(|b| a.0 != b.0)) { ambiguous(name) } else { Ok(first.map(|f| &f.1)) }
}
fn text_of<'v>(v: &'v Val<'_>, name: &str) -> Done<Cow<'v, str>> {
    match v {
        Val::List(_) | Val::Obj(_) => bad("IncorrectSqlFunctionArgumentType", format!("{name} works with text, not with lists and objects.")),
        v => Ok(v.text()),
    }
}
fn number_of(v: &Val, name: &str) -> Done<Number> {
    v.number().ok_or_else(|| Bad::new("CastFailed", format!("{name} reckons with numbers, and \"{}\" is none.", v.text().chars().take(40).collect::<String>())))
}
fn time_of(v: &Val, name: &str) -> Done<Time> {
    match v {
        Val::Time(t) => Some(*t),
        Val::Str(s) => Time::read(s),
        _ => None,
    }
    .ok_or_else(|| Bad::new("ValueParseFailure", format!("{name} works with times, and \"{}\" is none. They look like 2026-02-23T12:14:33Z.", v.text().chars().take(40).collect::<String>())))
}
impl<'a> Eval<'a> {
    /// Is it true? What is not known is not.
    pub fn holds(&self, e: &'a Expr) -> Done<bool> {
        Ok(self.truth(e)? == Some(true))
    }
    fn truth(&self, e: &'a Expr) -> Done<Option<bool>> {
        match self.of(e)? {
            Val::Bool(b) => Ok(Some(b)),
            v if v.none() => Ok(None),
            Val::Str(s) if super::value::truth(&s).is_some() => Ok(super::value::truth(&s)),
            v => bad("InvalidDataType", format!("\"{}\" is neither true nor false.", v.text().chars().take(40).collect::<String>())),
        }
    }
    /// Is any (or, all with `any` = false) of them true, as SQL has it with what is not known?
    fn some(&self, all: &'a [Expr], any: bool) -> Done<Val<'a>> {
        let mut unknown = false;
        for e in all {
            match self.truth(e)? {
                Some(b) if b == any => return Ok(Val::Bool(any)),
                None => unknown = true,
                _ => {}
            }
        }
        Ok(if unknown { Val::Null } else { Val::Bool(!any) })
    }
    fn path(&self, path: &'a [Step]) -> Done<Val<'a>> {
        match self.row {
            Row::Csv(fields, head) => match path {
                // (such as COUNT(s))
                [] => Ok(Val::Obj(fields.iter().enumerate().map(|(i, f)| (head.get(i).map_or_else(|| Cow::from(format!("_{}", i + 1)), |h| (&**h).into()), Val::str(*f))).collect())),
                [Step::Index(i)] => Ok(fields.get(*i).map_or(Val::Missing, |f| Val::str(*f))),
                _ => bad("InvalidKeyPath", "A column of a CSV file has nothing inside it that a path could lead to."),
            },
            Row::Json(v) => {
                let mut at = v;
                for s in path {
                    let next = match (s, at) {
                        (Step::Key(k, just), Val::Obj(all)) => field(all, k, *just)?,
                        (Step::Index(i), Val::List(l)) => l.get(*i),
                        _ => None,
                    };
                    match next {
                        Some(v) => at = v,
                        None => return Ok(Val::Missing),
                    }
                }
                Ok(at.clone())
            }
        }
    }
    pub fn of(&self, e: &'a Expr) -> Done<Val<'a>> {
        use Ordering::*;
        Ok(match e {
            Expr::Null => Val::Null,
            Expr::Missing => Val::Missing,
            Expr::Bool(b) => Val::Bool(*b),
            Expr::Text(s) => Val::str(&**s),
            Expr::Number(n) => Val::Num(n),
            Expr::Sum(i) => self.sums.get(*i).cloned().unwrap_or(Val::Null),
            Expr::Path(p) => self.path(p)?,
            Expr::Not(a) => self.truth(a)?.map_or(Val::Null, |b| Val::Bool(!b)),
            Expr::And(l) => self.some(l, false)?,
            Expr::Or(l) => self.some(l, true)?,
            Expr::Minus(a) => match self.of(a)? {
                v if v.none() => Val::Null,
                v => Number::Int(0).reckon(b'-', number_of(&v, "-")?)?.val(),
            },
            Expr::Reckon(op, a, b) => match (self.of(a)?, self.of(b)?) {
                (a, b) if a.none() || b.none() => Val::Null,
                (a, b) => {
                    let name = (*op as char).to_string();
                    number_of(&a, &name)?.reckon(*op, number_of(&b, &name)?)?.val()
                }
            },
            Expr::Joined(l) => {
                let mut o = String::new();
                for e in l {
                    let v = self.of(e)?;
                    if v.none() {
                        return Ok(Val::Null);
                    }
                    o.push_str(&text_of(&v, "||")?);
                    if o.len() > MOST_RECORD {
                        return bad("ColumnTooLong", "A text that || puts together has more than 1 MB.");
                    }
                }
                Val::str(o)
            }
            Expr::Compare(c, a, b) => match (self.of(a)?, self.of(b)?) {
                (a, b) if a.none() || b.none() => Val::Null,
                (a, b) => match (c, a.order(&b)) {
                    // (values that have no order are not the same)
                    (Cmp::Eq, o) => Val::Bool(o == Some(Equal)),
                    (Cmp::Ne, o) => Val::Bool(o != Some(Equal)),
                    (_, None) => Val::Null,
                    (Cmp::Lt, Some(o)) => Val::Bool(o == Less),
                    (Cmp::Le, Some(o)) => Val::Bool(o != Greater),
                    (Cmp::Gt, Some(o)) => Val::Bool(o == Greater),
                    (Cmp::Ge, Some(o)) => Val::Bool(o != Less),
                },
            },
            Expr::Between(x, a, b) => {
                let x = self.of(x)?;
                match (x.order(&self.of(a)?), x.order(&self.of(b)?)) {
                    (Some(a), Some(b)) => Val::Bool(a != Less && b != Greater),
                    (Some(Less), _) | (_, Some(Greater)) => Val::Bool(false),
                    _ => Val::Null,
                }
            }
            Expr::In(x, l) => {
                let x = self.of(x)?;
                let mut unknown = x.none();
                for e in l {
                    let v = self.of(e)?;
                    unknown |= v.none();
                    if x.order(&v) == Some(Equal) {
                        return Ok(Val::Bool(true));
                    }
                }
                if unknown { Val::Null } else { Val::Bool(false) }
            }
            Expr::Like(x, p, escape) => {
                let (x, p) = (self.of(x)?, self.of(p)?);
                let escape = match escape {
                    None => None,
                    Some(e) => {
                        let t = self.of(e)?.text().into_owned();
                        let mut c = t.chars();
                        match (c.next(), c.next()) {
                            (Some(c), None) => Some(c),
                            _ => return bad("EvaluatorLikePatternInvalidEscapeSequence", "Behind ESCAPE stands one letter."),
                        }
                    }
                };
                if x.none() || p.none() {
                    return Ok(Val::Null);
                }
                if matches!(x, Val::List(_) | Val::Obj(_)) {
                    return bad("LikeInvalidInputs", "LIKE compares texts.");
                }
                Val::Bool(self.like(&x.text(), &p.text(), escape)?)
            }
            Expr::IsNull(a) => Val::Bool(self.of(a)?.none()),
            Expr::IsMissing(a) => Val::Bool(matches!(self.of(a)?, Val::Missing)),
            Expr::Cast(a, k) => cast(self.of(a)?, *k)?,
            Expr::Case(None, all, other) => {
                for (when, then) in all {
                    if self.holds(when)? {
                        return self.of(then);
                    }
                }
                other.as_ref().map_or(Ok(Val::Null), |e| self.of(e))?
            }
            Expr::Case(Some(x), all, other) => {
                let x = self.of(x)?;
                for (when, then) in all {
                    if x.order(&self.of(when)?) == Some(Equal) {
                        return self.of(then);
                    }
                }
                other.as_ref().map_or(Ok(Val::Null), |e| self.of(e))?
            }
            Expr::Call(f, l) => self.call(*f, l)?,
        })
    }
    fn call(&self, f: Func, l: &'a [Expr]) -> Done<Val<'a>> {
        match f {
            Func::Now => return Ok(Val::Time(Time { ms: self.clock.now, zone: 0 })),
            Func::Coalesce => {
                for e in l {
                    let v = self.of(e)?;
                    if !v.none() {
                        return Ok(v);
                    }
                }
                return Ok(Val::Null);
            }
            Func::NullIf => {
                let (a, b) = (self.of(&l[0])?, self.of(&l[1])?);
                return Ok(if a.order(&b) == Some(Ordering::Equal) { Val::Null } else { a });
            }
            _ => {}
        }
        let v = l.iter().map(|e| self.of(e)).collect::<Done<Vec<_>>>()?;
        if v.iter().any(Val::none) {
            return Ok(Val::Null);
        }
        Ok(match f {
            Func::Length => Val::Int(text_of(&v[0], "CHAR_LENGTH")?.chars().count() as i64),
            Func::Lower => Val::str(text_of(&v[0], "LOWER")?.to_lowercase()),
            Func::Upper => Val::str(text_of(&v[0], "UPPER")?.to_uppercase()),
            Func::Substring => {
                let t = text_of(&v[0], "SUBSTRING")?;
                let whole = |i: usize| number_of(&v[i], "SUBSTRING")?.whole().ok_or_else(|| Bad::new("IllegalSqlFunctionArgument", "SUBSTRING counts letters with whole numbers."));
                let from = whole(1)?;
                let end = if v.len() > 2 {
                    let n = whole(2)?;
                    if n < 0 {
                        return bad("EvaluatorInvalidArguments", "SUBSTRING can't take fewer than 0 letters.");
                    }
                    from.saturating_add(n)
                } else {
                    i64::MAX
                };
                // (what stands before the first letter counts as well)
                let from = from.max(1);
                Val::str(t.chars().skip(from as usize - 1).take(end.saturating_sub(from).max(0) as usize).collect::<String>())
            }
            Func::Trim(a, b) => {
                let t = text_of(&v[0], "TRIM")?;
                let letters: Vec<char> = v.get(1).map_or(vec![' '], |v| v.text().chars().collect());
                self.clock.spend(t.len().min(1 << 16) * (letters.len() / 64 + 1))?;
                if letters.len() > 1000 {
                    return bad("IllegalSqlFunctionArgument", "TRIM takes away 1,000 different letters at most.");
                }
                let mut s = &*t;
                if a {
                    s = s.trim_start_matches(&letters[..]);
                }
                if b {
                    s = s.trim_end_matches(&letters[..]);
                }
                Val::str(s.to_string())
            }
            Func::DateAdd(u) => {
                let n = number_of(&v[0], "DATE_ADD")?.whole().ok_or_else(|| Bad::new("IllegalSqlFunctionArgument", "DATE_ADD adds whole numbers."))?;
                Val::Time(time_of(&v[1], "DATE_ADD")?.add(u, n)?)
            }
            Func::DateDiff(u) => Val::Int(time_of(&v[0], "DATE_DIFF")?.until(u, time_of(&v[1], "DATE_DIFF")?)),
            Func::Extract(u) => Val::Int(time_of(&v[0], "EXTRACT")?.part(u)),
            Func::ToString => Val::str(time_of(&v[0], "TO_STRING")?.format(&v[1].text())?),
            Func::ToTimestamp => Val::Time(time_of(&v[0], "TO_TIMESTAMP")?),
            Func::Now | Func::Coalesce | Func::NullIf => Val::Null, // (done above)
        })
    }
    /// % stands for any letters, _ for one, and what follows `escape` for itself.
    fn like(&self, s: &str, pattern: &str, escape: Option<char>) -> Done<bool> {
        enum P {
            Any,
            One,
            Is(char),
        }
        let (mut p, mut c) = (vec![], pattern.chars());
        while let Some(x) = c.next() {
            p.push(match x {
                x if Some(x) == escape => match c.next() {
                    Some(y) if matches!(y, '%' | '_') || Some(y) == escape => P::Is(y),
                    _ => return bad("EvaluatorLikePatternInvalidEscapeSequence", "In a pattern of LIKE the letter of ESCAPE stands before %, _ or itself."),
                },
                '%' => P::Any,
                '_' => P::One,
                x => P::Is(x),
            });
        }
        // (only the last % that was passed can have to take more: what was found before it stays)
        let (mut i, mut j, mut back) = (0, 0, None);
        while i < s.len() {
            self.clock.spend(1)?;
            let x = s[i..].chars().next().unwrap_or_default();
            match p.get(j) {
                Some(P::Any) => {
                    j += 1;
                    back = Some((i, j));
                }
                Some(P::One) => (i, j) = (i + x.len_utf8(), j + 1),
                Some(P::Is(c)) if *c == x => (i, j) = (i + x.len_utf8(), j + 1),
                _ => {
                    let Some((at, to)) = back else { return Ok(false) };
                    let next = at + s[at..].chars().next().map_or(1, char::len_utf8);
                    back = Some((next, to));
                    (i, j) = (next, to);
                }
            }
        }
        Ok(p[j..].iter().all(|p| matches!(p, P::Any)))
    }
}

/// One of COUNT, SUM, AVG, MIN and MAX while the records go by.
pub struct Adder {
    what: Sum,
    n: i64,
    sum: Number,
    best: Option<Val<'static>>,
}
/// An order of all values, whatever they are: numbers come first, then times, then the rest. Else the smallest would hang on which row comes
/// first.
fn ranks(a: &Val, b: &Val) -> Ordering {
    let kind = |v: &Val| if v.is_number() { 0 } else if matches!(v, Val::Time(_)) { 1 } else { 2 };
    kind(a).cmp(&kind(b)).then_with(|| if kind(a) < 2 { a.order(b).unwrap_or(Ordering::Equal) } else { a.text().cmp(&b.text()) })
}
impl Adder {
    pub fn new(what: Sum) -> Adder {
        Adder { what, n: 0, sum: Number::Int(0), best: None }
    }
    /// None: a record counts, whatever is in it.
    pub fn add(&mut self, v: Option<Val>) -> Done<()> {
        // (the smallest and the largest are of what stands there, and a cell without anything is none of it)
        let best = matches!(self.what, Sum::Min | Sum::Max);
        if v.as_ref().is_some_and(|v| v.none() || best && matches!(v, Val::Str(s) if s.trim().is_empty())) {
            return Ok(());
        }
        self.n += 1;
        match (self.what, v) {
            (Sum::Count, _) | (_, None) => {}
            (Sum::Sum, Some(v)) => self.sum = self.sum.reckon(b'+', number_of(&v, "SUM")?)?,
            (Sum::Avg, Some(v)) => self.sum = self.sum.reckon(b'+', number_of(&v, "AVG")?)?,
            (what, Some(v)) => {
                // (all that a CSV file has is text: numbers in it are compared as numbers)
                let v = match &v {
                    Val::Time(t) => Val::Time(*t),
                    v => v.number().map_or_else(|| Val::str(v.text().into_owned()), Number::val),
                };
                let wanted = if what == Sum::Min { Ordering::Less } else { Ordering::Greater };
                let better = self.best.as_ref().is_none_or(|b| ranks(&v, b) == wanted);
                if better {
                    self.best = Some(v);
                }
            }
        }
        Ok(())
    }
    pub fn done(self) -> Done<Val<'static>> {
        Ok(match self.what {
            Sum::Count => Val::Int(self.n),
            _ if self.n == 0 => Val::Null,
            Sum::Sum => self.sum.val(),
            Sum::Avg => match self.sum {
                Number::Float(f) => Val::Float(f / self.n as f64),
                s => Val::Dec(s.dec().div(Dec::int(self.n))),
            },
            _ => self.best.unwrap_or(Val::Null),
        })
    }
}
