//! New values made of parts.
use crate::base::err::*;
use crate::base::work;
use crate::types::bson::*;

pub const EMPTY_ARRAY: V<'static> = V { t: ARRAY, b: Bytes::Borrowed(EMPTY) };
/// An array of computed values, within the limits on work and size.
pub fn array<'x>(items: impl IntoIterator<Item = V<'x>>) -> Res<V<'static>> {
    let mut o = Vec::new();
    let at = o.begin();
    for (i, v) in items.into_iter().enumerate() {
        work::spend(4 + v.b.len() / 64)?;
        work::large(o.len() + v.b.len())?;
        o.raw(if v.t == MISSING { NULL } else { v.t }, &idx(i), &v.b);
    }
    o.end(at);
    Ok(V::own(ARRAY, o))
}
/// Completes a text that begins at `at` with room for its length.
#[inline]
pub fn end_text(at: usize, o: &mut Vec<u8>) {
    o.push(0);
    let n = (o.len() - at - 4) as u32;
    o[at..at + 4].copy_from_slice(&n.to_le_bytes());
}
/// Makes a string of what stands after 4 bytes for its length.
#[inline]
pub fn text(mut o: Vec<u8>) -> V<'static> {
    end_text(0, &mut o);
    V::own(STR, o)
}
