//! The dashboard's own files. They come out of the program itself.
use crate::base::compress;
use crate::doors::web_server::{Answer, Request, refuse};
use crate::types::bson::hash_bytes;

/// Path, kind and content of every file, packed with zlib. tools/pack_web.py makes them from src/doors/web.
type File = (&'static str, &'static str, &'static [u8]);
const FILES: &[File] = &[
    ("/", "text/html; charset=utf-8", include_bytes!("../web/packed/index.html.z")),
    ("/app.css", "text/css; charset=utf-8", include_bytes!("../web/packed/app.css.z")),
    ("/parts.css", "text/css; charset=utf-8", include_bytes!("../web/packed/parts.css.z")),
    ("/charts.css", "text/css; charset=utf-8", include_bytes!("../web/packed/charts.css.z")),
    ("/overview.css", "text/css; charset=utf-8", include_bytes!("../web/packed/overview.css.z")),
    ("/metrics.css", "text/css; charset=utf-8", include_bytes!("../web/packed/metrics.css.z")),
    ("/logs.css", "text/css; charset=utf-8", include_bytes!("../web/packed/logs.css.z")),
    ("/databases.css", "text/css; charset=utf-8", include_bytes!("../web/packed/databases.css.z")),
    ("/searchindexes.css", "text/css; charset=utf-8", include_bytes!("../web/packed/searchindexes.css.z")),
    ("/explorer.css", "text/css; charset=utf-8", include_bytes!("../web/packed/explorer.css.z")),
    ("/conditions.css", "text/css; charset=utf-8", include_bytes!("../web/packed/conditions.css.z")),
    ("/stageforms.css", "text/css; charset=utf-8", include_bytes!("../web/packed/stageforms.css.z")),
    ("/pipeline.css", "text/css; charset=utf-8", include_bytes!("../web/packed/pipeline.css.z")),
    ("/docsearch.css", "text/css; charset=utf-8", include_bytes!("../web/packed/docsearch.css.z")),
    ("/saved.css", "text/css; charset=utf-8", include_bytes!("../web/packed/saved.css.z")),
    ("/bulk.css", "text/css; charset=utf-8", include_bytes!("../web/packed/bulk.css.z")),
    ("/transfer.css", "text/css; charset=utf-8", include_bytes!("../web/packed/transfer.css.z")),
    ("/validate.css", "text/css; charset=utf-8", include_bytes!("../web/packed/validate.css.z")),
    ("/queries.css", "text/css; charset=utf-8", include_bytes!("../web/packed/queries.css.z")),
    ("/connections.css", "text/css; charset=utf-8", include_bytes!("../web/packed/connections.css.z")),
    ("/buckets.css", "text/css; charset=utf-8", include_bytes!("../web/packed/buckets.css.z")),
    ("/tiers.css", "text/css; charset=utf-8", include_bytes!("../web/packed/tiers.css.z")),
    ("/tempkeys.css", "text/css; charset=utf-8", include_bytes!("../web/packed/tempkeys.css.z")),
    ("/browser.css", "text/css; charset=utf-8", include_bytes!("../web/packed/browser.css.z")),
    ("/grants.css", "text/css; charset=utf-8", include_bytes!("../web/packed/grants.css.z")),
    ("/filequery.css", "text/css; charset=utf-8", include_bytes!("../web/packed/filequery.css.z")),
    ("/system.css", "text/css; charset=utf-8", include_bytes!("../web/packed/system.css.z")),
    ("/access.css", "text/css; charset=utf-8", include_bytes!("../web/packed/access.css.z")),
    ("/roles.css", "text/css; charset=utf-8", include_bytes!("../web/packed/roles.css.z")),
    ("/reach.css", "text/css; charset=utf-8", include_bytes!("../web/packed/reach.css.z")),
    ("/drives.css", "text/css; charset=utf-8", include_bytes!("../web/packed/drives.css.z")),
    ("/search.css", "text/css; charset=utf-8", include_bytes!("../web/packed/search.css.z")),
    ("/connect.css", "text/css; charset=utf-8", include_bytes!("../web/packed/connect.css.z")),
    ("/console.css", "text/css; charset=utf-8", include_bytes!("../web/packed/console.css.z")),
    ("/alerts.css", "text/css; charset=utf-8", include_bytes!("../web/packed/alerts.css.z")),
    ("/targets.css", "text/css; charset=utf-8", include_bytes!("../web/packed/targets.css.z")),
    ("/signin.css", "text/css; charset=utf-8", include_bytes!("../web/packed/signin.css.z")),
    ("/bson.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/bson.js.z")),
    ("/parts.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/parts.js.z")),
    ("/ui.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/ui.js.z")),
    ("/shell.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/shell.js.z")),
    ("/upload.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/upload.js.z")),
    ("/file.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/file.js.z")),
    ("/files.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/files.js.z")),
    ("/filequery.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/filequery.js.z")),
    ("/functions.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/functions.js.z")),
    ("/storage.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/storage.js.z")),
    ("/bucket.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/bucket.js.z")),
    ("/copies.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/copies.js.z")),
    ("/locks.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/locks.js.z")),
    ("/charts.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/charts.js.z")),
    ("/overview.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/overview.js.z")),
    ("/metrics.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/metrics.js.z")),
    ("/logs.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/logs.js.z")),
    ("/databases.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/databases.js.z")),
    ("/searchindexes.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/searchindexes.js.z")),
    ("/saved.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/saved.js.z")),
    ("/explorer.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/explorer.js.z")),
    ("/conditions.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/conditions.js.z")),
    ("/stageforms.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/stageforms.js.z")),
    ("/pipeline.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/pipeline.js.z")),
    ("/docsearch.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/docsearch.js.z")),
    ("/bulk.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/bulk.js.z")),
    ("/transfer.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/transfer.js.z")),
    ("/validate.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/validate.js.z")),
    ("/queries.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/queries.js.z")),
    ("/connections.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/connections.js.z")),
    ("/buckets.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/buckets.js.z")),
    ("/tiers.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/tiers.js.z")),
    ("/rules.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/rules.js.z")),
    ("/jobs.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/jobs.js.z")),
    ("/tempkeys.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/tempkeys.js.z")),
    ("/browser.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/browser.js.z")),
    ("/backup.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/backup.js.z")),
    ("/drives.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/drives.js.z")),
    ("/server.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/server.js.z")),
    ("/access.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/access.js.z")),
    ("/roles.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/roles.js.z")),
    ("/reach.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/reach.js.z")),
    ("/grants.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/grants.js.z")),
    ("/replset.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/replset.js.z")),
    ("/sharding.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/sharding.js.z")),
    ("/alerts.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/alerts.js.z")),
    ("/targets.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/targets.js.z")),
    ("/search.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/search.js.z")),
    ("/signin.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/signin.js.z")),
    ("/changes.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/changes.js.z")),
    ("/connect.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/connect.js.z")),
    ("/console.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/console.js.z")),
    ("/restore.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/restore.js.z")),
    ("/app.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/app.js.z")),
    ("/logo.svg", "image/svg+xml", include_bytes!("../web/packed/logo.svg.z")),
    ("/down.svg", "image/svg+xml", include_bytes!("../web/packed/down.svg.z")),
    ("/icon.svg", "image/svg+xml", include_bytes!("../web/packed/icon.svg.z")),
    // fonts of this kind are packed already
    ("/geist.woff2", "font/woff2", include_bytes!("../web/geist.woff2")),
    ("/geist-mono.woff2", "font/woff2", include_bytes!("../web/geist-mono.woff2")),
];
pub(super) fn file(r: &Request) -> Answer {
    let Some((path, kind, body)) = FILES.iter().find(|f| f.0 == r.path) else { return refuse("404 Not Found", "There is no such page.") };
    let packed = !path.ends_with("woff2");
    let plain = packed && !r.unpacks;
    let tag = format!("\"{:x}{}\"", hash_bytes(0, body), if plain { "-plain" } else { "" });
    let how = match (packed, plain) {
        (false, _) => "",
        (_, false) => "Content-Encoding: deflate\r\nVary: Accept-Encoding\r\n",
        (_, true) => "Vary: Accept-Encoding\r\n",
    };
    let more = format!("Cache-Control: no-cache\r\nETag: {tag}\r\n{how}");
    if r.tag == tag {
        return Answer { code: "304 Not Modified", kind, more, body: vec![] };
    }
    Answer { code: "200 OK", kind, more, body: if plain { compress::unzlib(body, 4 << 20).expect("our own pages can be unpacked") } else { body.to_vec() } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn packed_files_are_the_newest() {
        for (path, _, packed) in FILES.iter().filter(|f| !f.0.ends_with("woff2")) {
            let name = if *path == "/" { "index.html" } else { &path[1..] };
            let plain = std::fs::read(format!("{}/src/doors/web/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
            let mut o = vec![];
            assert!(compress::expand(compress::ZLIB, packed, plain.len(), &mut o) && o == plain, "{name} has changed: run tools/pack_web.py");
        }
    }
}
