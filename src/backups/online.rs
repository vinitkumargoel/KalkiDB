//! restoreBackup: databases out of a backup into the running server, always under new names, so that nothing that is there now is
//! overwritten. The backup is the one of --backupTo, as it was at a moment, or a directory that createBackup made.
//!
//! A server of its own process reads the backup: `kalkidb restore-stream` restores into `restore-stage` inside the data
//! directory, and sends what it finds there through its output, one BSON document after the other. So the backup takes no memory
//! here once it is done, and nothing of the two databases can get mixed up. The server writes it with `create`, `insert` and
//! `createIndexes`, as the user who asked, so that the members of a replica set get it too.
//!
//! What is left out: the databases admin, local and config, so no users or settings, and the content of stored files. Indexes and
//! time series come without expireAfterSeconds, or the server would delete the old documents right away.
use crate::backups::files::MEMBER;
use crate::backups::from_archive::Wanted;
use crate::backups::from_copies::{bring, hold};
use crate::backups::moment::Before;
use crate::backups::vault::Key;
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::sys::DirBuilderExt;
use crate::base::{waits, work};
use crate::commands::cmd::{Cx, Outcome, Server, Session, Who, handle};
use crate::commands::rights::On;
use crate::replication::repl::Repl;
use crate::storage::store::Db;
use crate::types::bson::*;
use std::io::{self, BufRead, BufReader, Read, Write as Output};
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The directory inside the data directory that a restore works in. It is deleted when the restore ends.
const STAGE: &str = "restore-stage";
/// Deletes what a restore has left that was running when the server was killed.
pub fn tidy(dir: &Path) {
    match std::fs::remove_dir_all(dir.join(STAGE)) {
        Ok(()) => crate::base::report::say('I', "COMMAND", "restore: deleted what an unfinished one had left in the data directory"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => crate::base::report::say('W', "COMMAND", &format!("{} is left of a restore and can't be deleted: {e}", dir.join(STAGE).display())),
    }
}
/// Databases that are not restored: they are the server's own.
const OWN: &[&str] = &["admin", "local", "config", "kalkidb_files"];
/// Longest name of a database.
const LONGEST: usize = 63;

/// How the last restore is getting on. There is one at a time.
#[derive(Clone, Default)]
struct State {
    running: bool,
    /// "continuous" or the directory of the copy.
    from: String,
    /// The moment asked for. 0: the newest there is.
    before: i64,
    started: i64,
    ended: i64,
    /// The collection that is being written.
    now: String,
    collections: i64,
    done: i64,
    documents: i64,
    /// The databases that are made.
    made: Vec<String>,
    notes: Vec<String>,
    error: Option<String>,
}
static STATE: Mutex<Option<State>> = Mutex::new(None);
/// See fork::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    crate::base::fork::renew(&STATE, None);
}
fn note(change: impl FnOnce(&mut State)) {
    if let Some(s) = STATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        change(s);
    }
}

pub fn status(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if let Some(s) = STATE.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        let at = o.begin_el(DOC, b"last");
        o.bool("running", s.running);
        o.str("from", &s.from);
        if s.before > 0 {
            o.date("before", s.before);
        }
        o.date("started", s.started);
        if s.ended > 0 {
            o.date("ended", s.ended);
        }
        o.str("now", &s.now);
        o.i64("collections", s.collections);
        o.i64("collectionsDone", s.done);
        o.i64("documents", s.documents);
        o.raw(ARRAY, b"databases", &V::array(s.made.iter().map(|d| V::str(d))).b);
        o.raw(ARRAY, b"notes", &V::array(s.notes.iter().map(|d| V::str(d))).b);
        if let Some(e) = &s.error {
            o.str("error", e);
        }
        o.end(at);
    }
    o.bool("continuous", cx.srv.saving.get().is_some());
    if get(cx.body, b"moments").is_some_and(|x| x.truthy())
        && let Some(saving) = cx.srv.saving.get()
    {
        let spans = saving.moments().or_else(|e| err(INTERNAL_ERROR, format!("the backup can't be read: {e}")))?;
        let spans = spans.iter().map(|&(from, to)| {
            V::own(
                DOC,
                doc(|o| {
                    o.date("from", from);
                    o.date("to", to);
                }),
            )
        });
        o.raw(ARRAY, b"moments", &V::array(spans).b);
    }
    Ok(())
}

