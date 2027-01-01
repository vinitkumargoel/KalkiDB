//! `kalkidb find`, `kalkidb insert` and the others: one operation on a running server from the command line, for AI agents and scripts.
//! What goes in and comes out is JSON, errors too, and each kind of failure ends with a number of its own. docs/cli.md says how to use them.
use crate::base::err::{Err, code_text};
use crate::terminal::cli::batch::{any, batch};
use crate::terminal::cli::help::VERBS;
use crate::terminal::cli::look::{collections, databases, describe, indexes, status};
use crate::terminal::cli::manage::{create, create_index, drop_database, drop_index, rename, simple};
use crate::terminal::cli::output::{json, put, text};
use crate::terminal::cli::read::{aggregate, count, distinct, explain, find, watch};
use crate::terminal::cli::wire::Wire;
use crate::terminal::cli::write::{delete, insert, replace, update};
use crate::types::bson::*;
use std::collections::BTreeMap;
use std::io::Write as _;

mod batch;
mod check;
mod help;
mod look;
mod manage;
mod output;
mod read;
mod wire;
mod write;

/// The numbers that the program ends with.
const REFUSED: i32 = 1;
const USAGE: i32 = 2;
const UNREACHABLE: i32 = 3;
const SIGN_IN: i32 = 4;
const READ_ONLY: i32 = 5;

/// So many documents are shown unless --limit says otherwise, and so many bytes of them unless --maxBytes does: an agent reads all it gets.
const LIMIT: i64 = 100;
const BYTES: usize = 1_000_000;
/// How long a read may take unless --timeout says otherwise. Writes are not cut short on their own.
const SECONDS: u64 = 60;
/// The documents of an insert go in parts of so many, or of so many bytes.
const PART: usize = 1000;
const PART_BYTES: usize = 16 << 20;
/// More new ids than this are only counted.
const IDS: usize = 1000;
/// How often a transaction that came into conflict with another one is tried.
const TRIES: usize = 5;

/// Why the program ends without having done all.
struct Fail {
    exit: i32,
    code: i32,
    name: String,
    msg: String,
    /// The error labels and other fields of the server's answer
    reply: Vec<u8>,
    /// It may have been done all the same.
    unsure: bool,
}
type Done<T> = Result<T, Fail>;
fn fail(exit: i32, name: &str, msg: impl Into<String>) -> Fail {
    Fail { exit, code: 0, name: name.into(), msg: msg.into(), reply: vec![], unsure: false }
}
fn usage<T>(msg: impl Into<String>) -> Done<T> {
    Err(fail(USAGE, "Usage", msg))
}
impl From<Err> for Fail {
    fn from(e: Err) -> Fail {
        Fail { exit: REFUSED, code: e.code, name: code_text(e.code).into(), msg: e.msg, reply: vec![], unsure: false }
    }
}
impl Fail {
    /// An error as the server tells it, of a whole command or of a single statement.
    fn told(d: &[u8]) -> Fail {
        let code = opt_int(d, "code", 8) as i32;
        let name = opt_str(d, "codeName").map_or_else(|| code_text(code).to_string(), String::from);
        Fail { exit: REFUSED, code, name, msg: opt_str(d, "errmsg").unwrap_or("the command failed").into(), reply: d.into(), unsure: false }
    }
    fn show(&self) {
        let d = doc(|o| {
            o.i32("ok", 0);
            let e = o.begin_el(DOC, b"error");
            if self.code != 0 {
                o.i32("code", self.code);
            }
            o.str("name", &self.name);
            o.str("message", &self.msg);
            for k in ["errorLabels", "keyPattern", "keyValue", "errInfo"] {
                get(&self.reply, k.as_bytes()).into_iter().for_each(|e| o.el(&e));
            }
            o.end(e);
        });
        let mut line = text(&d).unwrap_or_default();
        line.push(b'\n');
        let _ = std::io::stderr().write_all(&line);
    }
}

/// What the command line says.
struct Asked {
    verb: &'static help::Verb,
    words: Vec<String>,
    /// The options with a value, and the flags with an empty one
    options: BTreeMap<String, String>,
    read_only: bool,
}
impl Asked {
    fn has(&self, k: &str) -> bool {
        self.options.contains_key(k)
    }
    fn number<T: std::str::FromStr>(&self, k: &str) -> Done<Option<T>> {
        self.options.get(k).map_or(Ok(None), |v| v.parse().map(Some).or_else(|_| usage(format!("{k} needs a number, not '{v}'"))))
    }
    fn json(&self, k: &str, kinds: &[u8]) -> Done<Option<V<'static>>> {
        self.options.get(k).map(|v| json(k, v, kinds)).transpose()
    }
    fn word(&self, i: usize) -> Option<&str> {
        self.words.get(i).map(|s| &s[..])
    }
    /// A word that has to be there, as the description of the operation names it.
    fn need(&self, i: usize, what: &str) -> Done<&str> {
        self.word(i).map_or_else(|| usage(format!("{} needs {what}. It is used as: kalkidb {} {}", self.verb.name, self.verb.name, self.verb.takes)), Ok)
    }
}

