//! What a view may be on.
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::types::collation;
use crate::storage::options::View;
use crate::storage::store::Coll;
use std::sync::Arc;

/// Checks what the stages of a view on this namespace say.
pub(super) fn view_stages(stages: &El, ns: &str) -> Res<()> {
    let (db, name) = ns.split_once('.').unwrap_or((ns, ""));
    if let Some(s) = stages.items().next().and_then(|s| s.items().next()).filter(|s| matches!(s.key, b"$vectorSearch" | b"$search" | b"$searchMeta" | b"$listSearchIndexes")) {
        return err(OPTION_NOT_SUPPORTED_ON_VIEW, format!("{} is not supported in a view definition", String::from_utf8_lossy(s.key)));
    }
    crate::pipeline::parse::parse(stages, &crate::pipeline::parse::At { db, coll: Some(name) }).map(|_| ())
}
/// The views of the database, with what each reads.
fn readers(cx: &Cx) -> Res<Vec<(String, collation::Rule, Vec<String>)>> {
    let views: Vec<Arc<Coll>> = cx.srv.db.catalog()?.colls.values().filter(|c| c.is_view() && c.db_name() == cx.db).cloned().collect();
    let mut out = vec![];
    for c in views {
        let options = c.options();
        let v = options.view.as_ref().unwrap();
        let read = crate::commands::cmd::reads(cx.db, &v.on, &El { t: ARRAY, key: b"", v: &v.pipeline })?;
        let on = std::iter::once(v.on.clone()).chain(read.into_iter().map(|r| r.1)).map(|n| format!("{}.{n}", cx.db)).collect();
        out.push((c.ns.clone(), c.rule, on));
    }
    Ok(out)
}
/// Refuses a view that would lead back to itself or sort strings another way than what it is on. Whoever asks holds `Db::views` until the
/// view is there, as two that are made at once could lead to each other.
pub(super) fn check_view(cx: &Cx, ns: &str, v: &View, rule: collation::Rule) -> Res<()> {
    /// Follows everything a view reads, depth first.
    fn follow(cx: &Cx, ns: &str, v: &View, rule: collation::Rule, path: &mut Vec<String>, seen: &mut Vec<String>, most: usize) -> Res<()> {
        let read = crate::commands::cmd::reads(cx.db, &v.on, &El { t: ARRAY, key: b"", v: &v.pipeline })?;
        let on: Vec<String> = std::iter::once(v.on.clone()).chain(read.into_iter().map(|r| r.1).filter(|c| *c != v.on)).collect();
        for n in &on {
            let next = format!("{}.{n}", cx.db);
            if next != ns && cx.srv.db.any(&next)?.is_some_and(|c| c.is_view() && !collation::same(c.rule, rule)) {
                return err(OPTION_NOT_SUPPORTED_ON_VIEW, format!("View {ns} has conflicting collation with view {next}"));
            }
        }
        for n in on {
            let next = format!("{}.{n}", cx.db);
            path.push(next.clone());
            if next == ns {
                // from the view to those that read it
                path[1..].reverse();
                return err(GRAPH_CONTAINS_CYCLE, format!("View cycle detected: {}", path.join(" => ")));
            }
            if path.len() > most {
                return err(VIEW_DEPTH_LIMIT_EXCEEDED, "View depth limit exceeded; maximum depth is 20");
            }
            if !seen.contains(&next)
                && let Some(c) = cx.srv.db.any(&next)?.filter(|c| c.is_view())
            {
                follow(cx, ns, c.options().view.as_ref().unwrap(), rule, path, seen, most)?;
                seen.push(next);
            }
            path.pop();
        }
        Ok(())
    }
    let mut above = 0;
    let all = readers(cx)?;
    let mut level = vec![ns.to_string()];
    // the views that read this one, and those that read them
    while above < 21 {
        let next: Vec<&(String, collation::Rule, Vec<String>)> = all.iter().filter(|r| r.0 != ns && r.2.iter().any(|on| level.contains(on))).collect();
        if let Some(r) = next.iter().find(|r| !collation::same(r.1, rule)) {
            return err(OPTION_NOT_SUPPORTED_ON_VIEW, format!("View {ns} has a collation that does not match the collation of view {}", r.0));
        }
        if next.is_empty() {
            break;
        }
        above += 1;
        level = next.into_iter().map(|r| r.0.clone()).collect();
    }
    // a ring is told before a chain that is too long, and what reads the view makes no ring longer
    for most in [22, 22 - above] {
        follow(cx, ns, v, rule, &mut vec![ns.to_string(), ns.to_string()], &mut vec![], most)?;
    }
    Ok(())
}
