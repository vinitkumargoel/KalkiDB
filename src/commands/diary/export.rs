//! `kalkidb logs`: puts the lines of one time frame into a single file, to be sent to whoever is to find out what happened, and tells
//! in a few words what such a file holds. The dashboard makes the same file.
use super::{files, id, line_of, tools};
use crate::types::bson::*;
use crate::engine::exec::now_ms;
use crate::base::work;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, IsTerminal, Write as _};
use std::path::{Path, PathBuf};

const HELP: &str = "kalkidb logs: puts the server's log of one time frame into a single file, which can be sent to others

  kalkidb logs --dbpath /data --last 2h
  kalkidb logs --dbpath /data --from 2026-12-29T14:00:00Z --to 2026-12-29T15:30:00Z
  kalkidb logs --read kalkidb-logs.log

It reads files only, so the server may run or not. Values of documents and queries are not in them, but names of databases, collections,
fields, users and programs are, and the addresses of clients.

  --dbpath <dir>     the server's data directory, which has its logs in the directory logs (default: ./data)
  --logDir <dir>     where they are if the server was started with --logDir
  --last <time>      from so long ago until now: 90s, 30m, 2h or 7d (default: 24h)
  --from <moment>    or from this moment on: a time with its zone, such as 2026-12-29T14:00:00Z or 2026-12-29T19:30:00+05:30
  --to <moment>      up to this moment (default: now)
  --out <file>       the file to make, or - for the standard output (default: kalkidb-logs-<from>.log, here)
  --read <file>      make nothing, but say what a file holds: crashes, errors and slow queries, alike ones together";

