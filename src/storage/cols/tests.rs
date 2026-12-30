use crate::types::bson::*;
use crate::base::chance::random;
use crate::language::query::Path;
use std::sync::atomic::AtomicU64;
use super::simd;
use super::column::{Body, Column, NO_ROW, hash32};
use super::dict::{Dict, FIRST};

fn some<T>(f: impl Fn(u64) -> T) -> [T; 64] {
    std::array::from_fn(|_| f((random() * 1e15) as u64))
}
/// Fields found together are those found one by one, whatever the names are like and where they stand.
#[test]
fn fields_are_found_together() {
    let names = ["a", "b", "ab", "", "eightlet", "eightletters", "eightlett", "ü", "long name of a field"];
    for _ in 0..3000 {
        let mut o = vec![];
        let d = o.begin();
        for _ in 0..(random() * 8.0) as usize {
            let v = [V::i32(5), V::null(), V::str("text"), V::array(vec![V::i32(1)])][(random() * 4.0) as usize].clone();
            o.raw(v.t, names[(random() * 9.0) as usize].as_bytes(), &v.b);
        }
        o.end(d);
        let want: Vec<&[u8]> = names.iter().filter(|_| random() < 0.4).map(|n| n.as_bytes()).collect();
        let mut out = vec![El::MISSING; want.len()];
        if !want.is_empty() {
            Names::new(want.iter().copied()).get(&o, &mut out);
        }
        for (n, e) in want.iter().zip(&out) {
            let one = get(&o, n).unwrap_or(El::MISSING);
            assert_eq!((one.t, one.v.as_ptr_range()), (e.t, if e.t == MISSING { one.v.as_ptr_range() } else { e.v.as_ptr_range() }));
        }
    }
}
#[test]
fn rows_are_found_64_at_a_time() {
    let bit = |i: usize, is: bool| (is as u64) << i;
    let whole = |r: u64| [r % 9, u64::MAX - r % 9, i64::MIN as u64, i64::MAX as u64][r as usize / 9 % 4];
    let real = |r: u64| [r as f64 % 7.0 - 3.0, f64::NAN, -0.0, f64::INFINITY, -f64::INFINITY][r as usize / 9 % 5].to_bits();
    for _ in 0..500 {
        let b = some(|r| (r % 5) as u8);
        assert_eq!(simd::eq8(&b, [3, 0]), [3, 0].map(|x| (0..64).fold(0, |m, i| m | bit(i, b[i] == x))));
        let c = some(|r| (r % 300) as u16);
        assert_eq!(simd::eq16(&c, c[9]), (0..64).fold(0, |m, i| m | bit(i, c[i] == c[9])));
        let (c, set) = (some(|r| (r % 256) as u16), std::array::from_fn(|_| (random() * 256.0) as u8));
        assert_eq!(simd::among(&c, &set), (0..64).fold(0, |m, i| m | bit(i, set[c[i] as usize / 8] >> (c[i] % 8) & 1 != 0)));
        // numbers are looked for in several times 64
        let mut found = [0; 2];
        let word = |i: usize, is: &dyn Fn(usize) -> bool| (0..64).fold(0, |m, k| m | bit(k, is(i * 64 + k)));
        let w = [some(whole), some(whole)].concat();
        let (lo, hi) = (w[1] as i64, w[2] as i64);
        simd::whole(&w, lo, hi, &mut found);
        assert_eq!(found, [0, 1].map(|i| word(i, &|k| lo <= w[k] as i64 && w[k] as i64 <= hi)));
        let x = [some(real), some(real)].concat();
        let (lo, hi) = (f64::from_bits(x[1]), f64::from_bits(x[2]));
        simd::real(&x, lo, hi, &mut found);
        assert_eq!(found, [0, 1].map(|i| word(i, &|k| lo <= f64::from_bits(x[k]) && f64::from_bits(x[k]) <= hi)));
        // and hashes, one after the other
        let h = [some(|r| (r % 3) as u32 * 0x4000_0001), some(|r| (r % 3) as u32)].concat();
        found = [0; 2];
        [h[5], 2].iter().for_each(|x| simd::eq32(&h, *x, &mut found));
        assert_eq!(found, [0, 1].map(|i| word(i, &|k| h[k] == h[5] || h[k] == 2)));
    }
}
/// Values of every type have the places that they have when documents are sorted, or it is known that they may not.
#[test]
fn values_have_the_order_of_a_sort() {
    let text = |t: u8, s: &str| V { t, b: [&(s.len() as u32 + 1).to_le_bytes()[..], s.as_bytes(), b"\0"].concat().into() };
    let mut all = vec![
        V::null(),
        V::i32(-3),
        V::i64(-3),
        V::f64(-3.0),
        V::f64(f64::NAN),
        V::f64(0.0),
        V::f64(-0.0),
        V::i64(1 << 53 | 1),
        V::f64((1u64 << 53) as f64),
        V::f64(f64::INFINITY),
        V::date(-5),
        V::date(7),
        V::bool(false),
        V::bool(true),
    ];
    all.extend(["", "a", "B", "b", "ab"].iter().flat_map(|s| [text(STR, s), text(SYMBOL, s), text(CODE, s)]));
    all.extend([(MAXKEY, 0, 0), (TS, 8, 1), (TS, 8, 200), (OID, 12, 0), (OID, 12, 9), (DEC, 16, 0), (REGEX, 2, 0)].map(|(t, n, x)| V { t, b: vec![x; n].into() }));
    all.push(V { t: DOC, b: EMPTY.to_vec().into() });
    all.push(V { t: BIN, b: vec![1, 0, 0, 0, 0, 9].into() });
    let sort = |v: &V, down: bool| {
        let mut o = vec![];
        let d = o.begin();
        if v.t != MISSING {
            o.raw(v.t, "a".as_bytes(), &v.b);
        }
        o.end(d);
        let mut k = vec![];
        crate::language::sort_key::sort_key(&o, &[(Path::new("a"), down)], &mut k).unwrap();
        k
    };
    for odd in [V::null(), V { t: MINKEY, b: vec![].into() }, V { t: UNDEF, b: vec![].into() }, V::array(vec![V::i32(1)])] {
        let mut d = Dict::new();
        all.iter().chain([&odd]).for_each(|v| _ = d.code(&v.el()));
        let o = d.order();
        assert_eq!(o.odd, odd.t != NULL);
        let of = |c: usize| if c < FIRST { V::missing() } else { V::of(d.el(c as u16)).owned() };
        for (a, b) in (1..d.vals.len()).flat_map(|a| (1..d.vals.len()).map(move |b| (a, b))).filter(|_| !o.odd) {
            assert_eq!(o.of[a].cmp(&o.of[b]), sort(&of(a), false).cmp(&sort(&of(b), false)), "{:?} {:?}", d.vals[a], d.vals[b]);
            assert_eq!(o.of[b].cmp(&o.of[a]), sort(&of(a), true).cmp(&sort(&of(b), true)), "{:?} {:?}", d.vals[a], d.vals[b]);
        }
    }
}
/// Whatever comes into a column and in which order: it gives it back, or knows that it can't.
#[test]
fn a_column_gives_back_what_went_in() {
    let kinds: [fn(f64) -> V<'static>; 8] = [
        |r| V::i32((r * 20.0) as i32),
        |r| V::f64(r),
        |r| V::i64((r * 1e18) as i64),
        |r| V::date((r * 1e12) as i64),
        |r| V::i32((r * 2e9) as i32),
        |r| V::str(&format!("{}", (r * 1e5) as u32)),
        |r| if r < 0.5 { V::null() } else { V::missing() },
        |r| V::array(vec![V::f64(r)]),
    ];
    for round in 0..60 {
        let mut c = Column { path: Path::new("a"), rows: 0, made: false, wished: false, body: Body::Dict(Dict::new()), odd: 0, got: None, used: AtomicU64::new(0) };
        let (n, own, other) = ((random() * 9000.0) as usize + 1, kinds[round % 8], kinds[(random() * 8.0) as usize]);
        let mut rows: Vec<Option<Vec<u8>>> = vec![];
        for i in 0..n + n / 2 {
            let v = if random() < [0.0, 0.01][round / 8 % 2] { other(random()) } else { own(random()) };
            let doc = (random() > 0.02).then(|| {
                let mut o = vec![];
                let d = o.begin();
                if v.t != MISSING {
                    o.raw(v.t, "a".as_bytes(), &v.b);
                }
                o.end(d);
                o
            });
            let row = if i < n { i } else { (random() * n as f64) as usize };
            c.room(row + 1, row + 1);
            c.put(row, doc.as_deref());
            if i < n {
                c.rows += 1;
                rows.push(doc);
            } else {
                rows[row] = doc;
            }
        }
        assert_eq!(c.odd, (0..n).filter(|i| c.is_odd(*i)).count());
        for (i, doc) in rows.iter().enumerate().filter(|(i, _)| !c.is_odd(*i)) {
            let (have, want) = (c.value(i), doc.as_ref().and_then(|d| get(d, b"a")).unwrap_or(El::MISSING));
            match &c.body {
                Body::Hash(h) => assert_eq!(h[i], if doc.is_some() { hash32(&want) } else { NO_ROW }),
                _ if doc.is_some() => assert_eq!((have.t, &have.b[..]), (want.t, want.v), "round {round}, row {i}"),
                _ => {}
            }
        }
    }
}
