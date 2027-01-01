//! Pieces of files in compressed form, for a server that is started with `--compress`.
//!
//! A piece is compressed by itself, so that reading from the middle of a file never needs more than that piece. Its record holds, before
//! what zstd made of it, 12 bytes: the checksum of the piece as it was, and a u32 that proves those 8 bytes. If it was compressed with a
//! dictionary (shared.rs), another seed in that u32 says so, and 16 bytes follow: the u32 offsets of both records of it, and its hash. The head of the record says
//! how long the piece was (volume.rs). What would hardly get smaller, as pictures and films, is stored as it is.
use super::shared::{Dict, Shared};
use super::volume::{record_size, sum};
use crate::types::bson::{hash_bytes, rd32, rd64};
use std::io::Cursor;
use std::sync::Mutex;
use zstd_safe::{CCtx, CDict, CParameter, DCtx, DParameter, FrameFormat};

/// For what a client waits for. On pieces of this size level 3 saves hardly more, and takes half as long again.
pub(super) const FAST: i32 = 1;
/// For what is done in the background.
pub(super) const WELL: i32 = 6;
/// What stands before the compressed bytes.
pub(super) const FRONT: usize = 12;
/// Below this there is nothing to win.
const LEAST: usize = 128;
/// From this size on two samples tell first whether it is worth it, and the size of each.
const LONG: usize = 256 << 10;
const SAMPLE: usize = 16 << 10;

/// Contexts that nobody uses just now. Each takes a megabyte or more, and time to make.
static SPARE: Mutex<(Vec<CCtx<'static>>, Vec<DCtx<'static>>)> = Mutex::new((vec![], vec![]));
/// See fork::renew.
#[cfg(feature = "embed")]
pub(super) fn forked() {
    crate::base::fork::renew(&SPARE, (vec![], vec![]));
}
/// So many of each kind are kept.
const KEPT: usize = 8;

