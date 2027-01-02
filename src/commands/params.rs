//! Server parameters: getParameter, setParameter and --setParameter.
use crate::commands::auth::{Mech, X509};
use crate::types::bson::*;
use crate::commands::cmd::{Cx, generic};
use crate::base::err::*;
use crate::engine::plan;
use crate::storage::{mvcc, txn};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{LazyLock, Mutex, RwLock};

/// The parameters in order: a name; its kind (i 32 bits, l 64 bits, d a fraction, b true or false, s text); letters for what
/// holds of it (s and r: can be set at startup and at runtime, e: has an effect here, p: stands for a protection that there is
/// not, so that it can't be set); its value; and its bound.
const TABLE: &str = include_str!("params.txt");
/// How many clients have to encrypt: the values of tlsMode and those of its older name, sslMode.
pub const TLS_MODES: [&str; 4] = ["disabled", "allowTLS", "preferTLS", "requireTLS"];
pub const OLD_TLS_MODES: [&str; 4] = ["disabled", "allowSSL", "preferSSL", "requireSSL"];

struct Param {
    name: &'static str,
    kind: u8,
    traits: &'static str,
    value: &'static str,
    bound: &'static str,
}
static ALL: LazyLock<Vec<Param>> = LazyLock::new(|| {
    let part = |l: &'static str| {
        let mut w = l.split(' ').map(|w| if w == "-" { "" } else { w });
        let mut next = || w.next().unwrap_or("");
        Param { name: next(), kind: next().as_bytes()[0], traits: next(), value: next(), bound: next() }
    };
    TABLE.lines().map(part).collect()
});
/// Values that were changed. They are those of the process, as in MongoDB: the databases of a library share them.
static SET: RwLock<BTreeMap<&str, V>> = RwLock::new(BTreeMap::new());
/// requireApiVersion, which each command looks at.
pub static NEEDS_API: AtomicBool = AtomicBool::new(false);

