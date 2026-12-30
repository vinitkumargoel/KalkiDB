//! Text being put together.
use crate::scripts::parse::tree::Text;
use crate::scripts::vm::{Js, R};

/// Text being put together, as bytes for as long as it is ASCII.
#[derive(Default)]
pub struct Buf {
    pub(super) a: Vec<u8>,
    pub(super) w: Vec<u16>,
}
impl Buf {
    pub fn units(&mut self, u: &[u16]) {
        if self.w.is_empty() {
            self.w = self.a.drain(..).map(|c| c as u16).collect();
        }
        self.w.extend_from_slice(u);
    }
    pub fn ascii(&mut self, b: &[u8]) {
        if self.w.is_empty() { self.a.extend_from_slice(b) } else { self.w.extend(b.iter().map(|&c| c as u16)) }
    }
    pub fn str(&mut self, s: &str) {
        if s.is_ascii() { self.ascii(s.as_bytes()) } else { self.units(&s.encode_utf16().collect::<Vec<_>>()) }
    }
    pub fn text(&mut self, t: &Text) {
        match t {
            Text::A(b) => self.ascii(b),
            Text::W(b) => self.units(b),
        }
    }
    pub fn part(&mut self, t: &Text, from: usize, to: usize) {
        match t {
            Text::A(b) => self.ascii(&b[from..to]),
            Text::W(b) => self.units(&b[from..to]),
        }
    }
    /// What the text takes so far.
    pub fn bytes(&self) -> usize {
        self.a.len() + self.w.len() * 2
    }
    pub fn check(&self, js: &mut Js) -> R<()> {
        js.vm.fits(self.bytes())
    }
    pub fn done(self) -> Text {
        if self.w.is_empty() { Text::A(self.a.into()) } else { Text::wide(self.w) }
    }
}
