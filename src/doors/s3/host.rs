//! Buckets in the name of the host: with `--s3Domain files.example.com`, `photos.files.example.com/cat.jpg` is a file of the bucket
//! `photos`. Whoever calls the server by another name, or by the domain itself, names the bucket in the path, as ever.
use super::sign::escape;
use super::{Call, unescape};
use crate::doors::web_server::Request;

/// The names under which the buckets are, the longest first: one may lie inside another.
#[derive(Default)]
pub struct Domains(Vec<String>);
impl Domains {
    /// Reads names with commas between them.
    pub fn read(s: &str) -> Result<Domains, String> {
        let label = |l: &str| (1..=63).contains(&l.len()) && l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') && !l.starts_with('-') && !l.ends_with('-');
        let one = |d: &str| {
            let d = d.trim().to_ascii_lowercase();
            // (a last label of digits is that of an address, which has no names below it)
            let fits = d.len() <= 253 && d.split('.').all(label) && !d.rsplit('.').next().is_some_and(|l| l.bytes().all(|c| c.is_ascii_digit()));
            if fits { Ok(d) } else { Err(format!("\"{d}\" is not the name of a domain. Write it as files.example.com, without *., https:// or a port")) }
        };
        let mut all = s.split(',').map(one).collect::<Result<Vec<_>, _>>()?;
        all.sort_by_key(|d| std::cmp::Reverse(d.len()));
        Ok(Domains(all))
    }
    /// The bucket that this Host names, if it does.
    pub fn bucket(&self, host: &str) -> Option<String> {
        let name = host.rsplit_once(':').filter(|(_, port)| port.bytes().all(|c| c.is_ascii_digit())).map_or(host, |h| h.0);
        let name = name.strip_suffix('.').unwrap_or(name).to_ascii_lowercase();
        if self.0.contains(&name) {
            return None;
        }
        self.0.iter().find_map(|d| name.strip_suffix(&d[..])?.strip_suffix('.')).filter(|b| !b.is_empty()).map(String::from)
    }
}
/// The address of the file that a request is about, for answers that name it.
pub fn address(c: &Call) -> String {
    let safe = c.v.encrypted() || c.r.header("x-forwarded-proto").is_some_and(|p| p.eq_ignore_ascii_case("https"));
    let bucket = if c.hosted { String::new() } else { format!("/{}", escape(c.bucket.as_bytes(), true)) };
    format!("http{}://{}{bucket}/{}", if safe { "s" } else { "" }, c.r.header("host").unwrap_or(""), escape(c.key.as_bytes(), false))
}
/// What a request is about, as its address says.
#[derive(Default)]
pub struct Place {
    /// Empty: all buckets.
    pub bucket: String,
    /// Empty: the bucket.
    pub key: String,
    /// The bucket is in the name of the host.
    pub hosted: bool,
}
impl Place {
    /// None: a name in it is not UTF-8.
    pub fn of(r: &Request, domains: &Domains) -> Option<Place> {
        let text = |s: &str| String::from_utf8(unescape(s)).ok();
        let path = &r.path[1..];
        if let Some(bucket) = r.header("host").and_then(|h| domains.bucket(h)) {
            return Some(Place { bucket, key: text(path)?, hosted: true });
        }
        let (bucket, key) = path.split_once('/').unwrap_or((path, ""));
        Some(Place { bucket: text(bucket)?, key: text(key)?, hosted: false })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hosts() {
        let d = Domains::read("example.com, Files.Example.com,s3.localhost").unwrap();
        for (host, bucket) in [
            ("photos.files.example.com", Some("photos")),
            ("PHOTOS.files.example.com:9000", Some("photos")),
            ("my.photos.files.example.com.", Some("my.photos")),
            ("photos.example.com", Some("photos")),
            ("b.s3.localhost:1", Some("b")),
            // the domains themselves, though one is below the other
            ("files.example.com", None),
            ("example.com:80", None),
            ("photosfiles.example.org", None),
            ("badexample.com", None),
            (".example.com", None),
            ("127.0.0.1:9000", None),
            ("[::1]:9000", None),
            ("", None),
        ] {
            assert_eq!(d.bucket(host).as_deref(), bucket, "{host}");
        }
        assert_eq!(Domains::default().bucket("photos.example.com"), None);
        for bad in ["", "a,,b", "*.example.com", "https://a.b", "a.b:80", "10.0.0.1", "a..b", "-a.b", "a_b.c", "a.b/"] {
            assert!(Domains::read(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn places() {
        let d = Domains::read("s3.localhost").unwrap();
        let place = |host: &str, path: &str| {
            let mut r = Request::default();
            (r.path, r.headers) = (path.into(), vec![("host".into(), host.into())]);
            Place::of(&r, &d).map(|p| (p.bucket, p.key, p.hosted))
        };
        let is = |b: &str, k: &str, h| Some((b.to_string(), k.to_string(), h));
        assert_eq!(place("b.s3.localhost:1", "/a/b%20c"), is("b", "a/b c", true));
        assert_eq!(place("b.s3.localhost", "//a"), is("b", "/a", true));
        assert_eq!(place("b.s3.localhost", "/"), is("b", "", true));
        assert_eq!(place("s3.localhost", "/b/a/c"), is("b", "a/c", false));
        assert_eq!(place("s3.localhost", "/b%ff/a"), None);
    }
}
