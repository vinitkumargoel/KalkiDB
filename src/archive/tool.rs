//! `kalkidb backup`: what is in an archive, and whether all of it is still what was written.
use super::*;

const HELP: &str = "kalkidb backup: looks at what a server saves with --backupTo

  kalkidb backup list --from <place>     the full backups, and which moments can be brought back
  kalkidb backup verify --from <place>   reads everything to see that nothing is damaged or missing. Ends with 0 if all is
                                         well, and with 2 if not
  --backupKey <file>                     the secret, if the backup is encrypted

kalkidb restore --help says how to bring it back.";

fn time(ms: i64) -> String {
    crate::date_format::iso(ms / 1000 * 1000, "").map_or(String::new(), |s| format!("{} {} UTC", &s[..10], &s[11..19]))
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
    let (mut from, mut key) = (None, None);
    while let Some(a) = args.next() {
        let (k, v) = a.split_once('=').map_or((&a[..], None), |(k, v)| (k, Some(v.to_string())));
        let mut val = || v.clone().or_else(|| args.next()).unwrap_or_else(|| crate::fail(format!("backup: {k} needs a value")));
        match k {
            "--from" => from = Some(val()),
            "--backupKey" => key = Some(Key::read(&val()).unwrap_or_else(|e| crate::fail(e))),
            "--help" | "-h" => return println!("{HELP}"),
            _ => crate::fail(format!("backup: unknown option {k}\n\n{HELP}")),
        }
    }
    let from = from.unwrap_or_else(|| crate::fail(format!("backup: --from is missing\n\n{HELP}")));
    let a = match Archive::open(&from, key) {
        Ok(Some(a)) => Arc::new(a),
        Ok(None) => crate::fail(format!("{from} holds no backup")),
        Err(e) => crate::fail(e),
    };
    let r = match &what[..] {
        "list" => list(&a),
        "verify" => verify(&a).map(|bad| {
            if bad > 0 {
                std::process::exit(2)
            }
        }),
        _ => crate::fail(format!("backup: {what} is neither list nor verify\n\n{HELP}")),
    };
    r.unwrap_or_else(|e| crate::fail(format!("{from}: {e}")));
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
                    let good = pull::get_recs(&b).is_ok_and(|r| r.last().and_then(|r| r.stamp()).is_some_and(|s| order(&s) == order(&p.to)));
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
        let mut o = Counted { from: match a.vault.get(&object_of(&name)) {
            Err(e) if passes(&e) => {
                say(format!("{}, which the full backups of {} need: {e}", p.file, of.join(", ")));
                continue;
            }
            r => r?,
        }, n: 0 };
        match a.vault.name_of(&mut o) {
            Ok(x) if x == name && o.n == p.bytes => {}
            Ok(_) => say(format!("{}, which the full backups of {} need, is not what was saved", p.file, of.join(", "))),
            Err(e) if passes(&e) => say(format!("{}, which the full backups of {} need: {e}", p.file, of.join(", "))),
            Err(e) => return Err(e),
        }
        bytes += o.n;
    }
    println!("Read {} of data in {:.1} s: {nfulls} full backups in {n} files, and {nparts} files with changes. {}", size(bytes), start.elapsed().as_secs_f64(), if bad == 0 { "All is as it was written.".into() } else { format!("{bad} of them are damaged.") });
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
