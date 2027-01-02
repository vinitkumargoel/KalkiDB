//! Who may sign certificates. The library trusts each certificate that it is given for an authority for good: it looks neither at its time nor
//! whether it may sign, nor how far down, nor whether somebody has taken it back. And it goes by names, though two authorities can have one. So
//! the way from an authority to a certificate is looked for here, by the keys, and each step of it with the lists of revoked certificates. The
//! library then judges that one way. What counts is the same as with OpenSSL: only who has signed his own certificate, with the key in it, is
//! trusted by himself. Any other authority in the file only helps to find the way to one.
use super::{certs, der, moment, name, oid};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::{CryptoProvider, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, CertificateRevocationListDer, UnixTime};
use rustls::server::WebPkiClientVerifier;
use rustls::{CertificateError, Error, OtherError, RootCertStore};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

/// How many certificates somebody may show beside his own. Each can lead to all others, so many of them would take long.
const SHOWN: usize = 16;
/// How many authorities may stand between a certificate and one that is trusted, and how many ways are looked at.
const DEEPEST: usize = 6;
const WAYS: usize = 64;

/// What a certificate says of itself and of who may sign what. Names are as they are written there.
#[derive(Clone, Debug)]
struct Signer {
    subject: Vec<u8>,
    issuer: Vec<u8>,
    serial: Vec<u8>,
    /// When it counts, in milliseconds since 1970.
    start: i64,
    end: i64,
    /// Its key, and of what kind that is.
    public: (Vec<u8>, Vec<u8>),
    /// The number of its key, and of the key that it was signed with.
    key: Option<Vec<u8>>,
    by: Option<Vec<u8>>,
    /// May it sign certificates, and how many authorities may stand between it and those at the end? And lists of revoked ones?
    signs: bool,
    path: Option<usize>,
    lists: bool,
    /// Where it says that lists with it are found.
    points: Option<Vec<u8>>,
    /// The names that it may sign for, if not for any (nameConstraints).
    limits: Option<Vec<u8>>,
}
impl Signer {
    fn read(cert: &[u8]) -> Option<Signer> {
        let (_, mut p, _) = der(der(cert)?.1)?;
        // one of the first version can't say anything about it
        let old = p.first() != Some(&0xA0);
        if !old {
            p = der(p)?.2;
        }
        let mut parts = [&[][..]; 6]; // serial number, algorithm, issuer, validity, subject, key
        for x in &mut parts {
            (_, *x, p) = der(p)?;
        }
        let (tag, start, rest) = der(parts[3])?;
        let (start, (tag, end, _)) = (moment(tag, start)?, der(rest)?);
        let (_, kind, rest) = der(parts[5])?;
        let public = (kind.into(), der(rest)?.1.get(1..)?.into());
        let mut s =
            Signer { subject: parts[4].into(), issuer: parts[2].into(), serial: parts[0].into(), start, end: moment(tag, end)?, public, key: None, by: None, signs: old, path: None, lists: true, points: None, limits: None };
        let (mut may, mut said) = (None, old);
        while !p.is_empty() {
            let (tag, x, rest) = der(p)?;
            p = rest;
            if tag != 0xA3 {
                continue;
            }
            extensions(der(x)?.1, &mut |id, v| {
                match id {
                    // basicConstraints
                    "2.5.29.19" => {
                        let (_, mut x, _) = der(v)?;
                        said = true;
                        s.signs = x.first() == Some(&1) && der(x)?.1 != [0];
                        if x.first() == Some(&1) {
                            x = der(x)?.2;
                        }
                        s.path = if x.is_empty() { None } else { Some(der(x)?.1.iter().fold(0usize, |a, b| a.saturating_mul(256).saturating_add(*b as usize))) };
                    }
                    // keyUsage, whose sixth bit is for certificates, and the seventh for lists
                    "2.5.29.15" => {
                        let b = der(v)?.1.get(1).copied().unwrap_or(0);
                        (may, s.lists) = (Some(b & 4 != 0), b & 2 != 0);
                    }
                    "2.5.29.14" => s.key = Some(der(v)?.1.into()),
                    "2.5.29.35" => s.by = signed_with(v),
                    "2.5.29.31" => s.points = Some(v.into()),
                    "2.5.29.30" => s.limits = Some(v.into()),
                    _ => {}
                }
                Some(())
            })?;
        }
        // (one that says nothing of this, but that its key is for certificates, will do)
        s.signs = if said { s.signs && may != Some(false) } else { may == Some(true) };
        Some(s)
    }
    /// Has it signed its own certificate, which is this one? One with its name that another key has signed is an authority like any other.
    fn own(&self, cert: &[u8], known: &WebPkiSupportedAlgorithms) -> bool {
        // (old ones may be signed in a way that is not good enough any more, which doesn't matter for them. But it has to be a way for such a key)
        self.is(&self.issuer, &self.by) && self.has_signed(cert, known).unwrap_or_else(|| self.could_sign(cert) == Some(true))
    }
    /// Can this one have signed what has that issuer, and the number of a key?
    fn is(&self, issuer: &[u8], by: &Option<Vec<u8>>) -> bool {
        self.subject == issuer && (self.key.is_none() || by.is_none() || self.key == *by)
    }
    /// Has its key signed this certificate or list? None: nobody here can read such a signature.
    fn has_signed(&self, what: &[u8], known: &WebPkiSupportedAlgorithms) -> Option<bool> {
        let all = der(what)?.1;
        let (_, _, rest) = der(all)?;
        let signed = &all[..all.len() - rest.len()];
        let (_, way, rest) = der(rest)?;
        let signature = der(rest)?.1.get(1..)?;
        let mut fit = known.all.iter().filter(|a| a.signature_alg_id().as_ref() == way && a.public_key_alg_id().as_ref() == self.public.0).peekable();
        fit.peek()?;
        let yes = fit.any(|a| a.verify_signature(&self.public.1, signed, signature).is_ok());
        // (the library says no to a key that it takes for too weak, without a look at the signature)
        if !yes && self.is_weak() { None } else { Some(yes) }
    }
    /// Is this an RSA key that is too short to be trusted, or too long to be read?
    fn is_weak(&self) -> bool {
        const USED: std::ops::RangeInclusive<usize> = 2048..=8192;
        let bits = |n: &[u8]| n.iter().position(|b| *b != 0).map_or(0, |i| (n.len() - i) * 8 - n[i].leading_zeros() as usize);
        kin(&self.public.0) == Some(Kin::Rsa) && der(&self.public.1).and_then(|k| der(k.1)).is_some_and(|n| !USED.contains(&bits(n.1)))
    }
    /// Is what this certificate is signed with made with a key of the same kind as this one?
    fn could_sign(&self, cert: &[u8]) -> Option<bool> {
        let way = der(der(der(cert)?.1)?.2)?.1;
        Some(kin(way)? == kin(&self.public.0)?)
    }
    /// A name in the subject of `c` that this authority may not sign for. The library only looks at the other names of a certificate, but it is
    /// the subject that signs in.
    fn forbids(&self, c: &Signer) -> Option<String> {
        let limits = der(self.limits.as_ref()?)?.1;
        subject_names(&c.subject).into_iter().find(|(tag, n)| !allowed(limits, *tag, n).unwrap_or(false)).map(|x| x.1)
    }
    fn counts(&self, now: i64) -> bool {
        (self.start..=self.end).contains(&now)
    }
    fn name(&self) -> String {
        name(&self.subject).unwrap_or_default()
    }
    /// The same authority, whichever of its certificates this is.
    fn same(&self, o: &Signer) -> bool {
        self.subject == o.subject && self.public == o.public
    }
}
/// What keys and signatures have to do with each other.
#[derive(PartialEq, Debug)]
enum Kin {
    Rsa,
    Curve,
    Other(String),
}
/// Of which kind a key or a signature is, by the description of it (AlgorithmIdentifier).
fn kin(about: &[u8]) -> Option<Kin> {
    let id = oid(der(about)?.1);
    Some(if id.starts_with("1.2.840.113549.1.1.") { Kin::Rsa } else if id.starts_with("1.2.840.10045.") { Kin::Curve } else { Kin::Other(id) })
}
/// How the names that an authority may sign for begin: e-mail addresses and those of computers.
const MAIL: u8 = 0x81;
const HOST: u8 = 0x82;
/// The names of these kinds in a subject. A common name counts as that of a computer when it looks like one, as with OpenSSL.
fn subject_names(subject: &[u8]) -> Vec<(u8, String)> {
    let (mut o, mut all) = (vec![], subject);
    while let Some((_, mut set, rest)) = der(all) {
        all = rest;
        while let Some((_, one, rest)) = der(set) {
            set = rest;
            let Some((_, id, v)) = der(one) else { continue };
            let Some((tag, v, _)) = der(v) else { continue };
            // (BMPString, whose letters have two bytes each)
            let text = if tag == 0x1E { String::from_utf16_lossy(&v.chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]])).collect::<Vec<_>>()) } else { String::from_utf8_lossy(v).into_owned() };
            let host = |s: &str| s.contains('.') && s.trim_end_matches('.').split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'*')));
            match &oid(id)[..] {
                "1.2.840.113549.1.9.1" => o.push((MAIL, text)),
                "2.5.4.3" if text.contains('@') => o.push((MAIL, text)),
                "2.5.4.3" if host(&text) => o.push((HOST, text)),
                _ => {}
            }
        }
    }
    o
}
/// May an authority with these nameConstraints sign for this name?
fn allowed(mut limits: &[u8], kind: u8, name: &str) -> Option<bool> {
    while !limits.is_empty() {
        let (what, mut all, rest) = der(limits)?;
        limits = rest;
        let (mut any, mut hit) = (false, false);
        while !all.is_empty() {
            let (_, one, rest) = der(all)?;
            all = rest;
            let (tag, base, _) = der(one)?;
            if tag == kind {
                any = true;
                hit |= in_reach(kind, name, std::str::from_utf8(base).ok()?);
            }
        }
        // those that are permitted, and those that are not
        if if what == 0xA0 { any && !hit } else { hit } {
            return Some(false);
        }
    }
    Some(true)
}
/// Is this name one of those that `base` stands for (RFC 5280, 4.2.1.10)?
fn in_reach(kind: u8, name: &str, base: &str) -> bool {
    let (name, base) = (name.trim_end_matches('.').to_lowercase(), base.to_lowercase());
    let under = |n: &str, b: &str| n.len() > b.len() && n.ends_with(b) && (b.starts_with('.') || n.as_bytes()[n.len() - b.len() - 1] == b'.');
    if base.is_empty() {
        return true;
    }
    if kind == HOST {
        return name == base || under(&name, &base);
    }
    let host = name.rsplit_once('@').map_or(&name[..], |x| x.1);
    if base.contains('@') { name == base } else if base.starts_with('.') { under(host, &base) } else { host == base }
}
/// Hands over each extension of a certificate or a list, by its number.
fn extensions(mut all: &[u8], f: &mut dyn FnMut(&str, &[u8]) -> Option<()>) -> Option<()> {
    while !all.is_empty() {
        let (_, one, rest) = der(all)?;
        all = rest;
        let (_, id, mut v) = der(one)?;
        if v.first() == Some(&1) {
            v = der(v)?.2; // whether it is critical
        }
        f(&oid(id), der(v)?.1)?;
    }
    Some(())
}
/// The number of the key in an authorityKeyIdentifier.
fn signed_with(v: &[u8]) -> Option<Vec<u8>> {
    let (tag, id, _) = der(der(v)?.1)?;
    (tag == 0x80).then(|| id.into())
}
/// The web addresses in the name of a place where lists are found (DistributionPointName).
fn addresses(v: &[u8]) -> Vec<&[u8]> {
    let mut o = vec![];
    let Some((0xA0, mut all, _)) = der(v) else { return o };
    while let Some((tag, one, rest)) = der(all) {
        if tag == 0x86 {
            o.push(one);
        }
        all = rest;
    }
    o
}
/// For which certificates of its authority a list is, if not for all.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Scope {
    ends: bool,
    authorities: bool,
    /// The places that it is found at.
    at: Option<Vec<u8>>,
}
impl Scope {
    fn read(v: &[u8]) -> Option<Scope> {
        let (mut p, mut s) = (der(v)?.1, Scope::default());
        while !p.is_empty() {
            let (tag, x, rest) = der(p)?;
            p = rest;
            match tag {
                0xA0 => s.at = Some(x.into()),
                0x81 => s.ends = x != [0],
                0x82 => s.authorities = x != [0],
                // (the library has refused the file when there is anything else)
                _ => {}
            }
        }
        Some(s)
    }
    fn has(&self, c: &Signer, authority: bool) -> bool {
        if self.ends && authority || self.authorities && !authority {
            return false;
        }
        let Some(at) = &self.at else { return true };
        // (one that says nothing of a place is on the list for all)
        let Some(points) = &c.points else { return false };
        let (at, Some((_, mut all, _))) = (addresses(at), der(points)) else { return false };
        while let Some((_, one, rest)) = der(all) {
            all = rest;
            // (one with reasons, or of another issuer, has more than this name)
            if let Some((0xA0, n, [])) = der(one)
                && addresses(n).iter().any(|a| at.contains(a))
            {
                return true;
            }
        }
        false
    }
}
/// The name and the key of an authority, and a part of its certificates that it has a list for.
pub(super) type Listed = (Vec<u8>, Vec<u8>, Scope);
/// A list of revoked certificates: who has made it, when, and whose certificates it names.
#[derive(Debug)]
pub(super) struct List {
    issuer: Vec<u8>,
    by: Option<Vec<u8>>,
    start: i64,
    end: i64,
    scope: Scope,
    serials: HashSet<Vec<u8>>,
    whole: CertificateRevocationListDer<'static>,
}
impl List {
    pub(super) fn read(whole: CertificateRevocationListDer<'static>) -> Option<List> {
        let (_, mut p, _) = der(der(&whole)?.1)?;
        if p.first() == Some(&2) {
            p = der(p)?.2; // the version
        }
        let (_, _, p) = der(p)?;
        let (_, issuer, p) = der(p)?;
        let (tag, start, mut p) = der(p)?;
        let mut l = List { issuer: issuer.into(), by: None, start: moment(tag, start)?, end: i64::MAX, scope: Scope::default(), serials: HashSet::new(), whole: whole.clone() };
        while !p.is_empty() {
            let (tag, mut x, rest) = der(p)?;
            p = rest;
            match tag {
                0x17 | 0x18 => l.end = moment(tag, x)?,
                0x30 => {
                    while !x.is_empty() {
                        let (_, one, rest) = der(x)?;
                        x = rest;
                        l.serials.insert(der(one)?.1.into());
                    }
                }
                0xA0 => extensions(der(x)?.1, &mut |id, v| {
                    match id {
                        "2.5.29.35" => l.by = signed_with(v),
                        "2.5.29.28" => l.scope = Scope::read(v)?,
                        _ => {}
                    }
                    Some(())
                })?,
                _ => {}
            }
        }
        Some(l)
    }
}
/// Which key of an authority a list was signed with, and the description of the part that it is for: two authorities can have one name, but not one
/// key, and each can have several lists.
pub(super) fn kind_of(list: &[u8]) -> Option<(Option<Vec<u8>>, Option<Vec<u8>>)> {
    let (_, mut p, _) = der(der(list)?.1)?;
    let (mut by, mut part) = (None, None);
    while !p.is_empty() {
        let (tag, x, rest) = der(p)?;
        p = rest;
        if tag == 0xA0 {
            extensions(der(x)?.1, &mut |id, v| {
                match id {
                    "2.5.29.35" => by = signed_with(v),
                    "2.5.29.28" => part = Some(v.to_vec()),
                    _ => {}
                }
                Some(())
            })?;
        }
    }
    Some((by, part))
}

