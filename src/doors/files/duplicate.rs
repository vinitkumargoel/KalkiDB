//! Copies of files, with a content of their own, for the dashboard and for jobs.
use super::locks::Lock;
use super::{Card, Files, room};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::hash::hex;
use std::ops::ControlFlow;

/// So often is a file copied anew that was replaced while it was copied.
const TRIES: usize = 5;

/// What became of a copy.
#[derive(Debug)]
pub enum Copied {
    /// It is there. This is the card that was copied.
    Done(Card),
    /// There is a file in its place, which was to stay.
    Stays,
    /// There is nothing to copy any more.
    Gone,
}
impl Files {
    /// Copies the file that `find` gives to this place, with all that is known of it but for its version. `over`: it takes the place of a file
    /// that is there. `find` is asked again if the file was replaced meanwhile.
    pub fn copy_to(&mut self, mut find: impl FnMut(&mut Files) -> Res<Option<Card>>, bucket: &str, key: &str, over: bool) -> Res<Copied> {
        for _ in 0..TRIES {
            let Some(old) = find(self)? else { return Ok(Copied::Gone) };
            if let ControlFlow::Break(done) = self.copy_once(old, bucket, key, over)? {
                return Ok(done);
            }
        }
        bad("This file was replaced again and again while it was copied. Try again.")
    }
    fn copy_once(&mut self, old: Card, bucket: &str, key: &str, over: bool) -> Res<ControlFlow<Copied>> {
        if !over && self.card(bucket, key)?.is_some() {
            return Ok(ControlFlow::Break(Copied::Stays));
        }
        let room = self.coming(bucket, room::What::File(key), old.size)?;
        let (pieces, md5) = match self.copy_content(&old, 0, old.size, |_| {}) {
            Err(e) if e.code == NO_MATCHING_DOCUMENT => return Ok(ControlFlow::Continue(())), // replaced meanwhile
            r => r?,
        };
        drop(room);
        // (a checksum of the parts says nothing of a file in one part)
        let sums = old.sums.iter().filter(|s| !s.1.contains('-')).cloned().collect();
        let new = Card { bucket: bucket.into(), key: key.into(), etag: hex(&md5), at: now_ms(), version: String::new(), order: 0, sums, part_sums: vec![], pieces, far: None, lock: Lock::default(), ..old.clone() };
        let put = if over { self.put(&new).map(|_| true) } else { self.put_new(&new) };
        if !matches!(put, Ok(true)) {
            self.let_go_unless_unclear(&new);
        }
        Ok(ControlFlow::Break(if put? { Copied::Done(old) } else { Copied::Stays }))
    }
}
