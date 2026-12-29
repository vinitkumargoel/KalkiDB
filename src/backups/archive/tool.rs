//! `kalkidb backup`: what is in an archive, and whether all of it is still what was written.
use super::*;

const HELP: &str = "kalkidb backup: looks at what a server saves with --backupTo

  kalkidb backup list --from <place>     the full backups, and which moments can be brought back
  kalkidb backup verify --from <place>   reads everything to see that nothing is damaged or missing. Ends with 0 if all is
                                         well, and with 2 if not
  --backupKey <file>                     the secret, if the backup is encrypted

  kalkidb backup common --from <place> --from <place> ...
                                         for a sharded cluster, whose config servers and shards have a place each: the newest
                                         moment that all of them can be brought back to, and the commands for that
  --before <moment>                      whether they can be brought back to this moment: a time with its zone, or a ts

kalkidb restore --help says how to bring it back.";

fn time(ms: i64) -> String {
    crate::types::date_format::iso(ms / 1000 * 1000, "").map_or(String::new(), |s| format!("{} {} UTC", &s[..10], &s[11..19]))
}
fn moment(s: &Stamp) -> String {
    time((s.ts >> 32) as i64 * 1000)
}
fn size(n: u64) -> String {
    match n {
        0..10_000 => format!("{n} bytes"),
        0..10_000_000 => format!("{} KB", n / 1000),
        0..10_000_000_000 => format!("{} MB", n / 1_000_000),
        _ => format!("{} GB", n / 1_000_000_000),
    }
}