/// An authority, and which of the lists are its own.
#[derive(Clone, Debug)]
struct One {
    about: Signer,
    cert: CertificateDer<'static>,
    lists: Vec<usize>,
}
/// Certificates of authorities.
pub(super) struct Roots {
    /// Those that are trusted.
    each: Vec<One>,
    /// Those that others have signed.
    between: Vec<One>,
    lists: Arc<Vec<List>>,
    known: WebPkiSupportedAlgorithms,
    pub(super) all: Arc<RootCertStore>,
    /// What ends one day, with when it began and when it ends.
    pub(super) ends: Vec<(String, i64, i64)>,
    /// What is worth a word.
    pub(super) odd: Vec<String>,
}
impl Roots {
    fn of(provider: &CryptoProvider) -> Roots {
        Roots { each: vec![], between: vec![], lists: Arc::default(), known: provider.signature_verification_algorithms, all: Arc::new(RootCertStore::empty()), ends: vec![], odd: vec![] }
    }
    /// Those that somebody has named. `fresh`: one of them has to count now.
    pub(super) fn named(path: &str, fresh: bool, provider: &CryptoProvider) -> Result<Roots, String> {
        let (mut r, mut all) = (Roots::of(provider), RootCertStore::empty());
        let read = |cert: CertificateDer<'static>| Signer::read(&cert).map(|about| One { about, cert, lists: vec![] }).ok_or_else(|| format!("{path}: the certificate of an authority cannot be read"));
        let list = certs(path)?.into_iter().map(read).collect::<Result<Vec<_>, String>>()?;
        for o in &list {
            let own = o.about.own(&o.cert, &r.known);
            if !own && !o.about.signs {
                r.odd.push(format!("{path}: {} may not sign certificates, so it is passed over", o.about.name()));
                continue;
            }
            r.ends.push((format!("the certificate of an authority in {path}"), o.about.start, o.about.end));
            if own {
                if !o.about.signs {
                    r.odd.push(format!("{path}: {} is not marked as an authority (CA:TRUE, and keyCertSign if it has a key usage), so nobody gets in with a certificate that it has signed. Make it anew with these, with the same key and name", o.about.name()));
                }
                if o.about.is_weak() {
                    r.odd.push(format!("{path}: the key of {} is too short or too long to be trusted (RSA has to have from 2048 to 8192 bits), so nobody gets in with a certificate that it has signed", o.about.name()));
                }
                all.add(o.cert.clone()).map_err(|e| format!("{path}: {e}"))?;
                r.each.push(o.clone());
                continue;
            }
            if !list.iter().any(|b| b.about.signs && b.about.is(&o.about.issuer, &o.about.by) && b.about.has_signed(&o.cert, &r.known) == Some(true)) {
                let by = name(&o.about.issuer).unwrap_or_default();
                r.odd.push(format!("{path} has {}, but not who has signed that, or that one may not sign. So nobody here can see whether it still holds, and it lets nobody in. Add the certificate of {by}", o.about.name()));
            }
            r.between.push(o.clone());
        }
        if r.each.is_empty() {
            return Err(format!("{path}: there is no certificate of an authority in it that has signed itself{}", r.odd.first().map_or(String::new(), |m| format!(". {m}"))));
        }
        let now = crate::base::clock::now_ms();
        // (when the server starts that is no reason to stay away: many can sign in without a certificate)
        if fresh && r.each.iter().all(|e| e.about.end < now) {
            return Err(format!("{path}: the certificates of all authorities in it have expired"));
        }
        r.all = Arc::new(all);
        Ok(r)
    }
    /// Those of the system, each of which is trusted. There are many, and what is wrong with one is not ours to correct.
    pub(super) fn system(path: &str, provider: &CryptoProvider) -> Result<Roots, String> {
        let (mut r, mut all) = (Roots::of(provider), RootCertStore::empty());
        for cert in certs(path)? {
            // (whether one has ended is for the day on which it is asked for: the clock may be wrong now)
            if let Some(about) = Signer::read(&cert)
                && all.add(cert.clone()).is_ok()
            {
                r.each.push(One { about, cert, lists: vec![] });
            }
        }
        r.all = Arc::new(all);
        Ok(r)
    }
    /// Takes the lists of revoked certificates. An authority without one is worth a word: nobody gets in with what it has signed.
    /// `named`: these authorities are from a file of ours.
    pub(super) fn see_lists(&mut self, lists: &Arc<Vec<List>>, path: &str, named: bool) {
        self.lists = lists.clone();
        let now = crate::base::clock::now_ms();
        for o in self.each.iter_mut().chain(&mut self.between) {
            o.lists = theirs(&o.about, lists, &self.known);
            if !named || !o.about.signs {
                continue;
            }
            let who = o.about.name();
            if o.lists.is_empty() {
                self.odd.push(format!("{path} has no list of revoked certificates of {who}. Nobody gets in with a certificate that it has signed"));
            } else if !o.about.lists {
                self.odd.push(format!("{who} may not sign lists of revoked certificates, so nobody gets in with a certificate that it has signed"));
            }
            for l in o.lists.iter().map(|l| &lists[*l]).filter(|l| l.start > now) {
                self.odd.push(format!("{path} has a list of revoked certificates of {who} that is from {}, which has not come yet. If there is an older one, that counts until then", crate::base::clock::iso(l.start)));
            }
        }
        let gone: Vec<String> = self.each.iter().chain(&self.between).filter(|c| {
            let by = self.each.iter().chain(&self.between).filter(|b| b.about.is(&c.about.issuer, &c.about.by));
            by.flat_map(|b| counting(&b.lists, lists, &c.about, true, now)).any(|l| l.serials.contains(&c.about.serial))
        }).map(|c| format!("{} has been revoked, and lets nobody in any more", c.about.name())).collect();
        self.odd.extend(gone);
    }
    /// An authority that had a list with the others and has none here, though it is here. One for all its certificates will do for one that was for a
    /// part of them.
    pub(super) fn lost_list(&self, before: &[Listed]) -> Option<String> {
        let has = |o: &One, part: &Scope| o.lists.iter().map(|l| &self.lists[*l].scope).any(|s| s == part || *s == Scope::default());
        self.each.iter().chain(&self.between).find(|o| o.about.signs && before.iter().any(|b| b.0 == o.about.subject && b.1 == o.about.public.1 && !has(o, &b.2))).map(|o| o.about.name())
    }
    /// The names and keys of those that have a list, and what part of their certificates each is for.
    pub(super) fn with_list(&self) -> Vec<Listed> {
        self.each.iter().chain(&self.between).flat_map(|o| o.lists.iter().map(|l| (o.about.subject.clone(), o.about.public.1.clone(), self.lists[*l].scope.clone()))).collect()
    }
    /// Makes one that checks for each authority.
    fn each<V: ?Sized>(&self, one: impl Fn(Arc<RootCertStore>) -> Result<Arc<V>, String>) -> Result<Each<V>, String> {
        let only = |o: &One| {
            let mut s = RootCertStore::empty();
            s.add(o.cert.clone()).map_err(|e| e.to_string())?;
            Ok((o.clone(), one(Arc::new(s))?))
        };
        Ok(Each { list: self.each.iter().map(only).collect::<Result<_, String>>()?, between: self.between.clone(), lists: self.lists.clone(), known: self.known, whose: Mutex::default() })
    }
    pub(super) fn servers(&self, provider: &Arc<CryptoProvider>) -> Result<super::Servers, String> {
        let one = |r: Arc<RootCertStore>| WebPkiServerVerifier::builder_with_provider(r, provider.clone()).build().map_err(|e| e.to_string());
        Ok(super::Servers(one(self.all.clone())?, self.each(one)?))
    }
    pub(super) fn clients(&self, provider: &Arc<CryptoProvider>, optional: bool) -> Result<super::Clients, String> {
        let one = |r: Arc<RootCertStore>| {
            let b = WebPkiClientVerifier::builder_with_provider(r, provider.clone());
            if optional { b.allow_unauthenticated() } else { b }.build().map_err(|e| e.to_string())
        };
        Ok(super::Clients(one(self.all.clone())?, self.each(one)?))
    }
}
/// Which of the lists this one has made.
fn theirs(who: &Signer, lists: &[List], known: &WebPkiSupportedAlgorithms) -> Vec<usize> {
    (0..lists.len()).filter(|&i| who.is(&lists[i].issuer, &lists[i].by) && who.has_signed(&lists[i].whole, known) == Some(true)).collect()
}
/// Those of these lists that count for this certificate now: the newest of each part that it belongs to, and one whose time has not come only where
/// there is no other. Of two that were made in the same second it is the one that was added later.
fn counting<'a>(of: &[usize], lists: &'a [List], c: &Signer, authority: bool, now: i64) -> Vec<&'a List> {
    let age = |i: usize, l: &List| if l.start <= now { (true, l.start, l.end, i) } else { (false, -l.start, l.end, i) };
    let mut all: Vec<(usize, &List)> = of.iter().map(|i| (*i, &lists[*i])).filter(|(_, l)| l.scope.has(c, authority)).collect();
    all.sort_by_key(|(i, l)| std::cmp::Reverse(age(*i, l)));
    let mut o: Vec<&List> = vec![];
    for (_, l) in all {
        if !o.iter().any(|x| x.scope == l.scope) {
            o.push(l);
        }
    }
    // (what comes one day doesn't count beside what is there)
    if o.iter().any(|l| l.start <= now) {
        o.retain(|l| l.start <= now);
    }
    o
}
/// Why somebody isn't let in, when the library has no word for it.
#[derive(Debug)]
struct Why(String);
impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Why {}
fn because(why: String) -> Error {
    Error::InvalidCertificate(CertificateError::Other(OtherError(Arc::new(Why(why)))))
}
/// Who checks a certificate against all authorities.
#[derive(Debug)]
pub(super) struct Each<V: ?Sized> {
    /// Each that is trusted, and what the library makes of it.
    list: Vec<(One, Arc<V>)>,
    between: Vec<One>,
    lists: Arc<Vec<List>>,
    known: WebPkiSupportedAlgorithms,
    /// Which lists are of authorities that somebody has shown. Somebody trusted has signed each of them, so there are few.
    whose: Mutex<Vec<(Signer, Vec<usize>)>>,
}
impl<V: ?Sized> Each<V> {
    /// Asks those that count now about a certificate and what was shown with it. The first one that says yes has it, or else the error that says
    /// most. `client`: its subject signs in, so that has to be a name that the authorities may sign for.
    pub(super) fn ask<T>(&self, c: &CertificateDer, rest: &[CertificateDer], now: UnixTime, client: bool, f: impl Fn(&V, &[CertificateDer]) -> Result<T, Error>) -> Result<T, Error> {
        let (now, mut no) = (now.as_secs() as i64 * 1000, None);
        let other = |e: &Error| matches!(e, Error::InvalidCertificate(CertificateError::UnknownIssuer));
        let mut but = |e: Error| {
            if no.as_ref().is_none_or(other) {
                no = Some(e);
            }
        };
        let Some(me) = Signer::read(c) else { return Err(Error::InvalidCertificate(CertificateError::BadEncoding)) };
        let has = |c: &CertificateDer| self.between.iter().chain(self.list.iter().map(|t| &t.0)).any(|o| o.cert == *c);
        let shown = rest.iter().take(SHOWN).enumerate().filter(|(i, c)| !has(c) && !rest[..*i].contains(c)).map(|x| x.1).filter_map(|c| Some(One { about: Signer::read(c)?, cert: c.clone().into_owned(), lists: vec![] }));
        let good = |o: &One| o.about.signs && o.about.counts(now);
        let mut all: Vec<One> = shown.filter(good).collect();
        let mut new = all.len();
        all.extend(self.between.iter().filter(|o| good(o)).cloned());
        // (only those that the certificate may come from, by name)
        let mut names = vec![me.issuer.clone()];
        let mut at = 0;
        while at < names.len() {
            let more: Vec<Vec<u8>> = all.iter().filter(|o| o.about.subject == names[at] && !names.contains(&o.about.issuer)).map(|o| o.about.issuer.clone()).collect();
            for n in more {
                if !names.contains(&n) {
                    names.push(n);
                }
            }
            at += 1;
        }
        new = all[..new].iter().filter(|o| names.contains(&o.about.subject)).count();
        all.retain(|o| names.contains(&o.about.subject));
        // from those that are trusted down, so that what somebody has made himself leads nowhere, however much of it he shows
        let tops = (0..self.list.len()).filter(|&i| {
            let a = &self.list[i].0;
            names.contains(&a.about.subject) && a.about.counts(now) && (a.about.signs || a.cert == *c) && !self.named(&a.about, true, a, now)
        });
        let mut ways: Vec<(usize, Vec<usize>)> = tops.map(|i| (i, vec![])).collect();
        let mut asked: Vec<Option<Option<Error>>> = vec![None; all.len() * (all.len() + self.list.len())];
        // (whose lists those in a file have made is known)
        let mut listed = vec![true; all.len()];
        listed[..new].fill(false);
        let mut at = 0;
        while at < ways.len() {
            let (top, way) = ways[at].clone();
            at += 1;
            if let Some(&i) = way.last().filter(|i| !listed[**i]) {
                all[i].lists = self.lists_of(&all[i].about);
                listed[i] = true;
            }
            let root = &self.list[top];
            let last = way.last().map_or(&root.0, |&i| &all[i]);
            if last.about.is(&me.issuer, &me.by) {
                // (the nearest first)
                let between: Vec<CertificateDer> = way.iter().rev().map(|&i| all[i].cert.clone()).collect();
                let over = std::iter::once(&root.0).chain(way.iter().map(|&i| &all[i]));
                let barred = over.filter(|_| client).find_map(|o| o.about.forbids(&me).map(|n| because(format!("{} may not sign for {n}", o.about.name()))));
                // (the library goes its own way through these, which may end at a key whose lists nobody has asked. It can't if this one has signed)
                match last.about.has_signed(c, &self.known) {
                    Some(true) => match barred.map_or(Ok(()), Err).and_then(|_| self.holds(&me, false, last, now)).and_then(|_| f(&root.1, &between)) {
                        Err(e) => but(e),
                        r => return r,
                    },
                    Some(false) => but(Error::InvalidCertificate(CertificateError::UnknownIssuer)),
                    None => but(f(&root.1, &between).err().unwrap_or(Error::InvalidCertificate(CertificateError::UnknownIssuer))),
                }
            }
            // (those that have an authority's own name don't count as standing under it)
            let under = way.iter().filter(|&&i| all[i].about.subject != all[i].about.issuer).count();
            if way.len() == DEEPEST || !root.0.about.signs {
                continue;
            }
            for i in 0..all.len() {
                let o = &all[i];
                let deeper = under + (o.about.subject != o.about.issuer) as usize;
                if ways.len() >= WAYS || !last.about.is(&o.about.issuer, &o.about.by) || root.0.about.path.is_some_and(|n| deeper > n) || root.0.about.same(&o.about) || way.iter().any(|&w| all[w].about.same(&o.about)) {
                    continue;
                }
                let from = way.last().map_or(all.len() + top, |w| *w);
                let n = i * (all.len() + self.list.len()) + from;
                if asked[n].is_none() {
                    let signed = last.about.has_signed(&o.cert, &self.known) == Some(true);
                    asked[n] = Some(if signed { self.holds(&o.about, true, last, now).err() } else { Some(Error::InvalidCertificate(CertificateError::UnknownIssuer)) });
                }
                match &asked[n] {
                    Some(Some(e)) => but(e.clone()),
                    _ => {
                        let mut way = way.clone();
                        way.push(i);
                        ways.push((top, way));
                    }
                }
            }
        }
        Err(no.unwrap_or(Error::InvalidCertificate(CertificateError::UnknownIssuer)))
    }
    /// Does a list of `by` name this certificate?
    fn named(&self, c: &Signer, authority: bool, by: &One, now: i64) -> bool {
        counting(&by.lists, &self.lists, c, authority, now).iter().any(|l| l.serials.contains(&c.serial))
    }
    /// Which of the lists this authority has made, out of a note if it has been asked before: that goes through each list as a whole.
    fn lists_of(&self, who: &Signer) -> Vec<usize> {
        const MOST: usize = 256;
        if self.lists.is_empty() {
            return vec![];
        }
        let one = |w: &Signer| w.same(who) && w.key == who.key;
        let mut all = self.whose.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(x) = all.iter().find(|x| one(&x.0)) {
            return x.1.clone();
        }
        let r = theirs(who, &self.lists, &self.known);
        if all.len() < MOST {
            all.push((who.clone(), r.clone()));
        }
        r
    }
    /// Does this certificate hold that `by` has signed, by what its lists say?
    fn holds(&self, c: &Signer, authority: bool, by: &One, now: i64) -> Result<(), Error> {
        if self.lists.is_empty() {
            return Ok(());
        }
        let who = || by.about.name();
        let all = counting(&by.lists, &self.lists, c, authority, now);
        // (the one that lasts longest)
        let Some(l) = all.iter().max_by_key(|l| l.end) else { return Err(because(format!("there is no list of revoked certificates of {} for this one", who()))) };
        if !by.about.lists {
            return Err(because(format!("{} may not sign lists of revoked certificates", who())));
        }
        if all.iter().any(|l| l.serials.contains(&c.serial)) {
            return Err(Error::InvalidCertificate(CertificateError::Revoked));
        }
        if l.end < now {
            return Err(because(format!("the list of revoked certificates of {} was to be replaced by {}", who(), crate::base::clock::iso(l.end))));
        }
        Ok(())
    }
}
