use super::*;
fn mix(n: u64) -> u64 {
    let x = (n + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (x ^ x >> 31).wrapping_mul(0xBF58_476D_1CE4_E5B9)
}
/// The record ids listed under a hash.
fn listed(d: &Ids, hash: u64) -> Vec<u32> {
    let h = kept(hash);
    let p = d.pages.at(d.page(h));
    let (t, r) = p.bits();
    assert_eq!(h >> t, d.dir.iter().position(|&x| x as usize == d.page(h)).unwrap() as u64 >> (d.depth - p.depth as u32));
    (0..p.n as usize).map(|i| p.entry(&d.pool, i)).filter(|x| x >> r == h & ((1 << t) - 1)).map(|x| (x & ((1 << r) - 1)) as u32).collect()
}
/// What comes back from a file is what was saved, and goes on like it, also in the same file.
#[test]
fn saved_as_it_is() {
    for up in [false, true] {
        let mut d = Ids { up, ..Ids::default() };
        let mut there = std::collections::BTreeMap::new();
        let mut last = None;
        for (round, n) in [0u64, 1, 9000, 40, 30_000].into_iter().enumerate() {
            for i in 0..n {
                let rid = d.next_rid(None).unwrap();
                let hash = mix(i + ((round as u64) << 32));
                d.add(rid, hash, 64 + i * 8);
                there.insert(rid, (hash, 64 + i * 8));
                if i % 3 == 2 {
                    let (rid, (hash, _)) = if up || i % 2 == 0 { there.pop_first().unwrap() } else { there.pop_last().unwrap() };
                    d.remove(rid, hash, 0);
                }
            }
            let mut b = vec![];
            let f = lazy::try_out(last.as_ref(), |o| d.save(o, &mut b).unwrap());
            let e = Ids::open(&f, &mut &b[..]).unwrap();
            assert!(there.iter().step_by(7).all(|(rid, (hash, off))| e.off(*rid) == Some(*off) && listed(&e, *hash).contains(rid)));
            assert_eq!(e.count, there.len());
            let of = |d: &Ids| {
                let (mut o, mut from) = (vec![], Some(0));
                while let Some(at) = from {
                    from = d.listing(at, 1 << 20, &mut o);
                }
                (o, d.all().map(|r| d.off(r)).collect::<Vec<_>>())
            };
            assert!(of(&e) == of(&d));
            assert!(Ids::open(&f, &mut &b[..b.len() - 1]).is_none());
            d = Ids::open(&f, &mut &b[..]).unwrap();
            last = Some(f);
        }
    }
}
/// Equal _ids have the same rough(), whatever kind of number they are, and a document is never outside of its span.
#[test]
fn spans_hold_their_ids() {
    let of = |v: &V| rough(&v.el());
    let mut all: Vec<V> = vec![V::null(), V::f64(0.5), V::f64(1e300), V::str(""), V::str("a"), V::str("abcdefghi"), V::str("abcdefghij")];
    for i in [0, 1, -1, 7, 1 << 20, -(1 << 40), i64::MAX, i64::MIN] {
        all.extend([V::i64(i), V::f64(i as f64)]);
        all.extend(i32::try_from(i).ok().map(V::i32));
    }
    for a in &all {
        for b in &all {
            assert!(!a.el().same(&b.el()) || of(a) == of(b), "{:?} {:?}", a.el().t, b.el().t);
        }
    }
    assert!(of(&V::i64(-9)) < of(&V::i64(0)) && of(&V::i64(0)) < of(&V::i64(900)) && of(&V::str("a")) < of(&V::str("b")));
    let mut s = Spans::default();
    for (i, v) in all.iter().enumerate() {
        s.note(i as u32 * 400, &v.el());
    }
    assert!(all.iter().enumerate().all(|(i, v)| s.may(i as u32 * 400, of(v))));
    // old ones are ruled out for new ones that grow
    let mut s = Spans::default();
    (0..100_000).for_each(|i| s.note(i, &V::i64(i as i64 * 10).el()));
    let new = of(&V::i64(1_000_000));
    assert_eq!((0..100_000).filter(|&i| s.may(i, new)).count(), 0);
    s.note(u32::MAX, &V::null().el());
    assert!(s.may(5, new));
}
/// A capped collection's ids stay in order while its oldest go, also when they begin again at 0.
#[test]
fn in_order_for_ever() {
    for start in [0, LIMIT - 3000] {
        let mut d = Ids { base: start, up: true, ..Ids::default() };
        let mut want = std::collections::VecDeque::new();
        for n in 0..20_000u64 {
            let rid = d.next_rid(None).unwrap();
            assert_eq!(rid, ((start as u64 + n) % LIMIT as u64) as u32);
            d.add(rid, mix(n), (n + 1) * 8);
            want.push_back((rid, n));
            if want.len() > 700 {
                let (rid, n) = want.pop_front().unwrap();
                assert_eq!(d.oldest(), Some(rid));
                d.remove(rid, mix(n), 0);
                assert_eq!(d.off(rid), None);
                assert!(d.from_start(rid) <= 1024);
            }
        }
        let have: Vec<(u32, u64)> = d.all().filter_map(|r| Some((r, d.off(r)? / 8 - 1))).collect();
        assert_eq!(have, want.iter().copied().collect::<Vec<_>>());
        assert!(want.iter().all(|(r, n)| listed(&d, mix(*n)).contains(r)));
        assert!(d.len() < 3000);
        // read back in any order, with ids long gone in between
        let mut e = Ids::default();
        e.recover(5, Some(8));
        e.recover(5, None);
        for (rid, n) in want.iter().rev().chain(want.iter()) {
            e.recover(*rid, Some((n + 1) * 8));
        }
        assert!(e.len() < 1 << 21 && want.iter().all(|(rid, n)| e.off(*rid) == Some((n + 1) * 8)));
    }
}
/// A transaction that commits at an earlier time than a removal must not get the place that was given up.
#[test]
fn no_place_twice_at_one_time() {
    let sec = |s: u64| s << 32 | 1;
    let mut d = Ids::default();
    for n in 0..6000 {
        let rid = d.next_rid(None).unwrap();
        d.add(rid, mix(n), (n + 1) * 8);
    }
    for n in 0..4000 {
        d.remove(n as u32, mix(n), sec(if n < 2000 { 10 } else { 20 }));
    }
    assert_eq!(d.next_rid(None), Some(0));
    assert_eq!(d.next_rid(Some(sec(11))), Some(0));
    assert_eq!(d.next_rid(Some(sec(10))), Some(6000));
    for n in 0..2000 {
        d.add(d.len() as u32, mix(9000 + n), 8);
        assert!(d.free.pop_front().is_some_and(|f| f.1 == 10));
    }
    assert_eq!(d.next_rid(Some(sec(15))), Some(8000));
    // nor when the collection was empty in between, or another member had chosen the ids
    d.free.clear();
    assert_eq!(d.next_rid(Some(sec(20))), Some(8000));
    let all: Vec<(u32, u64)> = (4000..6000).map(|n| (n as u32, mix(n))).chain((0..2000).map(|n| (6000 + n as u32, mix(9000 + n)))).collect();
    all.into_iter().for_each(|(rid, hash)| d.remove(rid, hash, sec(30)));
    assert_eq!((d.count, d.next_rid(None), d.next_rid(Some(sec(31)))), (0, Some(0), Some(0)));
    assert_eq!(d.next_rid(Some(sec(29))), Some(8000));
    d.add(0, mix(1), 8);
    d.add(8000, mix(2), 16);
    assert_eq!((d.off(0), d.off(8000), d.count), (Some(8), Some(16), 2));
    assert_eq!(d.next_rid(None), Some(1));
}
/// The list that is saved, copied in pieces while others write, holds every document that stays, once and in order.
#[test]
fn listed_while_it_changes() {
    for (n, up) in [(1, false), (300, false), (100_000, false), (100_000, true)] {
        let mut d = Ids { up, base: if up { LIMIT - 5000 } else { 0 }, ..Ids::default() };
        let mut hashes = std::collections::HashMap::new();
        for i in 0..n {
            let rid = d.next_rid(None).unwrap();
            d.add(rid, mix(i), i * 8);
            hashes.insert(rid, mix(i));
        }
        let stay: std::collections::HashMap<u32, u64> = hashes.iter().filter(|(r, _)| *r % 3 != 0).map(|(r, h)| (*r, *h)).collect();
        let (mut out, mut from, mut more) = (vec![], Some(0), n);
        while let Some(at) = from {
            from = d.listing(at, out.len() + 500, &mut out);
            // many new ones split pages that were listed, and some go
            for _ in 0..(n / 100).min(400) {
                let rid = d.next_rid(None).unwrap();
                d.add(rid, mix(more), more * 8);
                hashes.insert(rid, mix(more));
                more += 1;
                let old = more as u32 * 3 % n as u32 / 3 * 3;
                if let Some(h) = hashes.get(&old).filter(|_| !up && !stay.contains_key(&old) && d.off(old).is_some()) {
                    d.remove(old, *h, 0);
                }
            }
        }
        let list: Vec<(u32, u32)> = out.chunks_exact(8).map(|e| (rd32(e), rd32(&e[4..]))).collect();
        assert!(list.is_sorted_by_key(|e| e.0));
        let mut e = Ids { loc: std::mem::take(&mut d.loc), base: d.base, skip: d.skip, up, ..Ids::default() };
        e.begin(stay.len());
        list.iter().filter(|x| stay.contains_key(&x.1)).for_each(|x| e.entry(x.0, x.1));
        assert_eq!(e.count, stay.len());
        for (rid, h) in &stay {
            assert!(listed(&e, *h).contains(rid));
            e.link(rid.wrapping_add(1 << 30) % LIMIT, h.rotate_left(20)); // it goes on growing
        }
        assert!(stay.iter().all(|(rid, h)| listed(&e, *h).contains(rid)));
    }
}
/// Inserts, moves and removals in random order, against a plain map.
#[test]
fn like_a_map() {
    let (mut d, mut m, mut r) = (Ids::default(), std::collections::HashMap::new(), 7);
    for step in 0..400_000u64 {
        r = mix(r);
        let off = (r >> 20) % if step % 1000 < 990 { 1 << 24 } else { 1 << 36 };
        let grow = if step < 250_000 { 7 } else { 2 };
        if r % 10 < grow || m.is_empty() {
            let rid = d.next_rid(None).unwrap();
            d.add(rid, mix(step), off * 8);
            assert!(m.insert(rid, (mix(step), off * 8)).is_none());
        } else {
            let Some((&rid, &(hash, _))) = (0..).map(|i| ((r >> 8) as u32).wrapping_add(i) % d.len() as u32).find_map(|x| m.get_key_value(&x)) else { unreachable!() };
            if r % 3 == 0 {
                d.moved(rid, off * 8);
                m.get_mut(&rid).unwrap().1 = off * 8;
            } else {
                d.remove(rid, hash, 0);
                m.remove(&rid);
            }
        }
        if step % 1000 == 0 {
            let mut some = [0; 700];
            let at = (r >> 9) as usize % d.len();
            for (back, most) in [(false, d.len() - at), (true, at + 1)] {
                let some = &mut some[..most.min(700)];
                d.offs(at, back, some);
                let rid = |i: usize| if back { at - i } else { at + i } as u32;
                assert!(some.iter().enumerate().all(|(i, o)| d.off(rid(i)).unwrap_or(0) == *o));
            }
        }
        if step % 50_000 == 0 || step == 399_999 {
            assert_eq!(d.count, m.len());
            assert!(m.iter().all(|(&rid, &(hash, off))| d.off(rid) == Some(off) && listed(&d, hash).contains(&rid)));
            assert_eq!(d.all().filter(|&x| d.off(x).is_some()).count(), m.len());
            assert_eq!(d.pages.there().map(|p| p.n as usize).sum::<usize>(), m.len());
            let sorted = |p: &Page| (0..p.n as usize).map(|i| p.entry(&d.pool, i)).is_sorted();
            assert!(d.pages.there().all(sorted));
            assert_eq!(d.pages.there().map(|p| (p.n as usize).div_ceil(p.per())).sum::<usize>() + d.pool.free.len() + d.pool.high.len(), d.pool.made as usize);
        }
    }
}
/// Many documents with the same _id, and record ids that need all their bits.
#[test]
fn hard_cases() {
    let mut d = Ids::default();
    for n in 0..50_000 {
        let rid = d.next_rid(None).unwrap();
        d.add(rid, if n % 10 == 0 { mix(n) } else { 5 }, n * 8 + 8);
    }
    assert_eq!(listed(&d, 5).len(), 45_000);
    assert!(d.dir.len() <= 4096);
    (0..50_000).for_each(|n| d.remove(n as u32, if n % 10 == 0 { mix(n) } else { 5 }, 0));
    assert_eq!(d.count, 0);
    let mut d = Ids { base: LIMIT - 5000, up: true, ..Ids::default() };
    for n in 0..4000 {
        let rid = d.next_rid(None).unwrap();
        d.add(rid, mix(n), n * 8 + 8);
        assert_eq!(listed(&d, mix(n)), [rid]);
    }
}
/// After a mass delete the table is a good deal smaller, and all the places given up are used again before new ones.
#[test]
fn small_again() {
    for left in [5, 50] {
        let (mut d, n) = (Ids::default(), 600_000);
        for i in 0..n {
            let rid = d.next_rid(None).unwrap();
            d.add(rid, mix(i), i * 320);
        }
        let full = d.mem();
        // in no order, and with some new ones in between
        let mut gone: Vec<u64> = (0..n).filter(|i| i % left != 0).collect();
        gone.sort_unstable_by_key(|i| mix(*i));
        let mut new = vec![];
        for (k, &i) in gone.iter().enumerate() {
            d.remove(i as u32, mix(i), 0);
            if k % 100 == 0 {
                let rid = d.next_rid(None).unwrap();
                d.add(rid, mix(n + i), i * 320);
                new.push((rid, mix(n + i)));
            }
        }
        assert!(d.mem() < full * 4 / 5, "{} of {full}", d.mem());
        assert!((0..n).step_by(left as usize).all(|i| d.off(i as u32) == Some(i * 320) && listed(&d, mix(i)).contains(&(i as u32))));
        assert!(new.iter().all(|(rid, h)| listed(&d, *h).contains(rid)));
        let places = d.len();
        while d.len() - d.count > 1024 + d.count / 4 {
            let rid = d.next_rid(None).unwrap();
            assert!(d.off(rid).is_none());
            d.add(rid, mix(2 * n + rid as u64), 8);
        }
        assert_eq!(d.len(), places);
        assert_eq!(d.count, d.there());
    }
}
/// What this file is for.
#[test]
fn small() {
    let mut d = Ids::default();
    for n in 0..1_000_000 {
        let rid = d.next_rid(None).unwrap();
        d.add(rid, mix(n), n * 320);
    }
    assert!(d.mem() < 9_000_000, "{}", d.mem());
    (0..1_000_000).for_each(|n| d.moved((mix(n) % 1_000_000) as u32, (n + 1_000_000) * 320));
    assert!(d.mem() < 10_000_000, "{}", d.mem());
    assert!(Ids::default().mem() == 0);
}
