//! The drives of one server together: which there are, how they are, and which volumes lie on them.
use super::conf::{CARD, Card, Conf, MOST, One, random};
use super::drive::{Drive, How, Wait};
use super::part::{Held, Spread, delete, name, part_of};
use super::place::{Places, Room};
use crate::base::report::say;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, Weak};
use std::time::{Duration, Instant};

/// A second copy of a drive's card.
const CARD2: &str = "kalkidb.drive.copy";
/// So often each drive is asked whether it is still there.
const PROBE: Duration = Duration::from_millis(if cfg!(test) {
    2
} else if cfg!(debug_assertions) {
    1000
} else {
    5000
});
/// How long a volume waits that could not be healed.
const AGAIN: Duration = Duration::from_millis(if cfg!(test) {
    5
} else if cfg!(debug_assertions) {
    2000
} else {
    60_000
});

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
/// How a drive was found.
struct Seen {
    how: How,
    why: String,
    /// It is new, and has its card now.
    begun: bool,
    /// It was taken once more, so all that was open there has to be opened anew.
    anew: bool,
}
pub struct Drives {
    /// The directory of the volumes in the data directory.
    dir: PathBuf,
    places: Arc<dyn Places>,
    conf: Mutex<Conf>,
    all: RwLock<Vec<Arc<Drive>>>,
    /// The volumes on them that are open.
    live: Mutex<HashMap<u64, Weak<Spread>>>,
    /// Volumes that were deleted since the start. What is still found of them goes.
    gone: Mutex<HashSet<u64>>,
    /// Those that are being begun, some of whose parts may be there already.
    begun: Mutex<HashSet<u64>>,
    /// Volumes of which too few parts are there, and how many were found. `true`: all drives were there then.
    away: Mutex<BTreeMap<u64, (usize, bool)>>,
    /// The drives are to be gone through again.
    look: AtomicBool,
    /// When that was done last.
    looked: Mutex<Instant>,
    probes: Mutex<(Option<Instant>, HashMap<u64, Wait<Seen>>)>,
    waiting: Mutex<HashMap<u64, Instant>>,
    healed: AtomicU64,
    stops: AtomicBool,
    /// It was only opened to be read: nothing on the drives changes.
    pub(super) quiet: bool,
}
/// A drive, for whoever asks how things are.
#[derive(Clone, Debug)]
pub struct State {
    pub id: u64,
    pub place: String,
    pub how: How,
    pub why: String,
    pub errors: u64,
    pub leaves: bool,
    pub room: Option<Room>,
    /// Parts of volumes on it, and those that it should have and lacks.
    pub parts: u64,
    pub lacks: u64,
}
#[derive(Clone, Debug)]
pub struct Shown {
    /// New files go to the drives.
    pub on: bool,
    /// So many drives may fail, and so many may still fail now without a file being lost. None: some files can't be read.
    pub spare: usize,
    pub left: Option<usize>,
    pub drives: Vec<State>,
    pub volumes: u64,
    /// Volumes that lack a part, those that lie elsewhere than new ones, and those that can't be read.
    pub hurt: u64,
    pub moving: u64,
    pub away: u64,
    /// Parts that were made anew since the start.
    pub healed: u64,
}
impl Shown {
    /// Are two of the drives on one disk?
    pub fn share_a_disk(&self) -> bool {
        let all: Vec<&String> = self.drives.iter().filter(|d| !d.leaves).filter_map(|d| Some(&d.room.as_ref()?.disk)).collect();
        all.iter().enumerate().any(|(i, d)| all[..i].contains(d))
    }
}
fn probe(d: &Arc<Drive>, one: &One, conf: &Conf, quiet: bool) -> Wait<Seen> {
    let (fresh, id, set, runs, how) = (one.fresh, one.id, conf.set, conf.runs.clone(), d.how());
    let run = conf.run();
    d.ask(move |p| {
        let seen = |how, why: &str| Ok(Seen { how, why: why.into(), begun: false, anew: false });
        let first = p.read(CARD)?;
        let card = match first.as_deref().and_then(Card::read) {
            Some(c) => Some(c),
            None => p.read(CARD2)?.as_deref().and_then(Card::read),
        };
        let put = |c: &Card| [CARD, CARD2].iter().try_for_each(|n| p.write(n, &c.write()));
        let mine = Card { set, id, run };
        let Some(card) = card else {
            if !fresh || quiet {
                return seen(How::Empty, "nothing there says that it is this drive. Most likely it is not mounted");
            }
            if p.list()?.iter().any(|f| part_of(f).is_some()) {
                return seen(How::Other, "there are files of another server");
            }
            if !p.take()? {
                return seen(How::Other, "another server uses it");
            }
            put(&mine)?;
            return Ok(Seen { how: How::Good, why: String::new(), begun: true, anew: false });
        };
        if (card.set, card.id) != (set, id) {
            return seen(How::Other, "another drive is there");
        }
        if quiet {
            return seen(How::Good, "");
        }
        if !runs.contains(&card.run) && !fresh {
            return seen(How::Newer, "it was used since with another copy of the data directory");
        }
        // (whoever has it holds on to it. It is taken again when it is mounted anew)
        let anew = how != How::Good || !p.mine()?;
        if anew && !p.take()? {
            return seen(How::Other, "another server uses it");
        }
        if anew || card.run != run || first.is_none() {
            put(&mine)?;
        }
        Ok(Seen { how: How::Good, why: String::new(), begun: fresh, anew })
    })
}
impl Drives {
    fn new(dir: &Path, places: Arc<dyn Places>, conf: Conf, quiet: bool) -> Arc<Drives> {
        let all = conf.drives.iter().map(|d| Drive::new(d.id, d.place.clone(), places.at(&d.place))).collect();
        Arc::new(Drives {
            dir: dir.into(),
            places,
            conf: Mutex::new(conf),
            all: RwLock::new(all),
            live: Default::default(),
            gone: Default::default(),
            begun: Default::default(),
            away: Default::default(),
            look: Default::default(),
            looked: Mutex::new(Instant::now()),
            probes: Default::default(),
            waiting: Default::default(),
            healed: Default::default(),
            stops: Default::default(),
            quiet,
        })
    }
    /// The drives that this directory of volumes knows, after a look at each. None: there are none. `quiet`: only to read them.
    pub(in crate::storage) fn load(dir: &Path, places: Arc<dyn Places>, quiet: bool) -> io::Result<Option<Arc<Drives>>> {
        let Some(mut conf) = Conf::load(dir)? else { return Ok(None) };
        if !quiet {
            conf.new_run();
            conf.store(dir)?;
        }
        let all = Drives::new(dir, places, conf, quiet);
        all.look_at_all();
        if !quiet && all.list().iter().all(|d| d.writes()) {
            let mut c = lock(&all.conf);
            c.runs = vec![c.run()];
            c.store(dir)?;
        }
        Ok(Some(all))
    }
    fn list(&self) -> Vec<Arc<Drive>> {
        self.all.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub(super) fn set(&self) -> u64 {
        lock(&self.conf).set
    }
    /// The drives that new volumes go to.
    pub(super) fn used(&self) -> Vec<Arc<Drive>> {
        let c = lock(&self.conf);
        self.list().into_iter().filter(|d| c.used().any(|u| u.id == d.id)).collect()
    }
    pub(in crate::storage) fn is_on(&self) -> bool {
        lock(&self.conf).on
    }
    pub(super) fn leaves(&self, id: u64) -> bool {
        lock(&self.conf).drives.iter().find(|d| d.id == id).is_none_or(|d| d.leaves)
    }
    /// Would a new volume have so many parts, of which so many are spare?
    pub(super) fn fits(&self, parts: usize, spare: usize) -> bool {
        let c = lock(&self.conf);
        c.on && c.spare == spare && c.used().count() == parts
    }
    /// How many of those can be written to.
    pub(super) fn good(&self) -> usize {
        self.used().iter().filter(|d| d.writes()).count()
    }
    pub(in crate::storage) fn all_good(&self) -> bool {
        self.used().iter().all(|d| d.writes())
    }
    /// Is there a drive that can't be read?
    pub(super) fn incomplete(&self) -> bool {
        let c = lock(&self.conf);
        // (one that leaves has been given up, if it is not there)
        self.list().iter().any(|d| !d.reads() && c.drives.iter().any(|o| o.id == d.id && !o.leaves))
    }
    /// Can every volume be read, also one that nobody has seen since the start?
    pub(in crate::storage) fn can_read_all(&self) -> bool {
        if lock(&self.away).values().any(|x| !x.1) || self.volumes().iter().any(|v| v.spare_left().is_none()) {
            return false;
        }
        let c = lock(&self.conf);
        // (each volume has a part on all drives but those that came later, so as many as may fail can be missing without one being overlooked)
        self.list().iter().filter(|d| !d.reads() && c.drives.iter().any(|o| o.id == d.id && !o.leaves && !o.fresh)).count() <= c.spare
    }
    pub(super) fn stops(&self) -> bool {
        self.stops.load(Acquire)
    }
    pub(in crate::storage) fn stop(&self) {
        self.stops.store(true, Release);
    }
    pub(super) fn healed(&self, n: usize) {
        self.healed.fetch_add(n as u64, AcqRel);
    }
    pub(super) fn wait(&self, vol: u64) {
        lock(&self.waiting).insert(vol, Instant::now() + AGAIN);
    }
    pub(super) fn waits(&self, vol: u64) -> bool {
        let mut w = lock(&self.waiting);
        w.retain(|_, t| *t > Instant::now());
        w.contains_key(&vol)
    }
    pub(super) fn knows(&self, s: &Arc<Spread>) {
        lock(&self.live).insert(s.id, Arc::downgrade(s));
        lock(&self.away).remove(&s.id);
    }
    pub(super) fn gone(&self, vol: u64) {
        lock(&self.gone).insert(vol);
        lock(&self.live).remove(&vol);
    }
    pub(super) fn look_again(&self) {
        self.look.store(true, Release);
    }
    pub(super) fn volumes(&self) -> Vec<Arc<Spread>> {
        lock(&self.live).values().filter_map(|w| w.upgrade()).collect()
    }
    /// The highest id of a volume that can't be read now, or that was begun and never used.
    pub(in crate::storage) fn highest(&self) -> u64 {
        lock(&self.away).keys().max().copied().max(lock(&self.gone).iter().max().copied()).unwrap_or(0)
    }
    /// A new volume for files.
    pub(in crate::storage) fn begin(self: &Arc<Self>, vol: u64) -> io::Result<Arc<Spread>> {
        let (used, spare) = (self.used(), lock(&self.conf).spare);
        lock(&self.begun).insert(vol);
        let s = Spread::create(self, vol, &used, spare);
        lock(&self.begun).remove(&vol);
        s
    }
    /// How much content fits on the drives in all, and how much more. None: too few of them can be used.
    pub(in crate::storage) fn room(&self) -> Option<(u64, u64)> {
        let (used, spare) = (self.used(), lock(&self.conf).spare);
        let mut rooms: Vec<Room> = used.iter().filter_map(|d| d.room()).collect();
        let d = used.len() - spare.min(used.len());
        if rooms.len() < d || d == 0 {
            return None;
        }
        // (several on one disk share what it has, and each knows only what itself has written in the last moment)
        for r in rooms.iter_mut() {
            let (all, wrote) = used.iter().filter(|d| d.st().room.as_ref().is_some_and(|(_, x)| x.disk == r.disk)).fold((0, 0), |(n, w), d| (n + 1, w + d.wrote_lately()));
            if all > 1 {
                r.free = r.free.saturating_sub(wrote);
            }
        }
        let on = |r: &Room| rooms.iter().filter(|x| x.disk == r.disk).count() as u64;
        let least = |f: fn(&Room) -> u64| rooms.iter().map(|r| f(r) / on(r)).min().unwrap_or(0) * d as u64;
        Some((least(|r| r.all), least(|r| r.free)))
    }

    // ---- are they there? ----

    /// Asks all drives and waits for that.
    fn look_at_all(&self) {
        let conf = lock(&self.conf).clone();
        let asked: Vec<_> = self.list().into_iter().zip(&conf.drives).map(|(d, one)| (probe(&d, one, &conf, self.quiet), d)).collect();
        for (r, d) in asked {
            self.saw(&d, r.get());
        }
    }
    /// Asks them now and then, and never waits for one.
    fn look_at_some(&self) {
        let mut p = lock(&self.probes);
        let conf = lock(&self.conf).clone();
        let due = p.0.is_none_or(|t| t.elapsed() >= PROBE);
        if due {
            p.0 = Some(Instant::now());
        }
        for (d, one) in self.list().iter().zip(&conf.drives) {
            if let Some(w) = p.1.get(&d.id) {
                if let Some(r) = w.get_within(Duration::ZERO) {
                    p.1.remove(&d.id);
                    self.saw(d, r);
                }
            } else if due && (d.how() != How::Faulty || d.st().until <= Instant::now()) {
                p.1.insert(d.id, probe(d, one, &conf, self.quiet));
            }
        }
    }
    fn saw(&self, d: &Arc<Drive>, r: io::Result<Seen>) {
        let was = d.how();
        let seen = r.unwrap_or_else(|e| {
            // (what failed meanwhile knows better)
            let why = if e.kind() == io::ErrorKind::NotFound { "there is no such directory".into() } else { e.to_string() };
            Seen { how: How::Gone, why, begun: false, anew: false }
        });
        if seen.begun {
            let mut c = lock(&self.conf);
            if let Some(o) = c.drives.iter_mut().find(|o| o.id == d.id && o.fresh) {
                o.fresh = false;
                if let Err(e) = c.store(&self.dir) {
                    say('W', "STORAGE", &format!("the list of the drives with stored files could not be written: {e}"));
                }
            }
        }
        let st = d.st();
        // An error came while this was asked, or the drive hangs in all else.
        if st.how == How::Faulty && st.until > Instant::now() {
            return;
        }
        let same = st.how == seen.how && st.why == seen.why;
        drop(st);
        if seen.anew {
            self.look_again();
        }
        if same {
            return;
        }
        if seen.how == How::Good {
            d.is_good()
        } else {
            d.is(seen.how, seen.why.clone())
        }
        // (where a drive was replaced, the old one is not told of any more)
        if self.quiet || seen.how == How::Other && self.leaves(d.id) {
            return;
        }
        if seen.how == How::Good {
            self.look_again();
            if was != How::Gone || !seen.begun {
                say('I', "STORAGE", &format!("the drive {} with stored files is there", d.name));
            }
        } else if seen.how != was || was == How::Gone {
            say('W', "STORAGE", &format!("the drive {} with stored files can't be used: {}. {}", d.name, seen.why, self.what_is_left()));
        }
    }
    fn what_is_left(&self) -> String {
        let s = self.shown();
        let bad = s.drives.iter().filter(|d| !d.leaves && d.how != How::Good).count();
        match s.spare.checked_sub(bad) {
            None => "Too many are missing: files that lie on them can't be read until they are back, and nothing of them is deleted".into(),
            Some(0) => "All files can be read, but no other drive may fail now".into(),
            Some(n) => format!("All files can be read, and {n} more may fail"),
        }
    }
    /// Once a second or so: looks after the drives. Returns volumes that can be read now and could not before, or not all of them.
    pub(in crate::storage) fn tend(self: &Arc<Self>) -> io::Result<Vec<Arc<Spread>>> {
        let was: Vec<How> = self.list().iter().map(|d| d.how()).collect();
        self.look_at_some();
        let now: Vec<How> = self.list().iter().map(|d| d.how()).collect();
        if was != now {
            lock(&self.waiting).clear();
        }
        self.let_go()?;
        // (an error that made a volume doubtful may have been the only one)
        if lock(&self.looked).elapsed() >= AGAIN && self.volumes().iter().any(|v| v.doubt()) {
            self.look_again();
        }
        if self.look.swap(false, AcqRel) { self.go_through() } else { Ok(vec![]) }
    }
    /// Which parts are on which drives.
    fn parts(&self) -> BTreeMap<u64, Vec<(usize, Arc<Drive>)>> {
        let asked: Vec<_> = self.list().into_iter().map(|d| (d.ask_if(d.reads(), |p| p.list()), d)).collect();
        let mut all: BTreeMap<u64, Vec<(usize, Arc<Drive>)>> = BTreeMap::new();
        for (r, d) in asked {
            let names = match r.get() {
                Ok(n) => n,
                Err(e) => {
                    d.failed(&e);
                    continue;
                }
            };
            for n in names {
                if let Some((vol, part)) = part_of(&n) {
                    all.entry(vol).or_default().push((part, d.clone()));
                }
            }
        }
        all
    }
    /// Opens all volumes that can be opened.
    pub(in crate::storage) fn open_all(self: &Arc<Self>) -> io::Result<Vec<Arc<Spread>>> {
        if !self.quiet {
            self.sweep();
        }
        self.look.store(false, Release);
        let mut all = vec![];
        for (vol, parts) in self.parts() {
            // (only now can nobody be about to write to it)
            if !self.quiet && !self.incomplete() && super::open::only_begun(vol, &parts) {
                self.gone(vol);
                self.look_again();
                continue;
            }
            all.extend(self.open_one(vol, &parts)?);
        }
        let n = lock(&self.away).len();
        if n > 0 && !self.quiet {
            say('E', "STORAGE", &format!("{n} volumes of stored files can't be read, as too many of their drives are missing. Nothing of them is deleted. They are looked at again when a drive is back"));
        }
        Ok(all)
    }
    fn open_one(self: &Arc<Self>, vol: u64, parts: &[(usize, Arc<Drive>)]) -> io::Result<Option<Arc<Spread>>> {
        let s = Spread::open(self, vol, parts)?;
        if s.is_none() && !lock(&self.gone).contains(&vol) {
            lock(&self.away).insert(vol, (parts.len(), !self.incomplete()));
        }
        Ok(s)
    }
    /// Parts that were being made when the server stopped.
    fn sweep(&self) {
        let sweep = |p: &dyn super::Place| {
            for n in p.list()? {
                if n.strip_suffix(".new").is_some_and(|n| part_of(n).is_some()) {
                    p.remove(&n)?;
                }
            }
            Ok(())
        };
        let asked: Vec<_> = self.list().into_iter().map(|d| d.ask_if(d.writes(), sweep)).collect();
        asked.into_iter().for_each(|r| _ = r.get());
    }
    /// The same while the server runs, after a drive has come back: takes in what is there now.
    fn go_through(self: &Arc<Self>) -> io::Result<Vec<Arc<Spread>>> {
        *lock(&self.looked) = Instant::now();
        let mut new = vec![];
        let missed = self.incomplete();
        let parts = self.parts();
        if missed && !self.incomplete() {
            // (what is on a drive that came just now is not among these, and must not be taken for lost)
            self.look_again();
            return Ok(new);
        }
        let all: HashSet<u64> = parts.keys().copied().collect();
        for (vol, parts) in parts {
            if lock(&self.gone).contains(&vol) {
                for (n, d) in parts {
                    drop(d.ask_if(d.writes(), move |p| delete(p, &name(vol, n))));
                }
                continue;
            }
            if lock(&self.begun).contains(&vol) {
                continue;
            }
            let live = lock(&self.live).get(&vol).and_then(|w| w.upgrade());
            match live {
                None => new.extend(self.open_one(vol, &parts)?),
                // what the others didn't know of may be known now
                // (if there is too little of it now, it is noted as one that can't be read)
                Some(s) if s.doubt() => new.extend(self.open_one(vol, &parts)?),
                Some(s) => parts.into_iter().for_each(|(n, d)| s.meet(n, &d)),
            }
        }
        if !self.incomplete() {
            // (of volumes that are on none of the drives nothing will come back)
            lock(&self.away).retain(|v, _| all.contains(v));
        }
        Ok(new)
    }
    /// Every file is there. So volumes of which too few parts are left, though all drives are here, are nobody's: they were deleted while a drive was away.
    pub(in crate::storage) fn all_there(&self) {
        if self.quiet || self.incomplete() {
            return;
        }
        let nobodys: Vec<u64> = lock(&self.away).iter().filter(|x| x.1.1).map(|x| *x.0).collect();
        if !nobodys.is_empty() {
            lock(&self.away).retain(|v, _| !nobodys.contains(v));
            nobodys.into_iter().for_each(|v| self.gone(v));
            self.look_again();
        }
    }
    /// Forgets drives that have left, and all drives if none is needed.
    fn let_go(&self) -> io::Result<()> {
        let mut c = lock(&self.conf).clone();
        if self.quiet || !c.drives.iter().any(|d| d.leaves || !c.on) || !lock(&self.away).is_empty() || self.look.load(Acquire) {
            return Ok(());
        }
        let vols = self.volumes();
        if vols.iter().any(|v| v.doubt()) {
            return Ok(());
        }
        let needed = |id: u64| vols.iter().any(|v| v.see().parts.iter().flatten().any(|h| h.drive.id == id && h.whole));
        let hurt = vols.iter().any(|v| v.spare_left().is_none());
        let go: Vec<u64> = c.drives.iter().filter(|d| (d.leaves || !c.on) && !needed(d.id) && !hurt).map(|d| d.id).collect();
        if go.is_empty() {
            return Ok(());
        }
        c.drives.retain(|d| !go.contains(&d.id));
        c.store(&self.dir)?;
        for d in self.list().iter().filter(|d| go.contains(&d.id)) {
            say('I', "STORAGE", &format!("the drive {} is not needed for stored files any more", d.name));
            // (so that it can be used as a new one, also elsewhere. Its card goes last: as long as it is there, it is known whose the rest is)
            let all = d.ask_if(d.writes(), |p| {
                for n in p.list()?.iter().filter(|n| part_of(n.strip_suffix(".new").unwrap_or(n)).is_some()) {
                    p.remove(n)?;
                }
                p.sync()?;
                [CARD2, CARD].iter().try_for_each(|n| p.remove(n))?;
                p.sync()
            });
            _ = all.get();
        }
        self.all.write().unwrap_or_else(|e| e.into_inner()).retain(|d| !go.contains(&d.id));
        *lock(&self.conf) = c;
        Ok(())
    }
    /// Has no drive any more, and needs none.
    pub(in crate::storage) fn is_over(&self) -> bool {
        self.list().is_empty() && lock(&self.conf).drives.is_empty()
    }
    pub(in crate::storage) fn forget(&self) -> io::Result<()> {
        Conf::remove(&self.dir)
    }

    // ---- which they are ----

    /// Sets which drives there are, by the names of their places. Those that were there and are not named any more leave once their
    /// files are elsewhere. None of them: new files go to the data directory again, and those on the drives come back there. `spare`: how
    /// many may fail. An error says what is wrong with that; then nothing has changed.
    pub(in crate::storage) fn arrange(old: Option<Arc<Drives>>, dir: &Path, places: Arc<dyn Places>, names: &[String], spare: Option<usize>) -> io::Result<Option<Arc<Drives>>> {
        let bad = |m: String| Err(io::Error::new(io::ErrorKind::InvalidInput, m));
        let Some(have) = old.as_ref().map(|o| lock(&o.conf).clone()).or_else(|| (!names.is_empty()).then(|| Conf { set: random(), runs: vec![random()], ..Conf::default() })) else { return Ok(None) };
        let mut c = have.clone();
        (c.on, c.spare) = (!names.is_empty(), if names.is_empty() { c.spare } else { spare.unwrap_or(usual_spare(names.len())) });
        if c.on && (names.len() < 2 || names.len() > MOST) {
            return bad(format!("files are spread over 2 to {MOST} drives, not over {}", names.len()));
        }
        if c.on && !(1..names.len()).contains(&c.spare) {
            return bad(format!("of {} drives, 1 to {} may be spare, not {}", names.len(), names.len() - 1, c.spare));
        }
        if let Some(n) = names.iter().enumerate().find(|(i, n)| names[..*i].contains(n)).map(|x| x.1) {
            return bad(format!("{n} is there twice"));
        }
        let mut drives: Vec<One> = vec![];
        let looked: Vec<_> = names
            .iter()
            .map(|n| {
                let d = Drive::new(random(), n.clone(), places.at(n));
                let r = d.ask(|p| {
                    let card = p.read(CARD)?.as_deref().and_then(Card::read);
                    let card = if card.is_none() { p.read(CARD2)?.as_deref().and_then(Card::read) } else { card };
                    Ok((card, p.list()?.iter().any(|f| part_of(f).is_some())))
                });
                (n, r)
            })
            .collect();
        for (n, r) in looked {
            let known = |f: &dyn Fn(&One) -> bool| have.drives.iter().find(|d| f(d)).cloned();
            let at = known(&|d| d.place == *n);
            let one = match (r.get(), at) {
                (Ok((Some(card), _)), _) if card.set == have.set => match known(&|d| d.id == card.id) {
                    Some(d) => One { place: n.clone(), leaves: false, ..d },
                    // (one that has left comes back. What may still be on it is looked at like what a crash has left)
                    None => One { id: card.id, place: n.clone(), fresh: true, leaves: false },
                },
                (Ok((Some(_), _)), None) | (Ok((None, true)), None) => return bad(format!("{n} has stored files of another data directory. Nothing was changed there")),
                // (what was at this place is away, or something else is there now: the drive says so)
                (_, Some(d)) => One { leaves: false, ..d },
                (Ok((None, false)), None) => One { id: random(), place: n.clone(), fresh: true, leaves: false },
                (Err(e), None) if e.kind() == io::ErrorKind::NotFound => return bad(format!("{n} is not there. Make the directory first, on a drive that is mounted")),
                (Err(e), None) => return bad(format!("{n} can't be used: {e}")),
            };
            if drives.iter().any(|d| d.id == one.id) {
                return bad(format!("{n} is the same drive as another one"));
            }
            drives.push(one);
        }
        let rest = c.drives.into_iter().filter(|o| !drives.iter().any(|d| d.id == o.id)).map(|o| One { leaves: true, ..o }).collect::<Vec<_>>();
        c.drives = drives;
        c.drives.extend(rest);
        if let Some(o) = &old
            && c == have
        {
            return Ok(Some(o.clone()));
        }
        c.store(dir)?;
        let Some(o) = old else {
            let all = Drives::new(dir, places, c, false);
            all.look_at_all();
            return Ok(Some(all));
        };
        o.renew(c);
        Ok(Some(o))
    }
    /// Goes on with these drives.
    fn renew(&self, c: Conf) {
        let old = self.list();
        let now = c.drives.iter().map(|one| old.iter().find(|d| d.id == one.id && d.name == one.place).cloned().unwrap_or_else(|| Drive::new(one.id, one.place.clone(), self.places.at(&one.place)))).collect();
        lock(&self.probes).1.clear();
        *lock(&self.conf) = c;
        *self.all.write().unwrap_or_else(|e| e.into_inner()) = now;
        self.look_at_all();
        self.look_again();
    }
    /// Puts an empty place where a drive was, which is given up: what it had is made anew there. The place may be the same as before.
    pub(in crate::storage) fn replace(&self, id: u64, place: &str) -> io::Result<()> {
        let bad = |m: String| Err(io::Error::new(io::ErrorKind::InvalidInput, m));
        let mut c = lock(&self.conf).clone();
        let Some(at) = c.drives.iter().position(|d| d.id == id) else { return bad("there is no such drive".into()) };
        if c.drives.iter().any(|d| d.id != id && d.place == place) {
            return bad(format!("{place} is a drive already"));
        }
        let was = self.list().iter().find(|d| d.id == id).map(|d| d.how());
        if was.is_some_and(|h| matches!(h, How::Good)) && c.drives[at].place == place {
            return bad(format!("{place} is well, and has nothing to be replaced"));
        }
        let d = Drive::new(random(), place.into(), self.places.at(place));
        let r = d.ask(|p| Ok((p.read(CARD)?.is_some() || p.read(CARD2)?.is_some(), p.list()?.iter().any(|f| part_of(f).is_some())))).get();
        match r {
            Err(e) => return bad(format!("{place} can't be used: {e}")),
            Ok((true, _) | (_, true)) => return bad(format!("{place} is not empty: it has stored files, or says that it is a drive. Nothing was changed there")),
            _ => {}
        }
        // The old one stays known as one that leaves, for as long as something may be only there.
        let old = One { leaves: true, ..c.drives[at].clone() };
        c.drives[at] = One { id: d.id, place: place.into(), fresh: true, leaves: false };
        c.drives.push(old);
        c.store(&self.dir)?;
        self.renew(c);
        Ok(())
    }
    /// Takes all drives as they are, though they were used with another copy of the data directory.
    pub(in crate::storage) fn trust(&self) -> io::Result<()> {
        let mut c = lock(&self.conf).clone();
        let asked: Vec<_> = self.list().into_iter().map(|d| d.ask(|p| Ok(p.read(CARD)?.as_deref().and_then(Card::read)))).collect();
        c.runs.extend(asked.into_iter().filter_map(|r| r.get().ok()?).filter(|x| x.set == c.set).map(|x| x.run));
        c.new_run();
        c.store(&self.dir)?;
        self.renew(c);
        Ok(())
    }

    // ---- how it all is ----

    /// All that is known, in a few lines.
    #[cfg(test)]
    pub(in crate::storage) fn told(&self) -> String {
        let place = |id| self.list().iter().find(|d| d.id == id).map_or("?".into(), |d| d.name.clone());
        let drives: Vec<String> = self.list().iter().map(|d| format!("{} {:?} {}{}", d.name, d.how(), d.st().why, if self.leaves(d.id) { " leaves" } else { "" })).collect();
        let mut vols = self.volumes();
        vols.sort_by_key(|v| v.id);
        let one = |v: &Arc<Spread>| {
            let i = v.see();
            let parts: Vec<String> = i.parts.iter().map(|h| h.as_ref().map_or("-".into(), |h| format!("{}{}", place(h.drive.id), if h.whole { "" } else { "!" }))).collect();
            format!("{:x} {}+{} on {} frames {} dead {} {}{}", v.id, v.code.d, v.code.p, parts.join(" "), i.frames.len(), i.dead.len(), if i.sealed.is_some() { "sealed" } else { "" }, if i.doubt { " doubt" } else { "" })
        };
        format!("{}\n{}\naway {:x?}", drives.join(", "), vols.iter().map(one).collect::<Vec<_>>().join("\n"), lock(&self.away))
    }

    pub fn shown(&self) -> Shown {
        let (conf, vols) = (lock(&self.conf).clone(), self.volumes());
        let one = |(d, c): (&Arc<Drive>, &One)| {
            let (how, why, errors) = {
                let st = d.st();
                (st.how, st.why.clone(), st.errors)
            };
            State { id: d.id, place: d.name.clone(), how, why, errors, leaves: c.leaves, room: if how == How::Good { d.room() } else { None }, parts: 0, lacks: 0 }
        };
        let mut drives: Vec<State> = self.list().iter().zip(&conf.drives).map(one).collect();
        for v in &vols {
            let i = v.see();
            for (n, h) in i.parts.iter().enumerate() {
                if let Some(s) = h.as_ref().and_then(|h| drives.iter_mut().find(|d| d.id == h.drive.id)) {
                    s.parts += 1;
                    s.lacks += !h.as_ref().unwrap().whole as u64;
                } else if let Some(s) = drives.iter_mut().filter(|d| !d.leaves && !i.parts.iter().flatten().any(|h| h.drive.id == d.id)).nth(i.parts[..n].iter().filter(|h| h.is_none()).count()) {
                    s.lacks += 1;
                }
            }
        }
        let away = lock(&self.away).values().filter(|x| !x.1).count() as u64;
        let left = vols.iter().map(|v| v.spare_left()).min().unwrap_or_else(|| (self.good() + conf.spare).checked_sub(conf.used().count()));
        Shown {
            on: conf.on,
            spare: conf.spare,
            left: left.filter(|_| away == 0),
            drives,
            volumes: vols.len() as u64,
            hurt: vols.iter().filter(|v| v.is_hurt()).count() as u64,
            moving: vols.iter().filter(|v| !v.is_in_place()).count() as u64,
            away,
            healed: self.healed.load(Acquire),
        }
    }
}
/// How many of so many drives may fail if nobody says it.
pub(super) fn usual_spare(drives: usize) -> usize {
    match drives {
        ..=3 => 1,
        4..=7 => 2,
        8..=11 => 3,
        _ => 4,
    }
}
impl Spread {
    /// A drive that has come back has this part.
    fn meet(&self, part: usize, d: &Arc<Drive>) {
        let (vol, sealed) = (self.id, self.see().sealed);
        let had = self.see().parts.get(part).cloned().flatten();
        if had.as_ref().is_some_and(|h| h.whole && h.drive.id != d.id) {
            // (its place was taken while it was away)
            drop(d.ask_if(d.writes(), move |p| p.remove(&name(vol, part))));
            return;
        }
        // Without an index nobody can say whether it has all. If it had, it has missed nothing since, as whoever fails to write to it knows. But its file
        // may be of a time before the other machine was started anew.
        if let Some(h) = had.as_ref().filter(|h| h.whole && sealed.is_none()) {
            let file = h.file.clone();
            if !matches!(d.ask_if(d.reads(), move |_| file.len()).get(), Err(e) if super::part::is_stale(&e)) {
                return;
            }
        }
        let Ok(Some((file, sum))) = d
            .ask_if(d.reads(), move |p| {
                let Some(f) = p.open(&name(vol, part))? else { return Ok(None) };
                let sum = super::open::tail(&*f, vol)?.0.map(|x| x.sum);
                Ok(Some((f, sum)))
            })
            .get()
        else {
            return;
        };
        let whole = sealed.is_some() && sum == sealed;
        let mut i = self.change();
        if let Some(h) = i.parts.get_mut(part)
            // (unless it has been made anew meanwhile)
            && match (&*h, &had) {
                (Some(h), Some(had)) => Arc::ptr_eq(&h.file, &had.file),
                (h, had) => h.is_none() && had.is_none(),
            }
        {
            *h = Some(Held { drive: d.clone(), file, whole });
        }
    }
}
