//! Measures KalkiDB's own index, compression and field lookup. blood/main.blood does the same with the ports.
#![allow(dead_code)]
#[cfg(not(feature = "words"))]
#[path = "../../../../src/btree.rs"]
mod btree;
/// The same with one line changed by build.rs: the search in a node compares eight bytes at a time, as Blood's library does.
#[cfg(feature = "words")]
mod btree {
    include!(concat!(env!("OUT_DIR"), "/btree.rs"));
    #[inline(never)]
    fn below(a: &[u8], b: &[u8]) -> bool {
        let (n, mut i) = (a.len().min(b.len()), 0);
        while i + 8 <= n {
            let [x, y] = [a, b].map(|s| u64::from_be_bytes(s[i..i + 8].try_into().unwrap()));
            if x != y {
                return x < y;
            }
            i += 8;
        }
        while i < n {
            if a[i] != b[i] {
                return a[i] < b[i];
            }
            i += 1;
        }
        a.len() < b.len()
    }
}
#[path = "../../../../src/compress.rs"]
mod compress;
mod bson;
mod server;
mod hash {
    /// For zstd, which is not measured.
    pub fn xxh64(_: &[u8]) -> u64 {
        unreachable!()
    }
}
mod work {
    /// The database adds up what all its indexes hold. The port has no such sum, so there is none here.
    #[derive(Default)]
    pub struct Share;
    impl Share {
        #[inline]
        pub fn now(&mut self, _: usize) {}
    }
}
use btree::{Pos, Tree};
use std::time::Instant;

fn mix(x: u64) -> u64 {
    let mut z = x.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
fn fold(h: u64, x: u64) -> u64 {
    (h ^ x).wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(h >> 29)
}
fn fold_bytes(h: u64, d: &[u8]) -> u64 {
    let mut h = fold(h, d.len() as u64);
    let mut words = d.chunks_exact(8);
    for w in &mut words {
        h = fold(h, u64::from_le_bytes(w.try_into().unwrap()));
    }
    words.remainder().iter().fold(h, |h, b| fold(h, *b as u64))
}
/// Key number i: a number as the index stores it, or a text of 14 letters.
fn key_of(text: bool, i: u64, x: u64, k: &mut Vec<u8>) {
    k.clear();
    if text {
        k.extend_from_slice(b"0user");
        let mut n = x % 10_000_000_000;
        let mut digits = [0; 10];
        for d in digits.iter_mut().rev() {
            *d = b'0' + (n % 10) as u8;
            n /= 10;
        }
        k.extend_from_slice(&digits);
        k.extend_from_slice(&[0, 0]);
    } else {
        k.push(0x20);
        k.extend_from_slice(&x.to_be_bytes());
    }
    k.extend_from_slice(&(i as u32).to_be_bytes());
}
fn rss() -> u64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap();
    s.lines().find(|l| l.starts_with("VmRSS:")).unwrap().split_whitespace().nth(1).unwrap().parse().unwrap()
}
fn ns(t: Instant) -> u64 {
    t.elapsed().as_nanos() as u64
}
fn row(name: &str, ops: u64, ns: u64, sum: u64) {
    println!("rate {name} {ops} {ns} {sum}");
}
fn spread(name: &str, took: &mut [u32]) {
    took.sort();
    let n = took.len();
    println!("spread {name} {} {} {} {}", took[n / 2], took[n * 99 / 100], took[n * 999 / 1000], took[n - 1]);
}

