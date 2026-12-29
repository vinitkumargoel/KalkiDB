//! `kalkidb backup common`: the moment that all sets of a sharded cluster can be brought back to.
use crate::backups::archive::{Archive, Full, Part, chain, wrong};
use crate::backups::tool::time;
use crate::storage::log::Stamp;
use std::io::{self};
use std::sync::Arc;

/// The stretches of time in which any moment can be brought back: from the end of a full backup to where the changes after it end.
pub(super) fn spans(fulls: &[Full], parts: &[Part]) -> Vec<(Stamp, Stamp)> {
    let mut v: Vec<(Stamp, Stamp)> = vec![];
    for f in fulls.iter().filter(|f| f.end.ts > 0) {
        let end = chain(parts, f.end).1;
        match v.last_mut() {
            Some(l) if l.1.ts >= f.end.ts => l.1 = if end.ts > l.1.ts { end } else { l.1 },
            _ => v.push((f.end, end)),
        }
    }
    v
}
/// The place of one replica set of a cluster.
pub(super) struct Of {
    pub(super) at: String,
    pub(super) key: Option<String>,
    pub(super) archive: Arc<Archive>,
}
/// Finds a moment that all sets of a cluster can be brought back to, or sees whether they can be to this one.
///
/// Every message in a cluster carries the newest optime its sender knows, and whoever gets it writes only later ones. So what is
/// from before one optime on all sets never lacks what it came from: it is what the cluster would have if all of it had lost
/// power at that moment.
pub(super) fn common(all: Vec<Of>, before: Option<u64>) -> io::Result<()> {
    let ts = |t: u64| format!("{}:{}", t >> 32, t as u32);
    let at = |t: u64| time((t >> 32) as i64 * 1000);
    // of each set its lines, the newest first, with the stretches in which any moment can be brought back
    let mut sets = vec![];
    for o in &all {
        let mut v = vec![];
        for l in o.archive.lines()?.into_iter().rev() {
            let s = spans(&o.archive.fulls(&l.id)?, &o.archive.parts(&l.id)?);
            v.push((l, s));
        }
        if v.first().is_none_or(|x| x.1.is_empty()) {
            return Err(wrong(format!("{} holds no full backup yet with the changes after it", o.at)));
        }
        sets.push(v);
    }
    // a moment is the first optime left out
    let ends = |s: &(Stamp, Stamp)| (s.0.ts + 1, s.1.ts + 1);
    let mut both: Vec<(u64, u64)> = sets[0][0].1.iter().map(ends).collect();
    for s in &sets[1..] {
        both = both.iter().flat_map(|a| s[0].1.iter().map(ends).map(|b| (a.0.max(b.0), a.1.min(b.1)))).filter(|x| x.0 <= x.1).collect();
    }
    let Some(t) = before.or(both.last().map(|x| x.1)) else {
        return Err(wrong("there is no moment yet that all of these can be brought back to: each needs a full backup, and the changes up to the newest of those"));
    };
    println!("{}  {} (--before {})", if before.is_some() { "The moment asked for:                      " } else { "The newest moment that all have in common: " }, at(t), ts(t));
    println!("Any moment can be brought back:");
    both.iter().for_each(|(a, b)| println!("  from {} to {}", at(*a), at(*b)));
    if both.is_empty() {
        println!("  none that all of them have");
    }
    let (mut say, mut picked) = (vec![], vec![]);
    for (o, lines) in all.iter().zip(&sets) {
        // restore takes the newest line that goes back far enough
        let Some(i) = lines.iter().position(|(_, s)| s.first().is_some_and(|s| s.0.ts < t)) else {
            return Err(wrong(format!("{} holds no full backup from before {}. If that shard was added later, leave it out", o.at, ts(t))));
        };
        let (l, s) = &lines[i];
        if !s.iter().map(ends).any(|x| x.0 <= t && t <= x.1) {
            let to = s.iter().map(|s| s.1.ts + 1).filter(|x| *x < t).max().unwrap_or(t);
            return Err(wrong(format!("{} does not have all changes up to {}, only those before {} ({})", o.at, ts(t), ts(to), at(to))));
        }
        picked.push(i);
        say.push(format!(
            "  {}  replica set {}, {}",
            o.at,
            l.name,
            match &l.part[..] {
                "config" => "the config servers",
                "shard" => "a shard",
                _ => "not in a cluster when its backup began",
            }
        ));
        say.push(format!(
            "    kalkidb restore --from {}{}{} --before {} --dbpath <new directory>",
            o.at,
            if lines.len() > 1 { format!(" --line {}", l.id) } else { String::new() },
            o.key.as_ref().map_or(String::new(), |k| format!(" --backupKey {k}")),
            ts(t)
        ));
    }
    if picked.contains(&0) && picked.iter().any(|i| *i > 0) {
        let i = picked.iter().position(|i| *i > 0).unwrap();
        return Err(wrong(format!(
            "{} has begun a new line after {}, and others had not: they would be of different histories. Use a moment after {}",
            all[i].at,
            ts(t),
            ts(sets.iter().map(|s| s[0].1[0].0.ts + 1).max().unwrap())
        )));
    }
    println!("Restore each of them to it:");
    say.iter().for_each(|l| println!("{l}"));
    if sets.iter().zip(&picked).filter(|(s, i)| s[**i].0.part == "config").count() != 1 {
        println!("WARNING: a cluster needs one set of config servers and all its shards, from the same moment. Is one missing here?");
    }
    Ok(())
}
