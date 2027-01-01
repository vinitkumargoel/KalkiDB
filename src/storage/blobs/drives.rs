//! Volumes on several drives (storage/spread): which of the two kinds a volume should be, and what is to be done for them now and then.
use super::volume::Volume;
use super::{Blobs, Known};
use crate::base::sys;
use crate::storage::spread::{Drives, Shown, Spread};
use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

impl Blobs {
    pub(super) fn drives(&self) -> Option<Arc<Drives>> {
        self.drives.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
    /// Where new files go: how much fits there in all, and how much is free. An error: too many drives are missing.
    pub fn disk(&self) -> io::Result<Option<(u64, u64)>> {
        match self.drives().filter(|d| d.is_on()) {
            None => Ok(sys::disk(self.dir.parent().unwrap()).map(|(all, _, free)| (all, free))),
            Some(d) => d.room().map(Some).ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "too many drives with stored files are missing, so nothing can be stored")),
        }
    }
    /// Spreads files over these drives from now on, of which `spare` may fail (None: as many as usual), and brings those there that are
    /// elsewhere. No drives: the other way round.
    pub fn spread_over(&self, places: &[String], spare: Option<usize>) -> io::Result<()> {
        let now = Drives::arrange(self.drives(), &self.dir, self.places.clone(), places, spare)?;
        *self.drives.write().unwrap_or_else(|e| e.into_inner()) = now;
        self.tend_drives().map(|_| ())
    }
    #[cfg(test)]
    pub(in crate::storage) fn told(&self) -> String {
        let mine: Vec<String> = self.known(|k| k.volumes.values().map(|v| format!("{:x}{}{}", v.id, if v.unsure.load(Acquire) { " unsure" } else { "" }, if v.doubt { " doubt" } else { "" })).collect());
        let state = self.known(|k| format!("tail {:x?} {:x?} stuck {:x?}", k.tail(), k.needs.tail, k.needs.stuck));
        format!("{}\nvolumes {}\n{state}", self.drives().map_or(String::new(), |d| d.told()), mine.join(", "))
    }
    /// None: files are not spread.
    pub fn shown_drives(&self) -> Option<Shown> {
        let mut s = self.drives()?.shown();
        if s.on {
            s.moving += self.known(|k| k.volumes.values().filter(|v| v.file.spread().is_none()).count()) as u64;
        }
        Some(s)
    }
    /// An error if the content of some files can't be read now, or nobody can say whether it can, as too many drives are missing: what is made
    /// of all files then, such as a backup, would lack them.
    pub fn all_in_reach(&self) -> io::Result<()> {
        match self.drives().filter(|d| !d.can_read_all()) {
            None => Ok(()),
            Some(_) => Err(io::Error::new(io::ErrorKind::NotConnected, "too many drives with stored files are missing, so the content of some files can't be read now. db.adminCommand({manageFileDrives: \"list\"}) shows which")),
        }
    }
    /// Puts an empty place where this drive was, and makes there what it had.
    pub fn replace_drive(&self, id: u64, place: &str) -> io::Result<()> {
        self.drives().ok_or_else(none)?.replace(id, place)
    }
    /// Uses the drives as they are, though another copy of this directory has used them since.
    pub fn trust_drives(&self) -> io::Result<()> {
        self.drives().ok_or_else(none)?.trust()
    }
    /// The server ends: what is done in the background may stop in the middle.
    pub fn stop_drives(&self) {
        self.drives().iter().for_each(|d| d.stop());
    }
    /// Is this volume where a new one would be?
    pub(super) fn is_its_place(&self, v: &Volume) -> bool {
        let on = self.drives().is_some_and(|d| d.is_on());
        v.file.spread().map_or(!on, |s| on && s.is_in_place())
    }
    /// Once a second: looks whether all drives are there, takes in what has come back, and makes parts anew that are missing. True: another call may find more to
    /// do. Called by the thread that calls tidy().
    pub fn tend_drives(&self) -> io::Result<bool> {
        let Some(d) = self.drives() else { return Ok(false) };
        self.welcome(d.tend()?)?;
        self.welcome(self.known(|k| k.unread(if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(60) })))?;
        // what could not be read a while ago may be there now
        self.known(|k| k.try_again(if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(600) }));
        self.known(|k| k.tend_twins());
        // a volume that has missed something ends, so that it can be healed, and the next one is on all drives. So does one from before there were drives
        let ends = |v: &Arc<Volume>| v.file.spread().map_or(d.is_on(), |s| s.wants_end());
        if self.known(|k| k.last().is_some_and(&ends)) {
            let mut t = self.tail.lock().unwrap();
            self.look(&mut t)?;
            if t.vol.as_ref().is_some_and(ends) {
                self.close(&mut t)?;
            }
        }
        let more = d.heal(self.known(|k| k.tail()))?;
        if d.is_over() {
            d.forget()?;
            *self.drives.write().unwrap_or_else(|e| e.into_inner()) = None;
        }
        Ok(more)
    }
    /// The oldest volume that lies elsewhere than a new one would, if all drives are there. What is in it is written once more then.
    pub(super) fn misplaced(&self) -> Option<Arc<Volume>> {
        let d = self.drives()?;
        if d.is_on() && !d.all_good() {
            return None;
        }
        let room = self.room_to_clean();
        self.known(|k| {
            let all = k.movable();
            all.into_iter().filter(|(v, live)| *live <= room && (!self.is_its_place(v) || v.file.spread().is_some() && v.headless.load(Relaxed))).map(|x| x.0).min_by_key(|v| v.id)
        })
    }
}
fn none() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "stored files are not spread over drives here: start the server with --filesOn")
}
impl Known {
    /// Volumes that could not be emptied so long ago are looked at once more.
    fn try_again(&mut self, after: Duration) {
        if self.needs.stuck.is_empty() {
            self.needs.stuck_at = None;
        } else if self.needs.stuck_at.get_or_insert_with(Instant::now).elapsed() >= after {
            self.needs.stuck.clear();
            self.needs.stuck_at = None;
        }
    }
    /// Volumes that could not all be read when they were opened, as a drive went away in that moment, though it was known what is in them.
    fn unread(&mut self, after: Duration) -> Vec<Arc<Spread>> {
        if self.needs.doubted_at.is_some_and(|t| t.elapsed() < after) {
            return vec![];
        }
        let all: Vec<_> = self.volumes.values().filter(|v| v.doubt).filter_map(|v| v.file.spread()).filter(|s| !s.doubt() && !s.is_hurt()).cloned().collect();
        if !all.is_empty() {
            self.needs.doubted_at = Some(Instant::now());
        }
        all
    }
    fn last(&self) -> Option<&Arc<Volume>> {
        self.volumes.get(&self.tail()?)
    }
}
