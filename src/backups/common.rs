//! `kalkidb backup common`: the moment that all sets of a sharded cluster can be brought back to.
//!
//! Every message in a cluster carries the newest optime its sender knows, and whoever gets it writes only later ones. So what is
//! from before one optime on all sets never lacks what it came from: it is what the cluster would have if all of it had lost
//! power at that moment.
use crate::backups::archive::{Archive, Full, Line, Part, Span, cut_off, spans, writer_of, wrong};
use crate::backups::moment::{Before, second_of, wall};
use crate::backups::tool::time;
use crate::replication::records::get_recs;
use crate::storage::log::Stamp;
use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

/// So many seconds a set may be behind before that is worth a word.
const LATE: u64 = 120;
/// Clocks that differ by more seconds than this are worth a word.
const APART: u64 = 5;
/// So many seconds after one set was brought back to a moment the others have been too, or never will be.
const TOGETHER: u64 = 3600;

/// Moments as restore takes them, each the first optime that is left out: from the first one to the last one.
#[derive(Clone, Copy)]
struct Moments {
    first: u64,
    last: u64,
}
impl From<&Span> for Moments {
    fn from(s: &Span) -> Moments {
        Moments { first: s.from.ts + 1, last: s.to.ts + 1 }
    }
}
fn ts(t: u64) -> String {
    format!("{}:{}", t >> 32, t as u32)
}
fn at(t: u64) -> String {
    time((t >> 32) as i64 * 1000)
}

