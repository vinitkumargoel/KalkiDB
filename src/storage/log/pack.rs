//! How the file of a full segment is packed. See packed.rs for what it is like then.
use crate::storage::shred;
use crate::storage::squeeze::Writer;
use crate::types::bson::{hash_bytes, rd32};
use crate::base::sys::FileExt;
use std::fs::File;
use std::io;
use std::sync::{Arc, Mutex};
use super::SHDR;
use super::packed::{BLOCK, BLOCKS, DHDR, PACKED, Pack, SHARED, STREAMS, START, sum_by};
use super::record::rec_size;
use super::recover::header;

/// What packing a segment teaches for the next one. Making a dictionary takes as long as packing 50 MB, and files that follow each other
/// mostly hold the same kind of documents.
#[derive(Default)]
pub(super) struct Last {
    /// None: a dictionary did not help.
    dict: Option<Arc<Writer>>,
    /// What was left of a byte, in the samples. 0: nothing has been packed yet.
    rate: f64,
}
/// Where in each block the first record begins that does so there, or its end.
fn first_records(from: &File, len: u64) -> io::Result<Vec<usize>> {
    let (mut all, mut b) = (vec![], vec![]);
    let mut next = SHDR; // where the next record begins
    for at in (0..len).step_by(BLOCK as usize) {
        let end = (at + BLOCK).min(len);
        all.push((next.max(at) - at).min(end - at) as usize);
        if next < end {
            b.resize((end - at) as usize, 0);
            from.read_exact_at(&mut b, at)?;
        }
        while next < end {
            // (records begin at multiples of 8, so its length lies in this block)
            next += rec_size((rd32(&b[(next - at) as usize..]) & 0xFFF_FFFF) as usize);
        }
    }
    Ok(all)
}
/// Finds the dictionary for a file. None: it is better without one.
fn dictionary(from: &File, len: u64, starts: &dyn Fn(u64) -> usize, sum: shred::Sum, last: &Mutex<Last>) -> io::Result<Option<Arc<Writer>>> {
    // (blocks that are cut short at the end are not worth looking at)
    let blocks = len / BLOCK;
    let some = |n: u64, first: u64| -> io::Result<Vec<(Vec<u8>, usize)>> {
        let step = (blocks / n).max(1);
        let one = |i| {
            let mut b = vec![0; BLOCK as usize];
            from.read_exact_at(&mut b, i * BLOCK).map(|()| (b, starts(i)))
        };
        (first.min(step - 1)..blocks).step_by(step as usize).map(one).collect()
    };
    let tests = some(16, 5)?;
    let all: usize = tests.iter().map(|t| t.0.len()).sum();
    if all == 0 {
        return Ok(None);
    }
    let try_it = |w: Option<&Writer>| {
        let mut way = shred::Way::Both;
        tests.iter().map(|(d, lead)| shred::pack(d, *lead, &mut way, sum, w).len()).sum::<usize>() as f64 / all as f64
    };
    let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
    // what the dictionary itself takes counts too
    let cost = |w: &Writer| w.packed.len() as f64 / len as f64;
    let now = try_it(l.dict.as_deref()) + l.dict.as_deref().map_or(0.0, cost);
    if l.rate != 0.0 && now <= l.rate * 1.05 {
        return Ok(l.dict.clone());
    }
    let mut best = (if l.dict.is_some() { try_it(None) } else { now }, None);
    if l.dict.is_some() && now < best.0 {
        best = (now, l.dict.clone());
    }
    let mut texts = vec![];
    let from = some(160, 0)?;
    from.iter().for_each(|(d, lead)| shred::texts(d, *lead, &mut texts));
    let mut common = vec![];
    [1, 2].iter().for_each(|i| from.get(from.len() * i / 3).iter().for_each(|(d, lead)| shred::common(d, *lead, &mut common)));
    if let Some(w) = Writer::train(&texts, &common) {
        let r = try_it(Some(&w)) + cost(&w);
        // each reader has to load it, so a little is not enough
        if r < best.0 * 0.98 {
            best = (r, Some(Arc::new(w)));
        }
    }
    (l.rate, l.dict) = best;
    Ok(l.dict.clone())
}

/// Writes the packed form of a full segment's file into another one, and flushes it. None: it would hardly be smaller, or `stop` says so.
pub(super) fn write(from: &File, to: &File, stop: impl Fn() -> bool, threads: usize, mut now: impl FnMut() -> usize, last: &Mutex<Last>, flush: bool) -> io::Result<Option<Pack>> {
    let len = from.metadata()?.len();
    let mut h = header(from)?;
    let sum = sum_by(h[25]);
    /// Blocks for each thread before they meet.
    const EACH: usize = if cfg!(feature = "tiny-segments") { 2 } else { 16 };
    let mut ways = vec![shred::Way::Both; threads];
    let mut index = Vec::with_capacity((START - SHDR) as usize);
    let first = first_records(from, len)?;
    let with = dictionary(from, len, &|i| first[i as usize], sum, last)?;
    let with = with.as_deref();
    let mut shared = vec![0; DHDR];
    if let Some(w) = with {
        shared.clear();
        shared.extend_from_slice(&(w.packed.len() as u32).to_le_bytes());
        shared.extend_from_slice(&(w.dict.size as u32).to_le_bytes());
        shared.extend_from_slice(&w.dict.hash.to_le_bytes());
        shared.extend_from_slice(&w.packed);
    }
    to.write_all_at(&shared, START)?;
    let mut at = START + shared.len() as u64;
    let mut b = vec![];
    let mut start = 0;
    while start < len {
        if stop() {
            return Ok(None);
        }
        let threads = now().clamp(1, threads);
        b.resize((len - start).min((threads * EACH) as u64 * BLOCK) as usize, 0);
        from.read_exact_at(&mut b, start)?;
        let blocks: Vec<(&[u8], usize)> = b.chunks(BLOCK as usize).zip(first[(start / BLOCK) as usize..].iter().copied()).collect();
        let done: Vec<Vec<Vec<u8>>> = std::thread::scope(|s| {
            let all: Vec<_> = blocks.chunks(EACH).zip(&mut ways).map(|(part, way)| s.spawn(move || part.iter().map(|(d, lead)| shred::pack(d, *lead, way, sum, with)).collect())).collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        });
        for z in done.into_iter().flatten() {
            to.write_all_at(&z, at)?;
            index.extend_from_slice(&(z.len() as u32).to_le_bytes());
            index.extend_from_slice(&shred::seal(&z).to_le_bytes());
            at += z.len() as u64;
        }
        // pictures and the like
        if at > START + (start + b.len() as u64) / 10 * 9 && start + b.len() as u64 >= len.min(2 << 20) {
            return Ok(None);
        }
        start += b.len() as u64;
    }
    index.resize(BLOCKS * 12, 0);
    index.extend_from_slice(&(len as u32).to_le_bytes());
    index.extend_from_slice(&(BLOCK as u32).to_le_bytes());
    let seal = hash_bytes(6, &index);
    index.extend_from_slice(&seal.to_le_bytes());
    let features = rd32(&h[26..]) | PACKED | SHARED | STREAMS;
    h[26..30].copy_from_slice(&features.to_le_bytes());
    let seal = hash_bytes(1, &h[8..32]);
    h[32..40].copy_from_slice(&seal.to_le_bytes());
    to.write_all_at(&index, SHDR)?;
    to.write_all_at(&h, 0)?;
    if flush {
        to.sync_all()?;
    }
    Pack::of(to, &h)
}