/// Is this the name of an operation?
pub fn is(name: &str) -> bool {
    name == "help" || VERBS.iter().any(|v| v.name == name)
}
pub fn command(name: &str, args: impl Iterator<Item = String>) -> ! {
    let end = match run(name, args) {
        Ok(None) => 0,
        Ok(Some(f)) | Err(f) => {
            f.show();
            // the server has noted its own
            if matches!(f.exit, UNREACHABLE | SIGN_IN) || f.exit == REFUSED && f.reply.is_empty() {
                crate::commands::diary::tool(name, &f.msg);
            }
            f.exit
        }
    };
    std::process::exit(end)
}
fn run(name: &str, args: impl Iterator<Item = String>) -> Done<Option<Fail>> {
    let args: Vec<String> = args.collect();
    if name == "help" || args.iter().any(|a| a == "--help" || a == "-h") {
        let of = if name == "help" { args.iter().find(|a| !a.starts_with('-')).map_or("", |a| a) } else { name };
        put(help::text(of).map_or_else(|| usage(format!("there is no operation '{of}'. There are: {}", help::names())), Ok)?.as_bytes());
        return Ok(None);
    }
    let Some(verb) = VERBS.iter().find(|v| v.name == name) else { return usage(format!("there is no operation '{name}'")) };
    let mut a = Asked { verb, words: vec![], options: BTreeMap::new(), read_only: std::env::var("KALKIDB_READ_ONLY").is_ok_and(|v| !matches!(&v[..], "" | "0" | "false")) };
    let mut args = args;
    let mut place = wire::Place::take(&mut args)?;
    let mut args = args.into_iter();
    while let Some(w) = args.next() {
        // "-" is the standard input
        if !w.starts_with("--") && (w == "-" || !w.starts_with('-') || w.parse::<f64>().is_ok()) {
            a.words.push(w);
            continue;
        }
        let (k, v) = w.split_once('=').map_or((w.clone(), None), |(k, v)| (k.into(), Some(v.to_string())));
        if k == "--readOnly" {
            a.read_only = true;
            continue;
        }
        let mut val = || v.clone().or_else(|| args.next()).map_or_else(|| usage(format!("{k} needs a value")), Ok);
        if k == "--db" {
            place.db = Some(val()?);
            continue;
        }
        let Some(o) = help::OPTIONS.iter().find(|o| o.name == k) else { return usage(format!("unknown option {k}. kalkidb {name} --help lists those that there are")) };
        if !verb.options.contains(&o.name) {
            return usage(format!("{k} means nothing to {name}. It takes: {}", if verb.options.is_empty() { "no options of its own".into() } else { verb.options.join(", ") }));
        }
        let v = if o.value.is_empty() { String::new() } else { val()? };
        if a.options.insert(k.clone(), v).is_some() {
            return usage(format!("{k} is given twice"));
        }
    }
    let most = verb.takes.split_whitespace().count();
    if a.words.len() > most {
        return usage(format!("'{}' is one word too many: put JSON between single quotes. It is used as: kalkidb {name} {}", a.words[most], verb.takes));
    }
    if a.read_only && verb.writes {
        return Err(fail(READ_ONLY, "ReadOnly", format!("{name} changes data, and --readOnly or KALKIDB_READ_ONLY forbids that. Nothing was changed")));
    }
    let seconds = a.number::<u64>("--timeout")?;
    let mut w = Wire::new(place, a.read_only, seconds, verb)?;
    match name {
        "status" => status(&mut w),
        "databases" => databases(&mut w),
        "collections" => collections(&a, &mut w),
        "describe" => describe(&a, &mut w),
        "indexes" => indexes(&a, &mut w),
        "find" => find(&a, &mut w),
        "count" => count(&a, &mut w),
        "distinct" => distinct(&a, &mut w),
        "aggregate" => aggregate(&a, &mut w),
        "explain" => explain(&a, &mut w),
        "watch" => watch(&a, &mut w),
        "insert" => insert(&a, &mut w),
        "update" => update(&a, &mut w),
        "replace" => replace(&a, &mut w),
        "delete" => delete(&a, &mut w),
        "create" => create(&a, &mut w),
        "create-index" => create_index(&a, &mut w),
        "drop-index" => drop_index(&a, &mut w),
        "rename" => rename(&a, &mut w),
        "drop" => simple(&a, &mut w, "drop"),
        "drop-database" => drop_database(&a, &mut w),
        "run" => any(&a, &mut w),
        "batch" => batch(&a, &mut w),
        _ => usage(format!("there is no operation '{name}'")),
    }
}
#[cfg(test)]
mod tests;
