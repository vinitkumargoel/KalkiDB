//! Brings stored files to an archive.
//!
//! What makes it right: a card is written only after its blobs are on disk (doors/files). So first the end of the changes is read that
//! are to be saved, then the volumes are looked at and sent, and then those changes. Whatever their cards name was in the volumes.
//!
//! When much is to be sent, as the first time, the changes don't wait for that: then the archive says that it lacks content of files, and
//! from which change on (writer.rs), before it gets the first such change. A restore to a later moment names the files it can't have yet
//! and goes on. Once a look at the volumes has found nothing more to send, all is there up to the end of the changes read before it.
//!
//! A volume that is new since this member saves is sent as it is. Of others the archive may have something, in volumes of another member
//! (index.rs): those are gone through record by record. What is there is only noted, and the rest is put into volumes made for that.
//!
//! The server may delete a volume while it is on its way here. It does so only when nothing in it lives: what lived has been written to
//! another volume and is found there from then on. So when one is gone, all volumes are looked at once more, until a look finds each of
//! its volumes there. A blob that a card names and that is in none of these had been let go before that look, and that happens only after
//! its card was replaced or deleted. That change is in the log too, so the newest state lacks nothing. A moment between the two, which is
//! shorter than what the backup was behind, may have a card without its content. That
//! happens only on a full disk: else such a volume stays until it is here (`Blobs::hold`, which changes.rs calls).
//!
//! A secondary may know a card before it has the blob. Then the content is sent as soon as it is here.
//!
//! What of which volume is saved stands in a file beside the data, as a volume may have another name in the archive. That is needed when
//! an older state of the data directory has come back: its newest volume then goes on differently from the one that is saved.
use super::index::{self, Index};
use super::*;
use crate::backups::full::Due;
use crate::backups::keeper::Keeper;
use crate::base::clock::now_ms;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::replication::files::lacks;
use crate::storage::blobs::{FRONT, Info, MOST, Piece, front, renamed};
use crate::storage::store::{sealed, write_doc};
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The most bytes in one object. After a crash at most so many are sent again.
const RANGE: u64 = if cfg!(feature = "tiny-segments") { 1 << 20 } else { 32 << 20 };
/// The file that says what is saved.
const KNOWN: &str = "saved-volumes";
/// So often it is written while much is sent. What it doesn't know yet after a crash is compared with what is in the archive.
const NOTE: Duration = Duration::from_secs(5);

/// How often all volumes are looked at again because one has been deleted meanwhile.
const LOOKS: usize = 20;

/// Bytes of picked records in one object, about.
const LOT: usize = if cfg!(feature = "tiny-segments") { 1 << 20 } else { 8 << 20 };
/// So long one object should take at most: meanwhile no changes are saved.
const TURN: u64 = if cfg!(feature = "tiny-segments") { 1 } else { 3 };
/// A blob that was begun so many seconds before the last moment that is whole in the archive, and that nobody needs any more, need not
/// be sent: what the archive needs of that time it has.
const OLD: u64 = 86_400;
/// When to see first whether the volumes that this member relies on are still there. Later less and less often.
const SEE: (Duration, Duration) = (Duration::from_secs(if cfg!(feature = "tiny-segments") { 5 } else { 60 }), Duration::from_secs(3600));