fn spare() -> std::sync::MutexGuard<'static, (Vec<CCtx<'static>>, Vec<DCtx<'static>>)> {
    SPARE.lock().unwrap_or_else(|e| e.into_inner())
}
/// Gives the memory of contexts back that nobody uses.
pub(super) fn rest() {
    let _old = std::mem::take(&mut *spare());
}
fn squeeze(d: &[u8], level: i32, at: usize, with: Option<&CDict<'static>>) -> Option<Vec<u8>> {
    let c = spare().0.pop();
    let mut c = c.unwrap_or_else(CCtx::create);
    let mut out = Vec::with_capacity(at + zstd_safe::compress_bound(d.len()));
    out.resize(at, 0);
    let mut to = Cursor::new(&mut out);
    to.set_position(at as u64);
    let set = [CParameter::Format(FrameFormat::Magicless), CParameter::ContentSizeFlag(false), CParameter::CompressionLevel(level)];
    let good = set.into_iter().all(|p| c.set_parameter(p).is_ok()) && with.is_none_or(|w| c.ref_cdict(w).is_ok()) && c.compress2(&mut to, d).is_ok();
    // (the next one may come when the dictionary is gone)
    let good = good & (with.is_none() || c.disable_dictionary().is_ok());
    // (one that has failed is not used again)
    if good {
        let mut all = spare();
        if all.0.len() < KEPT {
            all.0.push(c);
        }
    }
    good.then_some(out)
}
/// The compressed form of a piece. None: it is better stored as it is. `sure`: it is unpacked again and compared, for one whose original goes.
pub(super) fn pack(d: &[u8], level: i32, sure: bool) -> Option<Vec<u8>> {
    pack_behind(0, d, level, sure)
}
/// What stands before bytes that were compressed with a dictionary.
pub(super) const FRONT_SHARED: usize = FRONT + 16;
/// The compressed form of a piece with this dictionary, behind `room` zeros. at_places() has to say then where that is.
pub(super) fn pack_shared(room: usize, d: &[u8], level: i32, with: &Shared) -> Option<Vec<u8>> {
    let mut out = squeeze(d, level, room + FRONT_SHARED, with.at_level(level))?;
    if record_size(out.len() - room) + d.len() as u64 / 8 > record_size(d.len()) {
        return None;
    }
    let is = sum(d).to_le_bytes();
    let f = &mut out[room..room + FRONT_SHARED];
    f[..8].copy_from_slice(&is);
    f[8..FRONT].copy_from_slice(&proof(SHARED, &is).to_le_bytes());
    f[20..].copy_from_slice(&with.hash.to_le_bytes());
    Some(out)
}
/// Writes where the dictionary is before a piece that needs it.
pub(super) fn at_places(packed: &mut [u8], at: (u32, u32)) {
    packed[12..16].copy_from_slice(&at.0.to_le_bytes());
    packed[16..20].copy_from_slice(&at.1.to_le_bytes());
}
/// The hash of the dictionary that a piece needs, and where it is.
pub(super) fn shared_in(packed: &[u8]) -> Option<(u64, (u32, u32))> {
    let f = packed.get(..FRONT_SHARED)?;
    (proof(SHARED, &f[..8]) == rd32(&f[8..])).then(|| (rd64(&f[20..]), (rd32(&f[12..]), rd32(&f[16..]))))
}
/// Seeds of the u32.
const ALONE: u64 = 6;
const SHARED: u64 = 7;
/// The same with so many zeros before it, for a head.
pub(super) fn pack_behind(room: usize, d: &[u8], level: i32, sure: bool) -> Option<Vec<u8>> {
    if d.len() < LEAST {
        return None;
    }
    if d.len() >= LONG {
        let hard = |at: usize| squeeze(&d[at..at + SAMPLE], FAST, 0, None).is_none_or(|z| z.len() > SAMPLE / 100 * 95);
        if hard(d.len() / 4) && hard(d.len() / 4 * 3) {
            return None;
        }
    }
    let mut out = squeeze(d, level, room + FRONT, None)?;
    // each read has to unpack it: that should be worth an eighth
    if record_size(out.len() - room) + d.len() as u64 / 8 > record_size(d.len()) {
        return None;
    }
    let is = sum(d).to_le_bytes();
    out[room..room + 8].copy_from_slice(&is);
    out[room + 8..room + FRONT].copy_from_slice(&proof(ALONE, &is).to_le_bytes());
    if sure && unpack(&out[room..], d.len(), None).as_deref() != Some(d) {
        return None;
    }
    Some(out)
}
fn proof(seed: u64, sum: &[u8]) -> u32 {
    hash_bytes(seed, sum) as u32
}
/// The piece of `len` bytes that this is the compressed form of, with its dictionary if it needs one. None: it isn't.
pub(super) fn unpack(packed: &[u8], len: usize, with: Option<&Dict>) -> Option<Vec<u8>> {
    let z = packed.get(if with.is_some() { FRONT_SHARED } else { FRONT }..)?;
    let c = spare().1.pop();
    let mut c = match c {
        Some(c) => c,
        None => {
            let mut c = DCtx::create();
            c.set_parameter(DParameter::Format(FrameFormat::Magicless)).ok()?;
            c
        }
    };
    let mut out = Vec::with_capacity(len);
    let n = match with {
        Some(d) => c.decompress_using_ddict(&mut out, z, &d.to_read),
        None => c.decompress(&mut out, z),
    };
    let good = n == Ok(len);
    if good {
        let mut all = spare();
        if all.1.len() < KEPT {
            all.1.push(c);
        }
    }
    (good && sum(&out) == rd64(packed)).then_some(out)
}
/// The checksum of the piece as it was. None: those bytes are damaged.
pub(super) fn sum_in(packed: &[u8]) -> Option<u64> {
    let f = packed.get(..FRONT)?;
    [ALONE, SHARED].iter().any(|s| proof(*s, &f[..8]) == rd32(&f[8..])).then(|| rd64(f))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_piece_comes_back() {
        let text: Vec<u8> = (0..300_000u32).flat_map(|i| format!("{} ", i.wrapping_mul(i) % 977).into_bytes()).take(1 << 20).collect();
        for n in [LEAST, 1000, SAMPLE, LONG, 1 << 20] {
            for level in [FAST, WELL] {
                let z = pack(&text[..n], level, true).unwrap();
                assert!(z.len() < n && sum_in(&z) == Some(sum(&text[..n])));
                assert!(unpack(&z, n, None).unwrap() == text[..n]);
                assert!(unpack(&z, n - 1, None).is_none() && unpack(&z[..z.len() - 1], n, None).is_none());
                let mut hurt = z.clone();
                hurt[3] ^= 1;
                assert!(sum_in(&hurt).is_none() && unpack(&hurt, n, None).is_none());
            }
        }
        let noise: Vec<u8> = (0..1 << 17).flat_map(|_| crate::types::bson::random_bytes::<8>()).collect();
        assert!(pack(&noise, FAST, false).is_none() && pack(&noise[..5000], FAST, false).is_none() && pack(&text[..LEAST - 1], FAST, false).is_none());
        assert!(unpack(b"", 5, None).is_none() && sum_in(b"short").is_none());
    }
}
