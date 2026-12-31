//! Stored files over several drives (storage/spread), for people: the field `drives` of filesStatus, and the command manageFileDrives.
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::commands::rights::On;
use crate::storage::spread::{How, Shown};
use crate::types::bson::*;

/// What is so, in one word and one sentence. The words are "ok", "less" (a drive is missing, and nothing is lost), "last" (no other may fail) and
/// "lost" (files can't be read now).
pub fn summary(s: &Shown) -> (&'static str, String) {
    let bad = s.drives.iter().filter(|d| !d.leaves && d.how != How::Good).count();
    let some = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    match s.left {
        None if bad == 0 => ("lost", "Some files can't be read now, though all drives are there. What can be made anew of them is being made".into()),
        None => ("lost", format!("{} can't be used, and files that lie on too many of them can't be read. Nothing is deleted. Bring drives back", some(bad, "drive"))),
        Some(0) => ("last", format!("{}All files can be read, but no other drive may fail until the lost pieces are made anew", if bad > 0 { format!("{} can't be used. ", some(bad, "drive")) } else { String::new() })),
        Some(n) if bad > 0 || n < s.spare => ("less", format!("{}All files can be read, and {} may fail", if bad > 0 { format!("{} can't be used. ", some(bad, "drive")) } else { String::new() }, some(n, "more drive"))),
        Some(n) => ("ok", format!("All files are safe. {} may fail", some(n, "drive"))),
    }
}
/// `places`: whether the reader may know where the drives are.
pub(super) fn put(srv: &Server, places: bool, o: &mut Vec<u8>) {
    let Some(s) = srv.db.blobs.shown_drives() else { return };
    let (state, text) = summary(&s);
    let d = doc(|o| {
        o.bool("on", s.on);
        o.str("state", state);
        o.str("text", &text);
        o.i32("spare", s.spare as i32);
        s.left.iter().for_each(|n| o.i32("mayFail", *n as i32));
        for (k, n) in [("volumes", s.volumes), ("toRepair", s.hurt), ("toMove", s.moving), ("unreadable", s.away), ("repaired", s.healed)] {
            o.i64(k, n as i64);
        }
        let mut number = 0;
        let mut one = |d: &crate::storage::spread::State| {
            number += 1;
            doc(|o| {
                o.i32("drive", number);
                o.str("id", &format!("{:016x}", d.id));
                o.str("state", d.how.word());
                if places {
                    o.str("place", &d.place);
                    if !d.why.is_empty() {
                        o.str("why", &d.why);
                    }
                }
                if d.leaves {
                    o.bool("leaves", true);
                }
                if let Some(r) = &d.room {
                    o.i64("free", r.free as i64);
                    o.i64("total", r.all as i64);
                    let same = s.drives.iter().filter(|x| x.room.as_ref().is_some_and(|x| x.disk == r.disk)).count();
                    if same > 1 {
                        o.bool("sharesDisk", true);
                    }
                }
                for (k, n) in [("pieces", d.parts), ("lacks", d.lacks), ("errors", d.errors)] {
                    o.i64(k, n as i64);
                }
            })
        };
        o.raw(ARRAY, b"list", &V::array(s.drives.iter().map(|d| V::own(DOC, one(d)))).b);
    });
    o.doc("drives", &d);
}
const ACTIONS: [&str; 3] = ["list", "replace", "trust"];
/// {manageFileDrives: "list"}, {manageFileDrives: "replace", id, place} and {manageFileDrives: "trust"}. They tell of directories of the machine and write there, so
/// they are for whoever may steer the server.
pub fn command(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let what = cx.arg.as_str().unwrap_or("");
    if !ACTIONS.contains(&what) {
        return bad(format!("manageFileDrives has to be one of: {}.", ACTIONS.join(", ")));
    }
    cx.need(On::Cluster, if what == "list" { "serverStatus" } else { "setParameter" })?;
    let blobs = &cx.srv.db.blobs;
    let done = match what {
        "replace" => {
            let id = opt_str(cx.body, "id").and_then(|s| u64::from_str_radix(s, 16).ok());
            let Some((id, place)) = id.zip(opt_str(cx.body, "place").filter(|p| !p.is_empty())) else {
                return bad("\"replace\" takes the id of a drive, as \"list\" shows it, and as place an empty directory on the new drive.");
            };
            blobs.replace_drive(id, place)
        }
        "trust" => blobs.trust_drives(),
        _ => Ok(()),
    };
    done.or_else(|e| if e.kind() == std::io::ErrorKind::InvalidInput { bad(format!("{e}.")) } else { Err(e.into()) })?;
    put(cx.srv, true, o);
    Ok(())
}