/// How much of a volume is saved as it is, and under which id.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Sent {
    name: u64,
    end: u64,
}
/// What the archive has of a volume that is here.
#[derive(Default)]
struct Own {
    sent: Option<Sent>,
    /// It is gone through record by record, and that is done up to here.
    picked: Option<u64>,
    /// The volumes of the archive that have what was picked.
    uses: BTreeSet<u64>,
    /// The lists of blobs that go with `sent`, where the next one begins, and up to where that has been tried.
    lists: Vec<Range>,
    listed: u64,
    tried: u64,
}
impl Own {
    fn done(&self) -> u64 {
        self.picked.or(self.sent.map(|s| s.end)).unwrap_or(0)
    }
}
/// A volume of the archive that is being made of picked records.
struct Pack {
    name: u64,
    /// It may have compressed pieces.
    packed: bool,
    end: u64,
    lists: Vec<Range>,
}
/// How far sending a volume has got.
#[derive(PartialEq)]
enum Step {
    Done,
    /// It is not there any more.
    Gone,
    /// The time is over.
    Later,
}
pub(in crate::backups) struct Sender {
    archive: Arc<Archive>,
    line: String,
    /// The last change that is saved.
    at: Stamp,
    file: PathBuf,
    /// What this data directory calls itself.
    by: String,
    /// By the ids that they have here.
    volumes: BTreeMap<u64, Own>,
    pack: Option<Pack>,
    /// How many bytes the volumes that `uses` names must have.
    ends: BTreeMap<u64, u64>,
    /// What the archive had when this one looked. None: nothing that comes now can be there.
    index: Option<Index>,
    /// Blobs begun before this second that nobody needs are left out.
    old: u64,
    /// The highest id of a volume in the archive.
    top: u64,
    /// The stretch that this member writes, and the volumes that it names.
    stretch: Option<(Stretch, BTreeSet<u64>)>,
    /// How many full backups there were when it began. None: it is from before the start.
    fulls: Option<u64>,
    /// The number of the next one.
    next: u64,
    noted: Instant,
    /// When to see whether all is still there, and how long to wait after that.
    see: (Instant, Duration),
    /// Bytes that were sent in a second.
    speed: u64,
}
impl Sender {
    /// Looks at what is saved. `done`: up to where the changes are. `whole`: up to where the archive has the content of all files, if that
    /// is not as far.
    pub(in crate::backups) fn open(k: &Keeper, srv: &Server, archive: &Arc<Archive>, line: &str, done: Stamp, whole: Option<Stamp>) -> io::Result<Sender> {
        // from here on nothing goes that this one may be about to name
        k.reuse(true);
        let file = srv.db.dir.join(KNOWN);
        let (by, known) = read_known(&file, &archive.id)?;
        let there: BTreeMap<u64, Saved> = all(archive)?.into_iter().map(|(id, ranges)| (id, Saved { ranges })).collect();
        let mut lists = index::lists(archive)?;
        let mut stretches = Stretch::all(archive, line)?;
        let next = stretches.last().map_or(1, |s| s.n + 1);
        let stretch = match stretches.pop() {
            Some(s) => Some((s.get(archive)?, s)).filter(|((who, _), _)| *who == by).map(|((_, ids), s)| (s, ids)),
            None => None,
        };
        let mut s = Sender {
            archive: archive.clone(),
            line: line.into(),
            at: done,
            file,
            by,
            volumes: BTreeMap::new(),
            pack: None,
            ends: there.iter().map(|(id, s)| (*id, s.end())).collect(),
            index: None,
            old: whole.map_or(0, |w| (w.ts >> 32).saturating_sub(OLD)),
            top: there.keys().next_back().copied().unwrap_or(0),
            stretch,
            fulls: None,
            next,
            noted: Instant::now(),
            see: (Instant::now() + SEE.0, SEE.0),
            speed: 0,
        };
        k.saved(|v| v.retain(|id, bytes| s.ends.get(id).is_some_and(|end| end >= bytes)));
        let mut more = lacks(srv);
        for v in srv.db.blobs.volumes()? {
            let sent = s.look(&v, known.get(&v.id), &there, &lists)?;
            let lists = sent.and_then(|x| lists.get(&x.name).cloned()).unwrap_or_default();
            let end = sent.map_or(0, |x| x.end);
            more |= end < v.bytes;
            s.top = s.top.max(sent.map_or(0, |x| x.name));
            let listed = lists.iter().map(|r| r.to).filter(|to| *to <= end).max().unwrap_or(0);
            s.volumes.insert(v.id, Own { sent, lists, listed, ..Own::default() });
        }
        // (a full backup must not take a part of them for all)
        s.tell(k, None);
        if more {
            lists.retain(|id, _| there.contains_key(id));
            s.index = Some(Index::load(archive, &there, &lists)?);
        } else {
            k.reuse(false);
        }
        Ok(s)
    }
    /// What the archive has of a volume as it is. None: nothing that can be gone on with.
    fn look(&self, v: &Info, known: Option<&Sent>, there: &BTreeMap<u64, Saved>, lists: &BTreeMap<u64, Vec<Range>>) -> io::Result<Option<Sent>> {
        let name = known.map_or(v.id, |s| s.name);
        let Some(saved) = there.get(&name) else { return Ok(known.filter(|s| s.end == 0).copied()) };
        // (one that this directory has not sent is gone through by its lists, if it has some)
        if known.is_none() && lists.contains_key(&name) {
            return Ok(None);
        }
        let found = Sent { name, end: saved.end() };
        // One that this directory has not sent (it was restored, or its notes are lost) is only used as it is: whoever has sent it may add
        // to it.
        let fits = saved.whole() && if known.is_some() { found.end <= v.bytes } else { found.end == v.bytes && v.full };
        if !fits {
            return Ok(None);
        }
        // A crash before it was noted, or another past than ours? Blobs have ids of their own, so then the last bytes differ.
        let same = known == Some(&found) || self.is_same(v, name, saved.ranges.last().unwrap())?;
        Ok(same.then_some(found))
    }
    fn is_same(&self, v: &Info, name: u64, r: &Range) -> io::Result<bool> {
        let Some(mut ours) = part(v, name, r.from, r.to)? else { return Ok(false) };
        let mut theirs = self.archive.vault.get(&r.name)?;
        let (mut a, mut b) = (vec![], vec![]);
        loop {
            (a.clear(), b.clear());
            ours.by_ref().take(1 << 20).read_to_end(&mut a)?;
            match theirs.by_ref().take(1 << 20).read_to_end(&mut b) {
                // told of by verify. It is sent again
                Err(e) if e.kind() == ErrorKind::InvalidData => return Ok(false),
                r => r?,
            };
            if a != b || a.is_empty() {
                return Ok(a == b);
            }
        }
    }
    /// Sends what is new in the volumes, until it is time to stop. True: all blobs that were whole when it was called are in the archive,
    /// but for those that nobody needs any more. `done`: up to where the changes are.
    pub(in crate::backups) fn send(&mut self, k: &Keeper, srv: &Server, done: Stamp, until: Option<Instant>) -> io::Result<bool> {
        self.at = done;
        self.see()?;
        // (looked at before the volumes: what comes after that may be missing in them)
        let lacked = lacks(srv);
        let mut looks = 0;
        let there = loop {
            let there = srv.db.blobs.volumes()?;
            let mut gone = false;
            for v in &there {
                match self.send_one(k, srv, v, until)? {
                    Step::Done => {}
                    Step::Later => {
                        self.note(false)?;
                        self.tell(k, None);
                        k.note(|s| s.left = there.iter().map(|v| v.bytes.saturating_sub(self.volumes.get(&v.id).map_or(0, Own::done))).sum());
                        return Ok(false);
                    }
                    // the server deletes the file and forgets the volume, one after the other. This is neither
                    Step::Gone if looks >= LOOKS => return Err(wrong(format!("{} is not there any more, though the server needs it", v.path.display()))),
                    Step::Gone => gone = true,
                }
            }
            if !gone {
                break there;
            }
            looks += 1;
            k.nap(Duration::from_millis(100));
        };
        self.volumes.retain(|id, _| there.iter().any(|v| v.id == *id));
        if !lacked && !lacks(srv) && self.index.take().is_some() {
            self.tell(k, None);
            k.reuse(false);
            self.old = 0;
        }
        self.note(false)?;
        // A full backup in the making may have cards from when a volume was still there.
        if k.status().making == 0 {
            k.saved(|all| *all = self.named(None));
        }
        self.tell(k, None);
        k.note(|s| s.left = 0);
        Ok(true)
    }
    /// How many bytes of each volume need not stay for the archive, by the ids that they have here.
    pub(in crate::backups) fn sent(&self) -> HashMap<u64, u64> {
        self.volumes.iter().map(|(id, o)| (*id, o.done())).collect()
    }
    /// The volumes of the archive that have what is here. `now`: what is known of a volume that is on its way, which is not among the others.
    fn named(&self, now: Option<&Own>) -> BTreeMap<u64, u64> {
        let mut all = BTreeMap::new();
        for o in self.volumes.values().chain(now) {
            all.extend(o.sent.map(|s| (s.name, s.end)));
            all.extend(o.uses.iter().map(|u| (*u, self.ends.get(u).copied().unwrap_or(0))));
        }
        all
    }
    /// Has the next full backup name them.
    fn tell(&self, k: &Keeper, now: Option<&Own>) {
        k.saved(|all| all.extend(self.named(now)));
    }
    /// Sees now and then whether the volumes are still there that this one relies on. A member that didn't know yet that another one has
    /// taken over may have deleted some. After the error all is looked at anew, and what is missing is sent.
    fn see(&mut self) -> io::Result<()> {
        if Instant::now() < self.see.0 {
            return Ok(());
        }
        let there = ends(&self.archive)?;
        if let Some((id, _)) = self.named(None).iter().find(|(id, end)| there.get(id).copied().unwrap_or(0) < **end) {
            return Err(wrong(format!("a part of the stored files, volume {id:016x}, is not there any more and is sent again")));
        }
        self.see = (Instant::now() + self.see.1, (self.see.1 * 2).min(SEE.1));
        Ok(())
    }
    /// Writes down which volumes of the archive this member relies on, before it does. `fresh`: it is a new one, which has nothing yet.
    /// `now`: the volume that it is for.
    fn declare(&mut self, k: &Keeper, now: &Own, ids: &BTreeSet<u64>, fresh: bool) -> io::Result<()> {
        // A full backup that ends now names what `saved` has. One that has ended, or has looked there already, would take an older volume
        // for one that it doesn't need (`wanted`), unless a stretch names it that begins after it.
        if !fresh {
            self.tell(k, Some(now));
            self.tell(k, Some(&Own { uses: ids.clone(), ..Own::default() }));
        }
        let s = k.status();
        let goes_on = fresh || s.making == 0 && self.fulls == Some(s.fulls);
        let (stretch, mut has) = match self.stretch.take() {
            Some((s, has)) if goes_on => {
                if ids.is_subset(&has) {
                    self.stretch = Some((s, has));
                    return Ok(());
                }
                (s, has)
            }
            _ => {
                let new = Stretch { name: Stretch::name(&self.line, self.next, &self.at), n: self.next, began: self.at };
                (self.next, self.fulls) = (self.next + 1, Some(s.fulls));
                (new, self.named(Some(now)).into_keys().collect())
            }
        };
        has.extend(ids);
        // (whose stretch it is must be known after a crash)
        self.note(!self.file.exists())?;
        stretch.put(&self.archive, &self.by, &has)?;
        self.stretch = Some((stretch, has));
        Ok(())
    }
    /// An id for a volume of the archive: always the highest that there is, `wanted` relies on that. `own`, if that will do.
    fn new_name(&mut self, own: u64) -> u64 {
        if own <= self.top {
            self.top = ((now_ms() as u64) << 20 | rd32(&random_bytes::<4>()) as u64 >> 12).max(self.top + 1);
        } else {
            self.top = own;
        }
        self.top
    }
    fn send_one(&mut self, k: &Keeper, srv: &Server, v: &Info, until: Option<Instant>) -> io::Result<Step> {
        let mut o = self.volumes.remove(&v.id).unwrap_or_default();
        let r = self.bring(k, srv, v, &mut o, until);
        self.volumes.insert(v.id, o);
        r
    }
    fn bring(&mut self, k: &Keeper, srv: &Server, v: &Info, o: &mut Own, until: Option<Instant>) -> io::Result<Step> {
        if o.picked.is_none() && o.sent.map_or(0, |s| s.end) < v.bytes && self.index.is_some() {
            let Some(all) = rest(srv, v, o) else { return Ok(Step::Gone) };
            let index = self.index.as_ref().unwrap();
            // (a member that lacks much gets it from others, and the archive may have it from them too)
            if let Some(first) = all.first()
                && (lacks(srv) || all.iter().any(|p| index.find(p).is_some()))
            {
                o.picked = Some(first.at);
            }
        }
        if o.picked.is_some() { self.pick(k, srv, v, o, until) } else { self.copy(k, srv, v, o, until) }
    }
    /// Sends a volume as it is.
    fn copy(&mut self, k: &Keeper, srv: &Server, v: &Info, o: &mut Own, until: Option<Instant>) -> io::Result<Step> {
        let Sent { name, mut end } = match o.sent {
            Some(s) => s,
            None => {
                let name = self.new_name(v.id);
                self.declare(k, o, &BTreeSet::from([name]), true)?;
                // (or what comes now would be another member's after a crash)
                self.write_note(Some((v.id, 0, name)), true)?;
                Sent { name, end: 0 }
            }
        };
        o.sent = Some(Sent { name, end });
        // (an archive of an older version has no lists)
        if end > o.listed && end > o.tried && is_over(until) {
            return Ok(Step::Later);
        }
        self.write_list(srv, v, o)?;
        while end < v.bytes {
            if is_over(until) {
                return Ok(Step::Later);
            }
            let most = if self.speed == 0 { RANGE } else { (self.speed * TURN).clamp(RANGE.min(1 << 20), RANGE) };
            let to = v.bytes.min(end + most);
            let Some(from) = part(v, name, end, to)? else { return Ok(Step::Gone) };
            self.put(k, name, (end, to), from)?;
            end = to;
            o.sent = Some(Sent { name, end });
            self.write_list(srv, v, o)?;
            if self.noted.elapsed() > NOTE {
                // (this one is not among the others just now)
                self.write_note(Some((v.id, end, name)), true)?;
            }
        }
        if v.full && o.lists.len() > 1 {
            index::join(&self.archive, name, &mut o.lists)?;
        }
        Ok(Step::Done)
    }
    /// Lists the blobs that the archive has now of a volume that is sent as it is.
    fn write_list(&mut self, srv: &Server, v: &Info, o: &mut Own) -> io::Result<()> {
        let Some(Sent { name, end }) = o.sent.filter(|s| s.end > o.tried && s.end > o.listed) else { return Ok(()) };
        // (if it is gone, others will send again what no list tells of)
        // What is damaged here is not listed, so that another member sends it. To look for that would take long where nothing was listed yet
        let whole = end - o.listed <= 2 * RANGE;
        let Some(mut all) = srv.db.blobs.pieces(v.id, o.listed, end, whole) else { return Ok(()) };
        if !whole {
            let hurt: HashSet<_> = srv.db.blobs.hurt().into_iter().map(|h| h.id).collect();
            all.retain(|p| !hurt.contains(&p.id));
        }
        o.tried = end;
        if let Some(l) = index::save(&self.archive, name, &all)? {
            o.listed = l.to;
            o.lists.push(l);
        }
        if let Some(x) = &mut self.index {
            x.add(name, &all);
            self.ends.insert(name, end);
        }
        if o.lists.len() >= index::MANY { index::join(&self.archive, name, &mut o.lists) } else { Ok(()) }
    }
    /// Sends of a volume what the archive doesn't have.
    fn pick(&mut self, k: &Keeper, srv: &Server, v: &Info, o: &mut Own, until: Option<Instant>) -> io::Result<Step> {
        let from = o.picked.unwrap();
        if from >= v.bytes {
            return Ok(Step::Done);
        }
        if is_over(until) {
            return Ok(Step::Later);
        }
        let Some(all) = srv.db.blobs.pieces(v.id, from, v.bytes, false) else { return Ok(Step::Gone) };
        let has: Vec<Option<u64>> = all.iter().map(|p| self.index.as_ref().and_then(|x| x.find(p))).collect();
        let found: BTreeSet<u64> = has.iter().flatten().filter(|u| !o.uses.contains(u)).copied().collect();
        if !found.is_empty() {
            self.declare(k, o, &found, false)?;
            o.uses.extend(found);
        }
        let (blobs, old) = (&srv.db.blobs, self.old);
        // (this volume is there, so what it may have is known)
        let packed = blobs.may_be_packed();
        let mut new = all.iter().zip(&has).filter(|(p, has)| has.is_none() && ((p.second() as u64) >= old || blobs.lives(&p.id))).map(|x| x.0).peekable();
        while new.peek().is_some() {
            if is_over(until) {
                return Ok(Step::Later);
            }
            let (name, start) = self.room(k, o, packed)?;
            o.uses.insert(name);
            let (mut b, mut sent) = (if start == 0 { front(name, packed).to_vec() } else { vec![] }, vec![]);
            let mut upto = from;
            while b.len() < LOT
                && let Some(p) = new.next()
            {
                let at = start + b.len() as u64;
                // (a damaged one is no use to anybody)
                sent.extend(blobs.copy_piece(v.id, p, name, at, &mut b)?);
                upto = p.end();
            }
            if !sent.is_empty() {
                let end = start + b.len() as u64;
                self.put(k, name, (start, end), Box::new(io::Cursor::new(b)))?;
                let list = index::save(&self.archive, name, &sent)?;
                self.ends.insert(name, end);
                if let Some(x) = &mut self.index {
                    x.add(name, &sent);
                }
                let p = self.pack.as_mut().unwrap();
                p.end = end;
                p.lists.extend(list);
                if p.lists.len() >= index::MANY {
                    index::join(&self.archive, name, &mut p.lists)?;
                }
            }
            o.picked = Some(upto);
        }
        o.picked = Some(v.bytes);
        Ok(Step::Done)
    }
    /// The volume that takes picked records, and where they go.
    fn room(&mut self, k: &Keeper, now: &Own, packed: bool) -> io::Result<(u64, u64)> {
        if let Some(mut p) = self.pack.take_if(|p| p.end + LOT as u64 > MOST || packed && !p.packed)
            && p.lists.len() > 1
        {
            index::join(&self.archive, p.name, &mut p.lists)?;
        }
        if self.pack.is_none() {
            let name = self.new_name(0);
            self.declare(k, now, &BTreeSet::from([name]), true)?;
            self.pack = Some(Pack { name, packed, end: 0, lists: vec![] });
        }
        Ok(self.pack.as_ref().map(|p| (p.name, p.end)).unwrap())
    }
    /// Puts bytes of a volume into the archive.
    fn put(&mut self, k: &Keeper, name: u64, (from, to): (u64, u64), bytes: Box<dyn Read>) -> io::Result<()> {
        let since = Instant::now();
        self.archive.vault.put(&Range::name(ALL, name, from, to), &mut Watched { from: bytes, left: to - from, keeper: k, short: ErrorKind::Other })?;
        k.note(|s| (s.sent, s.files) = (s.sent + to - from, s.files + to - from));
        // (small ones say nothing of it)
        if to - from >= RANGE.min(1 << 20) {
            self.speed = ((to - from) as f64 / since.elapsed().as_secs_f64().max(0.001)) as u64;
        }
        Ok(())
    }
    /// Writes down what is saved, if that is new.
    fn note(&mut self, always: bool) -> io::Result<()> {
        self.write_note(None, always)
    }
    /// The same. `now`: a volume that is on its way, how much of it is there, and its id there.
    fn write_note(&mut self, now: Option<(u64, u64, u64)>, always: bool) -> io::Result<()> {
        let others = self.volumes.iter().filter_map(|(id, o)| o.sent.map(|s| (*id, s)));
        let all: Vec<(u64, Sent)> = others.chain(now.map(|(id, end, name)| (id, Sent { name, end }))).collect();
        let d = doc(|o| {
            o.str("archive", &self.archive.id);
            o.str("by", &self.by);
            let one = |(id, s): &(u64, Sent)| {
                V::own(
                    DOC,
                    doc(|o| {
                        o.i64("id", *id as i64);
                        o.i64("as", s.name as i64);
                        o.i64("end", s.end as i64);
                    }),
                )
            };
            o.raw(ARRAY, b"volumes", &V::array(all.iter().map(one)).b);
        });
        self.noted = Instant::now();
        let has = std::fs::read(&self.file).ok();
        if self.volumes.is_empty() && self.stretch.is_none() && now.is_none() && !always && has.is_none() || !always && has.as_deref().and_then(sealed) == Some(&d[..]) {
            return Ok(());
        }
        write_doc(&self.file, &d)
    }
}
fn is_over(until: Option<Instant>) -> bool {
    until.is_some_and(|t| Instant::now() >= t)
}
/// The records of a volume that are not whole in what is sent of it.
fn rest(srv: &Server, v: &Info, o: &Own) -> Option<Vec<Piece>> {
    let end = o.sent.map_or(0, |s| s.end);
    let mut all = srv.db.blobs.pieces(v.id, o.listed, v.bytes, false)?;
    all.retain(|p| p.end() > end);
    Some(all)
}
/// What the data directory of this server calls itself in an archive, once it has sent something there.
pub(in crate::backups) fn who(srv: &Server, a: &Archive) -> io::Result<String> {
    Ok(read_known(&srv.db.dir.join(KNOWN), &a.id)?.0)
}
/// What this directory calls itself in this archive, and what it has saved there.
fn read_known(file: &std::path::Path, archive: &str) -> io::Result<(String, BTreeMap<u64, Sent>)> {
    let b = match std::fs::read(file) {
        Err(e) if e.kind() == ErrorKind::NotFound => vec![],
        r => r?,
    };
    let known = sealed(&b).filter(|d| opt_str(d, "archive") == Some(archive));
    let Some(d) = known else { return Ok((crate::base::hash::hex(&new_oid()), BTreeMap::new())) };
    let one = |e: El| (opt_int(e.v, "id", 0) as u64, Sent { name: opt_int(e.v, "as", 0) as u64, end: opt_int(e.v, "end", 0) as u64 });
    Ok((opt_str(d, "by").unwrap_or("").into(), get(d, b"volumes").iter().flat_map(|l| l.items()).map(one).collect()))
}
/// Sees whether the archive still has what was sent to it, as far as that is `due`, and sends again what is damaged and still here.
pub(in crate::backups) fn mend(k: &Keeper, srv: &Server, a: &Archive, due: &Due) -> io::Result<()> {
    let known = read_known(&srv.db.dir.join(KNOWN), &a.id)?.1;
    let here = srv.db.blobs.volumes()?;
    for (name, ranges) in all(a)? {
        for r in ranges.iter().filter(|r| due.is(&r.name)) {
            let left = r.to - r.from;
            let read = a.vault.get(&r.name).and_then(|from| io::copy(&mut Watched { from: Box::new(from), left, keeper: k, short: ErrorKind::InvalidData }, &mut io::sink()));
            let why = match read {
                Ok(n) if n == left => continue,
                Ok(_) => "it is longer than its name says".into(),
                // (another member may have deleted it, as nothing needs it any more)
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) if e.kind() == ErrorKind::InvalidData => e.to_string(),
                Err(e) => return Err(e),
            };
            let own = known.iter().find(|(_, s)| s.name == name && s.end >= r.to).and_then(|(id, _)| here.iter().find(|v| v.id == *id));
            let from = own.map(|v| part(v, name, r.from, r.to)).transpose()?.flatten();
            let Some(from) = from else {
                say('E', "BACKUP", &format!("{} of the stored files in {} is damaged, and this server can't send it again: {why}. kalkidb backup verify tells of it too", r.name, k.plan.to));
                continue;
            };
            say('W', "BACKUP", &format!("{} of the stored files in {} was damaged, and is sent again: {why}", r.name, k.plan.to));
            a.vault.put(&r.name, &mut Watched { from, left, keeper: k, short: ErrorKind::Other })?;
        }
    }
    Ok(())
}
/// The bytes from..to of a volume, as the archive has them under this name. None: it is not there any more. (Once it is open it can be
/// read to its end, even if it is deleted.)
fn part(v: &Info, name: u64, from: u64, to: u64) -> io::Result<Option<Box<dyn Read>>> {
    let Some(mut f) = v.open()? else { return Ok(None) };
    if from > 0 || name == v.id {
        return Ok(Some(Box::new(f.from(from).take(to - from))));
    }
    let mut front = [0; FRONT];
    f.read_exact(&mut front)?;
    Ok(Some(Box::new(io::Cursor::new(renamed(&front, name)).chain(f).take(to))))
}
/// What is being sent. It ends with an error if the server can't wait any longer, or if there is less than there should be.
struct Watched<'a> {
    from: Box<dyn Read>,
    left: u64,
    keeper: &'a Keeper,
    /// What kind of an error it is if there is less.
    short: ErrorKind,
}
impl Read for Watched<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.keeper.is_late() {
            return Err(wrong("the server stops"));
        }
        let n = self.from.read(b)?;
        self.left = self.left.saturating_sub(n as u64);
        if n == 0 && self.left > 0 && !b.is_empty() {
            return Err(io::Error::new(self.short, "a volume of stored files is shorter than it was"));
        }
        Ok(n)
    }
}
