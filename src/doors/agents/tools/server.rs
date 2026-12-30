//! The tools that show how the server does.
use super::shape::command_shape;
use super::{Call, json, json_list, quoted_data};
use crate::base::err::*;
use crate::base::work;
use crate::commands::recent;
use crate::types::bson::*;
use crate::types::json_text;

pub(super) fn running_operations(c: &mut Call) -> Res<String> {
    let own = c.sess.who.addr.clone();
    let stages = [
        doc(|o| o.doc("$currentOp", &doc(|o| o.bool("allUsers", true)))),
        doc(|o| {
            o.doc(
                "$match",
                &doc(|o| {
                    o.bool("active", true);
                    o.doc("client", &doc(|o| o.str("$ne", &own)));
                }),
            )
        }),
        doc(|o| o.doc("$sort", &doc(|o| o.i32("microsecs_running", -1)))),
        doc(|o| o.i32("$limit", 50)),
    ];
    let all = c.documents("admin", None, &stages, 51)?;
    let list: Vec<_> = all
        .iter()
        .map(|d| {
            doc(|o| {
                for e in iter(d) {
                    match e.key {
                        b"command" if e.t == DOC => o.doc("command", &command_shape(e.v, c.agent.values)),
                        b"opid" | b"op" | b"ns" | b"desc" | b"secs_running" | b"microsecs_running" | b"planSummary" | b"waitingForLock" | b"progress" | b"appName" => o.el(&e),
                        _ => {}
                    }
                }
            })
        })
        .collect();
    c.docs = list.len();
    Ok(quoted_data(&format!("{} operations are running, the longest first.", list.len()), &json_list(&list)?, ""))
}
pub(super) fn server_health(c: &mut Call) -> Res<String> {
    let s = c.command("admin", |o| o.i32("serverStatus", 1))?;
    let members = if c.srv.repl.is_some() { Some(c.command("admin", |o| o.i32("replSetGetStatus", 1))?) } else { None };
    let o = doc(|o| {
        o.str("version", env!("CARGO_PKG_VERSION"));
        for k in ["uptime", "localTime"] {
            get(&s, k.as_bytes()).iter().for_each(|e| o.el(e));
        }
        if let Some((secs, v)) = recent::lately(300) {
            let round = |x: f64| (x * 100.0).round() / 100.0;
            let each = |time: f64, n: f64| if n > 0.0 { round(time / n / 1000.0) } else { 0.0 };
            o.doc(
                "lately",
                &doc(|o| {
                    o.int("overSeconds", secs as i64);
                    for (i, k) in ["inserts", "queries", "updates", "deletes", "getMores", "commands", "aggregations"].iter().enumerate() {
                        o.f64(&format!("{k}PerSecond"), round(v[i]));
                    }
                    o.f64("millisPerRead", each(v[7], v[8]));
                    o.f64("millisPerWrite", each(v[9], v[10]));
                    o.f64("bytesInPerSecond", round(v[11]));
                    o.f64("bytesOutPerSecond", round(v[12]));
                    o.f64("processorsBusy", round(v[13] / 1e6));
                }),
            );
        }
        let pick = |o: &mut Vec<u8>, of: &str, keys: &[&str]| {
            let d = opt_doc(&s, of);
            o.doc(of, &doc(|o| keys.iter().filter_map(|k| get(d, k.as_bytes())).for_each(|e| o.el(&e))));
        };
        o.int("processors", std::thread::available_parallelism().map_or(1, |n| n.get()) as i64);
        pick(o, "connections", &["current", "available", "active", "rejected"]);
        pick(o, "mem", &["resident"]);
        pick(o, "opcounters", &["insert", "query", "update", "delete", "getmore", "command", "aggregate"]);
        for (k, count) in [("waits", "count"), ("work", "runs")] {
            let all = get_path(&s, format!("kalkidb.{k}").as_bytes()).filter(|w| w.t == DOC);
            o.doc(k, &doc(|o| all.iter().flat_map(|w| iter(w.v)).filter(|e| e.t == DOC && opt_int(e.v, count, 0) > 0).for_each(|e| o.el(&e))));
        }
        if let Some(m) = &members {
            let all = get(m, b"members")
                .iter()
                .flat_map(|l| l.items())
                .map(|m| V::own(DOC, doc(|o| iter(m.v).filter(|e| matches!(e.key, b"name" | b"stateStr" | b"health" | b"uptime" | b"optimeDate" | b"self")).for_each(|e| o.el(&e)))))
                .collect::<Vec<_>>();
            o.raw(ARRAY, b"replicaSet", &V::array(all).b);
        }
    });
    Ok(quoted_data("The server now.", &json(&o)?, " \"waits\" and \"work\" count since the server started, and show only what has happened."))
}
pub(super) fn read_log(c: &mut Call) -> Res<String> {
    let (with, most) = (c.text("contains")?.map(str::to_lowercase), c.whole("limit")?.unwrap_or(50).clamp(1, 500) as usize);
    let wanted = match c.text("severity")? {
        Some("E") => "EF",
        Some("W") => "WEF",
        Some("I") | None => "",
        _ => return bad("severity has to be E, W or I"),
    };
    let r = c.command("admin", |o| o.str("getLog", "global"))?;
    let mut o: Vec<String> = vec![];
    let mut size = 0;
    for l in get(&r, b"log").iter().flat_map(|l| l.items()).collect::<Vec<_>>().iter().rev() {
        work::begin(false, None, vec![]);
        let Ok(d) = json_text::read(l.str_bytes(), DOC) else { continue };
        let of = |k: &str| get_path(&d.b, k.as_bytes()).map(|e| e.text().into_owned()).unwrap_or_default();
        let line = format!("{} {} {} {}", of("t.$date"), of("s"), of("c"), of("msg"));
        if (wanted.is_empty() || wanted.contains(&of("s")[..])) && with.as_ref().is_none_or(|w| line.to_lowercase().contains(w)) {
            size += line.len() + 1;
            if o.len() == most || size > c.agent.bytes() {
                break;
            }
            o.push(line);
        }
    }
    o.reverse();
    c.docs = o.len();
    Ok(quoted_data(&format!("{} lines of the log, the newest last.", o.len()), o.join("\n").as_bytes(), ""))
}
