//! Signed cluster times. A client brings the newest time it has heard of to every server it talks to, and the server's clock moves on to
//! it: whoever could make one up could move the clock of a whole set. So with --auth each time that leaves a server carries a signature,
//! and one ahead of the wall clock is only believed with it, or from a user who may set the clock.
use crate::commands::auth;
use crate::types::bson::*;
use aws_lc_rs::hmac;
use std::cell::Cell;
use std::sync::OnceLock;

/// What times are signed with, and its number. Members take each other's by the key file they share; without one each server knows only its own.
struct Seal {
    id: i64,
    key: hmac::Key,
}
static SEALS: OnceLock<Vec<Seal>> = OnceLock::new();
/// One signature holds for all times of a second, which differ in these bits only: so there is one to make a second, not one for each reply.
const SAME: u64 = 0xFFFF_FFFF;

fn seal(secret: &[u8]) -> Seal {
    let root = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let id = hmac::sign(&root, b"kalkidb: number of the cluster time key");
    Seal { id: (rd64(id.as_ref()) >> 1 | 1) as i64, key: hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, hmac::sign(&root, b"kalkidb: cluster time key").as_ref()) }
}
/// From now on times are signed: the server asks its users to sign in.
pub fn begin() {
    SEALS.get_or_init(|| {
        let shared: Vec<Seal> = auth::key_texts().map(|k| seal(k.as_bytes())).collect();
        if shared.is_empty() { vec![seal(&random_bytes::<32>())] } else { shared }
    });
}
/// Adds a cluster time for a client.
pub fn put(o: &mut Vec<u8>, t: u64) {
    thread_local!(static LAST: Cell<(u64, [u8; 20])> = const { Cell::new((0, [0; 20])) });
    let (mut hash, mut id) = ([0; 20], 0);
    if let Some(s) = SEALS.get().and_then(|s| s.first()) {
        id = s.id;
        let (of, was) = LAST.get();
        hash = if of == t | SAME { was } else { hmac::sign(&s.key, &(t | SAME).to_le_bytes()).as_ref().try_into().expect("a hash of 20 bytes") };
        LAST.set((t | SAME, hash));
    }
    let d = o.begin_el(DOC, b"$clusterTime");
    o.raw(TS, b"clusterTime", &t.to_le_bytes());
    let g = o.begin_el(DOC, b"signature");
    o.bin("hash", 0, &hash);
    o.i64("keyId", id);
    o.end(g);
    o.end(d);
}
/// Did this server, or one with the same key file, sign this `$clusterTime`?
pub fn holds(time: &[u8], t: u64) -> bool {
    let g = opt_doc(time, "signature");
    let (Some(hash), id) = (get(g, b"hash").filter(|h| h.t == BIN && h.v.len() == 25), opt_int(g, "keyId", 0)) else { return false };
    SEALS.get().is_some_and(|all| all.iter().any(|s| s.id == id && hmac::verify(&s.key, &(t | SAME).to_le_bytes(), &hash.v[5..]).is_ok()))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn signed_times() {
        begin();
        let t = 1_800_000_000 << 32 | 7;
        let d = doc(|o| put(o, t));
        let d = opt_doc(&d, "$clusterTime");
        assert!(holds(d, t) && holds(d, t + 1));
        assert!(!holds(d, t + (1 << 32)) && !holds(EMPTY, t));
        assert!(!holds(&doc(|o| o.doc("signature", &doc(|o| { o.bin("hash", 0, &[0; 20]); o.i64("keyId", 0) }))), t));
    }
}