/// What was asked for.
struct Ask {
    /// Read by the process of its own.
    request: Vec<u8>,
    suffix: String,
}
fn text<'a>(body: &'a [u8], field: &str) -> Res<Option<&'a str>> {
    match get(body, field.as_bytes()) {
        None => Ok(None),
        Some(e) => e.as_str().map(Some).map_or_else(|| err(TYPE, format!("BSON field 'restoreBackup.{field}' must be a string")), Ok),
    }
}
impl Ask {
    fn read(cx: &Cx, stage: &Path) -> Res<(Ask, State)> {
        let dir = text(cx.body, "backupDir")?.filter(|d| !d.is_empty());
        let database = text(cx.body, "database")?.filter(|d| !d.is_empty());
        let collection = text(cx.body, "collection")?.filter(|d| !d.is_empty());
        let suffix = text(cx.body, "suffix")?.unwrap_or("_restored");
        if suffix.is_empty() || !suffix.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return bad("suffix is added to the name of each database that is restored: letters, digits, _ and -, and at least one");
        }
        if collection.is_some() && database.is_none() {
            return bad("to restore one collection, name its database too");
        }
        if database.is_some_and(|d| OWN.contains(&d)) {
            return bad("the databases admin, local, config and kalkidb_files are not restored this way: see docs/backups.md");
        }
        let before = match get(cx.body, b"before") {
            None => None,
            Some(e) if e.t == DATE => Some(Before::Time(rd64(e.v) as i64)),
            Some(e) => Some(Before::parse(e.as_str().unwrap_or("")).or_else(|m| bad(m.replace("--before", "before")))?),
        };
        let (from, key, shown) = match (dir, cx.srv.saving.get()) {
            (Some(_), _) if before.is_some() => return bad("a backup directory is restored as it is: before goes with the continuous backup"),
            (Some(d), _) => {
                if !Path::new(d).is_absolute() && !d.starts_with("backup") {
                    return bad("backupDir must be an absolute path, or the name of a backup inside the data directory");
                }
                (None, None, d.to_string())
            }
            (None, Some(s)) => {
                let (to, key) = s.place();
                (Some(to), key, "continuous".into())
            }
            (None, None) => return bad("this server has no continuous backup (--backupTo): name a backupDir that createBackup made"),
        };
        let data = &cx.srv.db.dir;
        let dir = dir.map(|d| data.join(d));
        let request = doc(|o| {
            o.str("stage", &stage.to_string_lossy());
            if let Some(f) = &from {
                o.str("from", f);
            }
            if let Some(k) = &key {
                o.str("keyFile", k);
            }
            match before {
                Some(Before::Time(ms)) => o.date("before", ms),
                Some(Before::Optime(ts)) => o.i64("optime", ts as i64),
                None => {}
            }
            if let Some(d) = &dir {
                o.str("backupDir", &d.to_string_lossy());
            }
            if let Some(d) = database {
                o.str("database", d);
            }
            if let Some(c) = collection {
                o.str("collection", c);
            }
        });
        let state = State { running: true, from: shown, before: before.map_or(0, Before::ms), started: now_ms(), ..State::default() };
        Ok((Ask { request, suffix: suffix.into() }, state))
    }
}

