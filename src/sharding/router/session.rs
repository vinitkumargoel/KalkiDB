//! What a command that came to a router says of its session and of how it reads, for all that it has the shards do.
use crate::commands::cmd::Cx;
use crate::types::bson::*;
use std::cell::RefCell;

thread_local! {
    /// What the running command says of its session and of how it reads, for commands that it leads to. It belongs to the thread,
    /// as the stages of a pipeline and the cursors at the shards need it as well, which don't know the command. `during` alone
    /// brings it and takes it away.
    static OPTIONS: RefCell<Vec<u8>> = const { RefCell::new(vec![]) };
}
/// Brings back what the command around this one says.
struct Before(Vec<u8>);
impl Drop for Before {
    fn drop(&mut self) {
        OPTIONS.set(std::mem::take(&mut self.0));
    }
}
/// Runs a command that says nothing of its session until `keep_options` or `resume`.
pub(super) fn during<T>(command: impl FnOnce() -> T) -> T {
    let _before = Before(OPTIONS.take());
    command()
}
pub(super) fn keep_options(cx: &Cx) {
    let mut o = vec![];
    for e in iter(cx.body) {
        match e.key {
            b"lsid" | b"txnNumber" | b"autocommit" | b"$readPreference" | b"comment" => o.el(&e),
            b"writeConcern" if matches!(cx.name, "aggregate" | "mapReduce") => o.el(&e),
            b"readConcern" if e.t == DOC => {
                let at = opt_str(e.v, "level") == Some("snapshot") && get(e.v, b"atClusterTime").is_none() && get(cx.body, b"autocommit").is_none();
                let d = o.begin_el(DOC, b"readConcern");
                iter(e.v).filter(|x| !(at && x.key == b"afterClusterTime")).for_each(|x| o.el(&x));
                if at && cx.srv.cluster().time().is_ok_and(|t| t > 0) {
                    // the same moment on all shards
                    o.raw(TS, b"atClusterTime", &cx.srv.cluster().clock().now().to_le_bytes());
                }
                o.end(d);
            }
            _ => {}
        }
    }
    OPTIONS.set(o);
}
/// A later batch goes by what the cursor's own command said. Only a comment may be new.
pub fn resume(of: &[u8], b: &[u8]) {
    let new = get(b, b"comment");
    let mut o = vec![];
    elements(of).filter(|e| new.is_none() || e.key != b"comment").chain(new).for_each(|e| o.el(&e));
    OPTIONS.set(o);
}
pub fn options() -> Vec<u8> {
    OPTIONS.with_borrow(Clone::clone)
}
/// The time that a command outside a transaction reads at.
pub fn moment() -> Option<u64> {
    let o = OPTIONS.with_borrow(|o| if o.is_empty() { vec![] } else { doc(|d| d.extend_from_slice(o)) });
    get(opt_doc(&o, "readConcern"), b"atClusterTime").filter(|e| e.t == TS && get(&o, b"autocommit").is_none()).map(|e| rd64(e.v))
}
pub fn options_of(k: &str) -> Option<Vec<u8>> {
    OPTIONS.with_borrow(|v| elements(v).find(|e| e.key == k.as_bytes()).map(|e| e.v.to_vec()))
}
