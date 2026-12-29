//! Full backups for an archive.
use crate::backups::archive::{Archive, Full, Piece, object_of, wrong};
use crate::backups::files::part_of_it;
use crate::backups::keeper::Keeper;
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::replication::member::{get_stamp, put_stamp};
use crate::replication::records::{self, Place};
use crate::types::bson::*;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::{Duration, Instant};

/// A file that no backup names is deleted once it is so old: a backup in the making may be about to name it.
pub(super) const LOOSE: i64 = 24 * 3600 * 1000;
/// Where a full backup is made ready, in the data directory. The files are linked, so it takes little room.
pub(super) const STAGE: &str = "backup.sending";
pub(super) const DAY: i64 = 86_400_000;
impl Keeper {
    /// Makes full backups when their time has come.
    pub(super) fn fulls(&self, srv: &Server) {
        let (mut told, mut wait) = (None, Duration::from_secs(1));
        while !self.over.load(Acquire) {
            let at = self.at.lock().unwrap().clone();
            let age = now_ms() - self.last_full.load(Acquire);
            // (one from the future is from a clock that was wrong)
            let due = self.ask.load(Acquire) || age < 0 || age as f64 >= self.plan.full * 3_600_000.0;
            let Some((archive, line, _)) = at.filter(|_| due) else {
                self.nap(Duration::from_millis(500));
                continue;
            };
            let asked = self.ask.swap(false, AcqRel);
            self.status.lock().unwrap().making = now_ms();
            let r = self.full(srv, &archive, &line);
            let _ = std::fs::remove_dir_all(srv.db.dir.join(STAGE));
            self.status.lock().unwrap().making = 0;
            match r {
                Ok(true) => (told, wait) = (None, Duration::from_secs(1)),
                Ok(false) => {}
                Err(e) => {
                    if asked {
                        self.ask.store(true, Release);
                    }
                    if self.over.load(Acquire) {
                        return;
                    }
                    let m = format!("no full backup could be made: {}", e.msg);
                    self.status.lock().unwrap().no_full = Some(m.clone());
                    self.failed(&m, &mut told);
                    self.nap(wait);
                    wait = (wait * 2).min(Duration::from_secs(300));
                }
            }
        }
    }
    /// False: the server stops, or another member has taken over.
    pub(super) fn full(&self, srv: &Server, a: &Archive, line: &str) -> Res<bool> {
        let (stage, wall, start) = (srv.db.dir.join(STAGE), now_ms(), Instant::now());
        for d in [&stage, &srv.db.dir.join(format!("{STAGE}.partial"))] {
            // left over from a server that was killed
            match std::fs::remove_dir_all(d) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        let begin = srv.db.log.last();
        srv.db.backup(&stage)?;
        // the backup ends somewhere before this
        let end = srv.db.log.last();
        let before = a.fulls(line)?.last().map(|f| a.pieces(&f.name)).transpose()?.unwrap_or_default();
        let before: HashMap<(String, u64), Piece> = before.into_iter().map(|p| ((p.file.clone(), p.look), p)).collect();
        let there: HashSet<String> = a.vault.place.list("files/")?.into_iter().map(|i| i.name).collect();
        let mut files: Vec<PathBuf> = std::fs::read_dir(&stage)?.flatten().map(|f| f.path()).filter(|p| part_of_it(p)).collect();
        files.sort();
        let (mut pieces, mut bytes, mut sent) = (vec![], 0, 0);
        for f in files {
            if self.over.load(Acquire) {
                return Ok(false);
            }
            let file = f.file_name().unwrap().to_string_lossy().into_owned();
            let (look, size) = look(&f)?;
            let name = match before.get(&(file.clone(), look)) {
                Some(p) if there.contains(&object_of(&p.name)) => p.name.clone(),
                _ => {
                    let name = a.vault.name_of(&mut File::open(&f)?)?;
                    if !there.contains(&object_of(&name)) {
                        a.vault.put(&object_of(&name), &mut Watched { file: File::open(&f)?, over: &self.over })?;
                        sent += size;
                        self.status.lock().unwrap().sent += size;
                    }
                    name
                }
            };
            bytes += size;
            pieces.push(Piece { file, name, bytes: size, look });
            // the space is free as soon as the server is done with it too
            std::fs::remove_file(&f)?;
        }
        if srv.repl.is_some() {
            // it holds what was newest here, which a failover may undo until a majority has it
            loop {
                let at = self.at.lock().unwrap().clone();
                match at {
                    Some((_, l, done)) if l == line && done.ts >= end.ts => break,
                    Some((_, l, _)) if l != line => return Ok(false),
                    _ if self.over.load(Acquire) => return Ok(false),
                    _ => self.nap(Duration::from_millis(200)),
                }
            }
            if end.ts > 0 && matches!(records::place(&srv.db.log, &end), Place::Differs) {
                self.ask.store(true, Release);
                return Ok(false);
            }
        }
        let d = doc(|o| {
            put_stamp(o, "begin", &begin);
            put_stamp(o, "end", &end);
            o.date("made", wall);
            o.str("host", &srv.host());
            o.str("version", env!("CARGO_PKG_VERSION"));
            o.i64("bytes", bytes as i64);
            let l = o.begin_el(ARRAY, b"files");
            for (i, p) in pieces.iter().enumerate() {
                let x = o.begin_el(DOC, i.to_string().as_bytes());
                o.str("file", &p.file);
                o.str("name", &p.name);
                o.i64("bytes", p.bytes as i64);
                o.i64("look", p.look as i64);
                o.end(x);
            }
            o.end(l);
        });
        a.vault.put_doc(&Full::name(line, wall, &end), &d)?;
        self.last_full.store(wall, Release);
        {
            let mut s = self.status.lock().unwrap();
            (s.full, s.fulls, s.no_full) = (wall, s.fulls + 1, None);
        }
        say('I', "BACKUP", &format!("full backup made in {}: {} MB, of which {} MB were new, in {:.1} s", self.plan.to, bytes >> 20, sent >> 20, start.elapsed().as_secs_f64()));
        if let Err(e) = self.trim(a, line) {
            say('W', "BACKUP", &format!("what is too old in {} could not all be deleted: {}", self.plan.to, e.msg));
        }
        Ok(true)
    }
    /// Deletes what is not needed to bring back any moment of the last days. Other lines are left alone: they are what is left of
    /// something that went wrong, and someone may want it.
    pub(super) fn trim(&self, a: &Archive, line: &str) -> Res<()> {
        let old = now_ms() - (self.plan.keep * DAY as f64) as i64;
        let fulls = a.fulls(line)?;
        let Some(first) = fulls.iter().rposition(|f| f.wall <= old) else { return Ok(()) };
        // After a leap of the clock all others seem old. It is no leap if the next one is as old as it should be.
        if let [.., a, b] = &fulls[..]
            && first + 1 == fulls.len()
            && b.wall - a.wall > (self.plan.full * 7_200_000.0) as i64 + DAY
        {
            say('W', "BACKUP", "nothing old is deleted this time: the last full backup is older than it should be, or the clock is wrong");
            return Ok(());
        }
        for f in &fulls[..first] {
            a.vault.place.delete(&f.name)?;
        }
        // changes in the oldest one that stays may begin before its end
        let begin = get_stamp(&a.vault.get_doc(&fulls[first].name)?, "begin");
        for p in a.parts(line)?.iter().filter(|p| p.to.ts < begin.ts) {
            a.vault.place.delete(&p.name)?;
        }
        let mut used = HashSet::new();
        for l in a.vault.place.groups("lines/")? {
            for f in a.fulls(&l)? {
                used.extend(a.pieces(&f.name)?.into_iter().map(|p| object_of(&p.name)));
            }
        }
        for i in a.vault.place.list("files/")? {
            if !used.contains(&i.name) && now_ms() - i.at > LOOSE {
                a.vault.place.delete(&i.name)?;
            }
        }
        Ok(())
    }
}
/// A file that is no longer read when the server stops: it may take minutes.
pub(super) struct Watched<'a> {
    file: File,
    over: &'a AtomicBool,
}
impl Read for Watched<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.over.load(Relaxed) { Err(wrong("the server stops")) } else { self.file.read(b) }
    }
}
/// Two files that look the same are the same: full data files are never written to again, only replaced. And their size.
pub(super) fn look(p: &Path) -> io::Result<(u64, u64)> {
    let mut f = File::open(p)?;
    let m = f.metadata()?;
    let mut b = vec![];
    f.by_ref().take(64).read_to_end(&mut b)?;
    let [disk, id, sec, nsec] = crate::base::sys::identity(&f)?;
    for n in [disk, id, m.len(), sec, nsec] {
        b.extend_from_slice(&n.to_le_bytes());
    }
    Ok((hash_bytes(11, &b), m.len()))
}