pub fn restore(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if cfg!(feature = "embed") {
        return err(COMMAND_NOT_SUPPORTED, "restoreBackup needs a server");
    }
    if cx.srv.auth {
        // it reads every database of the backup and writes new ones
        for right in ["find", "insert", "createCollection", "createIndex", "dropCollection", "bypassDocumentValidation"] {
            cx.need(On::Db(""), right)?;
        }
    }
    let stage = cx.srv.db.dir.canonicalize()?.join(STAGE);
    let (ask, state) = Ask::read(cx, &stage)?;
    {
        let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if s.as_ref().is_some_and(|s| s.running) {
            return err(CONFLICTING_OPERATION_IN_PROGRESS, "a restore is running: restoreStatus tells how far it is");
        }
        *s = Some(state);
    }
    crate::base::report::say('I', "COMMAND", "restore: from a backup into new databases, as restoreBackup asked");
    let srv = cx.srv;
    let mine = Session { local: cx.sess.local, client: cx.sess.client, server: cx.sess.server, cert: cx.sess.cert.clone(), users: cx.sess.users.clone(), ids: cx.sess.ids.clone(), ..Session::new(Arc::new(Who { addr: cx.sess.who.addr.clone(), ..Default::default() }), false, true) };
    // on a thread of its own, since the commands on it begin and end as those of a client do
    let r = std::thread::scope(|s| {
        s.spawn(|| {
            let mut to = Live { srv, sess: mine, made: vec![], stored: 0 };
            let r = bring_over(&mut to, &ask, &stage);
            if r.is_err() {
                to.undo();
            }
            r
        })
        .join()
    })
    .unwrap_or_else(|_| bad("the restore failed"));
    let _ = std::fs::remove_dir_all(&stage);
    note(|s| {
        (s.running, s.ended, s.now) = (false, now_ms(), String::new());
        if let Err(e) = &r {
            s.error = Some(e.msg.clone());
            s.made.clear();
        }
    });
    r?;
    let s = STATE.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default();
    o.raw(ARRAY, b"databases", &V::array(s.made.iter().map(|d| V::str(d))).b);
    o.i64("collections", s.collections);
    o.i64("documents", s.documents);
    o.raw(ARRAY, b"notes", &V::array(s.notes.iter().map(|d| V::str(d))).b);
    Ok(())
}

