//! Hashes of bytes.
use super::{random_bytes, rd64};

const K: u64 = 0x9E3779B97F4A7C15;
pub fn hash_bytes(seed: u64, p: &[u8]) -> u64 {
    let mut h = seed ^ (p.len() as u64).wrapping_mul(K);
    let mut words = p.chunks_exact(8);
    for w in &mut words {
        h = (h ^ rd64(w)).wrapping_mul(K);
        h ^= h >> 32;
    }
    last_bytes(h, words.remainder())
}
/// The end of hash_bytes(): fewer than eight bytes.
fn last_bytes(mut h: u64, r: &[u8]) -> u64 {
    if !r.is_empty() {
        let mut w = [0u8; 8];
        w[..r.len()].copy_from_slice(r);
        h = (h ^ u64::from_le_bytes(w)).wrapping_mul(K);
        h ^= h >> 32;
    }
    h
}

/// hash_bytes() of several at once. Each step of a hash waits for the one before, so the processor has time for those of others:
/// four together take little longer than one.
pub fn hash_all(all: &[(u64, &[u8])]) -> Vec<u64> {
    struct Lane<'a> {
        at: usize,
        h: u64,
        rest: &'a [u8],
    }
    fn together<const N: usize>(lanes: &mut [Lane]) {
        let n = lanes.iter().map(|l| l.rest.len() / 8).min().unwrap() * 8;
        let p: [&[u8]; N] = std::array::from_fn(|i| &lanes[i].rest[..n]);
        let mut h: [u64; N] = std::array::from_fn(|i| lanes[i].h);
        for at in (0..n).step_by(8) {
            for i in 0..N {
                h[i] = (h[i] ^ rd64(&p[i][at..at + 8])).wrapping_mul(K);
                h[i] ^= h[i] >> 32;
            }
        }
        lanes.iter_mut().zip(h).for_each(|(l, h)| (l.h, l.rest) = (h, &l.rest[n..]));
    }
    let mut done = vec![0; all.len()];
    let mut more = all.iter().enumerate();
    let mut lanes: Vec<Lane> = Vec::with_capacity(4);
    loop {
        lanes.extend(more.by_ref().take(4 - lanes.len()).map(|(at, (seed, p))| Lane { at, h: seed ^ (p.len() as u64).wrapping_mul(K), rest: p }));
        match lanes.len() {
            0 => return done,
            1 => together::<1>(&mut lanes),
            2 => together::<2>(&mut lanes),
            3 => together::<3>(&mut lanes),
            _ => together::<4>(&mut lanes),
        }
        lanes.retain(|l| {
            if l.rest.len() < 8 {
                done[l.at] = last_bytes(l.h, l.rest);
            }
            l.rest.len() >= 8
        });
    }
}

/// The key of hash_secret(). The first call settles it for the life of this process: it becomes `old`, the one that saved indexes
/// were made with, or a new one.
pub fn hash_key(old: Option<[u64; 3]>) -> &'static [u64; 3] {
    static KEY: std::sync::OnceLock<[u64; 3]> = std::sync::OnceLock::new();
    KEY.get_or_init(|| old.unwrap_or_else(|| std::array::from_fn(|_| u64::from_le_bytes(random_bytes()))))
}
/// Hash for tables that hold what clients send. Its key is a random one that only the data directory knows, so nobody can
/// prepare values that all meet in one place of a table.
pub fn hash_secret(seed: u64, p: &[u8]) -> u64 {
    let k = hash_key(None);
    let fold = |a: u64, b: u64| {
        let r = a as u128 * b as u128;
        r as u64 ^ (r >> 64) as u64
    };
    let mut h = k[0] ^ seed;
    let mut pairs = p.chunks_exact(16);
    for c in &mut pairs {
        h = fold(rd64(c) ^ k[1], rd64(&c[8..]) ^ h);
    }
    let r = pairs.remainder();
    let mut w = [0u8; 16];
    w[..r.len()].copy_from_slice(r);
    h = fold(rd64(&w) ^ k[1], rd64(&w[8..]) ^ h);
    fold(h ^ p.len() as u64, k[2])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hashes_together_are_the_same() {
        let bytes: Vec<u8> = (0..5000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        for n in 0..12 {
            for step in [0, 1, 7, 8, 333] {
                let all: Vec<(u64, &[u8])> = (0..n).map(|i| ((i as u64).wrapping_mul(K), &bytes[i..i + (i * step + n) % 4000])).collect();
                assert_eq!(hash_all(&all), all.iter().map(|(seed, p)| hash_bytes(*seed, p)).collect::<Vec<_>>());
            }
        }
    }
}
