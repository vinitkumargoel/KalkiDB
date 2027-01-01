//! `kalkidb backup common`: the moment that all sets of a sharded cluster can be brought back to.
//!
//! Every message in a cluster carries the newest optime its sender knows, and whoever gets it writes only later ones. So what is
//! from before one optime on all sets never lacks what it came from: it is what the cluster would have if all of it had lost
//! power at that moment.
use crate::backups::archive::{Archive, Full, Line, Span, cut_off, spans, writer_of, wrong};
use crate::backups::cluster::KNOWN;
use crate::backups::tool::time;
use crate::types::bson::*;
use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;

/// So many seconds a set may be behind before that is worth a word.
const LATE: u64 = 120;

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
    fulls: Vec<Full>,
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
        for (i, line) in p.archive.lines()?.into_iter().rev().enumerate() {
            let said = p.archive.saved_to(&line.id).unwrap_or(None);
            let (fulls, parts) = (p.archive.fulls(&line.id)?, p.archive.parts(&line.id)?);
            let spans = spans(&fulls, &parts);
            if let (0, Some(to), Some(s)) = (i, cut_off(&spans, &parts, said), spans.last()) {
                cut = Some((s.to.ts, to.ts));
            }
            let moments = spans.iter().map(Moments::from).filter(|m| m.first < upto).map(|m| Moments { last: m.last.min(upto - 1), ..m }).collect();
            upto = spans.first().map_or(upto, |s| upto.min(s.from.ts + 1));
            pasts.push(Past { line, fulls, moments });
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
    /// The shards that the config servers knew around a moment, by the names of their sets. Nothing, if this is another set.
    fn shards(&self, past: usize, t: u64) -> BTreeSet<String> {
        let p = &self.pasts[past];
        let after = p.fulls.iter().find(|f| f.end.ts >= t).map(|f| f.name.clone()).or_else(|| (past == 0).then(|| writer_of(&p.line.id)));
        let before = p.fulls.iter().rfind(|f| f.end.ts < t).map(|f| f.name.clone());
        let docs = before.into_iter().chain(after).filter_map(|n| self.archive.vault.get_doc(&n).ok());
        docs.flat_map(|d| get(&d, KNOWN.as_bytes()).iter().flat_map(|l| l.items()).filter_map(|e| e.as_str().map(str::to_string)).collect::<Vec<_>>()).collect()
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
/// Are these histories of different pasts of the cluster? When all of it was restored, each set began a new one, and not at the same time:
/// until the last one had, some were in the new past and others still in the old one. Gives a set of the new one. A set that was restored alone,
/// as after the loss of its disks, is no such case: the others went on.
fn apart(sets: &[Set], pasts: &[usize]) -> Option<usize> {
    // how many it has had before
    let n = |i: usize| sets[i].pasts.len() - 1 - pasts[i];
    (0..sets.len()).find(|&b| n(b) > 0 && (0..sets.len()).any(|a| pasts[a] > 0 && n(a) < n(b)))
}
/// Finds a moment that all sets of a cluster can be brought back to, or sees whether they can be to this one.
pub(super) fn common(all: Vec<Place>, before: Option<u64>, by_time: Option<i64>) -> io::Result<()> {
    let sets = all.into_iter().map(Set::read).collect::<io::Result<Vec<Set>>>()?;
    // (optimes only go on. While a clock was ahead and after it was set back, none of them says the time that was meant)
    for (s, ms) in sets.iter().flat_map(|s| by_time.map(|ms| (s, ms))) {
        for l in s.pasts.iter().map(|p| s.archive.leaps(&p.line.id)).collect::<io::Result<Vec<_>>>()?.iter().flatten().filter(|l| l.has(ms)) {
            return Err(wrong(format!("the clock of a server of {} was ahead, and was set back from {} to {}. A time between these does not say what is meant. Without --before you see which moments there are, and each can be given as a ts", s.at, time(l.before), time(l.after))));
        }
    }
    let all = shared(&sets);
    let good: Vec<&Shared> = all.iter().filter(|m| apart(&sets, &m.pasts).is_none()).collect();
    let Some(t) = before.or(good.last().map(|m| m.moments.last)) else {
        return Err(wrong("there is no moment yet that all of these can be brought back to: each needs a full backup, and the changes up to the newest of those"));
    };
    println!("{}  {} (--before {})", if before.is_some() { "The moment asked for:                      " } else { "The newest moment that all have in common: " }, at(t), ts(t));
    println!("Any moment can be brought back:");
    good.iter().for_each(|m| println!("  from {} to {}", at(m.moments.first), at(m.moments.last)));
    if good.is_empty() {
        println!("  none that all of them have");
    }
    let Some(has) = all.iter().find(|m| (m.moments.first..=m.moments.last).contains(&t)) else {
        let lacks = sets.iter().find(|s| !s.pasts.iter().flat_map(|p| &p.moments).any(|m| (m.first..=m.last).contains(&t)));
        return Err(lacks.map_or_else(|| wrong("the sets do not have that moment in common"), |s| s.lacks(t)));
    };
    let picked = &has.pasts;
    if let Some(i) = apart(&sets, picked) {
        return Err(wrong(format!(
            "{} had begun a new line before {}, and others began theirs later: they would be of different histories. Use a moment that is listed above",
            sets[i].at,
            ts(t)
        )));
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
        if t < sets.iter().map(Set::end).min().unwrap_or(0) {
            println!("WARNING: each of them has newer moments, but not one that all have. A set that was restored needs a full backup of its new line");
        }
    }
    let names: Vec<&str> = sets.iter().zip(picked).map(|(s, i)| &s.pasts[*i].line.name[..]).collect();
    let known: BTreeSet<String> = sets.iter().zip(picked).flat_map(|(s, i)| s.shards(*i, t)).collect();
    for shard in known.iter().filter(|k| !names.contains(&&k[..])) {
        println!("WARNING: around that moment the cluster had the shard {shard}, and none of these places is of it. Without it, what it held is missing");
    }
    println!("Restore each of them to it:");
    let lines: Vec<&Line> = sets.iter().zip(picked).map(|(s, i)| &s.pasts[*i].line).collect();
    sets.iter().zip(&lines).for_each(|(s, l)| s.tell(l, t));
    if lines.iter().filter(|l| l.part == "config").count() != 1 {
        println!("WARNING: a cluster needs one set of config servers and all its shards, from the same moment. Is one missing here?");
    }
    Ok(())
}
