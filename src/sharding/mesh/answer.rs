//! What another server's answer says.
pub use crate::network::peer::good;
use crate::base::err::*;
use crate::pipeline::elsewhere::batch;
use crate::types::bson::*;
use super::set::Set;
use std::sync::Arc;
use std::time::Duration;

/// The answer to a command whose `put_majority` says that it has to be on a majority: without that it has failed, as another primary may know
/// nothing of it.
pub fn safe(body: &[u8], d: Vec<u8>) -> Res<Vec<u8>> {
    let d = good(d)?;
    let w = opt_doc(body, "writeConcern");
    if opt_str(w, "w") == Some("majority")
        && get(w, b"wtimeout").is_none()
        && let Some(e) = get(&d, b"writeConcernError")
    {
        return err(opt_int(e.v, "code", 64) as i32, opt_str(e.v, "errmsg").unwrap_or("a write did not reach a majority"));
    }
    Ok(d)
}
/// Did the connection fail, so that nobody knows what became of the command?
pub fn lost(code: i32) -> bool {
    matches!(code, HOST_UNREACHABLE | HOST_NOT_FOUND | NETWORK_TIMEOUT | SOCKET_EXCEPTION)
}
/// Is it that the member asked is not, or no longer, primary?
pub fn deposed(code: i32) -> bool {
    matches!(code, NOT_PRIMARY | NOT_PRIMARY_NO_SECONDARY_OK | NOT_READY | INTERRUPTED_DUE_TO_REPL_STATE_CHANGE | STEPPED_DOWN | SHUTDOWN_IN_PROGRESS | INTERRUPTED_AT_SHUTDOWN)
}
/// What a server's listCollections says of one collection.
pub fn listing(at: &Arc<Set>, ns: &str, most: Duration) -> Res<Option<Vec<u8>>> {
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    let d = at.ask(
        &doc(|o| {
            o.i32("listCollections", 1);
            o.doc("filter", &doc(|o| o.str("name", coll)));
            o.str("$db", db);
        }),
        most,
    )?;
    let one = batch(&d).next().map(<[u8]>::to_vec);
    Ok(one)
}


#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_majority_that_was_asked_for_has_to_have_it() {
        let answer = || {
            doc(|o| {
                o.i32("ok", 1);
                o.doc("writeConcernError", &doc(|o| o.i32("code", STEPPED_DOWN)));
            })
        };
        let asked = |most: Option<i32>| {
            doc(|o| {
                o.doc("writeConcern", &doc(|o| {
                    o.str("w", "majority");
                    most.into_iter().for_each(|n| o.i32("wtimeout", n));
                }))
            })
        };
        assert!(safe(&asked(None), answer()).is_err_and(|e| deposed(e.code)));
        // who sets a limit looks for itself
        assert!(safe(&asked(Some(5)), answer()).is_ok() && safe(&doc(|o| o.i32("x", 1)), answer()).is_ok());
    }
    #[test]
    fn batches() {
        let answer = |name: &str| {
            let item = doc(|o| o.i32("x", 1));
            let list = doc(|o| o.doc("0", &item));
            (doc(|o| o.doc("cursor", &doc(|c| c.raw(ARRAY, name.as_bytes(), &list)))), item)
        };
        for name in ["firstBatch", "nextBatch"] {
            let (a, item) = answer(name);
            assert_eq!(batch(&a).collect::<Vec<_>>(), [&item[..]]);
        }
        assert_eq!(batch(&doc(|o| o.i32("ok", 1))).count(), 0);
    }
}