/// For a new process that a fork has made: see embed::renew().
#[cfg(feature = "embed")]
pub fn forked() {
    crate::base::fork::renew_rw(&SET, BTreeMap::new());
    crate::base::fork::renew_rw(&LEVELS, BTreeMap::new());
}
fn find(name: &str) -> Option<&'static Param> {
    ALL.binary_search_by(|p| p.name.cmp(name)).ok().map(|i| &ALL[i])
}
/// A number, or 1 and 0 for true and false.
fn number(e: &El) -> Option<f64> {
    if e.t == BOOL { Some(e.truthy() as i32 as f64) } else { e.is_num().then(|| e.as_f64()) }
}
impl Param {
    fn has(&self, c: char) -> bool {
        self.traits.contains(c)
    }
    /// Is it there only on servers for tests?
    fn barred(&self) -> bool {
        self.has('t') && !on("enableTestCommands")
    }
    fn get(&self) -> V<'static> {
        if let Some(v) = SET.read().unwrap().get(self.name) {
            return v.clone();
        }
        match self.kind {
            b'i' => V::i32(self.value.parse().unwrap_or(0)),
            b'l' => V::i64(self.value.parse().unwrap_or(0)),
            b'd' => V::f64(self.value.parse().unwrap_or(0.0)),
            b'b' => V::bool(self.value == "true"),
            _ => V::str(self.value),
        }
    }
    /// The value as this parameter keeps it.
    fn take(&self, e: &El) -> Res<V<'static>> {
        let name = self.name;
        let refuse = |why: &str| bad(format!("Failed validating {name}: {why}"));
        // whoever sets such a one relies on it
        if self.has('p') && !(self.kind == b's' && e.as_str() == Some(self.value) || self.kind == b'b' && !e.truthy()) {
            return bad(format!("{name} protects nothing here, because this server does not do what it stands for, so that it can't be set"));
        }
        if name == "logLevel" {
            return match number(e) {
                Some(n) if n > -1.0 && n < 2147483648.0 => Ok(V::i32((n as i32).min(5))),
                _ => bad(format!("Invalid value for logLevel: logLevel: {}", crate::types::show::json(e))),
            };
        }
        if self.kind == b'b' {
            return Ok(V::bool(e.truthy()));
        }
        if name == "automationServiceDescriptor" {
            return match e.as_str() {
                None => err(TYPE, format!("Value for parameter {name} must be of type 'string'")),
                Some(s) if s.len() > 64 => err(OVERFLOW, format!("Value for parameter {name} must be no more than 64 bytes")),
                Some(s) => Ok(V::str(s)),
            };
        }
        if self.kind == b's' {
            return e.as_str().map(|s| V::str(s)).ok_or(()).or_else(|_| refuse("Unable to coerce value to correct type"));
        }
        let whole = self.kind != b'd';
        if !e.is_num() && e.t != BOOL {
            return refuse(if whole { "Unable to coerce value to integral type" } else { "Unable to coerce value to correct type" });
        }
        let n = number(e).unwrap_or(0.0);
        if self.kind == b'i' && !(-2147483648.0..2147483648.0).contains(&n) {
            return refuse("Out of bounds coercing to integral value");
        }
        let n = if whole { n.trunc() } else { n };
        let (or_equal, least) = self.bound.strip_prefix(">=").map_or((false, self.bound.strip_prefix('>')), |b| (true, Some(b)));
        if let Some(l) = least
            && let Ok(m) = l.parse::<f64>()
            && (n < m || n == m && !or_equal)
        {
            return bad(format!("Invalid value for parameter {name}: {n} is not greater than {}{l}", if or_equal { "or equal to " } else { "" }));
        }
        Ok(match self.kind {
            b'i' => V::i32(n as i32),
            b'l' => V::i64(if e.t == DOUBLE { n as i64 } else { e.as_i64().unwrap_or(n as i64) }),
            _ => V::f64(n),
        })
    }
    /// Keeps a value. The old one comes back.
    fn put(&self, v: V<'static>) -> V<'static> {
        let was = self.get();
        if self.name == "notablescan" {
            plan::NO_SCAN.store(v.el().truthy(), Relaxed);
        }
        if self.name == "requireApiVersion" {
            NEEDS_API.store(v.el().truthy(), Relaxed);
        }
        let n = v.el().as_i64().unwrap_or(0);
        match self.name {
            "transactionLifetimeLimitSeconds" => txn::LIFETIME.store(n as u64, Relaxed),
            "maxConcurrentMultiDocumentTransactions" => txn::MOST_OPEN.store(n as usize, Relaxed),
            "maxTransactionLockRequestTimeoutMillis" => txn::LOCK_WAIT.store(n, Relaxed),
            "minSnapshotHistoryWindowInSeconds" => {
                mvcc::WINDOW.store(n as u64, Relaxed);
                mvcc::ALWAYS.store(n > 0, Relaxed);
            }
            _ => {}
        }
        SET.write().unwrap().insert(self.name, v);
        was
    }
}
/// A parameter's value.
pub fn current(name: &str) -> Option<V<'static>> {
    find(name).map(Param::get)
}
/// Changes one that can be changed while the server runs.
pub fn change(name: &str, e: &El) -> Res<()> {
    let Some(p) = find(name).filter(|p| p.has('r')) else { return err(INVALID_OPTIONS, format!("{name} can't be changed while the server runs")) };
    p.put(p.take(e)?);
    unheard(p);
    Ok(())
}
/// The value of a parameter that is a number.
pub fn int(name: &str) -> i64 {
    find(name).and_then(|p| p.get().el().as_i64()).unwrap_or(0)
}
pub fn on(name: &str) -> bool {
    find(name).is_some_and(|p| p.get().el().truthy())
}
/// May clients sign in this way?
pub fn admits(mech: &str) -> bool {
    let v = find("authenticationMechanisms").map(|p| p.get());
    let v = v.as_ref().and_then(|v| std::str::from_utf8(v.b.get(4..v.b.len() - 1)?).ok()).unwrap_or("");
    v.is_empty() || v.split(',').any(|m| m == mech)
}

