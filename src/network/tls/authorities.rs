//! Who may sign certificates. The library trusts each certificate that it is given for an authority for good: it looks neither at its time nor
//! whether it may sign, nor how far down, nor whether somebody has taken it back. So that is seen to here. What counts is the same as with
//! OpenSSL: only who has signed his own certificate is trusted by himself. Any other authority in the file only helps to find the way to one.
use super::{certs, der, describe, name, oid};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, CertificateRevocationListDer, UnixTime};
use rustls::server::WebPkiClientVerifier;
use rustls::{CertificateError, Error, RootCertStore};
use std::sync::Arc;

type List = CertificateRevocationListDer<'static>;
/// How many certificates somebody may show beside his own. Each can lead to all others, so many of them would take long.
const SHOWN: usize = 16;

/// What a certificate says of who may sign what. Names are as they are written there.
#[derive(Clone, Debug)]
struct Signer {
    subject: Vec<u8>,
    issuer: Vec<u8>,
    serial: Vec<u8>,
    /// The number of its key, and of the key that it was signed with.
    key: Option<Vec<u8>>,
    by: Option<Vec<u8>>,
    /// May it sign certificates, and how many authorities may stand between it and those at the end?
    signs: bool,
    path: Option<usize>,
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
        let mut s = Signer { subject: parts[4].into(), issuer: parts[2].into(), serial: parts[0].into(), key: None, by: None, signs: old, path: None };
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
                    // keyUsage, whose sixth bit is for certificates
                    "2.5.29.15" => may = Some(der(v)?.1.get(1).is_some_and(|b| b & 4 != 0)),
                    "2.5.29.14" => s.key = Some(der(v)?.1.into()),
                    "2.5.29.35" => s.by = signed_with(v),
                    _ => {}
                }
                Some(())
            })?;
        }
        // (one that says nothing of this, but that its key is for certificates, will do)
        s.signs = if said { s.signs && may != Some(false) } else { may == Some(true) };
        Some(s)
    }
    fn own(&self) -> bool {
        self.subject == self.issuer
    }
    /// Can this one have signed what has that issuer, and the number of a key?
    fn is(&self, issuer: &[u8], by: &Option<Vec<u8>>) -> bool {
        self.subject == issuer && (self.key.is_none() || by.is_none() || self.key == *by)
    }
    fn name(&self) -> String {
        name(&self.subject).unwrap_or_default()
    }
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
/// Who has made a list of revoked certificates, and whose certificates it names.
struct Revoked {
    issuer: Vec<u8>,
    by: Option<Vec<u8>>,
    serials: Vec<Vec<u8>>,
}
impl Revoked {
    /// `all`: with the certificates in it, which may be many.
    fn read(list: &[u8], all: bool) -> Option<Revoked> {
        let (_, mut p, _) = der(der(list)?.1)?;
        if p.first() == Some(&2) {
            p = der(p)?.2; // the version
        }
        let (_, _, p) = der(p)?;
        let (_, issuer, p) = der(p)?;
        let (_, _, mut p) = der(p)?;
        let mut r = Revoked { issuer: issuer.into(), by: None, serials: vec![] };
        while !p.is_empty() {
            let (tag, mut x, rest) = der(p)?;
            p = rest;
            match tag {
                0x30 if all => {
                    while !x.is_empty() {
                        let (_, one, rest) = der(x)?;
                        x = rest;
                        r.serials.push(der(one)?.1.into());
                    }
                }
                0xA0 => extensions(der(x)?.1, &mut |id, v| {
                    if id == "2.5.29.35" {
                        r.by = signed_with(v);
                    }
                    Some(())
                })?,
                _ => {}
            }
        }
        Some(r)
    }
}
/// Two authorities can have one name, but not one key.
pub(super) fn signer(list: &[u8]) -> Option<Vec<u8>> {
    Revoked::read(list, false)?.by
}

