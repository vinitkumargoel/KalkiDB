use super::*;
use crate::types::bson::doc;
/// The paths stay sorted and single, whether they come a few or many at a time: they are searched.
#[test]
fn noted_paths_stay_sorted() {
    let mut i = Index::new(defs().remove(0));
    let mut all = std::collections::BTreeSet::new();
    for (from, n, step) in [(1, 100, 2), (0, 3, 2), (0, 150, 1), (0, 150, 1)] {
        let paths: Vec<Box<str>> = (0..n).map(|x| format!("p{:04}", from + x * step).into()).collect();
        all.extend(paths.iter().cloned());
        i.note(&Keys { paths, ..Keys::default() });
        assert!(i.paths.iter().eq(all.iter()));
    }
}
/// Indexes on texts and places; the last two are over all fields.
fn defs() -> Vec<Def> {
    let def = |key: &[(&str, &str)], more: &dyn Fn(&mut Vec<u8>)| {
        let key = doc(|o| key.iter().for_each(|(k, v)| if v.is_empty() { o.i32(k, 1) } else { o.str(k, v) }));
        let d = doc(|o| {
            o.doc("key", &key);
            more(o);
        });
        Def::parse(&d).unwrap_or_else(|e| panic!("{}", e.msg))
    };
    let some = doc(|o| o.doc("p", &doc(|o| o.i32("$gt", 1))));
    let b = doc(|o| o.doc("a.b", &doc(|o| o.bool("$exists", true))));
    let either = doc(|o| {
        let v = doc(|o| [&some, &b].iter().zip(["0", "1"]).for_each(|(d, k)| o.doc(k, d)));
        o.raw(ARRAY, b"$or", &v);
    });
    let only = |d: &Vec<u8>| {
        let d = d.clone();
        move |o: &mut Vec<u8>| o.doc("partialFilterExpression", &d)
    };
    vec![
        def(&[("a", "text")], &|_| {}),
        def(&[("a.b", "text"), ("p", "")], &|o| o.doc("weights", &doc(|o| o.i32("d.b", 3)))),
        def(&[("p", ""), ("a", "text")], &|o| o.str("language_override", "d")),
        def(&[("a", "text"), ("d.b", "text")], &|o| o.i32("textIndexVersion", 1)),
        def(&[("\u{fffd}", "text")], &|_| {}),
        def(&[("a", "text")], &only(&some)),
        def(&[("g", "2dsphere")], &|_| {}),
        def(&[("g", "2dsphere"), ("a.b", "")], &only(&some)),
        def(&[("g", "2d"), ("d", "")], &|_| {}),
        def(&[("d.b", "text")], &only(&either)),
        def(&[("$**", "text")], &|_| {}),
        def(&[("$**", "")], &|_| {}),
    ]
}
/// Every key that is passed over must be one that no way lets through, in both directions.
#[test]
fn passing_over_keys_misses_none() {
    let mut seed = 11u64;
    let mut rnd = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    };
    let value = |n: usize, desc: bool| {
        let (mut o, text) = (vec![], V::str(["", "a", "ab"][n % 3]));
        let e = match n {
            0 => El { t: NULL, key: b"", v: b"" },
            1..=5 => El { t: I32, key: b"", v: &[[255; 4], [0; 4], [1, 0, 0, 0], [2, 0, 0, 0], [0, 1, 0, 0]][n - 1] },
            _ => text.el(),
        };
        encode_dir(&e, desc, &mut o);
        o
    };
    let mut far = 0;
    for _ in 0..3000 {
        let desc: Vec<bool> = (0..3).map(|_| rnd(2) == 0).collect();
        let key = doc(|o| ["a", "b", "c"].iter().zip(&desc).for_each(|(k, d)| o.i32(k, if *d { -1 } else { 1 })));
        let mut ix = Index::new(Def::parse(&doc(|o| o.doc("key", &key))).unwrap_or_else(|e| panic!("{}", e.msg)));
        for rid in 0..120u32 {
            let k: Vec<u8> = desc.iter().flat_map(|d| value(rnd(9), *d)).collect();
            ix.put(Keys { v: vec![k], ..Default::default() }, rid);
        }
        let ways: Seek = (0..1 + rnd(3))
            .map(|_| {
                let mut way: Vec<Test> = vec![];
                for (n, d) in desc.iter().enumerate() {
                    if rnd(3) == 0 {
                        continue;
                    }
                    // single values and spans that do not touch
                    let mut v: Vec<Vec<u8>> = (0..rnd(6)).map(|_| value(rnd(9), *d)).collect();
                    v.sort();
                    v.dedup();
                    way.push((n, v.chunks(2).map(|x| (x[0].clone(), x.get(1).cloned().unwrap_or_else(|| after(&x[0])))).collect()));
                }
                way
            })
            .collect();
        let mut all = vec![];
        let (mut p, mut b) = (ix.tree.seek(&[]), vec![]);
        while ix.tree.read(p, &mut b) {
            all.push(b.clone());
            p = ix.tree.next(p);
        }
        let good = |k: &[u8]| {
            ways.iter().any(|w| {
                w.iter().all(|(n, r)| {
                    let rest = &k[ix.first_fields(k, *n).unwrap()..k.len() - 4];
                    r.iter().any(|(lo, hi)| rest >= &lo[..] && rest < &hi[..])
                })
            })
        };
        let mut to = vec![];
        for back in [false, true] {
            for (n, k) in all.iter().enumerate() {
                let can = ix.can(&ways, &k[..k.len() - 4], back, &mut to);
                assert_eq!(can, good(k));
                if !can {
                    assert!(if back { to <= *k } else { to > *k });
                    let over: Vec<_> = if back { all[..n].iter().filter(|x| **x >= to).collect() } else { all[n..].iter().filter(|x| **x < to).collect() };
                    assert!(!over.iter().any(|x| good(x)), "{ways:?} {k:?} {to:?}");
                    far += over.len();
                }
            }
        }
    }
    assert!(far > 100_000, "{far}");
}
#[test]
fn an_unrelated_change_needs_no_keys() {
    let of = |views| {
        doc(|o| {
            o.str("a", "some words");
            o.i32("views", views);
            o.str("language", "spanish");
        })
    };
    let defs = defs();
    for (i, d) in defs.iter().enumerate() {
        assert_eq!(d.untouched(&of(1), &of(2)), i < defs.len() - 2, "{i}");
    }
}
/// Documents get fields in any order, some of them twice, and lose, change and swap them.
#[test]
fn what_counts_as_untouched_has_the_same_keys() {
    let mut seed = 7u64;
    let mut rnd = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    };
    let field = |rnd: &mut dyn FnMut(usize) -> usize| {
        const TEXTS: [&str; 5] = ["running dogs", "la casa", "the running", "spanish", "none"];
        const NAMES: [&[u8]; 9] = [b"a", b"d", b"p", b"g", b"language", b"views", b"a.b", b"\xff", b"\xfe"];
        let (key, mut o) = (NAMES[rnd(NAMES.len())], vec![]);
        let text = |s: &str| doc(|o| o.str("", s))[6..].split_last().unwrap().1.to_vec();
        match if key == b"g" { 0 } else { rnd(4) } {
            0 => o.raw(ARRAY, key, &doc(|o| ["0", "1"].iter().for_each(|k| o.f64(k, rnd(3) as f64)))),
            1 => o.raw(I32, key, &(rnd(4) as i32).to_le_bytes()),
            2 => o.raw(STR, key, &text(TEXTS[rnd(5)])),
            _ => {
                let inside = doc(|o| {
                    o.str("language", TEXTS[3 + rnd(2)]);
                    o.str("b", TEXTS[rnd(5)]);
                });
                o.raw(DOC, key, &inside)
            }
        }
        o
    };
    let whole = |f: &[Vec<u8>]| doc(|o| f.iter().for_each(|f| o.extend_from_slice(f)));
    let defs = defs();
    let (mut same, mut kept) = (vec![0; defs.len()], vec![0; defs.len()]);
    for _ in 0..40_000 {
        let mut fields: Vec<Vec<u8>> = (0..1 + rnd(6)).map(|_| field(&mut rnd)).collect();
        let old = whole(&fields);
        let (i, j) = (rnd(fields.len()), rnd(fields.len()));
        match rnd(4) {
            0 => _ = fields.remove(i),
            1 => fields.swap(i, j),
            2 => fields[i] = field(&mut rnd),
            _ => fields.insert(i, field(&mut rnd)),
        }
        let new = whole(&fields);
        for (n, d) in defs.iter().enumerate() {
            let Ok(a) = d.keys(&old) else { continue };
            let all = |k: Keys| (k.v, k.multikey, k.arrays, k.cut, k.seen, k.paths);
            let b = d.keys(&new).ok().map(all);
            let equal = b == Some(all(a));
            same[n] += usize::from(equal);
            if d.untouched(&old, &new) {
                kept[n] += 1;
                assert!(equal, "index {n}: {old:?} {new:?}");
            }
        }
    }
    // it was put to use, and there were changes that it must see
    assert!(kept[..defs.len() - 2].iter().zip(&same).all(|(k, s)| *k > 1000 && k < s) && same.iter().all(|s| *s < 40_000), "{kept:?} {same:?}");
}