/// Commands on a server, one after the other, as a connection would send them.
struct Live<'a> {
    srv: &'a Server,
    sess: Session,
    /// The collections that this restore has made, as database and name.
    made: Vec<Made>,
    /// How many documents the last insert has put there, also if it failed.
    stored: i64,
}
struct Made {
    db: String,
    name: String,
    /// The collection, and how many changes its documents had seen when the restore last looked. None: a view, or there is none yet.
    seen: Option<([u8; 16], u64)>,
    /// Somebody else has written there.
    shared: bool,
}
impl Live<'_> {
    /// The collection as it is now: its id, how many changes its documents have seen, and whether each document makes one.
    fn look(&self, db: &str, name: &str) -> Res<Option<([u8; 16], u64, bool)>> {
        let Some(c) = self.srv.db.coll(&format!("{db}.{name}"))? else { return Ok(None) };
        let seen = c.look()?.ver;
        Ok(Some((c.uuid, seen, c.capped.is_none() && !c.series)))
    }
    /// Puts documents into a collection, and notes whether all its changes were those of the restore.
    fn put(&mut self, c: &Coll, docs: &[u8]) -> Res<()> {
        let was = self.look(&c.into, &c.name)?;
        let r = self.ask(&doc(|o| {
            o.str("insert", &c.name);
            o.raw(ARRAY, b"documents", docs);
            o.bool("bypassDocumentValidation", true);
            // an empty timestamp is what the document had, and not a wish for the time
            o.bool("bypassEmptyTsReplacement", true);
            o.str("$db", &c.into);
        }));
        let (now, stored) = (self.look(&c.into, &c.name)?, self.stored as u64);
        for m in self.made.iter_mut().filter(|m| m.db == c.into && m.name == c.name) {
            let before = was.map(|w| (w.0, w.1));
            // (in a capped collection, and in a time series, documents may take others along)
            let odd = now.is_some_and(|n| n.2 && n.1 != before.map_or(0, |b| b.1) + stored);
            m.shared |= odd || m.seen != before;
            m.seen = now.map(|n| (n.0, n.1));
        }
        r.map(drop)
    }
    fn ask(&mut self, command: &[u8]) -> Res<Vec<u8>> {
        let o = run(self.srv, &mut self.sess, command).map_or_else(|| bad("the server can't read a command of the restore"), Ok)?;
        self.stored = opt_int(&o, "n", 0);
        if !get(&o, b"ok").is_some_and(|x| x.truthy()) {
            return err(opt_int(&o, "code", 1) as i32, opt_str(&o, "errmsg").unwrap_or("").to_string());
        }
        if let Some(first) = get(&o, b"writeErrors").and_then(|w| w.items().next()) {
            return err(opt_int(first.v, "code", 1) as i32, opt_str(first.v, "errmsg").unwrap_or("").to_string());
        }
        Ok(o)
    }
    /// The names of the collections and views of a database.
    fn names(&mut self, db: &str) -> Res<Vec<String>> {
        let o = self.ask(&doc(|o| {
            o.i32("listCollections", 1);
            o.bool("nameOnly", true);
            let c = o.begin_el(DOC, b"cursor");
            o.i32("batchSize", 100_000);
            o.end(c);
            o.str("$db", db);
        }))?;
        let batch = get(&o, b"cursor").and_then(|c| get(c.v, b"firstBatch"));
        Ok(batch.iter().flat_map(|b| b.items()).filter_map(|c| opt_str(c.v, "name").map(String::from)).collect())
    }
    /// Takes away what a restore that failed has made: nothing that was there before.
    fn undo(&mut self) {
        for Made { db, name, seen, shared } in std::mem::take(&mut self.made) {
            let now = self.look(&db, &name);
            // somebody else has written there, and was told that it is done
            if shared || now.is_ok_and(|n| n.is_some_and(|n| seen != Some((n.0, n.1)))) {
                let m = format!("restore: {db}.{name} was not deleted after the restore failed, as somebody has written to it meanwhile. It holds only a part of what is in the backup");
                crate::base::report::say('W', "COMMAND", &m);
                continue;
            }
            let r = self.ask(&doc(|o| {
                o.str("drop", &name);
                o.str("$db", &db);
            }));
            if let Err(e) = r {
                crate::base::report::say('W', "COMMAND", &format!("restore: {db}.{name} is left over, delete it: {}", e.in_log()));
            }
        }
    }
}
/// Runs a command to its end. None: it breaks the protocol.
fn run(srv: &Server, sess: &mut Session, body: &[u8]) -> Option<Vec<u8>> {
    const HEAD: usize = 21;
    let mut m = vec![0; HEAD];
    m[..4].copy_from_slice(&((HEAD + body.len()) as u32).to_le_bytes());
    m[12..16].copy_from_slice(&2013u32.to_le_bytes());
    m.extend_from_slice(body);
    let stats = srv.thread_stats();
    let (mut until, mut held) = (None, None);
    let r = loop {
        let mut o = vec![];
        waits::resume(&held);
        let r = handle(srv, sess, &stats, &m, true, until, &mut o);
        drop(work::handed());
        if !matches!(r, Outcome::Later(..)) {
            waits::released(&held);
        }
        let lsn = match r {
            Outcome::Done(l) => l,
            Outcome::Owes(l, _) => l,
            Outcome::Later(t, _) => {
                held = held.or(waits::held());
                std::thread::sleep(Duration::from_millis(20).min(t.saturating_duration_since(Instant::now())));
                until = Some(t);
                continue;
            }
            Outcome::Offload | Outcome::Packs(..) | Outcome::Close => break None,
        };
        // nobody may hear of a write before it is safe
        srv.db.log.push();
        if lsn > srv.db.log.synced() {
            srv.db.log.sync_past(lsn);
        }
        break Some(o.split_off(HEAD));
    };
    srv.retire(&stats);
    r
}

