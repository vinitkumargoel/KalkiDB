//! Plain bytes for what a command puts on disk for itself. Only the process that wrote them reads them.
use crate::types::bson::*;

/// Adds bytes with their length in front.
pub fn bytes(o: &mut Vec<u8>, b: &[u8]) {
    o.extend_from_slice(&(b.len() as u32).to_le_bytes());
    o.extend_from_slice(b);
}
pub fn value(o: &mut Vec<u8>, v: &El) {
    o.push(v.t);
    bytes(o, v.v);
}
pub fn num(o: &mut Vec<u8>, n: u64) {
    o.extend_from_slice(&n.to_le_bytes());
}
/// All digits of a double, which a sum depends on.
pub fn float(o: &mut Vec<u8>, x: f64) {
    num(o, x.to_bits());
}

/// Takes the same things out again, in the order they went in.
pub struct Unpack<'a>(pub &'a [u8]);
impl<'a> Unpack<'a> {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    fn take(&mut self, n: usize) -> &'a [u8] {
        let (a, rest) = self.0.split_at(n);
        self.0 = rest;
        a
    }
    pub fn byte(&mut self) -> u8 {
        self.take(1)[0]
    }
    pub fn bytes(&mut self) -> &'a [u8] {
        let n = rd32(self.take(4)) as usize;
        self.take(n)
    }
    pub fn value(&mut self) -> V<'a> {
        let t = self.byte();
        V { t, b: self.bytes().into() }
    }
    pub fn num(&mut self) -> u64 {
        rd64(self.take(8))
    }
    pub fn float(&mut self) -> f64 {
        f64::from_bits(self.num())
    }
}
