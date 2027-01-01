//! `kalkidb backup`: what is in an archive, and whether all of it is still what was written.
use crate::backups::archive::{Archive, Full, Line, Piece, cut_off, object_of, spans};
use crate::backups::common::{Place, common};
use crate::backups::from_archive::later;
use crate::backups::moment::{Before, second_of};
use crate::backups::vault::Key;
use crate::backups::volumes::{self, Joined, Saved};
use crate::base::stop::quit;
use crate::replication::member::{get_stamp, order};
use crate::replication::records;
use crate::storage::blobs::sound;
use crate::storage::log::Stamp;
use crate::types::bson::*;
use std::collections::HashMap;
use std::io::{self, BufReader, Read};
use std::sync::Arc;
use std::time::Instant;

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

pub(super) fn time(ms: i64) -> String {
    crate::types::date_format::iso(ms / 1000 * 1000, "").map_or(String::new(), |s| format!("{} {} UTC", &s[..10], &s[11..19]))
}
fn moment(s: &Stamp) -> String {
    time(second_of(s))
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
        let mut val = || v.clone().or_else(|| args.next()).unwrap_or_else(|| quit(format!("backup: {k} needs a value")));
        match k {
            "--from" => from.push(val()),
            "--before" if what == "common" => {
                let at = Before::parse(&val()).unwrap_or_else(|e| quit(e));
                before = Some(at);
            }
            "--backupKey" => {
                let file = val();
                keys.push((Key::read(&file).unwrap_or_else(|e| quit(e)), file));
            }
            "--help" | "-h" => return println!("{HELP}"),
            _ => quit(format!("backup: unknown option {k}\n\n{HELP}")),
        }
    }
    if from.is_empty() {
        quit(format!("backup: --from is missing\n\n{HELP}"));
    }
    if what != "common" && (from.len() > 1 || keys.len() > 1) || keys.len() > 1 && keys.len() != from.len() {
        quit(format!("backup: {}", if what == "common" { "give one --backupKey for all, or one for each --from in the same order" } else { "give one place at a time" }));
    }
    let open = |i: usize| match Archive::open(&from[i], keys.get(i).or(keys.first()).map(|k| k.0.clone())) {
        Ok(Some(a)) => Arc::new(a),
        Ok(None) => quit(format!("{} holds no backup", from[i])),
        Err(e) => quit(e),
    };
    if what == "common" {
        let all = (0..from.len()).map(|i| Place { at: from[i].clone(), key: keys.get(i).or(keys.first()).map(|k| k.1.clone()), archive: open(i) }).collect();
        return common(all, before).unwrap_or_else(|e| quit(e));
    }
    let (a, from) = (open(0), &from[0]);
    let r = match &what[..] {
        "list" => list(&a),
        "verify" => verify(&a).map(|bad| {
            if bad > 0 {
                std::process::exit(2)
            }
        }),
        _ => quit(format!("backup: {what} is none of list, verify and common\n\n{HELP}")),
    };
    r.unwrap_or_else(|e| quit(format!("{from}: {e}")));
}
fn list(a: &Archive) -> io::Result<()> {
    let lines = a.lines()?;
    if lines.is_empty() {
        println!("Nothing has been saved yet.");
    }
    for (i, l) in lines.iter().enumerate() {
        let said = a.saved_to(&l.id).unwrap_or(None);
        let (fulls, parts) = (a.fulls(&l.id)?, a.parts(&l.id)?);
        let (told, spans) = (a.told(&l.id), spans(&fulls, &parts));
        let cut = cut_off(&spans, &parts, said);
        let name = if l.name.is_empty() { "a server without a replica set".into() } else { format!("replica set {}", l.name) };
        println!("{}Line {}, {name}, since {}{}", if i > 0 { "\n" } else { "" }, l.id, time(l.began), if lines.len() > 1 && i + 1 == lines.len() { " (the newest)" } else { "" });
        println!("  Any moment can be brought back:");
        for (n, s) in spans.iter().enumerate() {
            // nothing has changed since the last change that was saved
            let to = if n + 1 == spans.len() && cut.is_none() { time(told.max(second_of(&s.to))) } else { moment(&s.to) };
            println!("    from {} to {to}", moment(&s.from));
        }
        if i + 1 == lines.len() {
            later(a, &lines, l)?.iter().for_each(|m| println!("  {m}"));
        }
        for p in a.leaps(&l.id)? {
            println!("  Note: the clock of the server was set back from {} to {}. Times between these came twice: restore says what to give instead. Moments shown here can be from the time when it was ahead", time(p.before), time(p.after));
        }
        if let (Some(c), Some(s)) = (&cut, spans.last()) {
            println!("  This is not the newest data: changes between {} and {} are missing, and no full backup has been made since", moment(&s.to), moment(c));
        }
        if spans.is_empty() {
            println!("    none{}", if fulls.is_empty() { ": there is no full backup yet" } else { ", only the full backups: the server runs without --replSet" });
        }
        if let Some(w) = a.whole(&l.id).filter(|w| parts.last().is_some_and(|p| p.to.ts > w.ts)) {
            println!("  Not all stored files are there yet: some that changed after {} may lack their content", moment(&w));
        }
        if said.is_none() && !parts.is_empty() {
            println!("  WARNING: what says how far this line goes is missing. If its newest changes are missing too, nothing else tells");
        }
        println!("  Full backups: {}", fulls.len());
        let mut ahead = 0;
        for f in &fulls {
            let d = a.vault.get_doc(&f.name);
            if let Some(s) = d.as_ref().ok().map(|d| get_stamp(d, "end")).filter(|s| s.ts > 0 && s.wall > 0) {
                ahead = (second_of(&s) - s.wall) / 1000;
            }
            let bytes = d.map(|d| size(opt_int(&d, "bytes", 0) as u64)).unwrap_or_else(|e| format!("can't be read: {e}"));
            println!("    {}  {bytes}", time(f.wall));
        }
        if ahead > 5 {
            println!("  Note: the moments above are {ahead} seconds ahead of this server's clock. The clock of another server of the cluster is ahead, or this one's was");
        }
        println!("  Changes: {} in {} files", size(parts.iter().map(|p| p.bytes).sum()), parts.len());
    }
    let volumes = volumes::all(a)?;
    if !volumes.is_empty() {
        println!("\nStored files: {} in {} volumes, before they are packed. Each byte of them is there once.", size(volumes.values().flatten().map(|r| r.to - r.from).sum()), volumes.len());
    }
    let files = a.vault.place.list("files/")?;
    println!("\nData files in all: {} in {} files. Those that several full backups share are there once.", size(files.iter().map(|f| f.bytes).sum()), files.len());
    Ok(())
}
/// Reads everything there is, and says what is not as it was written.
struct Check<'a> {
    archive: &'a Arc<Archive>,
    /// How much is wrong.
    bad: usize,
    bytes: u64,
    fulls: usize,
    parts: usize,
    /// Each file once, by its name, and the full backups that need it, by the names of their objects.
    needed: HashMap<String, (Piece, Vec<String>)>,
    /// Volumes of stored files.
    volumes: usize,
}
/// Returns how much is wrong.
fn verify(a: &Arc<Archive>) -> io::Result<usize> {
    let start = Instant::now();
    let mut c = Check { archive: a, bad: 0, bytes: 0, fulls: 0, parts: 0, needed: HashMap::new(), volumes: 0 };
    let (lines, bad) = a.all_lines()?;
    bad.into_iter().for_each(|m| c.wrong(m));
    for l in &lines {
        c.line(l)?;
    }
    if c.bad == 0 && c.fulls == 0 && !a.vault.place.list("files/")?.is_empty() {
        c.wrong("there are data files, but no full backup that says what they are".into());
    }
    c.files()?;
    c.stored()?;
    println!(
        "Read {} of data in {:.1} s: {} full backups in {} files, {} files with changes{}. {}",
        size(c.bytes),
        start.elapsed().as_secs_f64(),
        c.fulls,
        c.needed.len(),
        c.parts,
        if c.volumes > 0 { format!(", and {} volumes of stored files", c.volumes) } else { String::new() },
        if c.fulls == 0 && c.bad == 0 { "There is no full backup yet, so nothing can be brought back.".into() } else if c.bad == 0 { "All is as it was written.".into() } else { format!("{} of them are damaged.", c.bad) }
    );
    Ok(c.bad)
}
impl Check<'_> {
    /// Notes what is wrong, if it is about one object, so that the others can still be looked at. `of`: the objects that it belongs to.
    fn note<T>(&mut self, of: &[String], what: impl FnOnce() -> String, r: io::Result<T>) -> io::Result<Option<T>> {
        match r {
            Ok(x) => Ok(Some(x)),
            // a server that still writes to the backup deletes what is too old
            Err(e) if e.kind() == io::ErrorKind::NotFound && self.is_over(of)? => Ok(None),
            Err(e) if matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::NotFound) => {
                self.wrong(format!("{}: {e}", what()));
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
    /// Have all these objects been deleted since they were listed?
    fn is_over(&self, of: &[String]) -> io::Result<bool> {
        for n in of {
            if self.archive.vault.place.list(&n[..=n.rfind('/').unwrap_or(0)])?.iter().any(|i| i.name == *n) {
                return Ok(false);
            }
        }
        Ok(!of.is_empty())
    }
    fn wrong(&mut self, m: String) {
        self.bad += 1;
        println!("DAMAGED: {m}");
    }
    /// The changes of a line, and the lists of its full backups.
    fn line(&mut self, l: &Line) -> io::Result<()> {
        let a = self.archive;
        let said = self.note(&[], || format!("what says how far the changes of line {} have been saved", l.id), a.saved_to(&l.id))?;
        let (fulls, parts) = (a.fulls(&l.id)?, a.parts(&l.id)?);
        if said.is_some_and(|s| s.is_none()) && (!parts.is_empty() || fulls.iter().any(|f| f.end.ts > 0)) {
            self.wrong(format!("what says how far the changes of line {} have been saved is missing", l.id));
        }
        for f in &fulls {
            self.fulls += 1;
            let pieces = self.note(std::slice::from_ref(&f.name), || format!("the full backup of {}", time(f.wall)), a.pieces(&f.name))?;
            for p in pieces.unwrap_or_default() {
                self.needed.entry(p.name.clone()).or_insert((p, vec![])).1.push(f.name.clone());
            }
            self.note(std::slice::from_ref(&f.name), || format!("the full backup of {}, or the changes after it", time(f.wall)), volumes::needed(a, &l.id, f))?;
        }
        for (p, b) in parts.iter().zip(a.ahead(parts.iter().map(|p| p.name.clone()).collect())) {
            self.parts += 1;
            let what = || format!("the changes from {} to {}", moment(&p.from), moment(&p.to));
            let Some(b) = self.note(std::slice::from_ref(&p.name), what, b)? else { continue };
            self.bytes += b.len() as u64;
            let good = records::get_recs(&b).is_ok_and(|r| r.last().and_then(|r| r.stamp()).is_some_and(|s| order(&s) == order(&p.to)));
            if !good {
                self.wrong(format!("{}: they are not what the name says", what()));
            }
        }
        let spans = spans(&fulls, &parts);
        if let (Some(to), Some(s)) = (cut_off(&spans, &parts, said.flatten()), spans.last()) {
            self.wrong(format!("the newest data can't be brought back: changes between {} and {} are missing, and no full backup has been made since", moment(&s.to), moment(&to)));
        }
        for w in spans.windows(2) {
            println!("Note: no moment between {} and {} can be brought back: those changes are not in the backup. The full backup after them has what they did", moment(&w[0].to), moment(&w[1].from));
        }
        Ok(())
    }
    /// The files that the full backups need.
    fn files(&mut self) -> io::Result<()> {
        let a = self.archive;
        let needed = std::mem::take(&mut self.needed);
        for (name, (p, of)) in &needed {
            let what = || format!("{}, which the full backups of {} need", p.file, of.iter().filter_map(|n| Full::read(n.clone())).map(|f| time(f.wall)).collect::<Vec<_>>().join(", "));
            if !p.is_named() {
                self.wrong(what());
                continue;
            }
            let Some(from) = self.note(of, what, a.vault.get(&object_of(name)))? else { continue };
            let mut from = Counted { from, n: 0 };
            let is = a.vault.name_of(&mut from);
            self.bytes += from.n;
            if self.note(of, what, is)?.is_some_and(|x| x != *name || from.n != p.bytes) {
                self.wrong(format!("{}, is not what was saved", what()));
            }
        }
        self.needed = needed;
        Ok(())
    }
    /// The content of stored files: all of it, as also the changes need it.
    fn stored(&mut self) -> io::Result<()> {
        let a = self.archive;
        // (the lists first: a volume is written before the list that tells of it)
        let lists = volumes::lists(a)?;
        for (id, ranges) in volumes::all(a)? {
            self.volumes += 1;
            let s = Saved { ranges };
            let names: Vec<String> = s.ranges.iter().map(|r| r.name.clone()).collect();
            let what = || format!("volume {id:016x} of the stored files");
            if !s.whole() {
                self.wrong(format!("{}: there are only {} bytes of it without a gap", what(), s.end()));
                continue;
            }
            self.bytes += s.end();
            let mut has = vec![];
            let Some(found) = self.note(&names, what, sound(id, &mut BufReader::with_capacity(1 << 20, Joined::new(a, &s)), &mut |p| has.push(p)))? else { continue };
            if let Some(m) = volumes::wrong_list(a, lists.get(&id).map_or(&[], |l| &l[..]), s.end(), &has)? {
                self.wrong(format!("the list of {}: {m}", what()));
            }
            // it is what was sent, as each chunk in the archive has a proof of its own
            if !found.bad.is_empty() {
                println!("Note: {} has {} damaged places, the first at byte {}. They were there when it was saved: a crash may leave some that belong to no file", what(), found.bad.len(), found.bad[0]);
            }
        }
        Ok(())
    }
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