/// The process that reads the backup, which ends with this.
struct Reader(Child);
impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
/// The next document that the process sends. None: it has said all.
fn next(from: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut size = [0; 4];
    match from.read_exact(&mut size) {
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        r => r?,
    }
    let n = u32::from_le_bytes(size) as usize;
    let mut d = size.to_vec();
    if !(5..=64 << 20).contains(&n) {
        return Err(io::Error::other("the process that reads the backup sent something else"));
    }
    d.resize(n, 0);
    from.read_exact(&mut d[4..])?;
    validate(&d).map_err(|_| io::Error::other("the process that reads the backup sent something else"))?;
    Ok(Some(d))
}
/// A collection as it is in the backup, and its name in this server.
struct Coll {
    into: String,
    name: String,
    options: Vec<u8>,
    view: bool,
    indexes: Vec<Vec<u8>>,
    /// As createSearchIndexes takes them.
    search: Vec<Vec<u8>>,
}
fn bring_over(to: &mut Live, ask: &Ask, stage: &Path) -> Res<()> {
    match std::fs::remove_dir_all(stage) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    std::fs::DirBuilder::new().mode(0o700).create(stage)?;
    let exe = std::env::current_exe()?;
    let mut child = Process::new(exe).arg("restore-stream").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    child.stdin.take().map_or(Ok(()), |mut i| i.write_all(&ask.request))?;
    let (out, errors) = (child.stdout.take(), child.stderr.take());
    let _child = Reader(child);
    let (Some(out), Some(errors)) = (out, errors) else { return bad("the process that reads the backup has no output") };
    // what it says goes to the log as it comes, and must be taken, or the pipe fills up
    let said = std::thread::spawn(move || {
        BufReader::new(errors).lines().map_while(Result::ok).fold(String::new(), |_, l| {
            crate::base::report::say('I', "COMMAND", &l);
            l
        })
    });
    let mut out = BufReader::with_capacity(1 << 20, out);
    let mut colls: Vec<Coll> = vec![];
    let mut at = None;
    loop {
        if to.srv.quit.load(std::sync::atomic::Ordering::Acquire) {
            return err(SHUTDOWN_IN_PROGRESS, "the server is stopping");
        }
        let Some(d) = next(&mut out)? else {
            drop(_child);
            let why = said.join().unwrap_or_default();
            return err(INTERNAL_ERROR, format!("the process that reads the backup ended early. {why}"));
        };
        let Some(first) = iter(&d).next() else { continue };
        match first.key {
            b"error" => return err(INTERNAL_ERROR, first.as_str().unwrap_or("").to_string()),
            b"coll" => {
                let c = first.v;
                let db = opt_str(c, "db").unwrap_or("").to_string();
                let into = format!("{db}{}", ask.suffix);
                if into.len() > LONGEST {
                    return err(INVALID_NAMESPACE, format!("{into} is too long for the name of a database: use a shorter suffix"));
                }
                colls.push(Coll {
                    into,
                    name: opt_str(c, "name").unwrap_or("").to_string(),
                    options: opt_doc(c, "options").to_vec(),
                    view: opt_str(c, "type") == Some("view"),
                    indexes: get(c, b"indexes").iter().flat_map(|l| l.items()).map(|i| i.v.to_vec()).collect(),
                    search: get(c, b"searchIndexes").iter().flat_map(|l| l.items()).map(|i| i.v.to_vec()).collect(),
                });
            }
            b"planned" => make(to, &colls)?,
            b"start" => {
                let n = first.as_i64().unwrap_or(-1) as usize;
                let Some(c) = colls.get(n) else { return bad("the process that reads the backup sent something else") };
                note(|s| s.now = format!("{}.{}", c.into, c.name));
                at = Some(n);
            }
            b"docs" => {
                let Some(c) = at.and_then(|n| colls.get(n)) else { return bad("the process that reads the backup sent something else") };
                let count = first.items().count() as i64;
                to.put(c, first.v)?;
                note(|s| s.documents += count);
            }
            b"done" => {
                let Some(c) = at.take().and_then(|n| colls.get(n)) else { return bad("the process that reads the backup sent something else") };
                if !c.indexes.is_empty() {
                    to.ask(&doc(|o| {
                        o.str("createIndexes", &c.name);
                        o.raw(ARRAY, b"indexes", &V::array(c.indexes.iter().map(|i| V::own(DOC, i.clone()))).b);
                        o.str("$db", &c.into);
                    }))?;
                }
                if !c.search.is_empty() {
                    to.ask(&doc(|o| {
                        o.str("createSearchIndexes", &c.name);
                        o.raw(ARRAY, b"indexes", &V::array(c.search.iter().map(|i| V::own(DOC, i.clone()))).b);
                        o.str("$db", &c.into);
                    }))?;
                }
                note(|s| s.done += 1);
            }
            b"end" => {
                let notes: Vec<String> = get(&d, b"notes").iter().flat_map(|l| l.items()).filter_map(|n| n.as_str().map(String::from)).collect();
                note(|s| s.notes = notes);
                return Ok(());
            }
            _ => return bad("the process that reads the backup sent something else"),
        }
    }
}
/// Makes the empty collections, once it is clear that none of their databases is there now.
fn make(to: &mut Live, colls: &[Coll]) -> Res<()> {
    let mut made: Vec<String> = colls.iter().map(|c| c.into.clone()).collect();
    made.sort();
    made.dedup();
    for db in &made {
        if !to.names(db)?.is_empty() {
            return err(NAMESPACE_EXISTS, format!("the database {db} is there already, and a restore never writes into one: use another suffix, or delete it first"));
        }
    }
    note(|s| (s.made, s.collections) = (made, colls.len() as i64));
    for c in colls {
        // (system.js is made by the first document)
        if c.name != "system.js" {
            to.ask(&doc(|o| {
                o.str("create", &c.name);
                iter(&c.options).for_each(|e| o.el(&e));
                o.str("$db", &c.into);
            }))?;
        }
        // (it was made empty, so what is there already is somebody else's)
        let seen = to.look(&c.into, &c.name).ok().flatten().map(|n| (n.0, 0));
        to.made.push(Made { db: c.into.clone(), name: c.name.clone(), seen, shared: false });
        if c.view {
            note(|s| s.done += 1);
        }
    }
    Ok(())
}