/// Sets a parameter from the command line: name=value.
pub fn startup(arg: &str) -> Result<(), String> {
    let (name, v) = arg.split_once('=').ok_or("--setParameter needs name=value")?;
    let p = find(name).filter(|p| p.has('s')).ok_or_else(|| format!("--setParameter: there is no parameter '{name}' to set at startup"))?;
    let value = match (p.kind, v) {
        (b's', _) => V::str(v),
        (b'b', "true" | "1") => V::bool(true),
        (b'b', "false" | "0") => V::bool(false),
        (b'b', _) => return Err(format!("--setParameter: {name} is true or false, not '{v}'")),
        (b'd', _) => V::f64(v.parse().map_err(|_| format!("--setParameter: '{v}' is not a number"))?),
        _ => V::i64(v.parse().map_err(|_| format!("--setParameter: '{v}' is not a whole number"))?),
    };
    if name == "authenticationMechanisms"
        && let Some(m) = v.split(',').find(|m| *m != X509 && Mech::of(m).is_none())
    {
        return Err(format!("--setParameter: '{m}' is no way to sign in here"));
    }
    p.put(p.take(&value.el()).map_err(|e| e.msg)?);
    unheard(p);
    Ok(())
}
/// How the members of the set show each other who they are, which an option has said.
pub fn members_prove_by(how: &str) {
    if let Some(p) = find("clusterAuthMode") {
        p.put(V::str(how));
    }
}
/// The parameters set so far.
pub fn given() -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    SET.read().unwrap().iter().for_each(|(k, v)| o.raw(v.t, k.as_bytes(), &v.b));
    o.end(d);
    o
}
fn unheard(p: &Param) {
    if !p.has('e') {
        crate::base::report::say('W', "CONTROL", &format!("the parameter {} is kept but changes nothing here", p.name));
    }
}

/// Parts of the server whose log messages MongoDB can tell apart.
const PARTS: &str = "accessControl assert command{ slowInProgress } control executor geo index network{ asio bridge opMsg connectionPool } processHealth query{ optimizer ce rejected } queryStats \
    replication{ election heartbeats initialSync rollback } sharding{ rangeDeleter shardingCatalogRefresh migration reshard migrationPerf } storage{ recovery journal wt{ wtBackup wtCheckpoint \
    wtCheckpointCleanup wtCompact wtDisagg wtEviction wtFileOps wtHS wtLiveRestore wtRecovery wtRTS wtSalvage wtTiered wtTimestamp wtTransaction wtVerify wtWriteLog } magicRestore } write ftdc \
    transaction test resourceConsumption streams disaggregatedStorage extension{ extensionMongot } trafficRecorder";
/// How much each part says, where that was set: names such as storage.journal, and "" for all.
static LEVELS: RwLock<BTreeMap<String, i32>> = RwLock::new(BTreeMap::new());

fn level(part: &str) -> i32 {
    LEVELS.read().unwrap().get(part).copied().unwrap_or(-1)
}
fn levels() -> V<'static> {
    let mut o = vec![];
    let mut open = vec![o.begin()];
    let mut path = vec![];
    o.i32("verbosity", int("logLevel") as i32);
    for w in PARTS.split_ascii_whitespace() {
        if w == "}" {
            path.pop();
            o.end(open.pop().unwrap());
            continue;
        }
        let name = w.trim_end_matches('{');
        path.push(name);
        let d = o.begin_el(DOC, name.as_bytes());
        o.i32("verbosity", level(&path.join(".")));
        if name == w {
            path.pop();
            o.end(d);
        } else {
            open.push(d);
        }
    }
    o.end(open.pop().unwrap());
    V::new(DOC, &o)
}
/// The levels a document asks for: the name of a part and the level.
fn asked(d: &[u8], path: &str, out: &mut Vec<(String, i32)>) -> Res<()> {
    for e in iter(d) {
        let key = String::from_utf8_lossy(e.key);
        let part = if path.is_empty() { key.to_string() } else { format!("{path}.{key}") };
        let whole = |part: &str| {
            let why = match number(&e) {
                None => "Unable to coerce value to integral type",
                Some(n) if !n.is_finite() => "Unable to coerce NaN/Inf to integral type",
                Some(n) if n.abs() >= 2147483648.0 => "Out of bounds coercing to integral value",
                Some(n) if n <= -2.0 => return bad(format!("Expected {part} to be greater than or equal to -1, but found {}", n.trunc())),
                Some(n) => return Ok(n.min(5.0) as i32),
            };
            bad(format!("Expected {part} to be safely cast to integer, but could not: {why}"))
        };
        if key == "verbosity" {
            out.push((path.into(), whole(&part)?));
        } else if get_path(levels().el().v, format!("{part}.verbosity").as_bytes()).is_none() {
            return bad(format!("Invalid component name {}", if path.is_empty() { format!("default.{part}") } else { part }));
        } else if e.t == DOC {
            asked(e.v, &part, out)?;
        } else {
            // a bare number is the part's own level
            let shown = if path.is_empty() { format!("default.{part}") } else { part.clone() };
            if !e.is_num() {
                return bad(format!("Invalid type {}for component {shown}", type_name(e.t)));
            }
            out.push((part, whole(&shown)?));
        }
    }
    Ok(())
}