/// The first characters of a line, up to its time, and how much of the time says when it was, to the millisecond.
const HEAD: &str = "{\"t\":{\"$date\":\"";
const MOMENT: usize = 23;
/// What the time of a line looks like, which can be compared as text.
fn moment(ms: i64) -> String {
    super::time(ms)[..MOMENT].into()
}
fn when(l: &[u8]) -> Option<&[u8]> {
    l.strip_prefix(HEAD.as_bytes())?.get(..MOMENT)
}
fn has(l: &[u8], id: i64) -> bool {
    // (the number stands near the beginning, before anything that a client can have a say in)
    let at = l.len().min(120);
    crate::base::sys::find_bytes(&l[..at], format!("\"id\":{id},").as_bytes()).is_some()
}
/// What was copied.
#[derive(Default)]
pub struct Copied {
    pub lines: u64,
    pub bytes: u64,
    /// There was more than there was room for.
    pub cut: bool,
}
/// Copies the lines from one moment up to another. What was said before of the program, and of collections with slow queries, comes first.
pub fn copy(dir: &Path, from: i64, to: i64, most: u64, o: &mut dyn io::Write) -> io::Result<Copied> {
    let (a, b) = (moment(from), moment(to));
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut done = Copied::default();
    let first = line_of(
        'I',
        "CONTROL",
        id::FRAME,
        "export",
        "The KalkiDB log of a time frame",
        &doc(|o| {
            o.str("version", env!("CARGO_PKG_VERSION"));
            o.date("from", from);
            o.date("to", to);
        }),
    );
    o.write_all(first.as_bytes())?;
    // the server may delete the oldest one meanwhile
    let mut all: Vec<(PathBuf, String, File)> = vec![];
    for p in files(dir)? {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        // kalkidb-2026-12-29T18-19-40.123Z.log
        let begins = format!("{}:{}:{}", &name[8..21], &name[22..24], &name[25..31]);
        match File::open(&p) {
            Ok(f) => all.push((p, begins, f)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", p.display()))),
        }
    }
    let begins: Vec<String> = all.iter().map(|f| f.1.clone()).collect();
    let mut any = false;
    for (i, (_, begin, f)) in all.into_iter().enumerate() {
        // a clock that was set back makes files overlap, so there is some room at both ends
        let over = begins.get(i + 1).is_some_and(|n| n.as_bytes() < moment(from - 60_000).as_bytes());
        if over || begin.as_bytes() > moment(to + 60_000).as_bytes() {
            continue;
        }
        let mut r = BufReader::with_capacity(1 << 20, f);
        // of the lines before the frame
        let (mut run, mut places): (Vec<u8>, BTreeMap<Vec<u8>, Vec<u8>>) = Default::default();
        let mut l = vec![];
        loop {
            l.clear();
            if r.read_until(b'\n', &mut l)? == 0 {
                break;
            }
            if l.last() != Some(&b'\n') {
                l.push(b'\n'); // cut off by a crash
            }
            let Some(t) = when(&l) else { continue };
            if t < a {
                if has(&l, id::RUN) {
                    run.clone_from(&l);
                } else if has(&l, id::COLLECTION) {
                    let at = crate::base::sys::find_bytes(&l, b"\"ns\":").unwrap_or(0);
                    let end = crate::base::sys::find_bytes(&l[at..], b",\"documents\"").unwrap_or(0);
                    places.insert(l[at..at + end].to_vec(), l.clone());
                }
                continue;
            }
            if t >= b {
                continue;
            }
            let before = std::mem::take(&mut run).into_iter().chain(std::mem::take(&mut places).into_values().flatten()).collect::<Vec<_>>();
            if done.bytes + (before.len() + l.len()) as u64 > most {
                done.cut = true;
                return Ok(done);
            }
            o.write_all(&before)?;
            o.write_all(&l)?;
            done.bytes += (before.len() + l.len()) as u64;
            done.lines += 1;
            any = true;
        }
        if !any && !run.is_empty() {
            // nothing was said in that time, but this is who said nothing
            o.write_all(&run)?;
        }
    }
    Ok(done)
}
/// "90s", "30m", "2h", "7d" in milliseconds.
fn span(s: &str) -> Option<i64> {
    let (n, unit) = s.split_at_checked(s.len().checked_sub(1)?)?;
    let unit = match unit {
        "s" => 1000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return None,
    };
    n.parse::<i64>().ok().filter(|n| (1..100_000).contains(n)).map(|n| n * unit)
}
fn read_moment(k: &str, s: &str) -> Result<i64, String> {
    let wrong = || format!("logs: {k} {s}: give a time with its zone, such as 2026-12-29T14:05:00Z or 2026-12-29T19:35:00+05:30");
    // the command may run in another zone than the one meant, so it is not guessed
    let zoned = s.ends_with('Z') || s.get(11..).is_some_and(|x| x.contains(['+', '-']));
    if !zoned || !s.as_bytes().iter().take(4).all(u8::is_ascii_digit) || s.as_bytes().get(4) != Some(&b'-') {
        return Err(wrong());
    }
    work::begin(false, None, vec![]);
    crate::types::date_text::read(s.as_bytes(), None, &crate::types::zone::Zone::Utc).map_err(|_| wrong())
}
pub fn command(args: impl Iterator<Item = String>) {
    run(args).unwrap_or_else(|e| crate::base::stop::quit(e))
}
fn run(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let (mut dir, mut last, mut from, mut to, mut out, mut read) = (None, None, None, None, None, None);
    while let Some(a) = args.next() {
        let (k, v) = a.split_once('=').map_or((&a[..], None), |(k, v)| (k, Some(v.to_string())));
        if matches!(k, "--help" | "-h") {
            println!("{HELP}");
            return Ok(());
        }
        let place = match k {
            "--dbpath" | "--logDir" => &mut dir,
            "--last" => &mut last,
            "--from" => &mut from,
            "--to" => &mut to,
            "--out" => &mut out,
            "--read" => &mut read,
            _ => return Err(format!("logs: unknown option {k}\n\n{HELP}")),
        };
        let v = v.or_else(|| args.next()).ok_or_else(|| format!("logs: {k} needs a value"))?;
        let v = if k == "--dbpath" { Path::new(&v).join(super::DIR).to_string_lossy().into_owned() } else { v };
        if place.replace(v).is_some() {
            return Err(format!("logs: {k} is given twice, or together with what says the same"));
        }
    }
    if let Some(f) = read {
        if dir.is_some() || last.is_some() || from.is_some() || to.is_some() || out.is_some() {
            return Err("logs: --read goes alone".into());
        }
        print!("{}", summary(File::open(&f).map_err(|e| format!("logs: {f}: {e}"))?).map_err(|e| format!("logs: {f}: {e}"))?);
        return Ok(());
    }
    if last.is_some() && (from.is_some() || to.is_some()) {
        return Err("logs: give --last, or --from and --to".into());
    }
    // (a line of this very millisecond belongs to it)
    let end = to.map_or(Ok(now_ms() + 1), |t| read_moment("--to", &t))?;
    let begin = match (from, last) {
        (Some(f), _) => read_moment("--from", &f)?,
        (_, l) => {
            let l = l.unwrap_or_else(|| "24h".into());
            end - span(&l).ok_or_else(|| format!("logs: --last {l}: give a number with s, m, h or d, such as 2h"))?
        }
    };
    if begin >= end {
        return Err("logs: the time frame ends before it begins".into());
    }
    let dir = PathBuf::from(dir.unwrap_or_else(|| Path::new("data").join(super::DIR).to_string_lossy().into_owned()));
    let there = files(&dir).map_err(|e| format!("logs: {}: {e}. --dbpath names the server's data directory, and --logDir the one it was given for its logs", dir.display()))?;
    if there.is_empty() {
        return Err(format!("logs: there are no log files in {}", dir.display()));
    }
    let out = out.unwrap_or_else(|| format!("kalkidb-logs-{}Z.log", moment(begin)[..19].replace(':', "-")));
    let done = if out == "-" {
        let o = io::stdout();
        if o.is_terminal() {
            return Err("logs: --out - is for a pipe or a file, as in kalkidb logs --out - > file.log".into());
        }
        let mut o = BufWriter::new(o.lock());
        copy(&dir, begin, end, u64::MAX, &mut o).and_then(|d| beside(begin, end, &mut o).and_then(|_| o.flush()).map(|_| d))
    } else {
        let f = crate::base::sys::private_to_add(Path::new(&out))
            .map_err(|e| if e.kind() == io::ErrorKind::AlreadyExists { format!("logs: {out} is there already: --out names another file") } else { format!("logs: {out}: {e}") })?;
        let mut o = BufWriter::new(f);
        copy(&dir, begin, end, u64::MAX, &mut o).and_then(|d| beside(begin, end, &mut o).and_then(|_| o.flush()).map(|_| d))
    }
    .map_err(|e| format!("logs: {e}"))?;
    // the standard output may be the file
    let said = format!("{} lines from {} to {} UTC", done.lines, &moment(begin)[..19], &moment(end)[..19]);
    if out == "-" {
        std::eprintln!("{said}");
    } else {
        println!("{said} are in {out}\n");
        print!("{}", summary(File::open(&out).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?);
        println!("\nThe file has names of collections, fields, users and programs, and addresses of clients, but no values of documents or queries.");
    }
    Ok(())
}
/// What the programs beside the server noted in the home of this user.
fn beside(from: i64, to: i64, o: &mut dyn io::Write) -> io::Result<()> {
    let Some(Ok(f)) = tools().map(File::open) else { return Ok(()) };
    let (a, b) = (moment(from), moment(to));
    for l in BufReader::new(f).split(b'\n') {
        let l = l?;
        if when(&l).is_some_and(|t| t >= a.as_bytes() && t < b.as_bytes()) {
            o.write_all(&l)?;
            o.write_all(b"\n")?;
        }
    }
    Ok(())
}

// ---- in a few words ----

#[derive(Default)]
struct Alike {
    times: i64,
    sum: i64,
    most: i64,
    /// Something to show of them: the message, or the plan.
    say: String,
    read: i64,
    back: i64,
    waited: i64,
}
/// So many of each kind are listed.
const LISTED: usize = 15;
fn summary(f: File) -> io::Result<String> {
    let (mut errors, mut slow): (BTreeMap<String, Alike>, BTreeMap<String, Alike>) = Default::default();
    let (mut runs, mut bad, mut warned): (Vec<String>, Vec<String>, BTreeMap<String, i64>) = Default::default();
    let (mut n, mut dropped, mut frame) = (0, 0, None);
    let (mut first, mut last) = (String::new(), String::new());
    let clean = |s: &str| s.chars().map(|c| if c.is_control() { '?' } else { c }).collect::<String>();
    for l in BufReader::with_capacity(1 << 20, f).split(b'\n') {
        let l = l?;
        work::begin(false, None, vec![]);
        let Ok(d) = crate::types::json_text::read(&l, DOC) else { continue };
        let d = &d.b[..];
        let text = |k: &str| get_path(d, k.as_bytes()).map(|e| clean(&e.text())).unwrap_or_default();
        let whole = |k: &str| get_path(d, k.as_bytes()).filter(|e| e.is_num()).map_or(0, |e| e.as_f64() as i64);
        let (at, id) = (text("t.$date").chars().take(19).collect::<String>(), opt_int(d, "id", 0));
        if id == id::FRAME {
            frame = Some((text("attr.from.$date"), text("attr.to.$date")));
            continue;
        }
        let command = |k: &str| {
            let mut o = String::new();
            get_path(d, k.as_bytes()).filter(|e| e.t == DOC).into_iter().for_each(|e| super::value(&e, 0, &mut o));
            super::shape::cut(&clean(&o), 300)
        };
        n += 1;
        if id != id::RUN {
            if first.is_empty() {
                first.clone_from(&at);
            }
            last.clone_from(&at);
        }
        match id {
            id::RUN => {
                let r = format!(
                    "KalkiDB {} on {} {}, {} cores, {} MB, started {}, process {}",
                    text("attr.version"),
                    text("attr.os"),
                    text("attr.arch"),
                    whole("attr.cores"),
                    whole("attr.memoryMB"),
                    text("attr.started.$date").chars().take(19).collect::<String>(),
                    whole("attr.pid")
                );
                if !runs.contains(&r) {
                    runs.push(r);
                }
            }
            id::SIGNAL => bad.push(format!("{at}  crashed with {} in {} {}", text("attr.signal"), Some(text("attr.command")).filter(|c| !c.is_empty()).unwrap_or("no command".into()), text("attr.ns"))),
            id::PANIC => bad.push(format!("{at}  bug at {}: {}", text("attr.at"), text("attr.panic"))),
            id::FATAL | id::NO_START => bad.push(format!("{at}  {}", text("msg"))),
            id::STACK | id::BROKE => {} // more about the line before
            id::CUT_SHORT if text("attr.why").starts_with("it crashed") => {} // it is here itself, or was before the frame
            id::CUT_SHORT => bad.push(format!("{at}  the run before ended badly at {}: {}", text("attr.lastLine").chars().take(19).collect::<String>(), text("attr.why"))),
            id::ERROR | id::WRITE_ERRORS => {
                let c = get_path(d, b"attr.command").filter(|e| e.t == DOC).and_then(|e| iter(e.v).next()).map_or(String::new(), |e| e.text_key());
                let a = errors.entry(format!("{} ({}) in {} {}", text("attr.errName"), whole("attr.errCode"), clean(&c), text("attr.ns"))).or_default();
                a.times += 1;
                a.say = text("attr.errMsg");
            }
            id::MORE if get_path(d, b"attr.errCode").is_some() => {
                errors.entry(format!("{} ({}) in {} {}", text("attr.errName"), whole("attr.errCode"), text("attr.command"), text("attr.ns"))).or_default().times += whole("attr.times");
            }
            id::SLOW | id::MORE => {
                let a = slow.entry(format!("{}  {}", text("attr.ns"), command("attr.command"))).or_default();
                let more = id == id::MORE;
                let (times, ms, most) = if more { (whole("attr.times"), whole("attr.averageMillis"), whole("attr.longestMillis")) } else { (1, whole("attr.durationMillis"), whole("attr.durationMillis")) };
                a.times += times;
                a.sum += ms * times;
                a.most = a.most.max(most);
                a.say = text("attr.planSummary");
                a.read += whole("attr.docsExamined");
                a.back += ["nreturned", "nMatched", "ndeleted"].iter().map(|k| whole(&format!("attr.{k}"))).max().unwrap_or(0);
                a.waited += get_path(d, b"attr.waits").filter(|e| e.t == DOC).map_or(0, |e| iter(e.v).map(|w| opt_int(w.v, "micros", 0)).sum());
            }
            id::DROPPED => dropped += whole("attr.lines"),
            _ if matches!(&text("s")[..], "W" | "E" | "F") => *warned.entry(text("msg")).or_default() += 1,
            _ => {}
        }
    }
    let mut o = String::new();
    let mut say = |s: String| {
        o.push_str(&s);
        o.push('\n');
    };
    if n == 0 {
        say("There is no line of a KalkiDB log in it.".into());
        return Ok(o);
    }
    if let Some((a, b)) = frame {
        say(format!("Asked for: {} to {} UTC", &a[..a.len().min(19)], &b[..b.len().min(19)]));
    }
    say(format!("{n} lines, from {first} to {last} UTC"));
    runs.iter().for_each(|r| say(r.clone()));
    if dropped > 0 {
        say(format!("{dropped} lines are missing: they came too fast, or the disk was full"));
    }
    let left = |all: usize| if all > LISTED { format!("\n  and {} more", all - LISTED) } else { String::new() };
    say(format!("\nCrashes and bugs: {}", if bad.is_empty() { "none" } else { "" }));
    if !bad.is_empty() {
        say(format!("  {}{}", bad[..bad.len().min(LISTED)].join("\n  "), left(bad.len())));
    }
    let mut all: Vec<_> = errors.into_iter().collect();
    all.sort_by_key(|e| std::cmp::Reverse(e.1.times));
    say(format!("\nErrors: {}", if all.is_empty() { "none" } else { "" }));
    if !all.is_empty() {
        say(format!(
            "{}{}",
            all.iter().take(LISTED).map(|(k, a)| format!("  {} x {k}{}", a.times, if a.say.is_empty() { String::new() } else { format!("\n      {}", a.say) })).collect::<Vec<_>>().join("\n"),
            left(all.len())
        ));
    }
    let mut all: Vec<_> = slow.into_iter().collect();
    all.sort_by_key(|e| std::cmp::Reverse(e.1.sum));
    say(format!("\nSlow queries: {}", if all.is_empty() { "none" } else { "" }));
    if !all.is_empty() {
        let one = |(k, a): &(String, Alike)| {
            let mut s = format!("  {} x {k}\n      {} ms on average, {} ms at most", a.times, a.sum / a.times.max(1), a.most);
            if !a.say.is_empty() {
                s.push_str(&format!(", plan {}", super::shape::cut(&a.say, 200)));
            }
            if a.read > 0 {
                s.push_str(&format!(", {} documents read for {} found", a.read, a.back));
            }
            if a.waited > 1000 {
                s.push_str(&format!(", {} ms spent waiting", a.waited / 1000));
            }
            if a.say.starts_with("COLLSCAN") && a.read > 1000 && a.back * 5 < a.read {
                s.push_str("\n      It reads the whole collection: an index may help");
            }
            s
        };
        say(format!("{}{}", all.iter().take(LISTED).map(one).collect::<Vec<_>>().join("\n"), left(all.len())));
    }
    if !warned.is_empty() {
        say(format!("\nOther warnings:\n{}{}", warned.iter().take(LISTED).map(|(m, n)| format!("  {n} x {m}")).collect::<Vec<_>>().join("\n"), left(warned.len())));
    }
    Ok(o)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frames() {
        assert_eq!((span("2h"), span("90s"), span("7d"), span("h"), span("2"), span("-1h"), span("")), (Some(7_200_000), Some(90_000), Some(604_800_000), None, None, None, None));
        assert!(read_moment("--from", "2026-12-29T14:00:00").is_err() && read_moment("--from", "yesterday").is_err());
        assert_eq!(read_moment("--from", "2026-12-29T19:30:00+05:30"), read_moment("--from", "2026-12-29T14:00:00Z"));
    }
    #[test]
    fn a_frame_has_what_is_in_it() {
        let dir = std::env::temp_dir().join(format!("kalkidb-frames-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let l = |t: &str, id: i64, m: &str| format!("{HEAD}2026-12-29T{t}.000+00:00\"}},\"s\":\"I\",\"c\":\"X\",\"id\":{id},\"ctx\":\"x\",\"msg\":\"{m}\"}}\n");
        std::fs::write(dir.join("kalkidb-2026-12-29T10-00-00.000Z.log"), l("10:00:00", id::RUN, "run1") + &l("10:30:00", 0, "old")).unwrap();
        std::fs::write(dir.join("kalkidb-2026-12-29T11-00-00.000Z.log"), l("11:00:00", id::RUN, "run2") + &l("11:10:00", 0, "early") + &l("11:30:00", 0, "in") + "{\"t\":{\"$date\":\"2026-12-29T11:4").unwrap();
        std::fs::write(dir.join("kalkidb-2026-12-29T12-00-00.000Z.log"), l("12:00:00", id::RUN, "run3") + &l("12:00:01", 0, "late")).unwrap();
        let get = |a: &str, b: &str| {
            let mut o = vec![];
            copy(&dir, read_moment("", &format!("2026-12-29T{a}Z")).unwrap(), read_moment("", &format!("2026-12-29T{b}Z")).unwrap(), u64::MAX, &mut o).unwrap();
            let o = String::from_utf8(o).unwrap();
            o.lines().skip(1).map(|l| l.split("\"msg\":\"").nth(1).unwrap().trim_end_matches("\"}").to_string()).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(get("11:20:00", "11:50:00"), "run2 in");
        assert_eq!(get("10:10:00", "13:00:00"), "run1 old run2 early in run3 late");
        assert_eq!(get("11:40:00", "11:50:00"), "run2");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
