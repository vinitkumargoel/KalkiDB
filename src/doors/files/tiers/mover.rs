//! Moves files to cheaper storage, on the primary alone, and deletes there what no file needs any more. See mod.rs for the order of steps.
//!
//! It has a thread of its own, since the other end can be slow, and nothing else should wait for that. An hour lies between two looks at all
//! rules, as with the rules that delete. A tier that doesn't answer is left alone for a while, and its files stay where they are.
use super::super::list::Start;
use super::super::locks;
use super::super::rules::{self, Rule};
use super::super::tend::Times;
use super::super::{Card, Far, Files};
use super::cloud::{Cloud, Reader, part_of};
use super::{block_of, left, proof, settings, told};
use crate::backups::restore::RESTORED;
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::hash::{Md5, hex};
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::doors::web_server::lock;
use crate::replication::files as others;
use crate::storage::gate;
use crate::types::bson::*;
use std::collections::{HashMap, HashSet};
use std::io::{self, ErrorKind, Read};
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// So many files are on their way at a time.
const AT_ONCE: usize = 4;
/// So many files are looked at with one read.
const BATCH: usize = 1000;
/// So many bytes at the beginning and at the end of an object are read back.
const ENDS: u64 = 64 << 10;
/// Parts that are larger go one at a time: each is in memory as a whole.
const LARGE: u64 = 32 << 20;

/// Why the last thing with a tier went wrong, and since when that is so.
static TROUBLE: LazyLock<Mutex<HashMap<String, (i64, String)>>> = LazyLock::new(Mutex::default);
static THREAD: Mutex<Option<std::thread::Thread>> = Mutex::new(None);

pub(super) fn trouble(tier: &str) -> Option<(i64, String)> {
    lock(&TROUBLE).get(tier).cloned()
}
pub(super) fn fails(tier: &str, why: &str) {
    let mut all = lock(&TROUBLE);
    let since = all.get(tier).map_or_else(now_ms, |t| t.0);
    all.insert(tier.into(), (since, why.into()));
}
fn works(tier: &str) {
    lock(&TROUBLE).remove(tier);
}
/// Has it look at all rules now.
pub(super) fn wake() {
    NOW.store(1, Release);
    lock(&THREAD).iter().for_each(|t| t.unpark());
}
static NOW: AtomicU64 = AtomicU64::new(0);

