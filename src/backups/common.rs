//! `kalkidb backup common`: the moment that all sets of a sharded cluster can be brought back to.
//!
//! Every message in a cluster carries the newest optime its sender knows, and whoever gets it writes only later ones. So what is
//! from before one optime on all sets never lacks what it came from: it is what the cluster would have if all of it had lost
//! power at that moment.
use crate::backups::archive::{Archive, Line, Span, spans, wrong};
use crate::backups::tool::time;
use std::io;
use std::sync::Arc;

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
impl Moments {
    fn have(&self, t: u64) -> bool {
        (self.first..=self.last).contains(&t)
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
    moments: Vec<Moments>,
}
struct Set {
    at: String,
    key: Option<String>,
    /// The newest one first, which has some moments.
    pasts: Vec<Past>,
}
impl Set {
    fn read(p: Place) -> io::Result<Set> {
        let mut pasts = vec![];
        for line in p.archive.lines()?.into_iter().rev() {
            let moments = spans(&p.archive.fulls(&line.id)?, &p.archive.parts(&line.id)?).iter().map(Moments::from).collect();
            pasts.push(Past { line, moments });
        }
        if pasts.first().is_none_or(|x| x.moments.is_empty()) {
            return Err(wrong(format!("{} holds no full backup yet with the changes after it", p.at)));
        }
        Ok(Set { at: p.at, key: p.key, pasts })
    }
    /// Which of its histories restore takes for a moment: the newest one that goes back far enough. It must have that moment.
    fn pick(&self, t: u64) -> io::Result<usize> {
        let Some(i) = self.pasts.iter().position(|p| p.moments.first().is_some_and(|m| m.first <= t)) else {
            return Err(wrong(format!("{} holds no full backup from before {}. If that shard was added later, leave it out", self.at, ts(t))));
        };
        let moments = &self.pasts[i].moments;
        if !moments.iter().any(|m| m.have(t)) {
            let to = moments.iter().map(|m| m.last).filter(|x| *x < t).max().unwrap_or(t);
            return Err(wrong(format!("{} does not have all changes up to {}, only those before {} ({})", self.at, ts(t), ts(to), at(to))));
        }
        Ok(i)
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
/// The moments that all sets have in the newest of their histories.
fn shared(sets: &[Set]) -> Vec<Moments> {
    let mut both = sets[0].pasts[0].moments.clone();
    for s in &sets[1..] {
        let theirs = &s.pasts[0].moments;
        both = both.iter().flat_map(|a| theirs.iter().map(|b| Moments { first: a.first.max(b.first), last: a.last.min(b.last) })).filter(|m| m.first <= m.last).collect();
    }
    both
}
/// Finds a moment that all sets of a cluster can be brought back to, or sees whether they can be to this one.
pub(super) fn common(all: Vec<Place>, before: Option<u64>) -> io::Result<()> {
    let sets = all.into_iter().map(Set::read).collect::<io::Result<Vec<Set>>>()?;
    let both = shared(&sets);
    let Some(t) = before.or(both.last().map(|m| m.last)) else {
        return Err(wrong("there is no moment yet that all of these can be brought back to: each needs a full backup, and the changes up to the newest of those"));
    };
    println!("{}  {} (--before {})", if before.is_some() { "The moment asked for:                      " } else { "The newest moment that all have in common: " }, at(t), ts(t));
    println!("Any moment can be brought back:");
    both.iter().for_each(|m| println!("  from {} to {}", at(m.first), at(m.last)));
    if both.is_empty() {
        println!("  none that all of them have");
    }
    let picked = sets.iter().map(|s| s.pick(t)).collect::<io::Result<Vec<usize>>>()?;
    if picked.contains(&0)
        && let Some(i) = picked.iter().position(|i| *i > 0)
    {
        return Err(wrong(format!(
            "{} has begun a new line after {}, and others had not: they would be of different histories. Use a moment after {}",
            sets[i].at,
            ts(t),
            ts(sets.iter().map(|s| s.pasts[0].moments[0].first).max().unwrap())
        )));
    }
    println!("Restore each of them to it:");
    let lines: Vec<&Line> = sets.iter().zip(&picked).map(|(s, i)| &s.pasts[*i].line).collect();
    sets.iter().zip(&lines).for_each(|(s, l)| s.tell(l, t));
    if lines.iter().filter(|l| l.part == "config").count() != 1 {
        println!("WARNING: a cluster needs one set of config servers and all its shards, from the same moment. Is one missing here?");
    }
    Ok(())
}
