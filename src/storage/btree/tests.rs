use super::*;
use std::collections::BTreeSet;
fn key(r: &mut u64, mode: u32) -> Vec<u8> {
    *r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    let x = (*r >> 33) as u32;
    let mut k = match mode {
        0 => format!("user{:08}", x % 5000).into_bytes(),
        1 => x.to_be_bytes().to_vec(),
        2 => vec![b'a'; (x % 700) as usize],
        // long keys that differ at the very start and the very end
        4 => [&[(x % 9) as u8 + 1][..], &[b'x'; 1000], &(x / 9 % 3000).to_be_bytes()].concat(),
        _ => format!("{}{}", "p".repeat((x % 3) as usize * 40), x % 900).into_bytes(),
    };
    k.extend_from_slice(&[0, 0]); // prefix-free
    k.extend_from_slice(&(x % 7).to_be_bytes());
    k
}
/// Every node's entries lie in the range its parent sends there, in order.
fn sound(t: &Tree, at: u32, lo: &[u8], hi: Option<&[u8]>) {
    let n = t.nodes.at(at as usize);
    let cut = if n.leaf { 0 } else { 4 };
    let k: Vec<Vec<u8>> = n.all().into_iter().map(|k| k[..k.len() - cut].to_vec()).collect();
    assert!(k.is_sorted_by(|a, b| a < b), "order");
    // an inner node's first separator only has to be below the second
    assert!(k.get(!n.leaf as usize).is_none_or(|a| &a[..] >= lo), "below its range");
    assert!(k.last().is_none_or(|b| hi.is_none_or(|h| &b[..] < h)), "above its range");
    if !n.leaf {
        for i in 0..n.n() {
            sound(t, n.child(i), if i == 0 { lo } else { &k[i] }, k.get(i + 1).map_or(hi, |x| Some(x)));
        }
    }
}
fn all(t: &Tree) -> Vec<u8> {
    let (mut from, mut o) = (vec![], vec![]);
    while t.leaves(&mut from, 1 << 20, &mut o) {}
    o
}
/// A tree from a file is the one that was saved, and goes on like it, also in the same file.
#[test]
fn saved_as_it_is() {
    for mode in 0..5 {
        let (mut t, mut r) = (Tree::default(), 9 + mode as u64);
        let mut had = BTreeSet::new();
        let mut last = None;
        for n in [0, 1, 3000, 100, 9000] {
            for _ in 0..n {
                let k = key(&mut r, mode);
                if !had.insert(k.clone()) {
                    had.remove(&k);
                    assert!(t.remove(&k));
                } else {
                    t.insert(&k);
                }
            }
            let mut b = vec![];
            let f = lazy::try_out(last.as_ref(), |o| t.save(o, &mut b).unwrap());
            let u = Tree::open(&f, &mut &b[..]).unwrap();
            assert_eq!((u.len, u.bytes, u.held), (had.len(), t.bytes, t.held));
            assert!(had.iter().step_by(50).all(|k| {
                let mut b = vec![];
                u.read(u.seek(k), &mut b) && b == *k
            }));
            assert_eq!(all(&u), all(&t));
            sound(&u, u.root, b"", None);
            assert!(Tree::open(&f, &mut &b[..b.len() - 1]).is_none());
            // the next round goes on with one of which little has been read
            t = Tree::open(&f, &mut &b[..]).unwrap();
            last = Some(f);
        }
    }
}
/// The size that take() goes by is that of the node it makes.
#[test]
fn knows_the_size_of_joined_nodes() {
    for mode in 0..5 {
        let (mut t, mut r) = (Tree::default(), 3 + mode as u64);
        let mut had = BTreeSet::new();
        for _ in 0..20_000 {
            let k = key(&mut r, mode);
            if had.insert(k.clone()) {
                t.insert(&k);
            }
        }
        for p in t.nodes.there().filter(|n| !n.leaf) {
            for i in 1..p.n() {
                let (l, r, sep) = (t.nodes.at(p.child(i - 1) as usize), t.nodes.at(p.child(i) as usize), p.full(i));
                let sep = &sep[..sep.len() - 4];
                let mut keys = r.all();
                if !l.leaf {
                    keys[0] = [sep, &r.child(0).to_be_bytes()].concat();
                }
                let keys = [l.all(), keys].concat();
                // (a node of more than 64 KB can't be made)
                if Node::joined(l, r, sep) < 60_000 {
                    let mut n = Node::default();
                    n.fill(keys.iter().map(|k| &k[..]));
                    assert_eq!(Node::joined(l, r, sep), n.bytes());
                }
            }
        }
    }
}
fn same(t: &Tree, m: &BTreeSet<Vec<u8>>) {
    assert_eq!(t.len, m.len());
    assert_eq!(t.held, t.nodes.there().map(Node::mem).sum::<usize>(), "memory is counted wrong");
    let (mut p, mut b) = (t.seek(&[]), Vec::new());
    for k in m {
        assert!(t.read(p, &mut b));
        assert_eq!(&b, k);
        p = t.next(p);
    }
    assert!(!t.read(p, &mut b));
    let mut p = t.seek_back(&[0xFF; 40]);
    for k in m.iter().rev() {
        assert!(t.read(p, &mut b));
        assert_eq!(&b, k);
        p = t.prev(p);
    }
    assert!(!t.read(p, &mut b));
}
/// What is saved, copied in pieces while others write, has every key that stays, and makes a sound tree.
#[test]
fn copied_while_it_changes() {
    for mode in 0..5 {
        for n in [0, 1, 40, 20_000] {
            let (mut t, mut m, mut r) = (Tree::default(), BTreeSet::new(), 5 + mode as u64);
            for _ in 0..n {
                let k = key(&mut r, mode);
                if m.insert(k.clone()) {
                    t.insert(&k);
                }
            }
            let goes = |k: &[u8]| k[k.len() - 1] % 2 == 0;
            let stay: BTreeSet<Vec<u8>> = m.iter().filter(|k| !goes(k)).cloned().collect();
            let (mut l, mut bad, mut from, mut more) = (Loader::new(), vec![], vec![], true);
            while more {
                let mut b = vec![];
                more = t.leaves(&mut from, 5000, &mut b);
                l.add(&b, |rid| rid % 2 != 0, &mut bad).unwrap();
                for _ in 0..200.min(n) {
                    let k = key(&mut r, mode);
                    if goes(&k) {
                        if m.remove(&k) {
                            assert!(t.remove(&k));
                        } else {
                            m.insert(k.clone());
                            t.insert(&k);
                        }
                    }
                }
            }
            let mut u = l.done();
            sound(&u, u.root, &[], None);
            assert_eq!(u.len, stay.len() + bad.len());
            for k in &bad {
                assert!(u.remove(k));
            }
            sound(&u, u.root, &[], None);
            same(&u, &stay);
            assert_eq!(u.bytes, stay.iter().map(Vec::len).sum::<usize>());
            for k in m.iter().filter(|k| goes(k)) {
                u.insert(k);
            }
            sound(&u, u.root, &[], None);
            same(&u, &m);
        }
    }
}
#[test]
fn behaves_like_a_sorted_set() {
    for mode in 0..5 {
        let (mut t, mut m, mut r) = (Tree::default(), BTreeSet::new(), 9 + mode as u64);
        for step in 0..60_000 {
            if step % 16 == 0 {
                sound(&t, t.root, &[], None);
            }
            let k = key(&mut r, mode);
            // grow, then shrink to nothing
            if (r >> 20) % 10 < if step < 30_000 { 7 } else { 2 } {
                if m.insert(k.clone()) {
                    t.insert(&k);
                }
            } else {
                assert_eq!(t.remove(&k), m.remove(&k));
                if step > 30_000
                    && let Some(k) = m.range(k..).next().cloned()
                {
                    m.remove(&k);
                    assert!(t.remove(&k));
                }
            }
            if step % 5000 == 0 {
                same(&t, &m);
            }
            if step % 50 == 0 {
                let k = key(&mut r, mode);
                let mut b = vec![];
                let got = t.read(t.seek(&k), &mut b).then_some(b);
                assert_eq!(got.as_ref(), m.range(k.clone()..).next());
                let mut b = vec![];
                let got = t.read(t.seek_back(&k), &mut b).then_some(b);
                assert_eq!(got.as_ref(), m.range(..k.clone()).next_back());
                let to = key(&mut r, mode);
                let want = if k < to { m.range(k.clone()..to.clone()).count() } else { 0 };
                assert_eq!((t.count(&k, &to, usize::MAX), t.count(&k, &to, 300)), (want, want.min(300)));
                let (mut on, mut n) = (Some(k.clone()), 0);
                while let Some(at) = on {
                    let (some, next) = t.count_on(&at, &to, 300);
                    assert!(next.as_ref().is_none_or(|x| some >= 300 && m.contains(x)));
                    (on, n) = (next, n + some);
                }
                assert_eq!((n, t.count_on(&k, &to, usize::MAX)), (want, (want, None)));
                // the same number of keys is passed as going one by one does, both ways
                if k < to {
                    for most in [1, 7, 300, usize::MAX] {
                        for back in [false, true] {
                            let (from, end) = if back { (t.seek_back(&to), t.seek_back(&k)) } else { (t.seek(&k), t.seek(&to)) };
                            let (mut p, mut one) = (from, (0, from));
                            while p != end && one.0 < most {
                                one = (one.0 + 1, p);
                                p = if back { t.prev(p) } else { t.next(p) };
                            }
                            assert!(t.pass(from, end, back, most) == one, "passed another number");
                        }
                    }
                }
            }
        }
        same(&t, &m);
        let mut t2 = Tree::build(&mut m.iter().map(|k| &k[..]));
        same(&t2, &m);
        for k in m.clone() {
            assert!(t2.remove(&k));
            m.remove(&k);
        }
        same(&t2, &m);
        assert!(t2.nodes.len() - t2.free.len() <= 1, "nodes leak");
    }
}
#[test]
fn guesses_how_many_there_are() {
    let key = |n: u32| [&(n / 7).to_be_bytes()[..], &n.to_be_bytes()].concat();
    let check = |t: &Tree, from: u32, to: u32| {
        for (a, b) in [(0, 1), (0, 1000), (1, 2), (300, 301), (300, 330), (300, 600), (900, 1000), (990, 1000), (999, 1000)] {
            let at = |x: u32| key(from + (to - from) / 1000 * x);
            let (real, got) = (t.count(&at(a), &at(b), usize::MAX), t.guess(&at(a), &at(b)));
            assert!(got <= real * 5 / 2 + 300 && real <= got * 5 / 2 + 300, "{got} for {real}, {a} to {b} of {from} to {to}");
        }
        assert_eq!((t.guess(&at_end(), &key(0)), t.guess(&key(5), &key(5))), (0, 0));
    };
    fn at_end() -> Vec<u8> {
        vec![255; 8]
    }
    for n in [0, 5, 1000, 20_000, 100_000, 300_000] {
        let keys: Vec<Vec<u8>> = (0..n).map(key).collect();
        check(&Tree::build(&mut keys.iter().map(|k| &k[..])), 0, n.max(1000));
        // in another order, and then without those at the front, as in a queue
        let mut t = Tree::default();
        (0..n).for_each(|i| {
            t.insert(&key((i as u64 * 7919 % n as u64) as u32));
        });
        check(&t, 0, n.max(1000));
        if n >= 20_000 {
            (0..n / 2).for_each(|i| assert!(t.remove(&key(i))));
            check(&t, n / 2, n);
            check(&t, 0, n);
        }
    }
}