/// Begins with it. Costs nothing on a server without tiers.
pub fn start(srv: &Arc<Server>) {
    let srv = srv.clone();
    match std::thread::Builder::new().name("files-far".into()).stack_size(4 << 20).spawn(move || Mover::new(srv).run()) {
        Ok(t) => *lock(&THREAD) = Some(t.thread().clone()),
        Err(e) => say('W', "STORAGE", &format!("no files are moved to cheaper storage before a restart: {e}")),
    }
}
/// The bucket with a rule that moves files to this tier.
pub(super) fn bucket_that_uses(files: &mut Files, tier: &str) -> Res<Option<String>> {
    for (name, _) in files.buckets()? {
        let b = files.bucket(&name)?.unwrap_or(EMPTY.to_vec());
        if rules::of(&b).is_ok_and(|all| rules::tiers_of(&all).any(|t| t == tier)) {
            return Ok(Some(name));
        }
    }
    Ok(None)
}
/// A file that belongs elsewhere: what is known of it from a list, where to, and whether it is an old version.
struct Due {
    card: Card,
    to: String,
    old: bool,
}
struct Mover {
    srv: Arc<Server>,
    times: Times,
    /// When all rules are looked at next, and when it is seen what can be deleted.
    next: Instant,
    clear: Instant,
    /// How many looks there were. Each day all objects are compared with the cards.
    looks: u64,
    told: String,
    /// Tiers that didn't answer in this look.
    away: Mutex<HashSet<String>>,
}
impl Mover {
    fn new(srv: Arc<Server>) -> Mover {
        let (times, now) = (Times::new(), Instant::now());
        Mover { srv, times, next: now + times.first, clear: now + times.first, looks: 0, told: String::new(), away: Mutex::default() }
    }
    fn run(&mut self) {
        while !self.srv.quit.load(Acquire) {
            std::thread::park_timeout(Duration::from_secs(1));
            if NOW.swap(0, AcqRel) == 1 {
                self.next = Instant::now();
            }
            if Instant::now() < self.next.min(self.clear) || !self.may() {
                continue;
            }
            let r = self.look();
            if let Err(e) = r {
                let now = e.msg.to_string();
                if self.told != now && !self.srv.quit.load(Acquire) {
                    say('W', "STORAGE", &format!("moving files to cheaper storage: {now}. It is tried again"));
                    self.told = now;
                }
            }
        }
    }
    /// May it change something now? Not while somebody copies the data directory, nor on a member that is not primary.
    fn may(&self) -> bool {
        !self.srv.quit.load(Acquire) && !gate::shut() && others::elsewhere(&self.srv).is_none()
    }
    fn look(&mut self) -> Res<()> {
        let looks_at_all = Instant::now() >= self.next;
        self.clear = Instant::now() + self.times.every.min(Duration::from_secs(60));
        if looks_at_all {
            self.next = Instant::now() + self.times.every;
        }
        let tiers = settings::all(&self.srv)?;
        let mut files = Files::lasting(&self.srv);
        let restored = std::path::Path::new(&self.srv.db.dir).join(RESTORED);
        if restored.exists() {
            left::hold(&mut files)?;
            std::fs::remove_file(&restored)?;
        }
        if tiers.is_empty() || left::are_held(&mut files)? {
            return Ok(());
        }
        lock(&self.away).clear();
        if looks_at_all {
            left::prepare(&mut files)?;
            left::sweep(&mut files, self.looks.is_multiple_of(24), self.times.margin)?;
            self.looks += 1;
            self.pass(&mut files)?;
        }
        for t in &tiers {
            let Some(before) = left::before(&files, t, self.times.margin) else { continue };
            loop {
                match left::clear(&mut files, t, before) {
                    Ok(true) if self.may() => {}
                    Err(e) if e.code == HOST_UNREACHABLE => {
                        fails(&t.name, &e.msg);
                        break;
                    }
                    r => {
                        r?;
                        break;
                    }
                }
            }
        }
        // (one that doesn't answer is tried again sooner than in an hour)
        if !lock(&self.away).is_empty() {
            self.next = self.next.min(Instant::now() + self.times.every / 6);
        }
        self.told.clear();
        Ok(())
    }
    /// Moves all files that a rule has elsewhere by now.
    fn pass(&self, files: &mut Files) -> Res<()> {
        for (bucket, _) in files.buckets()? {
            let Some(b) = files.bucket(&bucket)? else { continue };
            // (rules that can't be read are told of by those that delete)
            let all: Vec<Rule> = rules::of(&b).unwrap_or_default().into_iter().filter(|r| r.on).collect();
            let moved = Mutex::new((0, 0));
            for (old, prefixes) in [(false, prefixes(&all, |r| !r.moves.is_empty())), (true, prefixes(&all, |r| !r.old_moves.is_empty()))] {
                for p in prefixes {
                    if old { self.versions(files, &bucket, &p, &all, &moved)? } else { self.files(files, &bucket, &p, &all, &moved)? }
                }
            }
            let (n, bytes) = *lock(&moved);
            if n > 0 {
                say('I', "STORAGE", &format!("{n} file{} of the bucket {bucket}, {bytes} bytes, moved to cheaper storage", if n == 1 { "" } else { "s" }));
            }
            if !self.may() {
                return Ok(());
            }
        }
        Ok(())
    }
    fn files(&self, files: &mut Files, bucket: &str, prefix: &str, all: &[Rule], moved: &Mutex<(u64, u64)>) -> Res<()> {
        let mut from = Start::At(prefix.into());
        loop {
            let cards = files.cards_with_tags(bucket, prefix, &from, BATCH)?;
            // (one that is set ahead makes no file old: locks.rs)
            let (n, now) = (cards.len(), locks::now());
            from = cards.last().map_or(Start::End, |c| Start::After(c.key.clone()));
            let due = cards.into_iter().filter_map(|card| Some(Due { to: rules::place_of(all, &card, now)?.into(), card, old: false })).collect();
            self.move_all(due, moved);
            if n < BATCH || !self.may() {
                return Ok(());
            }
        }
    }
    fn versions(&self, files: &mut Files, bucket: &str, prefix: &str, all: &[Rule], moved: &Mutex<(u64, u64)>) -> Res<()> {
        let (mut from, mut held): (Option<(String, String)>, Vec<Card>) = (None, vec![]);
        let tagged = all.iter().any(|r| !r.tags.is_empty());
        loop {
            let r = files.versions(bucket, prefix, from.as_ref().map(|(k, v)| (&k[..], &v[..])), BATCH)?;
            let mut due = vec![];
            // (all versions of a key have to be known before one is judged)
            for v in r.all.into_iter().map(Some).chain(r.next.is_none().then_some(None)) {
                if held.last().is_some_and(|h| v.as_ref().is_none_or(|v| v.card.key != h.key)) {
                    let mut key = std::mem::take(&mut held);
                    if tagged {
                        for c in key.iter_mut().skip(1).filter(|c| !c.gone) {
                            c.tags = files.version(bucket, &c.key, c.version_id())?.map_or(vec![], |c| c.tags);
                        }
                    }
                    due.extend(rules::places_of_old(all, &key, locks::now()).into_iter().map(|(i, to)| Due { card: key[i].clone(), to: to.into(), old: true }));
                }
                if let Some(v) = v.filter(|v| v.latest || !held.is_empty()) {
                    held.push(v.card);
                }
            }
            self.move_all(due, moved);
            from = r.next;
            if from.is_none() || !self.may() {
                return Ok(());
            }
        }
    }
    /// Moves these, several at a time. What goes wrong with one is no reason to leave the others, unless the tier doesn't answer.
    fn move_all(&self, all: Vec<Due>, moved: &Mutex<(u64, u64)>) {
        let left: Vec<Due> = all.into_iter().filter(|d| d.card.far.as_ref().is_none_or(|f| f.tier != d.to)).collect();
        if left.is_empty() {
            return;
        }
        let left = Mutex::new(left.into_iter());
        std::thread::scope(|s| {
            for _ in 0..AT_ONCE {
                // (without a thread the others do it)
                _ = std::thread::Builder::new().name("files-far".into()).stack_size(4 << 20).spawn_scoped(s, || {
                    let mut files = Files::lasting(&self.srv);
                    while self.may() {
                        let Some(d) = lock(&left).next() else { return };
                        if lock(&self.away).contains(&d.to) {
                            continue;
                        }
                        match self.move_one(&mut files, &d) {
                            Ok(true) => {
                                works(&d.to);
                                let mut m = lock(moved);
                                *m = (m.0 + 1, m.1 + d.card.size);
                            }
                            Ok(false) => {}
                            Err(e) => self.failed(&d, &e),
                        }
                    }
                });
            }
        });
    }
    fn failed(&self, d: &Due, e: &Err) {
        if self.srv.quit.load(Acquire) {
            return;
        }
        if e.code == HOST_UNREACHABLE {
            fails(&d.to, &e.msg);
            if !lock(&self.away).insert(d.to.clone()) {
                return;
            }
        }
        say('W', "STORAGE", &format!("the file {:?} of the bucket {} stays where it is, as it can't be moved to {}: {}", d.card.key, d.card.bucket, d.to, e.msg));
    }
    /// False: it is another file by now, or can't be moved yet, and stays.
    fn move_one(&self, files: &mut Files, d: &Due) -> Res<bool> {
        let c = &d.card;
        // (a list doesn't give all that a card says)
        let place = |c: &Card| c.far.as_ref().map(|f| f.name.clone());
        let now = if d.old { files.version(&c.bucket, &c.key, c.version_id())? } else { files.card(&c.bucket, &c.key)? };
        let Some(card) = now.filter(|n| (&n.etag, n.at, &n.version, place(n)) == (&c.etag, c.at, &c.version, place(c))) else { return Ok(false) };
        // (an upload that made it and has not quite ended would still need what is here)
        if files.in_parts(&card) {
            return Ok(false);
        }
        let Some(cloud) = settings::cloud(&self.srv, &d.to)? else { return err(HOST_UNREACHABLE, "there is no tier with this name") };
        let making = left::begin(files, &d.to, format!("{}/{}", card.bucket, hex(&random_bytes::<16>())), &card)?;
        let r = copy(files, &cloud, &card, &making.0);
        let far = |(sums, block)| Far { tier: d.to.clone(), name: making.0.clone(), lens: if card.lens().len() > 1 { card.lens() } else { vec![] }, sums, block, first: card.first().unwrap_or_default() };
        match r.and_then(|sums| if self.may() { files.swap_content(&card, far(sums)) } else { Ok(false) }) {
            Ok(true) => {
                // it is there, and its card says so on a majority of the members
                left::done(files, &making.0);
                files.drop_blobs(&card.ids());
                files.not_needed(&card.far.iter().map(|f| &f.name[..]).collect::<Vec<_>>());
                Ok(true)
            }
            r => {
                // (after a write that may have been done nobody knows whether a card names it: the sweep will)
                if !files.unclear {
                    files.not_needed(&[&making.0]);
                }
                r
            }
        }
    }
}
/// The prefixes to walk through for these rules: none that begins with another one of them.
fn prefixes(rules: &[Rule], is_in: impl Fn(&Rule) -> bool) -> Vec<String> {
    let mut all: Vec<&String> = rules.iter().filter(|r| is_in(r)).map(|r| &r.prefix).collect();
    all.sort();
    let mut o: Vec<String> = vec![];
    for p in all {
        if o.last().is_none_or(|l| !p.starts_with(&l[..])) {
            o.push(p.clone());
        }
    }
    o
}
/// Copies the content of a file there, and sees that it has come. Gives the checksums of its blocks, and how long those are. An error with HOST_UNREACHABLE: the tier didn't
/// take it.
fn copy(files: &mut Files, cloud: &Arc<Cloud>, card: &Card, name: &str) -> Res<(Vec<i64>, u64)> {
    static ONE: Mutex<()> = Mutex::new(());
    let _alone = (part_of(card.size) > LARGE).then(|| lock(&ONE));
    let (mut sum, mut first, mut last, mut own) = (Md5::new(), vec![], vec![], None);
    let mut notes = Files::lasting(&files.srv);
    let mut sums = proof::Sums::new(card.size);
    // What an older version has moved can only be compared as a whole, so it is read in one go. The checksums that it gets here must not be those
    // of something else, and the object that it comes from is deleted after this.
    let mut whole = match &card.far {
        Some(_) if block_of(card).is_none() => {
            if proof::ends_by_etag(card).is_none() {
                return err(DAMAGED, "nothing says whether its content is still what was stored");
            }
            Some(files.open(card, 0, card.size)?.ok_or_else(|| fault(NO_MATCHING_DOCUMENT, "it was changed meanwhile"))?)
        }
        _ => None,
    };
    let r = cloud.put(
        name,
        card.size,
        &mut |a, b| {
            let mut part = Vec::with_capacity((b - a) as usize);
            // (the blob store compares what it reads with its checksums)
            let read = match &mut whole {
                Some(r) => r.take(b - a).read_to_end(&mut part).map_err(Err::from),
                None => files.open(card, a, b).and_then(|r| r.ok_or_else(|| fault(NO_MATCHING_DOCUMENT, "it was changed meanwhile"))).and_then(|mut r| Ok(r.read_to_end(&mut part)?)),
            };
            match read {
                Ok(n) if n as u64 == b - a => {}
                r => {
                    own = Some(r.err().unwrap_or_else(|| fault(DAMAGED, "its content is shorter than its card says")));
                    return Err(ErrorKind::Other.into());
                }
            }
            sum.add(&part);
            sums.add(&part);
            if a == 0 {
                first = part[..part.len().min(ENDS as usize)].to_vec();
            }
            if b == card.size {
                last = part[part.len() - part.len().min(ENDS as usize)..].to_vec();
            }
            Ok(part)
        },
        &mut |upload| left::in_parts(&mut notes, name, upload).map_err(|e| io::Error::other(e.msg.to_string())),
    );
    if let Some(e) = own {
        return Err(e);
    }
    let away = |e: io::Error| fault(HOST_UNREACHABLE, told(&e));
    r.map_err(away)?;
    // (the etag of a file in one part is its MD5)
    if !card.etag.contains('-') && card.etag.len() == 32 && hex(&sum.done()) != card.etag {
        return err(DAMAGED, "its content is not what was stored");
    }
    let (size, n) = (cloud.size(name).map_err(away)?, first.len() as u64);
    let read = |a, b| Reader::open(cloud, name, a, b).and_then(Reader::all).map_err(away);
    if size != card.size || read(0, n)? != first || read(size - last.len() as u64, size)? != last {
        return err(HOST_UNREACHABLE, "what has come there is not what was sent");
    }
    Ok(sums.done())
}