fn value(cx: &Cx, p: &Param) -> V<'static> {
    match p.name {
        "authenticationMechanisms" => V::array(crate::commands::auth::WAYS.into_iter().filter(|m| admits(m)).map(V::str)),
        "featureCompatibilityVersion" => {
            let mut o = vec![];
            let d = o.begin();
            o.str("version", crate::commands::admin::FCV);
            o.end(d);
            V::new(DOC, &o)
        }
        "logComponentVerbosity" => levels(),
        "tlsMode" => V::str(TLS_MODES[mode(cx)]),
        "sslMode" => V::str(OLD_TLS_MODES[mode(cx)]),
        _ => p.get(),
    }
}
/// The place of the TLS mode in TLS_MODES.
fn mode(cx: &Cx) -> usize {
    cx.srv.tls.as_ref().map_or(0, |t| t.mode())
}
fn plain_text(e: &El) -> String {
    e.as_str().map_or_else(|| crate::types::show::json(e), String::from)
}
/// While the server runs, the TLS mode can only become one step stricter.
fn next_mode(cx: &Cx, name: &str, e: &El) -> Res<V<'static>> {
    let (names, to) = (if name == "tlsMode" { TLS_MODES } else { OLD_TLS_MODES }, plain_text(e));
    let Some(i) = names.iter().position(|m| *m == to) else {
        return bad(format!("Invalid {name} setting '{to}', expected one of: '{}', '{}', '{}', or '{}'", names[0], names[1], names[2], names[3]));
    };
    match mode(cx) {
        n if n > 0 && i == n + 1 => Ok(V::str(names[i])),
        n => bad(format!("Illegal state transition for {name}, attempt to change from {} to {to}", names[n])),
    }
}
/// How members of a cluster prove who they are also changes step by step, towards certificates.
fn next_cluster_mode(cx: &Cx, p: &Param, e: &El) -> Res<V<'static>> {
    const STEPS: [&str; 4] = ["keyFile", "sendKeyFile", "sendX509", "x509"];
    let (to, was) = (plain_text(e), p.get());
    let was = was.el().as_str().unwrap_or("undefined").to_string();
    let Some(i) = STEPS.iter().position(|m| *m == to) else { return bad(format!("Invalid clusterAuthMode '{to}'")) };
    if i > 0 && mode(cx) < 2 {
        return bad("Illegal state transition for clusterAuthMode, need to enable SSL for outgoing connections");
    }
    if STEPS.iter().position(|m| *m == was).is_some_and(|n| i != n + 1) {
        return err(5579202, format!("Illegal state transition for clusterAuthMode from '{was}' to '{to}'"));
    }
    if i > 0 {
        return bad(format!("Members show each other the key of --keyFile here and nothing else, so that clusterAuthMode can't be '{to}'"));
    }
    Ok(V::str(STEPS[i]))
}
/// Writes one down with its value.
pub fn put(cx: &Cx, name: &str, o: &mut Vec<u8>) {
    if let Some(p) = find(name) {
        let v = value(cx, p);
        o.raw(v.t, name.as_bytes(), &v.b);
    }
}
pub fn get_parameter(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let how = if cx.arg.t == DOC { cx.arg.v } else { EMPTY };
    let (mut all, mut details, mut at) = (cx.arg.as_str() == Some("*"), false, None);
    for e in iter(how).filter(|e| !e.is_nullish()) {
        let key = String::from_utf8_lossy(e.key);
        match &*key {
            "showDetails" | "allParameters" if !e.is_num() && e.t != BOOL => {
                return err(TYPE, format!("BSON field 'getParameter.{key}' is the wrong type '{}', expected types '[long, bool, decimal, double, int]'", type_name(e.t)));
            }
            "showDetails" => details = e.truthy(),
            "allParameters" => all = e.truthy(),
            "setAt" if e.t != STR => return err(TYPE, format!("BSON field 'getParameter.setAt' is the wrong type '{}', expected type 'string'", type_name(e.t))),
            "setAt" => match e.as_str() {
                Some("startup") => at = Some('s'),
                Some("runtime") => at = Some('r'),
                v => return bad(format!("Enumeration value '{}' for field 'getParameter.setAt' is not a valid value.", v.unwrap_or(""))),
            },
            _ => return crate::base::err::unknown_field(&format!("getParameter.{key}")),
        }
    }
    let mark = o.len();
    for p in ALL.iter().filter(|p| (all || get(cx.body, p.name.as_bytes()).is_some()) && at.is_none_or(|c| p.has(c)) && !p.barred()) {
        let v = value(cx, p);
        if !details {
            o.raw(v.t, p.name.as_bytes(), &v.b);
            continue;
        }
        let d = o.begin_el(DOC, p.name.as_bytes());
        o.raw(v.t, b"value", &v.b);
        o.bool("settableAtRuntime", p.has('r'));
        o.bool("settableAtStartup", p.has('s'));
        o.end(d);
    }
    if on("enableTestCommands") {
        for e in iter(cx.body).skip(1) {
            if let Some(v) = std::str::from_utf8(e.key).ok().and_then(crate::commands::failpoint::parameter) {
                o.raw(DOC, e.key, &v);
            }
        }
    }
    if o.len() == mark { err(INVALID_OPTIONS, "no option found to get") } else { Ok(()) }
}
pub fn set_parameter(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    // (one at a time: what some may become next depends on what they are)
    static TURN: Mutex<()> = Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let mut new = vec![];
    let mut parts = None;
    for e in iter(cx.body).skip(1).filter(|e| !generic(e.key)) {
        let name = String::from_utf8_lossy(e.key);
        let Some(p) = find(&name) else { return err(INVALID_OPTIONS, format!("attempted to set unrecognized parameter [{name}], use help:true to see options ")) };
        if p.barred() {
            return err(INVALID_OPTIONS, format!("Server parameter: '{name}' is disabled"));
        }
        if !p.has('r') {
            return err(ILLEGAL_OPERATION, format!("not allowed to change [{name}] at runtime"));
        }
        match p.name {
            "logComponentVerbosity" if e.t != DOC => return err(TYPE, format!("log component verbosity is not a BSON object: logComponentVerbosity: {}", crate::types::show::json(&e))),
            "logComponentVerbosity" => {
                let mut l = vec![];
                asked(e.v, "", &mut l)?;
                parts = Some((l, levels()));
            }
            "tlsMode" | "sslMode" => new.push((p, next_mode(cx, p.name, &e)?)),
            "clusterAuthMode" => new.push((p, next_cluster_mode(cx, p, &e)?)),
            _ => new.push((p, p.take(&e)?)),
        }
    }
    if new.is_empty() && parts.is_none() {
        return err(INVALID_OPTIONS, "no option found to set, use help:true to see options ");
    }
    new.sort_by_key(|(p, _)| p.name);
    let mut was = vec![];
    for (p, v) in new {
        if matches!(p.name, "tlsMode" | "sslMode") {
            was.push((p.name, value(cx, p)));
            let names = if p.name == "tlsMode" { TLS_MODES } else { OLD_TLS_MODES };
            if let Some(t) = &cx.srv.tls {
                t.set_mode(names.iter().position(|m| v.el().as_str() == Some(m)).unwrap_or(0));
            }
            continue;
        }
        was.push((p.name, p.put(v)));
        unheard(p);
    }
    if let Some((l, old)) = parts {
        let mut have = LEVELS.write().unwrap();
        for (part, n) in l {
            if part.is_empty() {
                find("logLevel").unwrap().put(V::i32(n.max(0)));
            } else {
                have.insert(part, n);
            }
        }
        was.push(("logComponentVerbosity", old));
    }
    was.sort_by_key(|w| w.0);
    o.raw(was[0].1.t, b"was", &was[0].1.b);
    Ok(())
}

#[cfg(all(test, feature = "embed"))]
mod tests {
    use super::*;
    use crate::base::fork::renew_rw;
    #[test]
    fn renewed_locks() {
        let m: &'static RwLock<i32> = Box::leak(Box::new(RwLock::new(1)));
        renew_rw(m, 2);
        assert_eq!(*m.read().unwrap(), 1);
        // as of a thread that the new process does not have
        std::mem::forget(m.read().unwrap());
        assert!(m.try_write().is_err());
        renew_rw(m, 3);
        assert_eq!(*m.try_write().unwrap(), 3);
    }
}
