//! The dashboard's own files. They come out of the program itself.
use crate::base::compress;
use crate::doors::web_server::{Answer, Request, refuse};
use crate::types::bson::hash_bytes;

/// Path, kind and content of every file, packed with zlib. tools/pack_web.py makes them from src/doors/web.
type File = (&'static str, &'static str, &'static [u8]);
const FILES: &[File] = &[
    ("/", "text/html; charset=utf-8", include_bytes!("../web/packed/index.html.z")),
    ("/app.css", "text/css; charset=utf-8", include_bytes!("../web/packed/app.css.z")),
    ("/search.css", "text/css; charset=utf-8", include_bytes!("../web/packed/search.css.z")),
    ("/connect.css", "text/css; charset=utf-8", include_bytes!("../web/packed/connect.css.z")),
    ("/bson.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/bson.js.z")),
    ("/upload.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/upload.js.z")),
    ("/file.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/file.js.z")),
    ("/files.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/files.js.z")),
    ("/storage.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/storage.js.z")),
    ("/bucket.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/bucket.js.z")),
    ("/charts.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/charts.js.z")),
    ("/pages.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/pages.js.z")),
    ("/search.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/search.js.z")),
    ("/connect.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/connect.js.z")),
    ("/app.js", "text/javascript; charset=utf-8", include_bytes!("../web/packed/app.js.z")),
    ("/logo.svg", "image/svg+xml", include_bytes!("../web/packed/logo.svg.z")),
    ("/icon.svg", "image/svg+xml", include_bytes!("../web/packed/icon.svg.z")),
    // a font of this kind is packed already
    ("/inter.woff2", "font/woff2", include_bytes!("../web/inter.woff2")),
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