fn index(text: bool, n: u64) {
    let name = if text { "text" } else { "num" };
    let mut t = Tree::default();
    let (mut k, mut out) = (Vec::with_capacity(64), Vec::with_capacity(64));
    // written, not only zeroed by the system, so that it counts as used in both programs
    let mut took = vec![0u32; n as usize / 2];
    took.iter_mut().for_each(|x| *x = std::hint::black_box(1));
    let before = rss();
    let at = Instant::now();
    for i in 0..n / 2 {
        key_of(text, i, mix(i), &mut k);
        t.insert(&k);
    }
    row(&format!("insert.{name}"), n / 2, ns(at), t.len as u64);
    for i in n / 2..n {
        key_of(text, i, mix(i), &mut k);
        let a = Instant::now();
        t.insert(&k);
        took[(i - n / 2) as usize] = ns(a) as u32;
    }
    spread(&format!("insert.{name}"), &mut took);
    println!("mem {name} {} {} {}", t.mem(), rss() - before, t.bytes);

    let mut sum = 0;
    let at = Instant::now();
    for i in 0..n {
        let j = mix(i + 77) % n;
        key_of(text, j, mix(j), &mut k);
        sum = fold(sum, t.rid_at(t.seek(&k)) as u64);
    }
    row(&format!("seek.{name}"), n, ns(at), sum);
    for i in 0..n / 2 {
        let j = mix(i + 99) % n;
        key_of(text, j, mix(j), &mut k);
        let a = Instant::now();
        sum = fold(sum, t.rid_at(t.seek(&k)) as u64);
        took[i as usize] = ns(a) as u32;
    }
    spread(&format!("seek.{name}"), &mut took);

    sum = 0;
    let at = Instant::now();
    for i in 0..n / 50 {
        key_of(text, 0, mix(i + 5_000_000_000), &mut k);
        let mut p = t.seek(&k);
        let mut left = 100;
        while left > 0 && t.read(p, &mut out) {
            sum = fold(sum, out[out.len() - 1] as u64);
            p = t.next(p);
            left -= 1;
        }
    }
    row(&format!("range100.{name}"), n / 50, ns(at), sum);

    sum = 0;
    let at = Instant::now();
    let mut p = t.seek(&[]);
    while t.read(p, &mut out) {
        sum = fold(sum, out[out.len() - 1] as u64);
        p = t.next(p);
    }
    row(&format!("scan.{name}"), n, ns(at), sum);
    let mut p = t.seek_back(b"\xFF\xFF");
    while t.read(p, &mut out) {
        sum = fold_bytes(sum, &out);
        p = t.prev(p);
    }
    println!("check back.{name} {sum}");

    sum = 0;
    let at = Instant::now();
    for i in 0..n / 2 {
        key_of(text, i * 2, mix(i * 2), &mut k);
        sum += t.remove(&k) as u64;
    }
    row(&format!("remove.{name}"), n / 2, ns(at), sum);
    sum = 0;
    let mut p: Pos = t.seek(&[]);
    while t.read(p, &mut out) {
        sum = fold_bytes(sum, &out);
        p = t.next(p);
    }
    println!("check left.{name} {sum} {} {}", t.len, t.mem());

    // in order, as the ids that clients make
    let mut u = Tree::default();
    let at = Instant::now();
    for i in 0..n {
        key_of(text, i, i * 3, &mut k);
        u.insert(&k);
    }
    row(&format!("append.{name}"), n, ns(at), u.mem() as u64);
}

fn fields(d: &[u8], rounds: u64) {
    let (mut at, mut i) = (vec![], 0);
    while i < d.len() {
        at.push(i);
        i += bson::rd32(&d[i..]) as usize;
    }
    for name in ["_id", "city", "score", "nothing"] {
        let key = name.as_bytes().to_vec();
        let mut sum = 0;
        let a = Instant::now();
        for _ in 0..rounds {
            for &from in &at {
                let doc = &d[from..from + bson::rd32(&d[from..]) as usize];
                if let Some(e) = bson::get(doc, &key) {
                    sum = fold(sum, e.v.len() as u64 + e.v[0] as u64);
                }
            }
        }
        row(&format!("field.{name}"), at.len() as u64 * rounds, ns(a), sum);
    }
}