// ---- the process that reads the backup ----

/// `kalkidb restore-stream`: what the server starts for restoreBackup. The request comes in, the collections go out.
pub fn stream() {
    let mut request = vec![];
    let mut out = io::BufWriter::with_capacity(1 << 20, io::stdout().lock());
    let r = io::stdin().read_to_end(&mut request).map_err(Err::from).and_then(|_| {
        validate(&request).map_err(|_| Err { code: INTERNAL_ERROR, msg: "restore-stream is what a server runs for restoreBackup".into(), extra: vec![] })?;
        send(&request, &mut out)
    });
    if let Err(e) = r {
        let _ = out.write_all(&doc(|o| o.str("error", &e.msg)));
    }
    let _ = out.flush();
}
/// Restores into the stage, and opens what is there.
fn open_backup(request: &[u8]) -> Res<(Arc<Db>, Vec<String>)> {
    let stage = PathBuf::from(opt_str(request, "stage").unwrap_or(""));
    let data = stage.join("data");
    let mut notes = vec![];
    if let Some(dir) = opt_str(request, "backupDir") {
        let dir = Path::new(dir);
        let _still = hold(dir)?;
        if Repl::to_cut(dir)?.is_some() {
            return err(INTERNAL_ERROR, format!("{} was about to undo changes that its set never confirmed: start and stop a server on it first, or use another backup", dir.display()));
        }
        std::fs::DirBuilder::new().mode(0o700).create(&data)?;
        for f in crate::backups::files::of(dir)?.iter().filter(|f| !crate::backups::files::is_named(f, MEMBER)) {
            bring(f, &data)?;
        }
        let repl = Repl::known(&dir.to_string_lossy())?.is_some();
        return Ok((Db::open(utf8(&data)?, repl, None)?, notes));
    }
    let at = opt_str(request, "from").unwrap_or("").to_string();
    let key = opt_str(request, "keyFile").map(Key::read).transpose().or_else(bad)?;
    let before = match (get(request, b"before"), get(request, b"optime")) {
        (Some(e), _) => Some(Before::Time(rd64(e.v) as i64)),
        (None, Some(e)) => Some(Before::Optime(e.as_i64().unwrap_or(0) as u64)),
        _ => None,
    };
    let done = Wanted { at, line: None, key, before, even: false, data_only: true }.restore(&[], &data)?;
    if done.is_of_cluster() {
        notes.push("This is a part of a sharded cluster: only what this replica set held is restored.".into());
    }
    notes.extend(done.notes.into_iter().filter(|n| n.starts_with("WARNING")));
    let repl = Repl::known(&data.to_string_lossy())?.is_some();
    Ok((Db::open(utf8(&data)?, repl, None)?, notes))
}
fn utf8(p: &Path) -> Res<&str> {
    p.to_str().map_or_else(|| bad("the name of the data directory must be valid UTF-8"), Ok)
}
/// Sends all that was asked for.
fn send(request: &[u8], out: &mut impl Output) -> Res<()> {
    let (db, mut notes) = open_backup(request)?;
    let srv = Server::new(db, None, false, 0, None, 1, None);
    let mut from = Live { srv: &srv, sess: Session::new(Arc::new(Who::default()), true, true), made: vec![], stored: 0 };
    let (database, collection) = (opt_str(request, "database"), opt_str(request, "collection"));
    let databases = from.ask(&doc(|o| {
        o.i32("listDatabases", 1);
        o.bool("nameOnly", true);
        o.str("$db", "admin");
    }))?;
    let mut colls = vec![];
    let mut timed = false;
    for d in get(&databases, b"databases").iter().flat_map(|l| l.items()).filter_map(|d| opt_str(d.v, "name")) {
        if OWN.contains(&d) || database.is_some_and(|x| x != d) {
            continue;
        }
        let list = from.ask(&doc(|o| {
            o.i32("listCollections", 1);
            let c = o.begin_el(DOC, b"cursor");
            o.i32("batchSize", 100_000);
            o.end(c);
            o.str("$db", d);
        }))?;
        let batch = get(&list, b"cursor").and_then(|c| get(c.v, b"firstBatch"));
        for c in batch.iter().flat_map(|b| b.items()) {
            let name = opt_str(c.v, "name").unwrap_or("");
            // the views and the buckets of time series come with what they belong to
            if name.starts_with("system.") && name != "system.js" || collection.is_some_and(|x| x != name) {
                continue;
            }
            let kind = opt_str(c.v, "type").unwrap_or("collection");
            let indexes = if kind == "view" {
                vec![]
            } else {
                let list = from.ask(&doc(|o| {
                    o.str("listIndexes", name);
                    let c = o.begin_el(DOC, b"cursor");
                    o.i32("batchSize", 1000);
                    o.end(c);
                    o.str("$db", d);
                }))?;
                let batch = get(&list, b"cursor").and_then(|c| get(c.v, b"firstBatch"));
                let clustered = get(opt_doc(c.v, "options"), b"clusteredIndex").is_some();
                batch
                    .iter()
                    .flat_map(|b| b.items())
                    .filter(|i| opt_str(i.v, "name") != Some("_id_") && !(clustered && get(i.v, b"clustered").is_some()))
                    .map(|i| V::own(DOC, without_expiry(i.v, &mut timed)))
                    .collect()
            };
            let search = if kind == "view" { vec![] } else { search_indexes(&mut from, d, name)? };
            let spec = doc(|o| {
                let at = o.begin_el(DOC, b"coll");
                o.str("db", d);
                o.str("name", name);
                o.str("type", kind);
                let options = without_expiry(opt_doc(c.v, "options"), &mut timed);
                o.raw(DOC, b"options", &options);
                o.raw(ARRAY, b"indexes", &V::array(indexes).b);
                o.raw(ARRAY, b"searchIndexes", &V::array(search).b);
                o.end(at);
            });
            out.write_all(&spec)?;
            colls.push((d.to_string(), name.to_string(), kind == "view"));
        }
    }
    if colls.is_empty() {
        let what = match (database, collection) {
            (Some(d), Some(c)) => format!("no collection {d}.{c}"),
            (Some(d), None) => format!("no database {d}"),
            _ => "no database of yours".into(),
        };
        return err(NS_NOT_FOUND, format!("the backup holds {what} at that moment"));
    }
    out.write_all(&doc(|o| o.bool("planned", true)))?;
    for (n, (d, name, view)) in colls.iter().enumerate() {
        if *view {
            continue;
        }
        out.write_all(&doc(|o| o.i64("start", n as i64)))?;
        documents(&mut from, d, name, out)?;
        out.write_all(&doc(|o| o.bool("done", true)))?;
    }
    if timed {
        notes.push("The copies delete nothing by age: indexes and time series came without expireAfterSeconds.".into());
    }
    out.write_all(&doc(|o| {
        o.bool("end", true);
        o.raw(ARRAY, b"notes", &V::array(notes.iter().map(|n| V::str(n))).b);
    }))?;
    Ok(())
}
/// The search indexes of a collection, which are kept by its id and so have to be made anew for the copy.
fn search_indexes(from: &mut Live, db: &str, name: &str) -> Res<Vec<V<'static>>> {
    let list = from.ask(&doc(|o| {
        o.str("listSearchIndexes", name);
        o.str("$db", db);
    }))?;
    let batch = get(&list, b"cursor").and_then(|c| get(c.v, b"firstBatch"));
    Ok(batch
        .iter()
        .flat_map(|b| b.items())
        .map(|i| {
            let index = doc(|o| {
                o.str("name", opt_str(i.v, "name").unwrap_or(""));
                o.str("type", opt_str(i.v, "type").unwrap_or("search"));
                o.doc("definition", opt_doc(i.v, "latestDefinition"));
            });
            V::own(DOC, index)
        })
        .collect())
}
/// An index or the options of a collection without what makes documents end by age.
fn without_expiry(d: &[u8], found: &mut bool) -> Vec<u8> {
    doc(|o| {
        for e in iter(d) {
            match e.key {
                b"expireAfterSeconds" => *found = true,
                b"ns" => {}
                _ => o.el(&e),
            }
        }
    })
}
/// The documents of a collection, a batch at a time.
fn documents(from: &mut Live, db: &str, name: &str, out: &mut impl Output) -> Res<()> {
    let mut reply = from.ask(&doc(|o| {
        o.str("find", name);
        o.i32("batchSize", 1000);
        o.str("$db", db);
    }))?;
    let mut field: &[u8] = b"firstBatch";
    loop {
        let Some(cursor) = get(&reply, b"cursor") else { return bad("the backup can't be read") };
        if let Some(batch) = get(cursor.v, field).filter(|b| b.items().next().is_some()) {
            out.write_all(&doc(|o| o.raw(ARRAY, b"docs", batch.v)))?;
        }
        let id = get(cursor.v, b"id").and_then(|i| i.as_i64()).unwrap_or(0);
        if id == 0 {
            return Ok(());
        }
        field = b"nextBatch";
        reply = from.ask(&doc(|o| {
            o.i64("getMore", id);
            o.str("collection", name);
            o.i32("batchSize", 1000);
            o.str("$db", db);
        }))?;
    }
}
