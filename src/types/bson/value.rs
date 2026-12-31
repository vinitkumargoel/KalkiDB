//! Values that own their bytes, or borrow them.
use crate::types::dec::Dec;
use super::{ARRAY, BOOL, DATE, DEC, DOUBLE, El, I32, I64, MISSING, NULL, STR};
use super::write::{Write, idx};

/// The bytes of a value: another's, or its own. Numbers and dates keep theirs in place, so that computing them allocates nothing.
#[derive(Clone)]
pub enum Bytes<'a> {
    Borrowed(&'a [u8]),
    Owned(Own),
    B4([u8; 4]),
    B8([u8; 8]),
    B16([u8; 16]),
}
impl std::ops::Deref for Bytes<'_> {
    type Target = [u8];
    #[inline]
    fn deref(&self) -> &[u8] {
        match self {
            Bytes::Borrowed(b) => b,
            Bytes::Owned(b) => &b.0,
            Bytes::B4(b) => b,
            Bytes::B8(b) => b,
            Bytes::B16(b) => b,
        }
    }
}
impl std::fmt::Debug for Bytes<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        (**self).fmt(f)
    }
}
impl PartialEq for Bytes<'_> {
    fn eq(&self, o: &Bytes) -> bool {
        **self == **o
    }
}
impl<'a> From<&'a [u8]> for Bytes<'a> {
    fn from(b: &'a [u8]) -> Self {
        Bytes::Borrowed(b)
    }
}
impl From<Vec<u8>> for Bytes<'_> {
    #[inline]
    fn from(b: Vec<u8>) -> Self {
        Bytes::Owned(Own::new(b))
    }
}
/// From this size on a value counts among the memory that commands hold.
const LONG: usize = 1 << 16;
/// The bytes of a value that has its own. Whether they are counted shows in their capacity, which stays as it is: another variant of
/// Bytes that needs to be dropped would make every report slower by a tenth.
#[derive(Debug)]
pub struct Own(Vec<u8>);
impl Own {
    #[inline]
    fn new(b: Vec<u8>) -> Own {
        if b.capacity() >= LONG {
            crate::base::work::value(b.capacity());
        }
        Own(b)
    }
}
impl Clone for Own {
    fn clone(&self) -> Own {
        Own::new(self.0.clone())
    }
}
impl Drop for Own {
    #[inline]
    fn drop(&mut self) {
        if self.0.capacity() >= LONG {
            crate::base::work::value_gone(self.0.capacity());
        }
    }
}
impl Bytes<'_> {
    pub fn copy(b: &[u8]) -> Bytes<'static> {
        if let Ok(b) = b.try_into() {
            Bytes::B8(b)
        } else if let Ok(b) = b.try_into() {
            Bytes::B4(b)
        } else {
            b.to_vec().into()
        }
    }
    pub fn owned(self) -> Bytes<'static> {
        match self {
            Bytes::Borrowed(b) => Bytes::copy(b),
            Bytes::Owned(b) => Bytes::Owned(b),
            Bytes::B4(b) => Bytes::B4(b),
            Bytes::B8(b) => Bytes::B8(b),
            Bytes::B16(b) => Bytes::B16(b),
        }
    }
    pub fn into_owned(self) -> Vec<u8> {
        let Bytes::Owned(mut b) = self else { return self.to_vec() };
        if b.0.capacity() >= LONG {
            crate::base::work::value_gone(b.0.capacity());
        }
        std::mem::take(&mut b.0)
    }
}

/// An owned or borrowed value: a type and its BSON bytes.
#[derive(Clone, Debug)]
pub struct V<'a> {
    pub t: u8,
    pub b: Bytes<'a>,
}
impl<'a> V<'a> {
    pub fn new(t: u8, b: &[u8]) -> V<'static> {
        V { t, b: Bytes::copy(b) }
    }
    pub fn own(t: u8, b: Vec<u8>) -> V<'static> {
        V { t, b: b.into() }
    }
    pub fn of(e: El<'a>) -> V<'a> {
        V { t: e.t, b: Bytes::Borrowed(e.v) }
    }
    /// A part of this value, which borrows what this one does.
    pub fn part(&self, e: &El) -> V<'a> {
        if let Bytes::Borrowed(b) = self.b {
            let at = (e.v.as_ptr() as usize).wrapping_sub(b.as_ptr() as usize);
            if let Some(v) = at.checked_add(e.v.len()).and_then(|end| b.get(at..end)) {
                return V { t: e.t, b: Bytes::Borrowed(v) };
            }
        }
        V::new(e.t, e.v)
    }
    pub const fn missing() -> V<'static> {
        V { t: MISSING, b: Bytes::Borrowed(&[]) }
    }
    pub const fn null() -> V<'static> {
        V { t: NULL, b: Bytes::Borrowed(&[]) }
    }
    pub fn bool(x: bool) -> V<'static> {
        V { t: BOOL, b: Bytes::Borrowed(if x { &[1] } else { &[0] }) }
    }
    pub fn i32(x: i32) -> V<'static> {
        V { t: I32, b: Bytes::B4(x.to_le_bytes()) }
    }
    pub fn i64(x: i64) -> V<'static> {
        V { t: I64, b: Bytes::B8(x.to_le_bytes()) }
    }
    pub fn int(x: i64) -> V<'static> {
        i32::try_from(x).map_or_else(|_| V::i64(x), V::i32)
    }
    pub fn f64(x: f64) -> V<'static> {
        V { t: DOUBLE, b: Bytes::B8(x.to_le_bytes()) }
    }
    pub fn dec(x: Dec) -> V<'static> {
        V { t: DEC, b: Bytes::B16(x.bytes()) }
    }
    pub fn date(ms: i64) -> V<'static> {
        V { t: DATE, b: Bytes::B8(ms.to_le_bytes()) }
    }
    pub fn str(s: &str) -> V<'static> {
        V::str_bytes(s.as_bytes())
    }
    pub fn str_bytes(s: &[u8]) -> V<'static> {
        let mut b = Vec::with_capacity(s.len() + 5);
        b.extend_from_slice(&(s.len() as u32 + 1).to_le_bytes());
        b.extend_from_slice(s);
        b.push(0);
        V::own(STR, b)
    }
    pub fn array<'x>(items: impl IntoIterator<Item = V<'x>>) -> V<'static> {
        let mut o = Vec::new();
        let at = o.begin();
        for (i, v) in items.into_iter().enumerate() {
            let t = if v.t == MISSING { NULL } else { v.t };
            o.raw(t, &idx(i), &v.b);
        }
        o.end(at);
        V::own(ARRAY, o)
    }
    pub fn el(&self) -> El<'_> {
        El { t: self.t, key: b"", v: &self.b }
    }
    pub fn owned(self) -> V<'static> {
        V { t: self.t, b: self.b.owned() }
    }
    pub fn is_nullish(&self) -> bool {
        self.el().is_nullish()
    }
}
