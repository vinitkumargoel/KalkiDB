//! `--repairTo`: saves what can be read of a damaged database to a new directory, and says what could not be saved.
//!
//! The damaged directory is only read. The catalog is written last, so a copy that was not finished does not open.
use super::catalog::{Stored, put_list};
use super::files::{write_doc, write_whole};
use super::names::{check_ns, valid_db};
use super::open::{lock_dir, older_catalogs};
use super::{Coll, Data, Db};
use crate::base::err::*;
use crate::base::lock::Reading;
use crate::storage::ids::Ids;
use crate::storage::index::Def;
use crate::storage::log::{Bad, Found, Rec, Salvage};
use crate::storage::log::{DEL, LOCAL, Log, NOTE, PATCH, PUT};
use crate::storage::mvcc::only_id;
use crate::types::bson::*;
use crate::types::bson::doc;
use crate::types::collation;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io;
use std::path::Component;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The report's file in the new directory.
pub const REPORT: &str = "repair.txt";
/// Is in the new directory until everything else is.
pub const STAGE: &str = "repairing";

/// What a repair came to.
pub struct Outcome {
    pub docs: usize,
    pub colls: usize,
    /// What was lost or may be wrong, and what is good to know.
    pub lost: Vec<String>,
    pub notes: Vec<String>,
}
/// A damaged record, or a stretch of the log that holds none.
struct Hole {
    off: u64,
    size: u64,
    late: bool,
    /// Kind, collection, record and {_id: ...}, as they read. Any of them can be what is damaged.
    was: Option<(u32, u32, u32, Option<Vec<u8>>)>,
}
impl Hole {
    fn new(b: &Bad) -> Hole {
        Hole { off: b.off, size: b.size, late: b.late, was: b.rec.as_ref().map(|r| (r.kind, r.coll, r.rid, id_of(r.data))) }
    }
}
/// The _id of a document that may be damaged, in a document of its own.
fn id_of(doc: &[u8]) -> Option<Vec<u8>> {
    get(doc, b"_id").map(|e| only_id(&e)).filter(|d| validate(d).is_ok())
}
fn text(id: &[u8]) -> String {
    let s = get(id, b"_id").map_or(String::new(), |e| crate::types::show::json(&e));
    if s.len() > 200 { s.chars().take(200).collect::<String>() + "..." } else { s }
}
/// What became of the document that a damaged record was about.
enum Fate {
    /// A newer record of it was read, or it is gone as it should be.
    Fine,
    /// It is there, as the record at this place has it, which is older.
    Older(u64),
    /// It is not there. It may have been deleted later.
    Gone,
}
fn fate(d: &Data, old: &Salvage, h: &Hole, kind: u32, rid: u32, id: Option<El>) -> Fate {
    let there = d.ids.off(rid);
    let same = id.and_then(|id| d.find_id(&old.log, &id));
    let newer = |off: u64| old.age(off) > old.age(h.off);
    // the _id and the record's number must agree, else one of them is what was damaged
    match (same.and_then(|r| d.ids.off(r)), there) {
        (Some(off), _) if !newer(off) => Fate::Older(off),
        (_, Some(off)) if !newer(off) => Fate::Older(off),
        (Some(_), _) if same == Some(rid) || kind == DEL => Fate::Fine,
        (None, _) if kind == DEL => Fate::Fine,
        _ => Fate::Gone,
    }
}
/// The names of the collections and all else that the catalog has, and whether its file is sound.
fn names(dir: &Path, notes: &mut Vec<String>, lost: &mut Vec<String>) -> io::Result<(Stored, bool)> {
    let file = dir.join("catalog");
    let e = match Stored::read(&file) {
        Ok(s) => return Ok((s, true)),
        Err(e) => e,
    };
    let what = if e.kind() == io::ErrorKind::NotFound { "missing" } else { "damaged" };
    if let Some(s) = older_catalogs(dir)?.iter().rev().find_map(|x| Stored::read(&x.1).ok()) {
        notes.push(format!("catalog: the file is {what}. An older copy of it was used, with the changes that the data files tell of"));
        return Ok((s, false));
    }
    let mut s = Stored { next: 1, next_local: LOCAL | 1, ..Default::default() };
    match std::fs::read(&file).ok().and_then(|b| validate(b.get(8..)?).ok().map(<[u8]>::to_vec)) {
        Some(d) => {
            s.apply(&d);
            // a damaged right or password could let in the wrong person
            (s.users, s.roles) = Default::default();
            lost.push("catalog: the file is damaged. The names, options and indexes of the collections were taken as they read: check them. Users and roles were left out: create them again".into());
        }
        None => lost.push(format!(
            "catalog: the file is {what}. The names, options and indexes of the collections are lost, and so are views, users and roles. The documents are in the database \"recovered\", one collection for each that there was, dropped ones too as far as they are still in the files"
        )),
    }
    Ok((s, false))
}
/// The collections as they are to be, by their old ids.
fn collections(s: &Stored, seen: &HashMap<u32, Ids>, lost: &mut Vec<String>) -> Colls {
    let mut all = BTreeMap::new();
    let mut taken = HashSet::new();
    let mut next = seen.keys().filter(|&id| id & LOCAL == 0).fold(s.next.max(1), |n, id| n.max(id + 1));
    // Those of one member of a replica set count on their own. The copy belongs to no set.
    let mut id_of = |id: u32| {
        if id & LOCAL == 0 {
            return id;
        }
        next += 1;
        next - 1
    };
    let mut name = |ns: &str| {
        let mut n = ns.to_string();
        while !taken.insert(n.clone()) {
            n += "-2";
        }
        n
    };
    let made_up = |id: u32| format!("recovered.{}-{}", if id & LOCAL == 0 { "collection" } else { "local" }, id & !LOCAL);
    let sound = |ns: &str| check_ns(ns).is_ok() || ns.split_once('.').is_some_and(|(db, c)| valid_db(db) && c.starts_with("system."));
    for (&id, e) in &s.colls {
        let ns = opt_str(e, "ns").filter(|n| sound(n)).map_or_else(|| made_up(id), String::from);
        if ns.split_once('.').is_some_and(|x| x.1.starts_with(crate::storage::store::TEMP)) {
            continue; // the server stopped while an $out was filling it
        }
        let ns = name(&ns);
        let (c, defs) = Coll::from_entry(e).unwrap_or_else(|x| {
            lost.push(format!("{ns}: its options and indexes cannot be read ({}). It has none now", x.msg));
            (Coll::new(id, &ns, new_uuid(), Arc::default(), Data::default()), vec![])
        });
        all.insert(id, (Coll { id: id_of(id), ns, ..c }, defs));
    }
    // An id that the catalog has given out and does not list was dropped. One that it does not know of yet was not.
    let mut unknown: Vec<u32> = seen.keys().copied().filter(|id| !all.contains_key(id) && *id >= if id & LOCAL == 0 { s.next } else { s.next_local }).collect();
    unknown.sort_unstable();
    for id in unknown {
        let ids = &seen[&id];
        if ids.all().any(|r| ids.off(r).is_some()) {
            all.insert(id, (Coll::new(id_of(id), &name(&made_up(id)), new_uuid(), Arc::default(), Data::default()), vec![]));
        }
    }
    all
}
/// Where a path leads, though its end may not be there yet: links and ".." are followed as far as there is something.
fn resolved(p: &Path) -> std::io::Result<PathBuf> {
    let mut o = PathBuf::new();
    for part in std::path::absolute(p)?.components() {
        if part == Component::ParentDir {
            o.pop(); // o has no link in it, so this is where the system would go
            continue;
        }
        o.push(part);
        if let Ok(real) = o.canonicalize() {
            o = real;
        }
    }
    Ok(o)
}
/// The error for a repair that can't go on.
fn no<T>(m: String) -> Res<T> {
    Err(fault(INTERNAL_ERROR, m))
}
/// Checks that `from` is a database nobody uses, and `to` a new directory. Returns the lock on the first, if it has one.
fn check(from: &Path, to: &Path) -> Res<Option<std::fs::File>> {
    if !from.is_dir() {
        return no(format!("{}: there is no such directory", from.display()));
    }
    if resolved(to)?.starts_with(from.canonicalize()?) {
        return no(format!("{}: the new directory must not be inside the damaged one", to.display()));
    }
    // Nobody may write to it meanwhile. A copy, or a disk that is read-only, may have no such file.
    let lock = match std::fs::File::open(from.join("lock")) {
        Ok(f) if f.try_lock().is_err() => return no(format!("{}: another server or application is using this directory; stop it first", from.display())),
        f => f.ok(),
    };
    // first of all, since the catalog may be newer too
    crate::storage::log::readable(from)?;
    crate::base::sys::private_dirs(to.as_ref())?;
    if to.join(STAGE).exists() {
        return no(format!("{} is left over from a repair that was cut short: delete it first", to.display()));
    }
    if std::fs::read_dir(to)?.next().is_some() {
        return no(format!("{}: the new directory must be empty", to.display()));
    }
    Ok(lock)
}
/// What was read from the damaged files.
struct Old {
    data: Salvage,
    stored: Stored,
    /// The newest intact version of every document, by collection.
    seen: HashMap<u32, Ids>,
    /// Small changes to documents since those, by collection and record.
    patches: HashMap<(u32, u32), u64>,
    holes: Vec<Hole>,
}
/// Reads the log. `stored`: the catalog, which the log may have changes to.
fn read_all(from: &Path, mut stored: Stored, notes: &mut Vec<String>) -> Res<Old> {
    let base = stored.base();
    let mut seen: HashMap<u32, Ids> = HashMap::new();
    let mut holes: Vec<Hole> = vec![];
    let mut undone = 0;
    let mut patches: HashMap<(u32, u32), u64> = HashMap::new();
    let data = Salvage::read(from.to_str().unwrap_or_default(), |_, f| match f {
        Found::Good(off, r) => {
            let at = match r.kind {
                PATCH => {
                    if !r.patch().is_empty() && seen.get(&r.coll).is_some_and(|i| i.off(r.rid).is_some()) {
                        patches.insert((r.coll, r.rid), off);
                    }
                    return;
                }
                // what an older version's cleaner copied has a good checksum, whatever had become of it
                PUT | NOTE if validate(r.data).is_err() => return holes.push(Hole::new(&Bad { off, size: r.size, rec: Some(r), late: false })),
                PUT => Some(off),
                DEL => None,
                _ => {
                    if let Some(s) = r.stamp().filter(|s| r.kind == NOTE && s.ts > base) {
                        stored.apply(r.data);
                        stored.ts = s.ts;
                    }
                    return;
                }
            };
            patches.remove(&(r.coll, r.rid));
            seen.entry(r.coll).or_default().recover(r.rid, at);
        }
        Found::Undone => undone += 1,
        Found::Bad(b) => holes.push(Hole::new(&b)),
    })?;
    if undone > 0 {
        notes.push(format!("a transaction at the end of the log was cut short, so none of its {undone} changes count"));
    }
    Ok(Old { data, stored, seen, patches, holes })
}
/// Leaves only the newer of two documents with the same _id, and says where the others are. An old version that came back, because
/// what replaced it or its removal is lost, may be in the way of a newer one.
fn drop_doubles(d: &mut Data, old: &Salvage) -> Vec<u64> {
    let mut doubles = vec![];
    for rid in d.ids.all() {
        while let Some(off) = d.ids.off(rid) {
            let id = get(old.log.rec(off).data, b"_id").unwrap_or(El::MISSING);
            let Some(other) = d.find_id(&old.log, &id).filter(|&o| o != rid) else { break };
            let gone = if old.age(off) < old.age(d.ids.off(other).unwrap()) { rid } else { other };
            let hash = d.by_rule(|| id.hash());
            doubles.push(d.ids.off(gone).unwrap());
            d.0.ids.remove(gone, hash, 0);
        }
    }
    doubles
}
/// Gives a collection its documents, and leaves out the indexes that do not fit them. Returns the documents that were in the way of
/// newer ones.
fn fill(c: &Coll, defs: &mut Vec<Def>, ids: Ids, old: &Salvage, lost: &mut Vec<String>) -> Vec<u64> {
    let mut d = c.write();
    d.0.ids = ids;
    let rule = d.rule;
    d.0.ids.settle(c.capped.is_some());
    let table = collation::under(rule, || d.ids.table(&old.log));
    d.0.ids.join(table);
    let doubles = if d.loose { vec![] } else { drop_doubles(&mut d, old) };
    let mut keep = vec![];
    for def in std::mem::take(defs) {
        let doc = def.to_doc();
        let name = def.name.clone();
        match d.build(&old.log, def, &c.ns, &mut || Ok(())) {
            Ok(_) => keep.push(doc),
            Err(e) => lost.push(format!("{}: the index {name} does not fit what was saved, and was left out: {}", c.ns, e.msg)),
        }
    }
    *c.defs.lock().unwrap() = keep;
    doubles
}
type Colls = BTreeMap<u32, (Coll, Vec<Def>)>;
/// Says what became of each damaged record, which is known once all collections have their documents. `named`: the catalog's file is
/// sound.
fn judge(old: &Old, colls: &Colls, doubles: Vec<u64>, named: bool, notes: &mut Vec<String>, lost: &mut Vec<String>) {
    let data = &old.data;
    let mut replaced = 0;
    let mut unknown = false;
    for h in &old.holes {
        let at = format!("{:05}.seg, byte {}", h.off / crate::storage::log::SEG, h.off % crate::storage::log::SEG);
        if h.late {
            notes.push(format!("{at}: the last {} bytes are a write that was cut short when the server stopped", h.size));
            continue;
        }
        // of a removal there may be nothing but its header, which is damaged
        let Some((kind, coll, rid, id)) = h.was.as_ref().filter(|w| w.0 == NOTE || colls.contains_key(&w.1) && (w.0 == PUT || w.3.is_some())) else {
            unknown = true;
            lost.push(match h.was {
                Some((DEL, ..)) => format!("{at}: the record of a deletion cannot be read"),
                _ => format!("{at}: {} bytes cannot be read, and what they were is not known", h.size),
            });
            continue;
        };
        if *kind == NOTE {
            let m = format!("{at}: a note about a change of a collection's name, options or indexes, or of users, cannot be read");
            // the catalog's file is written right after each of these
            if named {
                notes.push(m + ". The catalog has the change")
            } else {
                lost.push(m)
            }
            continue;
        }
        let c = &colls[coll].0;
        let what = id.as_ref().map_or(format!("{}, record {rid}", c.ns), |id| format!("{}, _id {}", c.ns, text(id)));
        match fate(&c.read(), data, h, *kind, *rid, id.as_ref().and_then(|d| get(d, b"_id"))) {
            Fate::Fine => replaced += 1,
            Fate::Older(off) if *kind == DEL => {
                let was = id_of(data.log.rec(off).data).unwrap_or_default();
                lost.push(format!("{at}: {}, _id {}: it was deleted, but that record is damaged, so the document is back", c.ns, text(&was)));
            }
            Fate::Older(off) => {
                let was = id_of(data.log.rec(off).data).unwrap_or_default();
                lost.push(format!("{at}: {what}: the newest version is damaged. An older one was saved, with _id {}", text(&was)));
            }
            Fate::Gone => lost.push(format!("{at}: {what}: the document is damaged and was not saved, unless it had been deleted since")),
        }
    }
    unknown |= !doubles.is_empty(); // where there is one, others may have come back unnoticed
    for off in doubles {
        let r = data.log.rec(off);
        lost.push(format!(
            "{:05}.seg, byte {}: {}, _id {}: a second document with this _id was left out; the newer one was saved",
            off / crate::storage::log::SEG,
            off % crate::storage::log::SEG,
            colls[&r.coll].0.ns,
            text(&id_of(r.data).unwrap_or_default())
        ));
    }
    if replaced > 0 {
        notes.push(format!("{replaced} damaged records did no harm: a newer change of the same document was read, or it was deleted"));
    }
    if unknown || !data.said.is_empty() {
        lost.push("Where it is not known what was lost, documents may be missing, an older version of a document may have taken the place of the newest, and deleted documents may be back".into());
    }
}
/// What an older document of a bucket could do harm with.
fn is_risky(field: &[u8]) -> bool {
    matches!(field, b"public" | b"rules")
}
/// Could a damaged record, written after this one, have been about the same document? Not if it reads as one about another.
fn may_be_older(old: &Old, colls: &Colls, off: u64, r: &Rec) -> bool {
    let id = id_of(r.data);
    old.holes.iter().filter(|h| !h.late && old.data.age(h.off) > old.data.age(off)).any(|h| match &h.was {
        Some((NOTE, ..)) => false,
        Some((_, coll, rid, Some(is))) if colls.contains_key(coll) => *coll == r.coll && (*rid == r.rid || Some(is) == id.as_ref()),
        _ => true,
    })
}
/// Writes the documents to the new directory, and returns how many there are.
fn write_docs(to: &Path, old: &Old, colls: &Colls, lost: &mut Vec<String>) -> Res<usize> {
    let data = &old.data;
    let log = Log::open(to.to_str().unwrap_or_default(), None, &mut [], |_, _, _| {}, |_| {})?;
    let mut docs = 0;
    let (mut pushed, mut synced) = (0, 0);
    let ready: HashMap<u32, (u32, Reading<Data>)> = colls.iter().map(|(id, (c, _))| (*id, (c.id, c.read()))).collect();
    data.again(|off, r| {
        let Some((id, _)) = ready.get(&r.coll).filter(|(_, d)| r.kind == PUT && d.ids.off(r.rid) == Some(off)) else { return Ok(()) };
        let whole = old.patches.get(&(r.coll, r.rid)).map(|&p| data.log.patched(off, p));
        if let Some(None) = whole {
            lost.push(format!("{:05}.seg, byte {}: the last small changes to a document could not be read. It was saved without them", off / crate::storage::log::SEG, off % crate::storage::log::SEG));
        }
        let unread = matches!(whole, Some(None));
        let mut d = std::borrow::Cow::from(r.data);
        if let Some(Some(new)) = whole {
            d = new.into();
        }
        // An older version of a bucket may open it to everyone, or have files deleted by a rule, though that was taken back since.
        if colls[&r.coll].0.ns == "kalkidb_files.buckets" && (unread || may_be_older(old, colls, off, &r)) && iter(&d).any(|e| is_risky(e.key)) {
            lost.push(format!("the bucket {} may have been saved with older settings, so it is private now and has no rules that delete files: look at all of its settings", text(&id_of(&d).unwrap_or_default())));
            d = doc(|o| iter(&d).filter(|e| !is_risky(e.key)).for_each(|e| o.el(&e))).into();
        }
        log.put(PUT, *id, r.rid, &d)?;
        docs += 1;
        let w = log.written();
        if w - synced > crate::storage::log::SEG {
            log.sync();
            (pushed, synced) = (w, w);
        } else if w - pushed > 4 << 20 {
            log.push();
            pushed = w;
        }
        Ok(())
    })?;
    let want: usize = ready.values().map(|(_, d)| d.ids.count).sum();
    if docs != want {
        return no(format!("{want} documents were found, but {docs} written")); // cannot be
    }
    drop(ready);
    log.close();
    drop(log);
    Ok(docs)
}
/// Saves the content of stored files, and says which files it is missing of. Their cards are documents, in collections of this name.
fn files(from: &Path, to: &Path, old: &Old, colls: &Colls, notes: &mut Vec<String>, lost: &mut Vec<String>) -> Res<()> {
    let saved = crate::storage::blobs::repair(from, to)?;
    let before = lost.len();
    let (what, then) = if saved.away.is_empty() { ("is damaged and was not saved", ["Delete this version", "Store it again, or delete it"]) } else { ("could not be read and was not saved", ["It may be on a drive that is missing"; 2]) };
    for (c, _) in colls.values() {
        let (part, earlier) = (c.ns == "kalkidb_files.parts", c.ns == "kalkidb_files.versions");
        if !part && !earlier && c.ns != "kalkidb_files.objects" {
            continue;
        }
        let d = c.read();
        for card in d.ids.all().filter_map(|r| d.ids.off(r)).map(|off| old.data.log.rec(off).data) {
            let there = |p: El| get(p.v, b"i").and_then(|i| i.v.try_into().ok()).is_some_and(|id| saved.blobs.len(&id).is_some());
            if get(card, b"c").is_none_or(|c| c.items().all(there)) {
                continue;
            }
            lost.push(match (part, opt_str(card, "b"), opt_str(card, "k")) {
                (false, Some(b), Some(k)) if earlier => {
                    let v = opt_str(card, "v").filter(|v| !v.is_empty()).unwrap_or("null");
                    format!("the version {v} of the file {k} in the bucket {b}: its content {what}. {}", then[0])
                }
                (false, Some(b), Some(k)) => format!("the file {k} in the bucket {b}: its content {what}. {}", then[1]),
                _ => format!("{}, _id {}: its content {what}", c.ns, text(&id_of(card).unwrap_or_default())),
            });
        }
    }
    // (with enough of the others, nothing is missing without them)
    if !saved.away.is_empty() {
        let all = saved.away.join("; ");
        if lost.len() > before {
            lost.insert(before, format!(
                "stored files: these drives could not be read: {all}. What is lost below may be whole there. See to it that they can be reached, for drives of other machines with the --keyFile and the --tls options of the server, and repair once more into another directory before you delete anything"
            ));
        } else {
            notes.push(format!("these drives with stored files could not be read, and nothing is missing without them: {all}"));
        }
    }
    notes.extend(saved.bad.into_iter().map(|b| format!("{b} are damaged, or were being written when the server stopped. If a file needed them, it is listed as lost")));
    Ok(())
}
/// Saves what can be read in `from` to the new directory `to`.
pub fn repair(from: &str, to: &str, mut tell: impl FnMut(&str)) -> Res<Outcome> {
    let (from, to) = (Path::new(from), Path::new(to));
    let _lock = check(from, to)?;
    write_whole(&to.join(STAGE), &[b"This repair has not finished\n"])?;
    let own = lock_dir(to.to_str().unwrap_or_default())?;
    let (mut lost, mut notes) = (vec![], vec![]);
    let (stored, named) = names(from, &mut notes, &mut lost)?;
    if from.join("replset").exists() {
        notes.push("this was a member of a replica set. The copy is a server on its own: give it a name with --replSet and start a new set, or, if another member has the data, start this one with an empty directory instead and let it copy from there".into());
    }

    tell("reading the data files");
    let mut old = read_all(from, stored, &mut notes)?;
    lost.extend(old.data.said.iter().cloned());
    if !named && !(old.stored.users.is_empty() && old.stored.roles.is_empty()) {
        // whether they are the newest is not certain, and an older one could let in the wrong person
        (old.stored.users, old.stored.roles) = Default::default();
        lost.push("catalog: the file is not sound, so users and roles were left out: create them again".into());
    }
    let mut colls = collections(&old.stored, &old.seen, &mut lost);
    let mut doubles = vec![];
    for (id, (c, defs)) in &mut colls {
        if !defs.is_empty() {
            tell(&format!("{}: checking its indexes", c.ns));
        }
        doubles.extend(fill(c, defs, old.seen.remove(id).unwrap_or_default(), &old.data, &mut lost));
    }
    judge(&old, &colls, doubles, named, &mut notes, &mut lost);

    tell("writing the new data files");
    let docs = write_docs(to, &old, &colls, &mut lost)?;
    if from.join(crate::storage::blobs::DIR).exists() {
        tell("copying the stored files");
    }
    files(from, to, &old, &colls, &mut notes, &mut lost)?;
    let report =
        [("Lost, or to be checked:", &lost), ("Good to know:", &notes)].iter().filter(|x| !x.1.is_empty()).map(|(h, v)| format!("{h}\n{}\n", v.iter().map(|l| format!("- {l}\n")).collect::<String>())).collect::<String>();
    let head = format!("Repair of {}: {docs} documents in {} collections saved\n\n", from.display(), colls.len());
    write_whole(&to.join(REPORT), &[head.as_bytes(), if report.is_empty() { b"Nothing was damaged\n" } else { report.as_bytes() }])?;

    let o = doc(|o| {
        o.i64("next", colls.values().map(|(c, _)| c.id as i64 + 1).fold(old.stored.next.max(1) as i64, i64::max));
        put_list(o, "colls", colls.values().map(|(c, _)| c.entry()));
        put_list(o, "users", old.stored.users.iter().cloned());
        put_list(o, "roles", old.stored.roles.iter().cloned());
    });
    write_doc(&to.join("catalog"), &o)?;

    tell("opening the copy to check it");
    drop(own);
    let n = colls.len();
    drop(colls);
    let db = Db::open(to.to_str().unwrap_or_default(), false, None)?;
    let got: usize = db.colls().iter().map(|c| c.read().ids.count).sum();
    if got != docs {
        return no(format!("the copy opens, but has {got} documents instead of {docs}"));
    }
    std::fs::remove_file(to.join(STAGE))?;
    Ok(Outcome { docs, colls: n, lost, notes })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What today's checks cannot see: a cleaner of an older version gave a damaged document a good checksum. And two documents
    /// with the same _id, as when the record of a removal is lost.
    #[test]
    fn broken_documents_and_doubles() {
        let dir = std::env::temp_dir().join(format!("kalkidb-repair-{}", std::process::id()));
        let (from, to) = (dir.join("from"), dir.join("to"));
        let doc = |id: i32, n: i32| {
            doc(|o| {
                o.i32("_id", id);
                o.i32("n", n);
            })
        };
        let db = Db::open(from.to_str().unwrap(), false, None).unwrap();
        let c = db.create("db.c", crate::storage::options::Options::default()).unwrap();
        for (rid, d) in [doc(0, 0), doc(1, 1), doc(2, 2)].iter().enumerate() {
            db.log.put(PUT, c.id, rid as u32, d).unwrap();
        }
        let mut broken = doc(1, 10);
        broken[4] = 0x77; // no type has this number
        db.log.put(PUT, c.id, 1, &broken).unwrap();
        db.log.put(PUT, c.id, 7, &doc(2, 20)).unwrap();
        db.log.close();
        drop((c, db));
        let r = repair(from.to_str().unwrap(), to.to_str().unwrap(), |_| {}).unwrap();
        assert_eq!((r.docs, r.colls, r.lost.len()), (3, 1, 3), "{:?}", r.lost);
        assert!(r.lost[0].contains("newest version is damaged") && r.lost[1].contains("second document"), "{:?}", r.lost);
        let db = Db::open(to.to_str().unwrap(), false, None).unwrap();
        let c = db.coll("db.c").unwrap().unwrap();
        let d = c.read();
        let got: Vec<i64> = d.ids.all().filter_map(|r| d.doc(&db.log, r)).map(|d| opt_int(d, "n", -1)).collect();
        assert_eq!(got, [0, 1, 20]);
        drop(d);
        drop((c, db));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
