//! Random numbers for $rand, $sample, ids and waits: quick, and nothing to keep a secret with.
use crate::base::{sys, work};
use std::cell::Cell;

thread_local! {
    /// What the next number is made of, or 0 before the first. It belongs to a thread so that nobody waits for it, and is never cleared.
    static STATE: Cell<u64> = const { Cell::new(0) };
}
pub fn random_u64() -> u64 {
    work::chance();
    let mut x = STATE.get();
    if x == 0 {
        let mut b = [0; 8];
        sys::random(&mut b);
        x = u64::from_ne_bytes(b) | 1;
    }
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    STATE.set(x);
    x.wrapping_mul(0x2545F4914F6CDD1D)
}
pub fn random() -> f64 {
    (random_u64() >> 11) as f64 / (1u64 << 53) as f64
}
