//! Settings that were changed in the dashboard. They are of this server and not of its data: each member of a replica set has
//! its own, in a file beside its data, and has them again after a restart. An option of the command line wins over them.
use crate::base::err::*;
use crate::base::report::say;
use crate::base::sys;
use crate::commands::cmd::Cx;
use crate::commands::{params, recent};
use crate::types::bson::*;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const FILE: &str = "dashboard-settings.bson";
/// The parameters that the page Server changes, and so the only ones that are kept.
const PARAMETERS: [&str; 9] = [
    "cursorTimeoutMillis",
    "maxConcurrentMultiDocumentTransactions",
    "maxTransactionLockRequestTimeoutMillis",
    "minSnapshotHistoryWindowInSeconds",
    "notablescan",
    "scramSHA256IterationCount",
    "transactionLifetimeLimitSeconds",
    "ttlMonitorEnabled",
    "ttlMonitorSleepSecs",
];
/// The limit of slow operations, under the name of its option.
const SLOW: &str = "slowms";

struct Kept {
    path: PathBuf,
    saved: BTreeMap<&'static str, V<'static>>,
    /// What each was before a saved value took its place: what "reset" brings back.
    before: BTreeMap<&'static str, V<'static>>,
    /// Those that an option of the command line names.
    fixed: BTreeSet<&'static str>,
}
static KEPT: Mutex<Option<Kept>> = Mutex::new(None);
/// See fork::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    crate::base::fork::renew(&KEPT, None);
}

fn known(name: &str) -> Option<&'static str> {
    PARAMETERS.into_iter().chain([SLOW]).find(|p| *p == name)
}
fn current(name: &str) -> Option<V<'static>> {
    if name == SLOW { Some(V::i64(recent::slow_ms())) } else { params::current(name) }
}
fn put(name: &str, v: &El) -> Res<()> {
    if name != SLOW {
        return params::change(name, v);
    }
    match v.as_i64() {
        Some(ms) if (0..=3_600_000).contains(&ms) => {
            recent::limit(ms);
            Ok(())
        }
        _ => bad("The limit has to be from 0 to 3600000 milliseconds"),
    }
}
impl Kept {
    fn write(&self) -> std::io::Result<()> {
        let mut o = vec![];
        let d = o.begin();
        self.saved.iter().for_each(|(k, v)| o.raw(v.t, k.as_bytes(), &v.b));
        o.end(d);
        let new = self.path.with_extension("tmp");
        let mut f = sys::private_to_write(&new)?;
        f.write_all(&o)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&new, &self.path)?;
        self.path.parent().map_or(Ok(()), sys::sync_dir)
    }
}
/// Reads what was saved and sets it, but for what the command line names: `fixed`.
pub fn load(dir: &Path, fixed: impl Fn(&str) -> bool) {
    let path = dir.join(FILE);
    let mut k = Kept { path, saved: BTreeMap::new(), before: BTreeMap::new(), fixed: PARAMETERS.into_iter().chain([SLOW]).filter(|n| fixed(n)).collect() };
    match std::fs::read(&k.path) {
        Ok(d) if validate(&d).is_ok() => {
            for e in iter(&d) {
                let Some(name) = std::str::from_utf8(e.key).ok().and_then(known) else { continue };
                k.saved.insert(name, V::new(e.t, e.v));
                if k.fixed.contains(name) {
                    say('I', "CONTROL", &format!("{name} was changed in the dashboard, but the command line names it, so that holds"));
                    continue;
                }
                let was = current(name);
                match put(name, &e) {
                    Ok(()) => k.before.extend(was.map(|v| (name, v))),
                    Err(why) => say('W', "CONTROL", &format!("{name}, as the dashboard saved it, can't be set: {}", why.msg)),
                }
            }
        }
        Ok(_) => say('W', "CONTROL", &format!("{} is damaged: what was changed in the dashboard is not set", k.path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => say('W', "CONTROL", &format!("{}: {e}: what was changed in the dashboard is not set", k.path.display())),
    }
    *KEPT.lock().unwrap() = Some(k);
}
fn save(kept: &mut Kept) -> Res<()> {
    kept.write().or_else(|e| bad(format!("It is changed, but could not be saved, so it is lost on restart: {e}")))
}
/// Changes a setting and keeps it.
fn keep(name: &'static str, v: &El) -> Res<()> {
    let mut all = KEPT.lock().unwrap();
    let Some(k) = all.as_mut() else { return put(name, v) };
    let was = current(name);
    put(name, v)?;
    if let Some(was) = was {
        k.before.entry(name).or_insert(was);
    }
    let now = current(name).unwrap_or_else(|| V::new(v.t, v.v));
    k.saved.insert(name, now);
    save(k)
}
/// {set: {name: value}}, or {reset: name} to have what the server started with.
pub fn change(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    if let Some(name) = opt_str(cx.body, "reset") {
        let mut all = KEPT.lock().unwrap();
        let Some((k, name)) = all.as_mut().zip(known(name)) else { return bad("There is nothing to reset") };
        if k.saved.remove(name).is_some() {
            if let Some(v) = k.before.remove(name) {
                put(name, &v.el())?;
            }
            save(k)?;
        }
        return Ok(());
    }
    let set = opt_doc(cx.body, "set");
    let Some(e) = iter(set).next() else { return bad("There is nothing to set") };
    let Some(name) = std::str::from_utf8(e.key).ok().and_then(known) else { return bad("The dashboard doesn't change this setting") };
    keep(name, &e)
}
/// The limit of slow operations, as the page Slow queries sets it.
pub fn set_slow(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ms = opt_int(cx.body, "ms", -1);
    if !(1..=3_600_000).contains(&ms) {
        return bad("The limit has to be from 1 to 3600000 milliseconds");
    }
    keep(SLOW, &V::i64(ms).el())
}
/// Which are saved, and which the command line names.
pub fn list(_: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let all = KEPT.lock().unwrap();
    for (key, names) in [("saved", all.as_ref().map(|k| k.saved.keys().copied().collect::<Vec<_>>())), ("fixed", all.as_ref().map(|k| k.fixed.iter().copied().collect()))] {
        let a = o.begin_el(ARRAY, key.as_bytes());
        for (i, n) in names.unwrap_or_default().into_iter().enumerate() {
            o.str(&i.to_string(), n);
        }
        o.end(a);
    }
    Ok(())
}