/// One that is trusted, with the time in which it counts, in milliseconds since 1970.
struct Root {
    start: i64,
    end: i64,
    set: Arc<RootCertStore>,
    /// None: these are those of the system.
    about: Option<(Signer, CertificateDer<'static>)>,
}
/// Certificates of authorities.
pub(super) struct Roots {
    each: Vec<Root>,
    /// Those that others have signed.
    between: Vec<(Signer, CertificateDer<'static>)>,
    pub(super) all: Arc<RootCertStore>,
    /// What ends one day, with when it began and when it ends.
    pub(super) ends: Vec<(String, i64, i64)>,
    /// What is worth a word.
    pub(super) odd: Vec<String>,
}
impl Roots {
    /// Those that somebody has named. `fresh`: one of them has to count now.
    pub(super) fn named(path: &str, fresh: bool) -> Result<Roots, String> {
        let (mut r, mut all) = (Roots { each: vec![], between: vec![], all: Arc::new(RootCertStore::empty()), ends: vec![], odd: vec![] }, RootCertStore::empty());
        let list = certs(path)?;
        let read = |c: &CertificateDer<'static>| Signer::read(c).zip(describe(c)).ok_or_else(|| format!("{path}: the certificate of an authority cannot be read"));
        let list = list.into_iter().map(|c| Ok((read(&c)?, c))).collect::<Result<Vec<_>, String>>()?;
        for ((s, about), c) in &list {
            if !s.own() && !s.signs {
                r.odd.push(format!("{path}: {} may not sign certificates, so it is passed over", about.name));
                continue;
            }
            let others = list.iter().any(|((o, _), d)| d != c && o.signs && o.is(&s.issuer, &s.by));
            r.ends.push((format!("the certificate of an authority in {path}"), about.start, about.end));
            if !s.own() && others {
                r.between.push((s.clone(), c.clone()));
                continue;
            }
            if !s.own() {
                r.odd.push(format!("{path} has {}, but not who has signed that: nobody here can see whether it still holds. Add the certificate of {}", about.name, name(&s.issuer).unwrap_or_default()));
            }
            let mut one = RootCertStore::empty();
            one.add(c.clone()).and_then(|_| all.add(c.clone())).map_err(|e| format!("{path}: {e}"))?;
            r.each.push(Root { start: about.start, end: about.end, set: Arc::new(one), about: Some((s.clone(), c.clone())) });
        }
        if r.each.is_empty() {
            return Err(format!("{path}: there is no certificate of an authority in it{}", r.odd.first().map_or(String::new(), |m| format!(". {m}"))));
        }
        let now = crate::base::clock::now_ms();
        // (when the server starts that is no reason to stay away: many can sign in without a certificate)
        if fresh && r.each.iter().all(|e| e.end < now) {
            return Err(format!("{path}: the certificates of all authorities in it have expired"));
        }
        r.all = Arc::new(all);
        Ok(r)
    }
    /// Those of the system. There are many, and what is wrong with one is not ours to correct.
    pub(super) fn system(path: &str) -> Result<Roots, String> {
        let (now, mut all) = (crate::base::clock::now_ms(), RootCertStore::empty());
        all.add_parsable_certificates(certs(path)?.into_iter().filter(|c| describe(c).is_none_or(|a| a.end > now)));
        let all = Arc::new(all);
        Ok(Roots { each: vec![Root { start: i64::MIN, end: i64::MAX, set: all.clone(), about: None }], between: vec![], all, ends: vec![], odd: vec![] })
    }
    /// Takes out whom these lists of revoked certificates name. An authority without a list is worth a word: nobody gets in with what it has
    /// signed.
    pub(super) fn see_lists(&mut self, lists: &[List], path: &str) {
        let lists: Vec<Revoked> = lists.iter().filter_map(|l| Revoked::read(l, true)).collect();
        let gone = |s: &Signer| lists.iter().any(|l| l.issuer == s.issuer && (l.by.is_none() || s.by.is_none() || l.by == s.by) && l.serials.contains(&s.serial));
        let odd = &mut self.odd;
        // (the library sees to those whose issuer is there)
        self.each.retain(|r| {
            let over = r.about.as_ref().filter(|(s, _)| !s.own() && gone(s));
            odd.extend(over.map(|(s, _)| format!("{} has been revoked, and lets nobody in any more", s.name())));
            over.is_none()
        });
        for s in self.each.iter().filter_map(|r| r.about.as_ref()).chain(&self.between).map(|x| &x.0).filter(|s| s.signs) {
            if !lists.iter().any(|l| s.is(&l.issuer, &l.by)) {
                odd.push(format!("{path} has no list of revoked certificates of {}. Nobody gets in with a certificate that it has signed", s.name()));
            }
        }
    }
    /// Makes one that checks for each authority. `one` gets the lists of revoked certificates that are for it.
    fn each<V: ?Sized>(&self, lists: &[List], one: impl Fn(&Arc<RootCertStore>, Vec<List>) -> Result<Arc<V>, String>) -> Result<Each<V>, String> {
        let about: Vec<(Option<Revoked>, &List)> = lists.iter().map(|l| (Revoked::read(l, false), l)).collect();
        let list = self.each.iter().map(|r| {
            // the library takes the first list that has the right name, and that may be of another one who is called the same
            let fits = |l: &Revoked| {
                let mut same = r.about.iter().chain(&self.between).filter(|(s, _)| s.subject == l.issuer).peekable();
                same.peek().is_none() || same.any(|(s, _)| s.is(&l.issuer, &l.by))
            };
            let lists = about.iter().filter(|(a, _)| a.as_ref().is_none_or(fits)).map(|(_, l)| (*l).clone()).collect();
            let s = r.about.as_ref().map(|a| &a.0);
            Ok(Trusted {
                start: r.start,
                end: r.end,
                only: r.about.as_ref().filter(|(s, _)| !s.signs).map(|a| a.1.clone()),
                path: s.and_then(|s| s.path),
                name: s.map_or(vec![], |s| s.subject.clone()),
                check: one(&r.set, lists)?,
            })
        });
        Ok(Each { list: list.collect::<Result<_, String>>()?, between: self.between.clone() })
    }
    pub(super) fn servers(&self, provider: &Arc<CryptoProvider>, lists: &[List]) -> Result<super::Servers, String> {
        let one = |r: &Arc<RootCertStore>, lists: Vec<List>| {
            let b = WebPkiServerVerifier::builder_with_provider(r.clone(), provider.clone());
            let b = if lists.is_empty() { b } else { b.with_crls(lists).enforce_revocation_expiration() };
            b.build().map_err(|e| e.to_string())
        };
        Ok(super::Servers(one(&self.all, lists.to_vec())?, self.each(lists, one)?))
    }
    pub(super) fn clients(&self, provider: &Arc<CryptoProvider>, lists: &[List], optional: bool) -> Result<super::Clients, String> {
        let one = |r: &Arc<RootCertStore>, lists: Vec<List>| {
            let b = WebPkiClientVerifier::builder_with_provider(r.clone(), provider.clone());
            let b = if lists.is_empty() { b } else { b.with_crls(lists).enforce_revocation_expiration() };
            if optional { b.allow_unauthenticated() } else { b }.build().map_err(|e| e.to_string())
        };
        Ok(super::Clients(one(&self.all, lists.to_vec())?, self.each(lists, one)?))
    }
}
/// Who checks a certificate against one authority.
#[derive(Debug)]
struct Trusted<V: ?Sized> {
    /// When that one counts, in milliseconds since 1970.
    start: i64,
    end: i64,
    /// It may not sign: this certificate itself is the only one that holds.
    only: Option<CertificateDer<'static>>,
    /// How many others may stand between it and a certificate, and its name.
    path: Option<usize>,
    name: Vec<u8>,
    check: Arc<V>,
}
#[derive(Debug)]
pub(super) struct Each<V: ?Sized> {
    list: Vec<Trusted<V>>,
    between: Vec<(Signer, CertificateDer<'static>)>,
}
impl<V: ?Sized> Each<V> {
    /// Asks those that count now about a certificate and what was shown with it. The first one that says yes has it, or else the error that says
    /// most.
    pub(super) fn ask<T>(&self, c: &CertificateDer, rest: &[CertificateDer], now: UnixTime, f: impl Fn(&V, &[CertificateDer]) -> Result<T, Error>) -> Result<T, Error> {
        let (now, mut no) = (now.as_secs() as i64 * 1000, None);
        let other = |e: &Error| matches!(e, Error::InvalidCertificate(CertificateError::UnknownIssuer));
        let shown = rest.iter().take(SHOWN).filter_map(|c| Some((Signer::read(c)?, c))).filter(|(s, _)| s.signs);
        let all: Vec<(Signer, CertificateDer)> = shown.map(|(s, c)| (s, c.clone())).chain(self.between.iter().cloned()).collect();
        for t in self.list.iter().filter(|t| (t.start..=t.end).contains(&now) && t.only.as_ref().is_none_or(|o| o == c)) {
            let rest: Vec<CertificateDer> = match t.path {
                None => all.iter().map(|x| x.1.clone()).collect(),
                Some(n) => under(&t.name, n, &all),
            };
            match f(&t.check, &rest) {
                Err(e) if other(&e) => _ = no.get_or_insert(e),
                Err(e) => no = no.filter(|e| !other(e)).or(Some(e)),
                r => return r,
            }
        }
        Err(no.unwrap_or(Error::InvalidCertificate(CertificateError::UnknownIssuer)))
    }
}
/// Those of them that stand at most so many steps under an authority.
fn under<'a>(top: &[u8], most: usize, all: &[(Signer, CertificateDer<'a>)]) -> Vec<CertificateDer<'a>> {
    let (mut names, mut taken, mut v) = (vec![top], vec![false; all.len()], vec![]);
    for _ in 0..most {
        let next: Vec<usize> = (0..all.len()).filter(|&i| !taken[i] && names.contains(&&all[i].0.issuer[..])).collect();
        if next.is_empty() {
            break;
        }
        names = next.iter().map(|&i| &all[i].0.subject[..]).collect();
        for i in next {
            taken[i] = true;
            v.push(all[i].1.clone());
        }
    }
    v
}
