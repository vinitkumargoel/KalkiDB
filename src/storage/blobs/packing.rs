//! Pieces of files in compressed form, for a server that is started with `--compress`.
//!
//! A piece is compressed by itself, so that reading from the middle of a file never needs more than that piece. Its record holds, before
//! what zstd made of it, 12 bytes: the checksum of the piece as it was, and a u32 that proves those 8 bytes. The head of the record says
//! how long the piece was (volume.rs). What would hardly get smaller, as pictures and films, is stored as it is.
use super::volume::{record_size, sum};
use crate::types::bson::{hash_bytes, rd32, rd64};
use std::io::Cursor;
use std::sync::Mutex;
use zstd_safe::{CCtx, CParameter, DCtx, DParameter, FrameFormat};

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
/// So many of each kind are kept.
const KEPT: usize = 8;

fn spare() -> std::sync::MutexGuard<'static, (Vec<CCtx<'static>>, Vec<DCtx<'static>>)> {
    SPARE.lock().unwrap_or_else(|e| e.into_inner())
}
/// Gives the memory of contexts back that nobody uses.
pub(super) fn rest() {
    let _old = std::mem::take(&mut *spare());
}
fn squeeze(d: &[u8], level: i32, at: usize) -> Option<Vec<u8>> {
    let c = spare().0.pop();
    let mut c = c.unwrap_or_else(CCtx::create);
    let mut out = Vec::with_capacity(at + zstd_safe::compress_bound(d.len()));
    out.resize(at, 0);
    let mut to = Cursor::new(&mut out);
    to.set_position(at as u64);
    let set = [CParameter::Format(FrameFormat::Magicless), CParameter::ContentSizeFlag(false), CParameter::CompressionLevel(level)];
    let good = set.into_iter().all(|p| c.set_parameter(p).is_ok()) && c.compress2(&mut to, d).is_ok();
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
/// The same with so many zeros before it, for a head.
pub(super) fn pack_behind(room: usize, d: &[u8], level: i32, sure: bool) -> Option<Vec<u8>> {
    if d.len() < LEAST {
        return None;
    }
    if d.len() >= LONG {
        let hard = |at: usize| squeeze(&d[at..at + SAMPLE], FAST, 0).is_none_or(|z| z.len() > SAMPLE / 100 * 95);
        if hard(d.len() / 4) && hard(d.len() / 4 * 3) {
            return None;
        }
    }
    let mut out = squeeze(d, level, room + FRONT)?;
    // each read has to unpack it: that should be worth an eighth
    if record_size(out.len() - room) + d.len() as u64 / 8 > record_size(d.len()) {
        return None;
    }
    let is = sum(d).to_le_bytes();
    out[room..room + 8].copy_from_slice(&is);
    out[room + 8..room + FRONT].copy_from_slice(&proof(&is).to_le_bytes());
    if sure && unpack(&out[room..], d.len()).as_deref() != Some(d) {
        return None;
    }
    Some(out)
}
fn proof(sum: &[u8]) -> u32 {
    hash_bytes(6, sum) as u32
}
/// The piece of `len` bytes that this is the compressed form of. None: it isn't.
pub(super) fn unpack(packed: &[u8], len: usize) -> Option<Vec<u8>> {
    let z = packed.get(FRONT..)?;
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
    let good = c.decompress(&mut out, z) == Ok(len);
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
    (proof(&f[..8]) == rd32(&f[8..])).then(|| rd64(f))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_piece_comes_back() {
        let text: Vec<u8> = (0..300_000u32).flat_map(|i| format!("{} ", i * i % 977).into_bytes()).take(1 << 20).collect();
        for n in [LEAST, 1000, SAMPLE, LONG, 1 << 20] {
            for level in [FAST, WELL] {
                let z = pack(&text[..n], level, true).unwrap();
                assert!(z.len() < n && sum_in(&z) == Some(sum(&text[..n])));
                assert!(unpack(&z, n).unwrap() == text[..n]);
                assert!(unpack(&z, n - 1).is_none() && unpack(&z[..z.len() - 1], n).is_none());
                let mut hurt = z.clone();
                hurt[3] ^= 1;
                assert!(sum_in(&hurt).is_none() && unpack(&hurt, n).is_none());
            }
        }
        let noise: Vec<u8> = (0..1 << 17).flat_map(|_| crate::types::bson::random_bytes::<8>()).collect();
        assert!(pack(&noise, FAST, false).is_none() && pack(&noise[..5000], FAST, false).is_none() && pack(&text[..LEAST - 1], FAST, false).is_none());
        assert!(unpack(b"", 5).is_none() && sum_in(b"short").is_none());
    }
}
