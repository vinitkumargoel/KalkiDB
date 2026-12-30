//! What has come on a connection and was not used yet.
use std::ops::Deref;

/// Used bytes are only marked, and go when more come: whoever reads a little at a time doesn't move the rest each time.
#[derive(Default)]
pub(super) struct Input {
    all: Vec<u8>,
    used: usize,
}
impl Deref for Input {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.all[self.used..]
    }
}
impl Input {
    pub(super) fn skip(&mut self, n: usize) {
        self.used += n;
        debug_assert!(self.used <= self.all.len());
        if self.used == self.all.len() {
            self.all.clear();
            self.used = 0;
        }
    }
    /// Where more bytes go: at the end.
    pub(super) fn end(&mut self) -> &mut Vec<u8> {
        self.all.drain(..std::mem::take(&mut self.used));
        &mut self.all
    }
    /// The first `n` bytes, without a copy of them.
    pub(super) fn split(&mut self, n: usize) -> Vec<u8> {
        let all = self.end();
        let more = all.split_off(n);
        std::mem::replace(all, more)
    }
}
