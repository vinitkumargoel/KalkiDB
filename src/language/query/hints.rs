//! Plain conditions that $expr parts imply, so that an index can find candidates.
use super::*;

impl M {
    /// Adds plain conditions that $expr parts imply, so that an index can find candidates.
    pub fn with_expr_hints(self) -> M {
        if !self.has_expr() {
            return self;
        }
        let sure = !self.may_fail();
        self.hinted(sure)
    }
    fn hinted(self, sure: bool) -> M {
        let mut v = match self {
            M::And(v) => v,
            m => vec![m],
        };
        let mut more = vec![];
        // a plan for each of very many alternatives would cost more than it saves
        let mut left = 500;
        for m in &mut v {
            if let M::Or(b) = m && sure && b.len() <= 100 && b.iter().any(M::has_expr) {
                b.iter_mut().filter(|m| m.has_expr()).for_each(|m| *m = std::mem::replace(m, M::True).hinted(true));
            }
        }
        for m in &v {
            let M::Expr(e) = m else { continue };
            let all = match implied(e, sure) {
                Some(M::And(x)) => x,
                x => Vec::from_iter(x),
            };
            more.extend(all.into_iter().filter(|m| {
                let n = if let M::Or(_) = m { m.weight() } else { 0 };
                let fits = n <= left;
                left -= if fits { n } else { 0 };
                fits
            }));
        }
        // and what is beside an $or is looked at again for each of its alternatives, long lists too
        let beside: usize = more.iter().chain(&v).map(|m| if let M::Path(_, P::In(v, _)) = m { v.len() } else { 0 }).sum();
        more.retain(|m| !matches!(m, M::Or(b) if b.len() * beside > 500_000));
        more.append(&mut v);
        M::And(more)
    }
}
/// A plain condition that every document meets for which the expression is true. Others may meet it too: it says nothing of items
/// of arrays, or of null and a missing field, which an expression tells apart. `sure`: the filter cannot fail. If it can, the choice
/// between several indexes and the order asked for isn't free (see `pick`), so then there are no alternatives here.
fn implied(e: &Ex, sure: bool) -> Option<M> {
    let whole = |p: &[Box<[u8]>]| Path::new(&p.iter().map(|s| String::from_utf8_lossy(s)).collect::<Vec<_>>().join("."));
    let plain = |v: &V| !matches!(v.t, MISSING | UNDEF | ARRAY | REGEX);
    match e {
        Ex::And(v) => {
            let mut all = vec![];
            for m in v.iter().filter_map(|x| implied(x, sure)) {
                if let M::And(mut x) = m { all.append(&mut x) } else { all.push(m) }
            }
            if all.len() < 2 { all.pop() } else { Some(M::And(all)) }
        }
        Ex::Or(v) => either(v.iter().map(|x| implied(x, sure)), sure),
        Ex::Compare(Rel::Eq, a) => match &a[..] {
            [Ex::Path(None, p), Ex::Const(c)] | [Ex::Const(c), Ex::Path(None, p)] if !p.is_empty() && plain(c) => Some(M::Path(whole(p), P::Cmp(Cmp::Eq, c.clone()))),
            _ => None,
        },
        Ex::Compare(r, a) => {
            let (p, c, back) = match &a[..] {
                [Ex::Path(None, p), Ex::Const(c)] => (p, c, false),
                [Ex::Const(c), Ex::Path(None, p)] => (p, c, true),
                _ => return None,
            };
            let op = match (r, back) {
                (Rel::Gt, false) | (Rel::Lt, true) => Cmp::Gt,
                (Rel::Gte, false) | (Rel::Lte, true) => Cmp::Gte,
                (Rel::Lt, false) | (Rel::Gt, true) => Cmp::Lt,
                (Rel::Lte, false) | (Rel::Gte, true) => Cmp::Lte,
                _ => return None,
            };
            // values whose keys are known to be in the order of the values
            let known = matches!(c.t, I32 | I64 | DOUBLE | STR | OID | DATE | BOOL) && !(c.t == DOUBLE && c.el().as_f64().is_nan());
            (!p.is_empty() && known).then(|| M::Span(whole(p), op, c.clone()))
        }
        Ex::Call(f) if f.name() == "$in" => {
            let [Ex::Path(None, p), Ex::Const(c)] = &f.args[..] else { return None };
            if p.is_empty() || c.t != ARRAY {
                return None;
            }
            let v: Vec<V> = iter(&c.b).map(|x| V::new(x.t, x.v)).collect();
            v.iter().all(plain).then(|| M::Path(whole(p), among(v, vec![])))
        }
        _ => None,
    }
}
/// One of these conditions, if there is one for each alternative. The values asked of one path become a single list.
fn either(all: impl Iterator<Item = Option<M>>, sure: bool) -> Option<M> {
    let (mut out, mut at) = (vec![], HashMap::new());
    for m in all {
        let m = m?;
        for m in if let M::Or(v) = m { v } else { vec![m] } {
            let (p, mut v) = match m {
                M::Path(p, P::Cmp(Cmp::Eq, v)) => (p, vec![v]),
                M::Path(p, P::In(v, _)) => (p, v),
                m => {
                    out.push(m);
                    continue;
                }
            };
            let n = *at.entry(p.s.clone()).or_insert(out.len());
            match out.get_mut(n) {
                Some(M::Path(_, P::In(all, _))) => all.append(&mut v),
                _ => out.push(M::Path(p, P::In(v, vec![]))),
            }
        }
    }
    for m in &mut out {
        if let M::Path(_, P::In(v, _)) = m {
            let P::In(all, _) = among(std::mem::take(v), vec![]) else { unreachable!() };
            *v = all;
        }
    }
    // these hold for every document, so where no index is used the others need not be tested
    out.sort_by_key(|m| !matches!(m, M::Span(..)));
    match out.len() {
        0 | 1 => out.pop(),
        // of more, no plan is made
        2..=1000 if sure => Some(M::Or(out)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::told;
    use super::*;
    fn own(t: u8, fields: &[(&str, &V)]) -> V<'static> {
        let mut o = vec![];
        let d = o.begin();
        fields.iter().for_each(|(k, v)| if v.t != MISSING { o.raw(v.t, k.as_bytes(), &v.b) });
        o.end(d);
        V::own(t, o)
    }
    fn hinted(e: &Ex) -> (M, String) {
        let m = M::Expr(Box::new(e.clone())).with_expr_hints();
        let M::And(v) = &m else { unreachable!() };
        let told = v.iter().map(|m| told(m)).collect::<Vec<_>>().join(" ");
        (m, told)
    }
    /// Whatever an expression is true for, the conditions it gives for indexes have to find.
    #[test]
    fn conditions_from_an_expression_find_all_that_it_does() {
        let mut all = vec![V::missing(), V::null(), V::bool(true), V::bool(false), V::new(MINKEY, &[]), V::new(MAXKEY, &[]), V::new(UNDEF, &[]), V::new(OID, &[1; 12]), V::new(TS, &[1; 8]), V::date(1), V::date(-1)];
        all.extend([V::i32(0), V::i32(1), V::i64(1), V::i64((1 << 53) + 1), V::f64(1.0), V::f64(-0.0), V::f64(9007199254740992.0), V::f64(f64::NAN), V::f64(f64::INFINITY)]);
        all.extend(["1", "1.00", "NaN", "9007199254740993"].map(|s| V::dec(Dec::parse(s).unwrap())));
        all.extend(["", "a", "A", "\u{e1}", "b"].map(V::str));
        all.extend([V::new(SYMBOL, &V::str("a").b), V::new(CODE, &V::str("a").b), V::new(REGEX, b"^a\0\0"), V::new(DOC, EMPTY), V::new(ARRAY, EMPTY)]);
        for v in all.clone() {
            all.extend([own(DOC, &[("x", &v)]), own(ARRAY, &[("0", &v)]), own(ARRAY, &[("0", &V::i32(7)), ("1", &v)]), own(ARRAY, &[("0", &own(DOC, &[("x", &v)]))])]);
        }
        let docs: Vec<V> = all.iter().map(|v| own(DOC, &[("a", v), ("b", &V::i32(1))])).collect();
        let mut simple = vec![];
        let d = simple.begin();
        simple.str("locale", "en");
        simple.i32("strength", 1);
        simple.end(d);
        let mut hits = 0;
        for rule in [None, collation::read(&simple).unwrap()] {
            collation::under(rule, || {
                for path in ["a", "a.x", "a.0"] {
                    let at = |p: &str| Ex::Path(None, Path::new(p).segs);
                    let is = |p: &str, v: &V| Ex::Compare(Rel::Eq, Box::new([at(p), Ex::Const(v.clone().owned())]));
                    let few = [V::null(), V::i32(1), V::str("a"), V::date(1)];
                    for v in &all {
                        let mut tries = vec![is(path, v), Ex::Or(vec![is(path, v), is("b", &V::i32(2))]), Ex::Or(vec![Ex::And(vec![is(path, v), is("b", &V::i32(1))]), is("c", &V::null())])];
                        tries.extend(few.iter().map(|w| Ex::Or(vec![is(path, v), is(path, w)])));
                        for e in tries {
                            let (m, _) = hinted(&e);
                            for d in &docs {
                                let want = e.run(&d.b).unwrap().el().truthy();
                                assert_eq!(m.matches(&d.b), want, "{e:?} of {d:?}");
                                hits += want as usize;
                            }
                        }
                    }
                }
            });
        }
        assert!(hits > 5000);
    }
    #[test]
    fn an_expression_gives_few_and_sure_conditions() {
        let of = |s: &str| {
            let d = crate::types::ejson::read_document(s.as_bytes()).unwrap();
            hinted(&expr::parse(&El { t: DOC, key: b"", v: &d }).unwrap()).1
        };
        let p = |f: &str, v: &str| format!(r#"{{"$and":[{{"$eq":["${f}",{{"$literal":{v}}}]}},{{"$ne":["${f}","$$REMOVE"]}}]}}"#);
        for (e, want) in [
            (p("a", "1"), "a $expr"),
            (p("a", "null"), "a $expr"),
            (p("a", "[1]"), "$expr"),
            // what Prisma makes of `in`, and an OR of two of them
            (r#"{"$and":[{"$or":[{"$eq":["$a",{"$literal":1}]},{"$eq":["$a",{"$literal":null}]}]},{"$ne":["$a","$$REMOVE"]}]}"#.into(), "a $expr"),
            (format!(r#"{{"$or":[{},{},{}]}}"#, p("a", "1"), p("b", "1"), p("a", "2")), "[a b] $expr"),
            // each alternative must say something
            (format!(r#"{{"$or":[{},{{"$ne":["$b",1]}}]}}"#, p("a", "1")), "$expr"),
            // Prisma's gte with lt, and the page after a document in the order of two fields
            (r#"{"$and":[{"$and":[{"$gte":["$a",{"$literal":1}]},{"$ne":["$a","$$REMOVE"]}]},{"$lt":["$a",{"$literal":2}]}]}"#.into(), "<a> <a> $expr"),
            (r#"{"$or":[{"$and":[{"$eq":["$a",1]},{"$gte":["$b",2]}]},{"$and":[{"$gt":["$a",1]}]}]}"#.into(), "[<a> [a <b>]] $expr"),
            (r#"{"$gt":["$a",null]}"#.into(), "$expr"),
            (format!(r#"{{"$or":[{},{{"$eq":["$b","$$REMOVE"]}}]}}"#, p("a", "1")), "$expr"),
            (format!(r#"{{"$or":[{},{{"$eq":["$b","$a"]}}]}}"#, p("a", "1")), "$expr"),
            // where a document can make it fail, the choice of indexes stays as it was
            (format!(r#"{{"$and":[{{"$or":[{},{}]}},{{"$divide":[1,"$c"]}}]}}"#, p("a", "1"), p("b", "1")), "$expr"),
            (format!(r#"{{"$and":[{{"$or":[{},{}]}},{{"$divide":[1,"$c"]}}]}}"#, p("a", "1"), p("a", "2")), "a $expr"),
        ] {
            assert_eq!(of(&e), want, "{e}");
        }
        // beside a long list an $or of many would be planned for longer than it saves
        let or = |n: usize, f: &dyn Fn(usize) -> String| format!(r#"{{"$or":[{}]}}"#, (0..n).map(f).collect::<Vec<_>>().join(","));
        let both = |n| of(&format!(r#"{{"$and":[{},{}]}}"#, or(100, &|i| format!(r#"{{"$eq":["$f{i}",1]}}"#)), or(n, &|i| format!(r#"{{"$eq":["$a",{i}]}}"#))));
        assert!(both(5000).starts_with("[f0 f1") && both(5001) == "a $expr");
    }
}
