//! The page "Logs".
use crate::base::err::*;
use crate::commands::diary;
use crate::types::bson::*;

/// The log files' lines between two moments, as `kalkidb logs` puts them together.
pub(super) fn between(ask: &[u8]) -> Res<Vec<u8>> {
    /// It is made in memory.
    const MOST: u64 = 32 << 20;
    let Some(dir) = diary::place() else { return bad("This server keeps no log files: --logDir says where they go.") };
    let at = |k: &str| get(ask, k.as_bytes()).filter(|e| e.t == DATE).map(|e| e.millis());
    let (Some(from), Some(to)) = (at("from"), at("to")) else { return bad("The time frame has to have a beginning and an end.") };
    if from >= to {
        return bad("The time frame ends before it begins.");
    }
    diary::flush();
    let mut o = vec![];
    if diary::export::copy(&dir, from, to, MOST, &mut o)?.cut {
        return bad(format!("The log of this time is larger than {} MB. Choose a shorter time, or run kalkidb logs on the server's machine.", MOST >> 20));
    }
    Ok(o)
}