pub fn command(mut args: impl Iterator<Item = String>) {
    let what = args.next().unwrap_or_default();
    if matches!(&what[..], "" | "--help" | "-h") {
        return println!("{HELP}");
    }
    let (mut from, mut keys, mut before) = (vec![], vec![], None);
    while let Some(a) = args.next() {
        let (k, v) = a.split_once('=').map_or((&a[..], None), |(k, v)| (k, Some(v.to_string())));
        let mut val = || v.clone().or_else(|| args.next()).unwrap_or_else(|| crate::base::stop::quit(format!("backup: {k} needs a value")));
        match k {
            "--from" => from.push(val()),
            "--before" if what == "common" => before = Some(crate::backups::restore::cluster_moment(&val()).unwrap_or_else(|e| crate::base::stop::quit(e))),
            "--backupKey" => {
                let file = val();
                keys.push((Key::read(&file).unwrap_or_else(|e| crate::base::stop::quit(e)), file));
            }
            "--help" | "-h" => return println!("{HELP}"),
            _ => crate::base::stop::quit(format!("backup: unknown option {k}\n\n{HELP}")),
        }
    }
    if from.is_empty() {
        crate::base::stop::quit(format!("backup: --from is missing\n\n{HELP}"));
    }
    if what != "common" && (from.len() > 1 || keys.len() > 1) || keys.len() > 1 && keys.len() != from.len() {
        crate::base::stop::quit(format!("backup: {}", if what == "common" { "give one --backupKey for all, or one for each --from in the same order" } else { "give one place at a time" }));
    }
    let open = |i: usize| match Archive::open(&from[i], keys.get(i).or(keys.first()).map(|k| k.0.clone())) {
        Ok(Some(a)) => Arc::new(a),
        Ok(None) => crate::base::stop::quit(format!("{} holds no backup", from[i])),
        Err(e) => crate::base::stop::quit(e),
    };
    if what == "common" {
        let all = (0..from.len()).map(|i| Of { at: from[i].clone(), key: keys.get(i).or(keys.first()).map(|k| k.1.clone()), archive: open(i) }).collect();
        return common(all, before).unwrap_or_else(|e| crate::base::stop::quit(e));
    }
    let (a, from) = (open(0), &from[0]);
    let r = match &what[..] {
        "list" => list(&a),
        "verify" => verify(&a).map(|bad| {
            if bad > 0 {
                std::process::exit(2)
            }
        }),
        _ => crate::base::stop::quit(format!("backup: {what} is none of list, verify and common\n\n{HELP}")),
    };
    r.unwrap_or_else(|e| crate::base::stop::quit(format!("{from}: {e}")));
}
/// The stretches of time in which any moment can be brought back: from the end of a full backup to where the changes after it end.
fn spans(fulls: &[Full], parts: &[Part]) -> Vec<(Stamp, Stamp)> {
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
struct Of {
    at: String,
    key: Option<String>,
    archive: Arc<Archive>,
}
/// Finds a moment that all sets of a cluster can be brought back to, or sees whether they can be to this one.
///
/// Every message in a cluster carries the newest optime its sender knows, and whoever gets it writes only later ones. So what is
/// from before one optime on all sets never lacks what it came from: it is what the cluster would have if all of it had lost
/// power at that moment.
fn common(all: Vec<Of>, before: Option<u64>) -> io::Result<()> {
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
fn list(a: &Archive) -> io::Result<()> {
    let lines = a.lines()?;
    if lines.is_empty() {
        println!("Nothing has been saved yet.");
    }
    for (i, l) in lines.iter().enumerate() {
        let (fulls, parts) = (a.fulls(&l.id)?, a.parts(&l.id)?);
        let (told, spans) = (a.told(&l.id), spans(&fulls, &parts));
        let name = if l.name.is_empty() { "a server without a replica set".into() } else { format!("replica set {}", l.name) };
        println!("{}Line {}, {name}, since {}{}", if i > 0 { "\n" } else { "" }, l.id, time(l.began), if lines.len() > 1 && i + 1 == lines.len() { " (the newest)" } else { "" });
        println!("  Any moment can be brought back:");
        for (n, (from, to)) in spans.iter().enumerate() {
            // nothing has changed since the last change that was saved
            let to = if n + 1 == spans.len() && parts.last().is_none_or(|p| p.to.ts <= to.ts) { time(told.max((to.ts >> 32) as i64 * 1000)) } else { moment(to) };
            println!("    from {} to {to}", moment(from));
        }
        if spans.is_empty() {
            println!("    none{}", if fulls.is_empty() { ": there is no full backup yet" } else { ", only the full backups: the server runs without --replSet" });
        }
        println!("  Full backups: {}", fulls.len());
        for f in &fulls {
            let bytes = a.vault.get_doc(&f.name).map(|d| size(opt_int(&d, "bytes", 0) as u64)).unwrap_or_else(|e| format!("can't be read: {e}"));
            println!("    {}  {bytes}", time(f.wall));
        }
        println!("  Changes: {} in {} files", size(parts.iter().map(|p| p.bytes).sum()), parts.len());
    }
    let files = a.vault.place.list("files/")?;
    println!("\nData files in all: {} in {} files. Those that several full backups share are there once.", size(files.iter().map(|f| f.bytes).sum()), files.len());
    Ok(())
}
/// Returns how much is wrong.
fn verify(a: &Arc<Archive>) -> io::Result<usize> {
    let (start, mut bad, mut bytes) = (Instant::now(), 0, 0);
    let mut say = |m: String| {
        bad += 1;
        println!("DAMAGED: {m}");
    };
    // each file once, and which backups need it
    let mut needed: HashMap<String, (Piece, Vec<String>)> = HashMap::new();
    let (mut nfulls, mut nparts) = (0, 0);
    for l in a.lines()? {
        let (fulls, parts) = (a.fulls(&l.id)?, a.parts(&l.id)?);
        for f in &fulls {
            nfulls += 1;
            match a.pieces(&f.name) {
                Ok(p) => p.into_iter().for_each(|p| needed.entry(p.name.clone()).or_insert((p, vec![])).1.push(time(f.wall))),
                Err(e) if passes(&e) => say(format!("the full backup of {}: {e}", time(f.wall))),
                Err(e) => return Err(e),
            }
        }
        let mut ahead = a.ahead(parts.iter().map(|p| p.name.clone()).collect());
        for p in &parts {
            nparts += 1;
            match ahead.next().unwrap() {
                Ok(b) => {
                    bytes += b.len() as u64;
                    let good = records::get_recs(&b).is_ok_and(|r| r.last().and_then(|r| r.stamp()).is_some_and(|s| order(&s) == order(&p.to)));
                    if !good {
                        say(format!("the changes from {} to {}: they are not what the name says", moment(&p.from), moment(&p.to)));
                    }
                }
                Err(e) if passes(&e) => say(format!("the changes from {} to {}: {e}", moment(&p.from), moment(&p.to))),
                Err(e) => return Err(e),
            }
        }
        for w in spans(&fulls, &parts).windows(2) {
            println!("Note: no moment between {} and {} can be brought back: those changes were never saved", moment(&w[0].1), moment(&w[1].0));
        }
    }
    let n = needed.len();
    for (name, (p, of)) in needed {
        let mut o = Counted {
            from: match a.vault.get(&object_of(&name)) {
                Err(e) if passes(&e) => {
                    say(format!("{}, which the full backups of {} need: {e}", p.file, of.join(", ")));
                    continue;
                }
                r => r?,
            },
            n: 0,
        };
        match a.vault.name_of(&mut o) {
            Ok(x) if x == name && o.n == p.bytes => {}
            Ok(_) => say(format!("{}, which the full backups of {} need, is not what was saved", p.file, of.join(", "))),
            Err(e) if passes(&e) => say(format!("{}, which the full backups of {} need: {e}", p.file, of.join(", "))),
            Err(e) => return Err(e),
        }
        bytes += o.n;
    }
    println!(
        "Read {} of data in {:.1} s: {nfulls} full backups in {n} files, and {nparts} files with changes. {}",
        size(bytes),
        start.elapsed().as_secs_f64(),
        if bad == 0 { "All is as it was written.".into() } else { format!("{bad} of them are damaged.") }
    );
    Ok(bad)
}
/// Is it about this one object, so that the others can still be looked at?
fn passes(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::NotFound)
}
struct Counted<R> {
    from: R,
    n: u64,
}
impl<R: Read> Read for Counted<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.from.read(b)?;
        self.n += n as u64;
        Ok(n)
    }
}