/// The place of one replica set of a cluster.
pub(super) struct Place {
    pub(super) at: String,
    /// The file with its secret.
    pub(super) key: Option<String>,
    pub(super) archive: Arc<Archive>,
}
/// One history of a set.
struct Past {
    line: Line,
    /// The cluster that it began in.
    cluster: Option<Vec<u8>>,
    fulls: Vec<Full>,
    /// Where it began, whatever has been deleted of it since.
    began: u64,
    /// Its last change, whether restore takes it for that or a newer one.
    end: u64,
    /// Where it is the one that restore takes: a newer one that goes back far enough comes first.
    moments: Vec<Moments>,
}
struct Set {
    at: String,
    key: Option<String>,
    archive: Arc<Archive>,
    /// The newest one first.
    pasts: Vec<Past>,
    /// Changes that were saved and are gone: from when to when.
    cut: Option<(u64, u64)>,
}
impl Set {
    fn read(p: Place) -> io::Result<Set> {
        let (mut pasts, mut cut) = (vec![], None);
        // what is later than this belongs to a newer one
        let mut upto = u64::MAX;
        let mut lines = vec![];
        for line in p.archive.lines()?.into_iter().rev() {
            let said = p.archive.saved_to(&line.id).unwrap_or(None);
            let (fulls, parts) = (p.archive.fulls(&line.id)?, p.archive.parts(&line.id)?);
            lines.push((line, said, fulls, parts));
        }
        // The one that began last is the one that goes on. But not if it has ended and another one goes on without it: then a server with the same
        // options was only there for a while, as to try a restore
        let ends = |x: &(Line, Option<Stamp>, Vec<Full>, Vec<Part>)| x.3.last().map_or(0, |p| p.to.ts >> 32);
        let on = lines.iter().enumerate().max_by_key(|(i, x)| (ends(x), std::cmp::Reverse(*i))).map_or(0, |x| x.0);
        if on > 0 && ends(&lines[on]) > ends(&lines[0]) + LATE {
            println!("WARNING: {} has another line, {}, which began later than {} and has ended while that one goes on. It is taken for a try, and the other one for the line that counts", p.at, lines[0].0.id, lines[on].0.id);
            let x = lines.remove(on);
            lines.insert(0, x);
        }
        for (i, (line, said, fulls, parts)) in lines.into_iter().enumerate() {
            let spans = spans(&fulls, &parts);
            if let (0, Some(to), Some(s)) = (i, cut_off(&spans, &parts, said), spans.last()) {
                cut = Some((s.to.ts, to.ts));
            }
            let moments = spans.iter().map(Moments::from).filter(|m| m.first < upto).map(|m| Moments { last: m.last.min(upto - 1), ..m }).collect();
            upto = spans.first().map_or(upto, |s| upto.min(s.from.ts + 1));
            let (from, end) = (spans.first().map_or(u64::MAX, |s| s.from.ts), spans.last().map_or(0, |s| s.to.ts));
            let began = if line.first > 0 { line.first } else { parts.first().map_or(from, |p| from.min(p.from.ts)) };
            pasts.push(Past { cluster: p.archive.cluster(&line.id), line, began, fulls, end, moments });
        }
        if pasts.iter().all(|x| x.moments.is_empty()) {
            return Err(wrong(format!("{} holds no full backup yet with the changes after it", p.at)));
        }
        Ok(Set { at: p.at, key: p.key, archive: p.archive, pasts, cut })
    }
    /// The last moment that it has.
    fn end(&self) -> u64 {
        self.pasts.iter().flat_map(|p| &p.moments).map(|m| m.last).max().unwrap_or(0)
    }
    /// Why it lacks a moment.
    fn lacks(&self, t: u64) -> io::Error {
        let all = || self.pasts.iter().flat_map(|p| &p.moments);
        if all().all(|m| m.first > t) {
            return wrong(format!(
                "{} holds no full backup from before {}. If that shard was added to the cluster later, leave it out. If only its backup began later, no moment before {} brings back what it held",
                self.at,
                ts(t),
                all().map(|m| m.first).min().map_or(String::new(), ts)
            ));
        }
        let to = all().map(|m| m.last).filter(|x| *x < t).max().unwrap_or(t);
        wrong(format!("{} does not have all changes up to {}, only those before {} ({})", self.at, ts(t), ts(to), at(to)))
    }
    /// Which of its histories has a moment.
    fn past(&self, t: u64) -> Option<usize> {
        self.pasts.iter().position(|p| p.moments.iter().any(|m| (m.first..=m.last).contains(&t)))
    }
    /// The shards that the config servers knew around a moment, by the names of their sets. Nothing, if this is another set. And is that
    /// exactly what there were then?
    fn shards(&self, past: usize, t: u64) -> (BTreeSet<String>, bool) {
        let p = &self.pasts[past];
        let read = |n: Option<String>| n.and_then(|n| self.archive.shards_in(&n).ok());
        let lists = self.archive.shard_lists(&p.line.id).unwrap_or_default();
        if let Some(mut had) = read(lists.iter().rfind(|l| l.0 < t).map(|l| l.1.clone())) {
            // (it is written down some time after it has changed)
            let Some(next) = lists.iter().find(|l| l.0 >= t) else { return (had, true) };
            let until = self.archive.right_until(&next.1);
            if until.is_some_and(|u| t <= u + 1) {
                return (had, true);
            }
            if until.is_some() || (next.0 >> 32) < (t >> 32) + LATE {
                had.extend(read(Some(next.1.clone())).into_iter().flatten());
            }
            return (had, false);
        }
        // an older version only said so in full backups
        let after = p.fulls.iter().find(|f| f.end.ts >= t).map(|f| f.name.clone()).or_else(|| (past == 0).then(|| writer_of(&p.line.id)));
        let before = p.fulls.iter().rfind(|f| f.end.ts < t).map(|f| f.name.clone());
        ([before, after].into_iter().filter_map(read).flatten().collect(), false)
    }
    /// The first optime that is left out when a time is meant by this set's clock, and how much time the changes around it leave open. None: it
    /// has no change from before then.
    fn optime_of(&self, ms: i64) -> io::Result<Option<(u64, i64)>> {
        for p in &self.pasts {
            let parts = self.archive.parts(&p.line.id)?;
            let stamps = |i: usize| -> io::Result<Vec<Stamp>> {
                let b = self.archive.ahead(vec![parts[i].name.clone()]).next().unwrap_or_else(|| Ok(vec![]))?;
                Ok(get_recs(&b).map_err(|e| wrong(e.msg))?.iter().filter_map(|r| r.stamp()).collect())
            };
            // Between two times that the clock was set back it only goes on, and the time is none that came twice. So half of them can be passed over
            let (mut low, mut high) = (0, parts.len());
            while low < high {
                let at = (low + high) / 2;
                if stamps(at)?.last().is_some_and(|s| wall(s) < ms) { low = at + 1 } else { high = at }
            }
            let mut before = if low > 0 { stamps(low - 1)?.pop() } else { None };
            let mut after = None;
            for s in if low < parts.len() { stamps(low)? } else { vec![] } {
                if wall(&s) >= ms {
                    after = Some(s);
                    break;
                }
                before = Some(s);
            }
            let Some(s) = before else { continue };
            // the optimes of a cluster go by the clock that is furthest ahead
            let ahead = second_of(&s) / 1000 - wall(&s) / 1000;
            let t = (((ms / 1000 + ahead).max(0)) as u64) << 32;
            let last = after.as_ref().map_or(u64::MAX, |a| a.ts);
            return Ok(Some((t.clamp(s.ts + 1, last.max(s.ts + 1)), after.map_or(i64::MAX, |a| wall(&a) - wall(&s)))));
        }
        Ok(None)
    }
    /// Says what it is, and how to bring it back to a moment.
    fn tell(&self, line: &Line, t: u64) {
        let what = match &line.part[..] {
            "config" => "the config servers",
            "shard" => "a shard",
            _ => "not in a cluster when its backup began",
        };
        println!("  {}  replica set {}, {what}", self.at, line.name);
        println!(
            "    kalkidb restore --from {}{}{} --before {} --dbpath <new directory>",
            self.at,
            if self.pasts.len() > 1 { format!(" --line {}", line.id) } else { String::new() },
            self.key.as_ref().map_or(String::new(), |k| format!(" --backupKey {k}")),
            ts(t)
        );
    }
}
/// The moment that is meant by a time. Each set has a clock of its own, and one that is ahead takes the optimes of all others along. So it goes by what
/// the changes of each set say, and by the middle one of them if they don't agree.
fn meant(sets: &[Set], ms: i64) -> io::Result<u64> {
    let mut all = vec![];
    for s in sets {
        match s.optime_of(ms) {
            Ok(x) => all.extend(x.map(|(t, open)| (t, open, s))),
            Err(e) => println!("WARNING: what the clock of {} said can't be read: {e}", s.at),
        }
    }
    all.sort_by_key(|x| x.0);
    let Some(middle) = all.get(all.len().saturating_sub(1) / 2).map(|x| x.0) else { return Ok(((ms / 1000) as u64) << 32) };
    if (all[all.len() - 1].0 >> 32) - (all[0].0 >> 32) > APART {
        println!("WARNING: the clocks of these servers differ, so that {} is not the same moment for all of them:", time(ms));
        all.iter().for_each(|(t, _, s)| println!("  by the clock of {} it is --before {}", s.at, ts(*t)));
    }
    // of those that agree the one that knows best
    let near = all.iter().filter(|x| (x.0 >> 32).abs_diff(middle >> 32) <= 2);
    Ok(near.min_by_key(|x| x.1).map_or(middle, |x| x.0))
}
/// Leaves out the sets of shards that the cluster did not have at that moment, and that hold nothing from then. One that does is never left out: the
/// cluster may have had it.
fn of_then(sets: &mut Vec<Set>, t: u64) {
    let Some(known) = sets.iter().find_map(|s| {
        let past = s.past(t).filter(|p| s.pasts[*p].line.part == "config")?;
        Some(s.shards(past, t)).filter(|k| k.1).map(|k| k.0)
    }) else {
        return;
    };
    sets.retain(|s| {
        let line = &s.pasts[0].line;
        let then = s.past(t).is_some() || line.part != "shard" || known.contains(&line.name);
        if !then {
            println!("{} is left out: the cluster did not have the shard {} at that moment", s.at, line.name);
        }
        then
    });
}
/// A stretch that all sets have, and the history of each that has it.
struct Shared {
    moments: Moments,
    pasts: Vec<usize>,
}
/// Those of the sets, in order.
fn shared(sets: &[Set]) -> Vec<Shared> {
    let all = |s: &Set| -> Vec<(usize, Moments)> { s.pasts.iter().enumerate().flat_map(|(i, p)| p.moments.iter().map(move |m| (i, *m))).collect() };
    let mut both = vec![Shared { moments: Moments { first: 0, last: u64::MAX }, pasts: vec![] }];
    for s in sets {
        let theirs = all(s);
        let meet = |a: &Shared| {
            let (a, before) = (a.moments, a.pasts.clone());
            let one = move |(i, b): &(usize, Moments)| Shared { moments: Moments { first: a.first.max(b.first), last: a.last.min(b.last) }, pasts: before.iter().copied().chain([*i]).collect() };
            theirs.iter().map(one).filter(|m| m.moments.first <= m.moments.last).collect::<Vec<_>>()
        };
        both = both.iter().flat_map(meet).collect();
    }
    both.sort_by_key(|m| m.moments.first);
    both
}
/// Why histories are of different pasts of the cluster.
struct Apart {
    /// A set of the new one.
    set: usize,
    /// It was brought back to this moment, and no other set was, or not as often. So it may have been restored alone, and that will do once the others
    /// have gone on for a while.
    alone: Option<u64>,
}
/// Are these histories of different pasts of the cluster? When all of it was restored, each set began a new one, and not at the same time:
/// until the last one had, some were in the new past and others still in the old one. A set that was restored alone, as after the loss of its disks, is
/// no such case: the others went on.
fn apart(sets: &[Set], pasts: &[usize]) -> Option<Apart> {
    let line = |i: usize| &sets[i].pasts[pasts[i]];
    // how many it has had before
    let n = |i: usize| sets[i].pasts.len() - 1 - pasts[i];
    if (0..sets.len()).any(|i| n(i) > 0 && line(i).line.back.is_none()) {
        // (an older version did not say what it was brought back to)
        return (0..sets.len()).find(|&b| n(b) > 0 && (0..sets.len()).any(|a| pasts[a] > 0 && n(a) < n(b))).map(|set| Apart { set, alone: None });
    }
    // how often it has been brought back to a moment: when all sets are restored to one again, each of them has been once more
    let times = |p: &Past, t: u64| p.line.back.iter().flatten().filter(|x| x.to == t).map(|x| x.again).max().unwrap_or(0);
    // (those that began in one cluster are of one past, however often each has been brought back)
    let together = |a: usize, b: usize| line(a).cluster.is_some() && line(a).cluster == line(b).cluster;
    let of = |b: usize, to: u64, again: u32| {
        // A shard that came later was never brought back to it. What counts is when this set first was: it may have been restored again since, for itself
        let first = sets[b].pasts.iter().filter(|p| times(p, to) >= again).map(|p| p.began).min().unwrap_or(line(b).began);
        let old = |a: usize| a != b && times(line(a), to) < again && line(a).began < first && !together(a, b);
        if !(0..sets.len()).any(old) {
            return None;
        }
        // a cluster is brought back to one moment as a whole: others have been too, or may be about to
        let others = || (0..sets.len()).filter(|a| *a != b);
        let too = others().any(|a| sets[a].pasts.iter().any(|p| times(p, to) >= again));
        (too || others().all(|a| sets[a].end() >> 32 < (line(b).began >> 32) + TOGETHER)).then_some(Apart { set: b, alone: (!too).then_some(to) })
    };
    (0..sets.len()).find_map(|b| line(b).line.back.iter().flatten().find_map(|x| of(b, x.to, x.again)))
}
/// What to do about a set that may have been restored alone.
fn told_alone(sets: &[Set], x: &Apart) -> Option<String> {
    let (s, to) = (&sets[x.set], x.alone?);
    let began = s.pasts.iter().filter(|p| p.line.back.iter().flatten().any(|b| b.to == to)).map(|p| p.began).max()?;
    Some(format!(
        "{} was brought back to {}, and the others were not. If all of them are being restored, go on with that, and ask again when each has made a full backup. If it was restored alone, moments after that can be used from {} on, an hour after it began anew",
        s.at,
        ts(to),
        at(began + (TOGETHER << 32))
    ))
}
/// Finds a moment that all sets of a cluster can be brought back to, or sees whether they can be to this one.
pub(super) fn common(all: Vec<Place>, before: Option<Before>) -> io::Result<()> {
    let by_time = before.and_then(|b| if let Before::Time(ms) = b { Some(ms) } else { None });
    let mut sets = all.into_iter().map(Set::read).collect::<io::Result<Vec<Set>>>()?;
    // (optimes only go on. While a clock was ahead and after it was set back, none of them says the time that was meant)
    for (s, ms) in sets.iter().flat_map(|s| by_time.map(|ms| (s, ms))) {
        for l in s.pasts.iter().map(|p| s.archive.leaps(&p.line.id)).collect::<io::Result<Vec<_>>>()?.iter().flatten().filter(|l| l.has(ms)) {
            return Err(wrong(format!("the clock of a server of {} was ahead, and was set back from {} to {}. A time between these does not say what is meant. Without --before you see which moments there are, and each can be given as a ts", s.at, time(l.before), time(l.after))));
        }
    }
    let before = match before {
        Some(Before::Time(ms)) => Some(meant(&sets, ms)?),
        Some(Before::Optime(t)) => Some(t),
        None => None,
    };
    before.iter().for_each(|t| of_then(&mut sets, *t));
    let all = shared(&sets);
    let good: Vec<&Shared> = all.iter().filter(|m| apart(&sets, &m.pasts).is_none()).collect();
    let Some(t) = before.or(good.last().map(|m| m.moments.last)) else {
        let why = all.last().and_then(|m| apart(&sets, &m.pasts)).and_then(|x| told_alone(&sets, &x)).unwrap_or("each needs a full backup, and the changes up to the newest of those".into());
        return Err(wrong(format!("there is no moment yet that all of these can be brought back to: {why}")));
    };
    println!("{}  {} (--before {})", if before.is_some() { "The moment asked for:                      " } else { "The newest moment that all have in common: " }, by_time.map_or_else(|| at(t), time), ts(t));
    println!("Any moment can be brought back:");
    good.iter().for_each(|m| println!("  from {} to {}", at(m.moments.first), at(m.moments.last)));
    if good.is_empty() {
        println!("  none that all of them have");
    }
    let has = |m: &&Shared| (m.moments.first..=m.moments.last).contains(&t);
    let Some(has) = good.iter().copied().find(has).or_else(|| all.iter().find(|m| (m.moments.first..=m.moments.last).contains(&t))) else {
        let lacks = sets.iter().find(|s| !s.pasts.iter().flat_map(|p| &p.moments).any(|m| (m.first..=m.last).contains(&t)));
        return Err(lacks.map_or_else(|| wrong("the sets do not have that moment in common"), |s| s.lacks(t)));
    };
    let picked = &has.pasts;
    if let Some(x) = apart(&sets, picked) {
        return Err(wrong(told_alone(&sets, &x).unwrap_or_else(|| {
            format!("{} had begun a new line before {}, and others began theirs later: they would be of different histories. Use a moment that is listed above", sets[x.set].at, ts(t))
        })));
    }
    for s in &sets {
        if let Some((from, to)) = s.cut {
            println!("WARNING: {} has lost its newest changes: those between {} ({}) and {} ({}) were saved and are not there any more", s.at, at(from), ts(from), at(to), ts(to));
        }
    }
    // one that lies far behind makes all others lose what came after
    let newest = sets.iter().map(Set::end).max().unwrap_or(0);
    if before.is_none() {
        for s in sets.iter().filter(|s| (s.end() >> 32) + LATE < newest >> 32) {
            println!("WARNING: the moment is not newer because of {}, which ends at {}. Others go on up to {}. Is it still a part of the cluster, and does it still save its changes?", s.at, at(s.end()), at(newest));
        }
        for (s, i) in sets.iter().zip(picked) {
            for p in s.pasts.iter().skip(i + 1).filter(|p| p.end > s.pasts[*i].end) {
                println!("WARNING: {} has another line, {}, with changes up to {} ({}). That is later than the newest of the line that began last, which is taken here", s.at, p.line.id, at(p.end), ts(p.end));
            }
        }
        if t < sets.iter().map(Set::end).min().unwrap_or(0) {
            let why = all.iter().rfind(|m| m.moments.last > t).and_then(|m| apart(&sets, &m.pasts)).and_then(|x| told_alone(&sets, &x));
            println!("WARNING: each of them has newer moments, but not one that all have. {}", why.unwrap_or("A set that was restored needs a full backup of its new line".into()));
        }
    }
    let names: Vec<&str> = sets.iter().zip(picked).map(|(s, i)| &s.pasts[*i].line.name[..]).collect();
    let all_known: Vec<(BTreeSet<String>, bool)> = sets.iter().zip(picked).map(|(s, i)| s.shards(*i, t)).collect();
    let sure = all_known.iter().any(|k| k.1 && !k.0.is_empty());
    let known: BTreeSet<String> = all_known.into_iter().flat_map(|k| k.0).collect();
    for shard in known.iter().filter(|k| !names.contains(&&k[..])) {
        println!("WARNING: around that moment the cluster had the shard {shard}, and none of these places is of it. Without it, what it held is missing");
    }
    println!("Restore each of them to it:");
    let lines: Vec<&Line> = sets.iter().zip(picked).map(|(s, i)| &s.pasts[*i].line).collect();
    for (s, l) in sets.iter().zip(&lines) {
        s.tell(l, t);
        if l.part == "shard" && !known.is_empty() && !known.contains(&l.name) {
            println!("    WARNING: as far as the config servers had noted it, the cluster {} the shard {} at that moment. If it was added later, leave this one out", if sure { "did not have" } else { "may not have had" }, l.name);
        }
    }
    if lines.iter().filter(|l| l.part == "config").count() != 1 {
        println!("WARNING: a cluster needs one set of config servers and all its shards, from the same moment. Is one missing here?");
    }
    Ok(())
}
