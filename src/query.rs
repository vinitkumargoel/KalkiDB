//! Filter documents compiled to a tree, and matching them against stored documents.
use crate::bson::*;
use crate::err::*;
use crate::expr::{self, Ex};
use crate::js::Func;
use crate::geo::{self, Near};
use crate::regex::Regex;
use crate::work;
use std::cell::Cell;
use std::cmp::Ordering;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cmp {
    Eq,
    Gt,
    Gte,
    Lt,
    Lte,
}
/// A test on one value.
#[derive(Debug, Clone)]
pub enum P {
    Cmp(Cmp, V<'static>),
    In(Vec<V<'static>>, Vec<Regex>),
    Exists,
    Type(Vec<u8>),
    Size(i64),
    Mod(i64, i64),
    Regex(Box<Regex>, V<'static>),
    /// $elemMatch: the filter runs on each array item.
    Elem(Box<M>),
    /// Bits below 64, higher ones, want set, all (else any).
    Bits(u64, Vec<u32>, bool, bool),
    /// $geoWithin (true) or $geoIntersects.
    Geo(Box<geo::Shape>, bool),
}
#[derive(Debug, Clone)]
pub enum M {
    True,
    False,
    And(Vec<M>),
    Or(Vec<M>),
    Not(Box<M>),
    Path(Path, P),
    Expr(Box<Ex>),
    Where(Func),
    Sample(f64),
    /// Only where a query can also order by distance.
    Near(Box<Near>),
}
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    pub s: String,
    pub segs: Vec<Box<[u8]>>,
}
impl Path {
    pub fn new(s: &str) -> Path {
        let s = s.split('\0').next().unwrap(); // names end at a NUL byte
        Path { s: s.into(), segs: s.split('.').map(|x| x.as_bytes().into()).collect() }
    }
    pub fn this() -> Path {
        Path { s: String::new(), segs: vec![] }
    }
}
pub fn key_str(k: &[u8]) -> Res<&str> {
    std::str::from_utf8(k).or_else(|_| bad("field names must be valid UTF-8"))
}

thread_local! {
    /// May the filter being read have a $where? If not, why.
    static WHERE: Cell<Option<&'static str>> = const { Cell::new(Some(NO_WHERE)) };
}
const NO_WHERE: &str = "$where is not allowed in this context";
fn with_where<T>(why: Option<&'static str>, f: impl FnOnce() -> T) -> T {
    let old = WHERE.replace(why);
    let r = f();
    WHERE.set(old);
    r
}
fn where_of(e: &El) -> Res<Func> {
    if let Some(why) = WHERE.get() {
        return bad(why);
    }
    match e.t {
        STR | CODE if e.str_bytes().is_empty() => bad("code for $where cannot be empty"),
        STR | CODE => Func::predicate(key_str(e.str_bytes())?),
        CODEWS => err(4649201, "$where no longer supports deprecated BSON type CodeWScope"),
        _ => bad("$where got bad type"),
    }
}
pub fn no_where(e: &El) -> Res<()> {
    if e.t == DOC && get(e.v, b"$where").is_some() { bad(NO_WHERE) } else { Ok(()) }
}
/// The filter of a command that reads or changes one collection: the only kind that may have a $where.
pub fn parse_filter(f: &[u8]) -> Res<M> {
    with_where(None, || parse_query(f))
}
/// A filter for a place that cannot order documents by distance, and so takes no $near.
pub fn parse(f: &[u8]) -> Res<M> {
    unordered(tree(f)?)
}
fn unordered(m: M) -> Res<M> {
    if m.has_near() {
        return err(
            5626500,
            "$geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.",
        );
    }
    Ok(m)
}
/// The filter of a query, which may have one $near.
pub fn parse_query(f: &[u8]) -> Res<M> {
    /// Counts the $near that every result must meet; any other is an error.
    fn nears(m: &M) -> Res<usize> {
        match m {
            M::Near(_) => Ok(1),
            M::And(v) => v.iter().map(nears).sum(),
            M::Or(v) if v.len() == 1 => nears(&v[0]),
            m if m.has_near() => bad("geo $near must be top-level expr"),
            _ => Ok(0),
        }
    }
    let m = tree(f)?;
    if nears(&m)? > 1 { bad("Too many geoNear expressions") } else { Ok(m) }
}
fn tree(f: &[u8]) -> Res<M> {
    let mut v = vec![];
    for e in iter(f) {
        let k = key_str(e.key)?;
        if !k.starts_with('$') {
            field(Path::new(k), &e, &mut v)?;
            continue;
        }
        match k {
            "$and" => v.extend(list(&e)?),
            "$or" => v.push(M::Or(list(&e)?)),
            "$nor" => v.push(M::Not(Box::new(M::Or(list(&e)?)))),
            "$expr" => v.push(M::Expr(Box::new(expr::parse(&e)?))),
            "$comment" => {}
            "$sampleRate" if e.is_num() => v.push(M::Sample(e.as_f64())),
            "$alwaysTrue" => {}
            "$alwaysFalse" => v.push(M::False),
            "$where" => v.push(M::Where(where_of(&e)?)),
            "$text" | "$jsonSchema" => return bad(format!("{k} is not supported")),
            _ => return bad(format!("unknown top level operator: {k}. If you have a field name that starts with a '$' symbol, consider using $getField or $setField.")),
        }
    }
    Ok(match v.len() {
        0 => M::True,
        1 => v.pop().unwrap(),
        _ => M::And(v),
    })
}
fn list(e: &El) -> Res<Vec<M>> {
    let k = key_str(e.key)?;
    if e.t != ARRAY {
        return bad(format!("{k} must be an array"));
    }
    if is_empty(e.v) {
        return bad("$and/$or/$nor must be a nonempty array");
    }
    iter(e.v).map(|x| if x.t == DOC { tree(x.v) } else { bad("$or/$and/$nor entries need to be full objects") }).collect()
}
pub fn is_ops(e: &El) -> bool {
    e.t == DOC && iter(e.v).next().is_some_and(|x| x.key.starts_with(b"$") && !matches!(x.key, b"$ref" | b"$id" | b"$db"))
}
fn regex_of(e: &El) -> Res<(Regex, V<'static>)> {
    let i = nul(e.v).unwrap();
    let (p, o) = (&e.v[..i], &e.v[i + 1..e.v.len() - 1]);
    let r = Regex::new(key_str(p)?, key_str(o)?).or_else(|m| err(51091, format!("Regular expression is invalid: {m}")))?;
    Ok((r, V::new(REGEX, e.v)))
}
fn field(path: Path, e: &El, v: &mut Vec<M>) -> Res<()> {
    if e.t == REGEX {
        let (r, val) = regex_of(e)?;
        v.push(M::Path(path, P::Regex(Box::new(r), val)));
        return Ok(());
    }
    if !is_ops(e) {
        v.push(M::Path(path, P::Cmp(Cmp::Eq, V::new(e.t, e.v))));
        return Ok(());
    }
    for x in iter(e.v) {
        let k = key_str(x.key)?;
        let cmp = |c| P::Cmp(c, V::new(x.t, x.v));
        let not = |p| M::Not(Box::new(M::Path(path.clone(), p)));
        let p = match k {
            "$eq" => cmp(Cmp::Eq),
            "$gt" | "$gte" | "$lt" | "$lte" => {
                if x.t == REGEX {
                    return bad(format!("Can't have RegEx as arg to predicate over field '{}'.", path.s));
                }
                cmp(match k {
                    "$gt" => Cmp::Gt,
                    "$gte" => Cmp::Gte,
                    "$lt" => Cmp::Lt,
                    _ => Cmp::Lte,
                })
            }
            "$ne" => {
                if x.t == REGEX {
                    return bad("Can't have regex as arg to $ne.");
                }
                v.push(not(cmp(Cmp::Eq)));
                continue;
            }
            "$in" | "$nin" => {
                if x.t != ARRAY {
                    return bad(format!("{k} needs an array"));
                }
                let (mut vals, mut res) = (vec![], vec![]);
                for i in iter(x.v) {
                    if i.t == REGEX {
                        let (r, val) = regex_of(&i)?;
                        res.push(r);
                        vals.push(val);
                    } else if is_ops(&i) {
                        return bad(format!("cannot nest $ under {k}"));
                    } else {
                        vals.push(V::new(i.t, i.v));
                    }
                }
                vals.sort_by(|a, b| a.el().cmp(&b.el()));
                vals.dedup_by(|a, b| a.el().same(&b.el()));
                let p = P::In(vals, res);
                if k == "$nin" {
                    v.push(not(p));
                    continue;
                }
                p
            }
            "$exists" => {
                if !x.truthy() {
                    v.push(not(P::Exists));
                    continue;
                }
                P::Exists
            }
            "$type" => {
                let mut ts = vec![];
                let items: Vec<El> = if x.t == ARRAY { iter(x.v).collect() } else { vec![x] };
                for i in &items {
                    match i.as_str() {
                        Some("number") => ts.extend([DOUBLE, I32, I64, DEC]),
                        Some(s) => ts.push(type_code(s).map_or_else(|| bad(format!("Unknown type name alias: {s}")), Ok)?),
                        None => match i.as_i64() {
                            Some(-1) => ts.push(MINKEY),
                            Some(n @ (1..=19 | 127)) => ts.push(n as u8),
                            _ => return bad("Invalid numerical type code"),
                        },
                    }
                }
                if ts.is_empty() {
                    return err(PARSE, "typeset must match at least one type");
                }
                P::Type(ts)
            }
            "$size" => match x.as_i64() {
                Some(n) if n >= 0 => P::Size(n),
                _ => return err(PARSE, "Failed to parse $size. Expected a non-negative whole number"),
            },
            "$mod" => {
                let a: Vec<El> = x.items().collect();
                if x.t != ARRAY || a.len() != 2 || !a[0].is_num() || !a[1].is_num() {
                    return bad("malformed mod, needs to be an array of two numbers");
                }
                let (d, r) = (a[0].as_f64() as i64, a[1].as_f64() as i64);
                if d == 0 {
                    return bad("divisor cannot be 0");
                }
                P::Mod(d, r)
            }
            "$regex" => {
                let o = opt_str(e.v, "$options").unwrap_or("");
                match x.t {
                    REGEX if o.is_empty() => {
                        let (r, val) = regex_of(&x)?;
                        P::Regex(Box::new(r), val)
                    }
                    REGEX | STR => {
                        let src = if x.t == STR { x.str_bytes() } else { &x.v[..nul(x.v).unwrap()] };
                        let b = [src, b"\0", o.as_bytes(), b"\0"].concat();
                        if src.contains(&0) {
                            return bad("Regular expression cannot contain an embedded null byte");
                        }
                        let (r, val) = regex_of(&El { t: REGEX, key: b"", v: &b })?;
                        P::Regex(Box::new(r), val)
                    }
                    _ => return bad("$regex has to be a string"),
                }
            }
            "$options" => {
                if get(e.v, b"$regex").is_none() {
                    return bad("$options needs a $regex");
                }
                continue;
            }
            "$not" => {
                let mut inner = vec![];
                match x.t {
                    REGEX => field(path.clone(), &x, &mut inner)?,
                    DOC if is_ops(&x) => field(path.clone(), &x, &mut inner)?,
                    _ => return bad("$not needs a regex or a document"),
                }
                v.push(M::Not(Box::new(M::And(inner))));
                continue;
            }
            "$all" => {
                if x.t != ARRAY {
                    return bad("$all needs an array");
                }
                if is_empty(x.v) {
                    v.push(M::False);
                }
                for i in iter(x.v) {
                    if i.t == DOC && iter(i.v).next().is_some_and(|y| y.key == b"$elemMatch") {
                        field(path.clone(), &i, v)?;
                    } else if is_ops(&i) {
                        return bad("no $ expressions in $all");
                    } else {
                        field(path.clone(), &i, v)?;
                    }
                }
                continue;
            }
            "$elemMatch" => {
                if x.t != DOC {
                    return bad("$elemMatch needs an Object");
                }
                let inner = match iter(x.v).next() {
                    Some(f) if f.key.starts_with(b"$") && !matches!(f.key, b"$and" | b"$or" | b"$nor" | b"$expr" | b"$where") => {
                        let mut inner = vec![];
                        field(Path::this(), &x, &mut inner)?;
                        M::And(inner)
                    }
                    _ => M::And(vec![M::Path(Path::this(), P::Type(vec![DOC, ARRAY])), with_where(Some("$where can only be applied to the top-level document"), || tree(x.v))?]),
                };
                P::Elem(Box::new(inner))
            }
            "$bitsAllSet" | "$bitsAllClear" | "$bitsAnySet" | "$bitsAnyClear" => {
                let (mut mask, mut high) = (0u64, vec![]);
                let mut bit = |b: u32| if b < 64 { mask |= 1 << b } else { high.push(b) };
                match x.t {
                    ARRAY => {
                        for b in iter(x.v) {
                            match b.as_i64() {
                                Some(b @ 0..=0x7FFF_FFFF) => bit(b as u32),
                                _ => return bad(format!("Failed to parse bit position. Expected a non-negative integer in: {}", expr::json(&b))),
                            }
                        }
                    }
                    BIN => x.v[5..].iter().enumerate().for_each(|(i, b)| (0..8).filter(|k| b >> k & 1 == 1).for_each(|k| bit(i as u32 * 8 + k))),
                    _ if x.is_num() => match x.as_i64() {
                        Some(i) if i >= 0 => mask = i as u64,
                        _ => return err(PARSE, format!("Expected a non-negative integer: {k}: {}", expr::json(&x))),
                    },
                    _ => return bad(format!("{k} takes an Array, a number, or a BinData but received: {}", expr::json(&x))),
                }
                P::Bits(mask, high, k.ends_with("Set"), k.starts_with("$bitsAll"))
            }
            "$geoWithin" | "$within" | "$geoIntersects" => {
                // alone among a field's operators
                let mut ops = iter(e.v);
                let other = if ops.next().is_some_and(|f| f.key == x.key) { ops.next() } else { Some(x) };
                let p = P::Geo(Box::new(geo::query(&x, k != "$geoIntersects")?), k != "$geoIntersects");
                if let Some(o) = other {
                    return bad(format!("can't parse extra field: {}: {}", key_str(o.key)?, expr::json(&o)));
                }
                p
            }
            "$near" | "$nearSphere" | "$geoNear" => {
                v.push(M::Near(Box::new(Near::parse(path, e)?)));
                return Ok(());
            }
            "$comment" => continue,
            "$where" => return bad("$where cannot be applied to a field"),
            _ => return bad(format!("unknown operator: {k}")),
        };
        v.push(M::Path(path.clone(), p));
    }
    Ok(())
}

pub fn seg_index(s: &[u8]) -> Option<usize> {
    if s.is_empty() || s.len() > 9 || s.len() > 1 && s[0] == b'0' || !s.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(s).ok()?.parse().ok()
}

/// Calls f with every value the path reaches in v, following arrays, until one returns true.
/// f also learns whether to look inside an array it gets: not when the path's last step was a position in an array.
fn walk(v: &El, segs: &[Box<[u8]>], f: &mut dyn FnMut(&El, bool) -> bool) -> bool {
    let Some((s, rest)) = segs.split_first() else { return f(v, true) };
    // a number in the path can mean an item or a field, so arrays in arrays can be walked in very many ways
    if !work::more(1) {
        return true;
    }
    if v.t == DOC {
        return match get(v.v, s) {
            None => f(&El::MISSING, true),
            Some(e) => walk(&e, rest, f),
        };
    }
    if v.t != ARRAY {
        return f(&El::MISSING, true);
    }
    let n = seg_index(s);
    for (i, x) in iter(v.v).enumerate() {
        if n == Some(i) {
            let hit = match rest {
                [] => f(&x, false),
                // nothing lies behind a plain value in an array, not even a missing field
                _ => matches!(x.t, DOC | ARRAY) && walk(&x, rest, f),
            };
            if hit {
                return true;
            }
        }
        if x.t == DOC && walk(&x, segs, f) {
            return true;
        }
    }
    false
}

fn cmp_ok(c: Cmp, have: &El, want: &El) -> bool {
    let (hc, wc) = (class(have.t), class(want.t));
    if wc == 1 || wc == 127 {
        let have = if have.t == MISSING { El { t: NULL, ..*have } } else { *have };
        let o = have.cmp(want);
        return match c {
            Cmp::Eq => o == Ordering::Equal,
            Cmp::Gt => o == Ordering::Greater,
            Cmp::Gte => o != Ordering::Less,
            Cmp::Lt => o == Ordering::Less,
            Cmp::Lte => o != Ordering::Greater,
        };
    }
    if want.t == NULL {
        return matches!(have.t, NULL | MISSING) && !matches!(c, Cmp::Gt | Cmp::Lt);
    }
    if hc != wc {
        return false;
    }
    if hc == 10 {
        let nan = |e: &El| !e.is_int() && e.as_f64().is_nan();
        let (a, b) = (nan(have), nan(want));
        if a || b {
            return a && b && !matches!(c, Cmp::Gt | Cmp::Lt);
        }
    }
    match c {
        Cmp::Eq => have.same(want),
        Cmp::Gt => have.cmp(want) == Ordering::Greater,
        Cmp::Gte => have.cmp(want) != Ordering::Less,
        Cmp::Lt => have.cmp(want) == Ordering::Less,
        Cmp::Lte => have.cmp(want) != Ordering::Greater,
    }
}

impl P {
    /// Tests one value, not looking inside arrays.
    fn one(&self, e: &El) -> bool {
        match self {
            P::Cmp(c, v) => cmp_ok(*c, e, &v.el()),
            P::In(vals, res) => {
                let hit = if e.t == UNDEF {
                    false
                } else if e.is_nullish() {
                    vals.iter().any(|v| v.t == NULL)
                } else if vals.len() < 8 {
                    vals.iter().any(|v| v.el().same(e))
                } else {
                    vals.binary_search_by(|v| v.el().cmp(e)).is_ok()
                };
                hit || !res.is_empty() && e.as_str().is_some_and(|s| res.iter().any(|r| r.is_match(s)))
            }
            P::Exists => e.t != MISSING,
            P::Type(ts) => ts.contains(&e.t) && e.t != MISSING,
            P::Size(n) => e.t == ARRAY && iter(e.v).count() as i64 == *n,
            P::Mod(d, r) => {
                let f = e.as_f64();
                e.is_num() && f.is_finite() && (if e.t == I64 { rd64(e.v) as i64 } else { f as i64 }).checked_rem(*d).unwrap_or(0) == *r
            }
            P::Regex(r, val) => match e.t {
                STR | SYMBOL => e.as_str().is_some_and(|s| r.is_match(s)),
                REGEX => e.v == &val.b[..],
                _ => false,
            },
            P::Elem(m) => e.t == ARRAY && iter(e.v).any(|x| work::more(1) && m.test_item(&x)),
            P::Bits(mask, high, set, all) => {
                let is = |b: &u32| match e.t {
                    BIN => e.v[5..].get(*b as usize / 8).is_some_and(|x| x >> (b % 8) & 1 == 1),
                    _ => e.as_i64().is_some_and(|i| i < 0), // the sign goes on forever
                };
                let low = match e.t {
                    BIN => e.v[5..].iter().take(8).enumerate().fold(0, |m, (i, b)| m | (*b as u64) << (8 * i)),
                    _ => match e.as_i64() {
                        Some(i) if e.is_num() => i as u64,
                        _ => return false,
                    },
                };
                let hit = if *set { low } else { !low } & mask;
                if *all { hit == *mask && high.iter().all(|b| is(b) == *set) } else { hit != 0 || high.iter().any(|b| is(b) == *set) }
            }
            P::Geo(s, within) => matches!(e.t, DOC | ARRAY) && work::more(4) && geo::stored(e, !s.flat()).is_some_and(|o| if *within { s.holds(&o) } else { s.meets(&o) }),
        }
    }
    fn expands(&self) -> bool {
        !matches!(self, P::Exists | P::Size(_) | P::Elem(_))
    }
    pub fn test(&self, e: &El) -> bool {
        self.one(e) || e.t == ARRAY && self.expands() && iter(e.v).any(|x| work::more(1) && self.one(&x))
    }
}
/// Expressions come last, so that one that fails is only reported when the other parts leave it to decide.
fn cheap_first(v: &[M]) -> impl Iterator<Item = &M> {
    v.iter().filter(|m| !m.has_expr()).chain(v.iter().filter(|m| m.has_expr()))
}
impl M {
    /// Matches a whole document.
    #[inline]
    pub fn matches(&self, doc: &[u8]) -> bool {
        self.test(&El { t: DOC, key: b"", v: doc })
    }
    fn test(&self, root: &El) -> bool {
        match self {
            M::True => true,
            M::False => false,
            M::And(v) => v.iter().all(|m| work::more(1 + root.v.len() / 1024) && m.test(root)),
            M::Or(v) => v.iter().any(|m| work::more(1 + root.v.len() / 1024) && m.test(root)),
            M::Not(m) => !m.test(root),
            M::Path(p, pred) => match &p.segs[..] {
                [] => pred.one(root),
                [s] if root.t == DOC => pred.test(&get(root.v, s).unwrap_or(El::MISSING)),
                segs => walk(root, segs, &mut |e, inside| if inside { pred.test(e) } else { pred.one(e) }),
            },
            M::Where(f) => root.t == DOC && f.test(root.v).is_ok_and(|b| b),
            M::Expr(e) => root.t == DOC && e.eval(&expr::Ctx::new(root.v)).is_ok_and(|v| expr::truthy(&v.el())),
            M::Sample(r) => expr::random() < *r,
            M::Near(n) => n.wanted(root.v).is_some(),
        }
    }
    /// Tests an array's item. A filter on fields reads an item that is an array as if it were a document.
    fn test_item(&self, x: &El) -> bool {
        let fields = matches!(self, M::And(v) if matches!(&v[..], [M::Path(p, P::Type(_)), _] if p.segs.is_empty()));
        if x.t == ARRAY && fields { self.test(&El { t: DOC, ..*x }) } else { self.test(x) }
    }
    /// Runs $expr parts once so that a failing expression is reported instead of read as "no match".
    pub fn check(&self, doc: &[u8]) -> Res<bool> {
        match self {
            M::Where(f) => f.test(doc),
            M::Expr(e) => e.eval(&expr::Ctx::new(doc)).map(|v| expr::truthy(&v.el())),
            M::And(v) => {
                for m in cheap_first(v) {
                    if !m.check(doc)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            M::Or(v) => {
                for m in cheap_first(v) {
                    if m.check(doc)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            M::Not(m) => Ok(!m.check(doc)?),
            m => Ok(m.matches(doc)),
        }
    }
    pub fn has_expr(&self) -> bool {
        match self {
            M::Expr(_) | M::Where(_) => true,
            M::And(v) | M::Or(v) => v.iter().any(M::has_expr),
            M::Not(m) => m.has_expr(),
            _ => false,
        }
    }
    fn has_near(&self) -> bool {
        match self {
            M::Near(_) => true,
            M::And(v) | M::Or(v) => v.iter().any(M::has_near),
            M::Not(m) | M::Path(_, P::Elem(m)) => m.has_near(),
            _ => false,
        }
    }
    /// The $near of a query, which orders its results.
    pub fn near(&self) -> Option<&Near> {
        match self {
            M::Near(n) => Some(n),
            M::And(v) => v.iter().find_map(M::near),
            M::Or(v) if v.len() == 1 => v[0].near(),
            _ => None,
        }
    }
    /// Roughly how many tests this makes on a document.
    pub fn weight(&self) -> usize {
        match self {
            M::And(v) | M::Or(v) => v.iter().map(M::weight).sum::<usize>() + 1,
            M::Not(m) => m.weight(),
            M::Path(_, P::Elem(m)) => m.weight() * 4,
            M::Where(_) => 100,
            M::Path(_, P::In(v, r)) => 1 + v.len().min(8) + r.len(),
            _ => 1,
        }
    }
    /// The parts that must all hold.
    pub fn conjuncts(&self) -> &[M] {
        match self {
            M::True => &[],
            M::And(v) => v,
            m => std::slice::from_ref(m),
        }
    }
    /// Which item of the array at `path` the filter matched, for the positional operator.
    pub fn position(&self, doc: &[u8], path: &str) -> Option<usize> {
        let mut found = None;
        for m in self.conjuncts() {
            match m {
                M::And(_) => found = m.position(doc, path).or(found),
                M::Path(p, pred) => {
                    let rest = if p.s == path { "" } else { p.s.strip_prefix(path).and_then(|r| r.strip_prefix('.')).unwrap_or("\0") };
                    if rest == "\0" {
                        continue;
                    }
                    let Some(a) = get_path(doc, path.as_bytes()).filter(|a| a.t == ARRAY) else { continue };
                    let segs = if rest.is_empty() { vec![] } else { Path::new(rest).segs };
                    if let Some(i) = segs.first().and_then(|s| seg_index(s)) {
                        found = Some(i);
                        continue;
                    }
                    let hit = iter(a.v).position(|x| match pred {
                        P::Elem(m) if segs.is_empty() => m.test_item(&x),
                        _ => walk(&x, &segs, &mut |e, inside| if inside { pred.test(e) } else { pred.one(e) }),
                    });
                    found = hit.or(found);
                }
                _ => {}
            }
        }
        found
    }
}

/// A condition on array items, as $pull takes it.
pub fn item(e: &El) -> Res<M> {
    if e.t == DOC && !is_ops(e) {
        return Ok(M::And(vec![M::Path(Path::this(), P::Type(vec![DOC])), parse(e.v)?]));
    }
    let mut v = vec![];
    field(Path::this(), e, &mut v)?;
    unordered(M::And(v))
}
impl M {
    pub fn matches_value(&self, e: &El) -> bool {
        self.test(e)
    }
    /// The same for a value as a field would hold it: conditions also look at the items of an array.
    pub fn matches_field(&self, e: &El) -> bool {
        match self {
            M::And(v) => v.iter().all(|m| m.matches_field(e)),
            M::Or(v) => v.iter().any(|m| m.matches_field(e)),
            M::Not(m) => !m.matches_field(e),
            M::Path(p, pred) if p.segs.is_empty() => pred.test(e),
            _ => self.test(e),
        }
    }
    /// Fields with a fixed value, which an upsert starts from.
    pub fn equalities(&self, out: &mut Vec<(String, V<'static>)>) {
        for m in self.conjuncts() {
            match m {
                M::Path(p, P::Cmp(Cmp::Eq, v)) => out.push((p.s.clone(), v.clone())),
                M::Path(p, P::In(v, r)) if v.len() == 1 && r.is_empty() => out.push((p.s.clone(), v[0].clone())),
                M::And(_) => m.equalities(out),
                M::Or(v) if v.len() == 1 => v[0].equalities(out),
                _ => {}
            }
        }
    }
}
impl M {
    /// Replaces variables inside $expr with fixed values.
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        match self {
            M::And(v) | M::Or(v) => v.iter_mut().for_each(|m| m.bind(vars)),
            M::Not(m) => m.bind(vars),
            M::Expr(e) => e.bind(vars),
            _ => {}
        }
    }
    /// Adds plain equalities that $expr parts imply, so that an index can find candidates.
    pub fn with_expr_hints(self) -> M {
        fn walk(e: &Ex, out: &mut Vec<M>) {
            let plain = |v: &V| !matches!(v.t, NULL | MISSING | UNDEF | ARRAY | REGEX);
            match e {
                Ex::And(v) => v.iter().for_each(|x| walk(x, out)),
                Ex::Fn(op @ ("$eq" | "$in"), a) => {
                    let (p, c) = match (&a[0], &a[1]) {
                        (Ex::Path(None, p), Ex::Const(c)) => (p, c),
                        (Ex::Const(c), Ex::Path(None, p)) if *op == "$eq" => (p, c),
                        _ => return,
                    };
                    if p.is_empty() {
                        return;
                    }
                    let path = Path::new(&p.iter().map(|s| String::from_utf8_lossy(s)).collect::<Vec<_>>().join("."));
                    if *op == "$eq" && plain(c) {
                        out.push(M::Path(path, P::Cmp(Cmp::Eq, c.clone())));
                    } else if *op == "$in" && c.t == ARRAY {
                        let v: Vec<V> = iter(&c.b).map(|x| V::new(x.t, x.v)).collect();
                        if v.iter().all(plain) {
                            out.push(M::Path(path, P::In(v, vec![])));
                        }
                    }
                }
                _ => {}
            }
        }
        if !self.has_expr() {
            return self;
        }
        let mut v = match self {
            M::And(v) => v,
            m => vec![m],
        };
        let mut more = vec![];
        for m in &v {
            if let M::Expr(e) = m {
                walk(e, &mut more);
            }
        }
        more.append(&mut v);
        M::And(more)
    }
}