fn squeeze(name: &str, d: &[u8], rounds: u64) {
    const BLOCK: usize = 32768;
    let blocks: Vec<&[u8]> = d.chunks_exact(BLOCK).collect();
    let (mut packed, mut out, mut back) = (vec![], Vec::with_capacity(BLOCK * 2), Vec::with_capacity(BLOCK + 64));
    let (mut sum, mut bytes) = (0, 0);
    for b in &blocks {
        out.clear();
        compress::compress(compress::SNAPPY, b, &mut out);
        sum = fold_bytes(sum, &out);
        bytes += out.len();
        packed.push(out.clone());
    }
    println!("check pack.{name} {sum} {bytes}");
    let all = (blocks.len() * BLOCK) as u64 * rounds;
    let mut total = 0;
    let a = Instant::now();
    for _ in 0..rounds {
        for b in &blocks {
            out.clear();
            compress::compress(compress::SNAPPY, b, &mut out);
            total += out.len() as u64;
        }
    }
    row(&format!("pack.{name}"), all, ns(a), total);
    let mut good = 0;
    let a = Instant::now();
    for _ in 0..rounds {
        for p in &packed {
            back.clear();
            if compress::expand(compress::SNAPPY, p, BLOCK, &mut back) {
                good += 1 + back[7] as u64;
            }
        }
    }
    row(&format!("unpack.{name}"), all, ns(a), good);
}

/// Random work with the kinds of keys that src/btree.rs is tested with: short, long, with long prefixes that differ early.
fn fuzz(steps: u64) {
    for mode in 0..5 {
        let mut t = Tree::default();
        let (mut out, mut r, mut sum) = (vec![], 9 + mode, 0);
        for step in 0..steps {
            r = u64::wrapping_mul(r, 6364136223846793005).wrapping_add(1442695040888963407);
            let x = (r >> 33) & 0xFFFF_FFFF;
            let mut k = match mode {
                0 => format!("user{}", 10_000_000 + x % 5000).into_bytes(),
                1 => (x as u32).to_be_bytes().to_vec(),
                2 => vec![b'a'; (x % 700) as usize],
                3 => format!("{}{}", "p".repeat((x % 3) as usize * 40), x % 900).into_bytes(),
                _ => [&[(x % 9) as u8 + 1][..], &[b'x'; 1000], &((x / 9 % 3000) as u32).to_be_bytes()].concat(),
            };
            k.extend_from_slice(&[0, 0]);
            k.extend_from_slice(&((x % 7) as u32).to_be_bytes());
            let there = t.read(t.seek(&k), &mut out) && out == k;
            sum = fold(sum, there as u64);
            // grow, then shrink to nothing
            if (r >> 20) % 10 < if step < steps / 2 { 7 } else { 2 } {
                if !there {
                    t.insert(&k);
                }
            } else {
                assert_eq!(t.remove(&k), there);
                if step > steps / 2 && t.read(t.seek(&k), &mut out) {
                    k = out.clone();
                    assert!(t.remove(&k));
                }
            }
            if t.read(t.seek_back(&k), &mut out) {
                sum = fold_bytes(sum, &out);
            }
            sum = fold(sum, t.count(b"\x01", &k, 1000) as u64);
            if step % 1000 == 0 {
                let mut p = t.seek(&[]);
                while t.read(p, &mut out) {
                    sum = fold_bytes(sum, &out);
                    p = t.next(p);
                }
            }
        }
        println!("check fuzz{mode} {sum} {} {}", t.len, t.bytes);
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a[0].as_str() {
        "index" => index(a[1] == "text", a[2].parse().unwrap()),
        "fuzz" => fuzz(a[1].parse().unwrap()),
        "fields" => fields(&std::fs::read(&a[1]).unwrap(), a[2].parse().unwrap()),
        "squeeze" => squeeze(&a[2], &std::fs::read(&a[1]).unwrap(), a[3].parse().unwrap()),
        "serve" => server::serve(a[1].parse().unwrap()),
        _ => println!("what?"),
    }
}
