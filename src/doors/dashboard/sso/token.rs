//! Tokens of the provider that a program brings along, instead of a person who signs in here: the S3 door gives a temporary key for one
//! (doors/s3/sts.rs). Such a token comes from whoever sends it, not from the provider itself, so its signature is what counts. It is
//! compared with the provider's own keys, which are fetched from the address that it names for that.
use super::{Sso, TIME, Turn, fetch, lock, person_of, user};
use crate::base::base64::read_base64;
use crate::base::clock::now_ms;
use crate::storage::people::User;
use crate::storage::store::Catalog;
use crate::types::bson::*;
use crate::types::json_text;
use aws_lc_rs::signature::*;
use std::time::{Duration, Instant};

/// How long the keys of the provider are taken as they were. A key that is new is looked for sooner than that, but not more often than
/// `AGAIN`: anyone can send a token that names a key which nobody has.
const FRESH: Duration = Duration::from_secs(3600);
const AGAIN: Duration = Duration::from_secs(30);
/// How far the clocks of the provider and the server may be apart, in seconds.
const APART: i64 = 60;

/// The keys with which a provider signs, and when they were asked for last, whatever came of it.
#[derive(Default)]
pub(super) struct Keys {
    all: Vec<Vec<u8>>,
    asked: Option<Instant>,
    /// When they came. After a day they don't count any more: one that the provider has taken back must end at some time.
    came: Option<Instant>,
}
/// Why a token gives nothing.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// Its time is over. The program can get another one.
    Ended,
    Wrong(String),
    /// The provider can't be reached. What is wrong is in the log.
    Away,
}
impl From<&str> for Refused {
    fn from(s: &str) -> Refused {
        Refused::Wrong(s.into())
    }
}
/// Who the token is about.
#[derive(Debug, PartialEq)]
pub struct Bearer {
    /// The name of their user in this database.
    pub name: String,
    /// What the provider calls them, and for which application the token was made.
    pub subject: String,
    pub audience: String,
}
fn unpacked(s: &str) -> Option<Vec<u8>> {
    let mut o = vec![];
    read_base64(s.as_bytes(), true, &mut o).ok().map(|()| o)
}
fn json(s: &str) -> Option<Vec<u8>> {
    json_text::read(&unpacked(s)?, DOC).ok().map(|v| v.el().v.to_vec())
}
/// Is `sign` that of `text`, by this key? The key says of itself what it is for: a token can't have it used in another way. Nothing that
/// has no public key counts, as "none" and the ones with a common secret.
fn holds(key: &[u8], alg: &str, text: &[u8], sign: &[u8]) -> bool {
    let word = |k| opt_str(key, k);
    let part = |k| word(k).and_then(unpacked);
    if word("use").is_some_and(|u| u != "sig") || word("alg").is_some_and(|a| a != alg) {
        return false;
    }
    let rsa = |with: &RsaParameters| {
        let (Some(n), Some(e)) = (part("n"), part("e")) else { return false };
        word("kty") == Some("RSA") && RsaPublicKeyComponents { n, e }.verify(with, text, sign).is_ok()
    };
    let curve = |name, with: &'static EcdsaVerificationAlgorithm| {
        let (Some(x), Some(y)) = (part("x"), part("y")) else { return false };
        word("kty") == Some("EC") && word("crv") == Some(name) && UnparsedPublicKey::new(with, [&[4][..], &x, &y].concat()).verify(text, sign).is_ok()
    };
    match alg {
        "RS256" => rsa(&RSA_PKCS1_2048_8192_SHA256),
        "RS384" => rsa(&RSA_PKCS1_2048_8192_SHA384),
        "RS512" => rsa(&RSA_PKCS1_2048_8192_SHA512),
        "PS256" => rsa(&RSA_PSS_2048_8192_SHA256),
        "PS384" => rsa(&RSA_PSS_2048_8192_SHA384),
        "PS512" => rsa(&RSA_PSS_2048_8192_SHA512),
        "ES256" => curve("P-256", &ECDSA_P256_SHA256_FIXED),
        "ES384" => curve("P-384", &ECDSA_P384_SHA384_FIXED),
        "EdDSA" => word("kty") == Some("OKP") && word("crv") == Some("Ed25519") && part("x").is_some_and(|x| UnparsedPublicKey::new(&ED25519, x).verify(text, sign).is_ok()),
        _ => false,
    }
}
/// What a token says that is signed by one of these keys. None: by none of them.
fn signed(token: &str, keys: &[Vec<u8>]) -> Option<Vec<u8>> {
    let (text, sign) = token.rsplit_once('.')?;
    let (head, claims) = text.split_once('.')?;
    let (head, sign) = (json(head)?, unpacked(sign)?);
    // (whoever marks something as critical wants it understood, and we know of nothing there)
    if get(&head, b"crit").is_some() {
        return None;
    }
    let (alg, id) = (opt_str(&head, "alg")?, opt_str(&head, "kid"));
    let fits = |k: &&Vec<u8>| id.is_none() || opt_str(k, "kid").is_none() || opt_str(k, "kid") == id;
    keys.iter().filter(fits).any(|k| holds(k, alg, text.as_bytes(), &sign)).then(|| json(claims))?
}
/// Is what it says good for one of these applications, and now?
fn bearer(claims: &[u8], issuer: &str, clients: &[&str], claim: &str, now: i64) -> Result<Bearer, Refused> {
    let time = |k: &[u8]| get(claims, k).filter(|e| e.is_num()).map(|e| e.as_f64() as i64);
    if opt_str(claims, "iss") != Some(issuer) {
        return Err("The token comes from another provider than the one that is set here.".into());
    }
    let made_for = |c: &&&str| get(claims, b"aud").is_some_and(|e| if e.t == ARRAY { e.items().any(|a| a.as_str() == Some(c)) } else { e.as_str() == Some(c) });
    let Some(audience) = clients.iter().find(made_for) else {
        return Err("The token was made for another application. Its \"aud\" has to be KALKIDB_SSO_CLIENT_ID or one of KALKIDB_SSO_AUDIENCE.".into());
    };
    match time(b"exp") {
        Some(t) if t > now => {}
        Some(_) => return Err(Refused::Ended),
        None => return Err("The token doesn't say when it ends.".into()),
    }
    if time(b"nbf").is_some_and(|t| t > now + APART) {
        return Err("The token does not hold yet. Compare the clocks of the provider and the server.".into());
    }
    let name = person_of(claims, claim)?;
    Ok(Bearer { name, subject: opt_str(claims, "sub").unwrap_or("").into(), audience: audience.to_string() })
}

impl Sso {
    /// Whose token this is.
    pub fn bearer(&self, token: &str) -> Result<Bearer, Refused> {
        if token.split('.').count() != 3 {
            return Err("This is no token in the form of a JWT. Send the id_token that the provider gave.".into());
        }
        let claims = match signed(token, &self.keys(false)?) {
            Some(c) => c,
            // (the provider may have a new key)
            None => signed(token, &self.keys(true)?).ok_or("The token is not signed by the provider that is set here.")?,
        };
        let clients: Vec<&str> = std::iter::once(&self.client).chain(&self.audience).map(|c| &c[..]).collect();
        bearer(&claims, &self.issuer, &clients, &self.claim, now_ms() / 1000)
    }
    /// The user in this database that a person of the provider is.
    pub fn user<'c>(&self, cat: &'c Catalog, who: &Bearer) -> Option<&'c User> {
        user(cat, &who.name, &self.claim)
    }
    /// The keys of the provider. `newer`: those that are known don't fit.
    fn keys(&self, newer: bool) -> Result<Vec<Vec<u8>>, Refused> {
        // One request asks the provider, without keeping from the others what is known already: anyone can send a token that no key fits.
        let known = || {
            let mut k = lock(&self.keys);
            if k.came.is_some_and(|t| t.elapsed() > 24 * FRESH) {
                k.all.clear();
            }
            let age = k.asked.map_or(Duration::MAX, |t| t.elapsed());
            (k.all.clone(), age < AGAIN || age < FRESH && !newer && !k.all.is_empty())
        };
        let given = |all: Vec<Vec<u8>>| if all.is_empty() { Err(Refused::Away) } else { Ok(all) };
        let (all, enough) = known();
        if enough {
            return given(all);
        }
        let Some(_turn) = Turn::take(&self.asks_keys) else {
            if !newer && !all.is_empty() {
                return Ok(all);
            }
            // (what the other one gets is for this one too)
            return if self.asks_keys.wait() { given(known().0) } else { Err(Refused::Away) };
        };
        let got = self.places().and_then(|p| fetch(&p.keys, "GET", &[], b"")).and_then(|d| {
            let list = get(&d, b"keys").filter(|l| l.t == ARRAY).ok_or("the provider names no keys")?;
            Ok(list.items().filter(|k| k.t == DOC).map(|k| k.v.to_vec()).collect::<Vec<_>>())
        });
        let mut k = lock(&self.keys);
        k.asked = Some(Instant::now());
        match got {
            // (none at all: it has taken all of them back)
            Ok(all) => (k.all, k.came) = (all, k.asked),
            Err(e) => crate::base::report::say('W', "ACCESS", &format!("single sign-on: the keys of the provider can't be fetched, which are asked for {} s at most: {e}", TIME.as_secs())),
        }
        given(k.all.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::super::url_base64;
    use super::*;
    use aws_lc_rs::rand::SystemRandom;

    fn token(head: &str, claims: &str, sign: impl Fn(&[u8]) -> Vec<u8>) -> String {
        let text = format!("{}.{}", url_base64(head.as_bytes()), url_base64(claims.as_bytes()));
        let s = sign(text.as_bytes());
        format!("{text}.{}", url_base64(&s))
    }
    /// A key, and what the provider shows of it.
    fn pair(more: impl Fn(&mut Vec<u8>)) -> (EcdsaKeyPair, Vec<u8>) {
        let k = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        let p = k.public_key().as_ref().to_vec();
        let shown = doc(|o| {
            [("kty", "EC"), ("crv", "P-256"), ("kid", "1"), ("x", &url_base64(&p[1..33])), ("y", &url_base64(&p[33..]))].iter().for_each(|(k, v)| o.str(k, v));
            more(o);
        });
        (k, shown)
    }
    #[test]
    fn only_what_the_provider_has_signed() {
        let ((k, shown), (other, _)) = (pair(|_| ()), pair(|_| ()));
        let by = |k: &EcdsaKeyPair, head: &str| token(head, "{\"a\":1}", |t| k.sign(&SystemRandom::new(), t).unwrap().as_ref().to_vec());
        let (all, right) = ([shown.clone()], "{\"alg\":\"ES256\",\"kid\":\"1\"}");
        let good = by(&k, right);
        assert!(signed(&good, &all).is_some() && signed(&by(&k, "{\"alg\":\"ES256\"}"), &all).is_some());
        assert!(signed(&by(&other, right), &all).is_none() && signed(&good, &[]).is_none());
        for head in ["{\"alg\":\"none\"}", "{\"alg\":\"HS256\",\"kid\":\"1\"}", "{\"alg\":\"RS256\",\"kid\":\"1\"}", "{\"alg\":\"ES384\",\"kid\":\"1\"}", "{\"alg\":\"ES256\",\"kid\":\"2\"}", "{\"kid\":\"1\"}", "{\"alg\":\"ES256\",\"crit\":[\"b\"]}", "[]"] {
            assert!(signed(&by(&k, head), &all).is_none(), "{head}");
        }
        // what everybody knows of the key is no secret to sign with
        let mac = |t: &[u8]| aws_lc_rs::hmac::sign(&aws_lc_rs::hmac::Key::new(aws_lc_rs::hmac::HMAC_SHA256, &shown), t).as_ref().to_vec();
        assert!(signed(&token("{\"alg\":\"HS256\"}", "{}", mac), &all).is_none() && signed(&token("{\"alg\":\"none\"}", "{}", |_| vec![]), &all).is_none());
        // changed afterwards
        let (head, rest) = good.split_once('.').unwrap();
        let (_, sign) = rest.split_once('.').unwrap();
        assert!(signed(&format!("{head}.{}.{sign}", url_base64(b"{\"a\":2}")), &all).is_none());
        assert!(["", ".", "..", "a.b.c", "a", &good[..good.len() - 4]].iter().all(|t| signed(t, &all).is_none()));
        // a key that is for something else
        let (k, shown) = pair(|o| o.str("use", "enc"));
        assert!(signed(&by(&k, right), &[shown]).is_none());
        let (k, shown) = pair(|o| o.str("alg", "ES384"));
        assert!(signed(&by(&k, right), &[shown]).is_none());
    }
    #[test]
    fn what_it_says_has_to_fit() {
        let read = |more: &str| {
            let d = json_text::read(format!("{{\"iss\":\"https://p\",\"sub\":\"7\",{more}}}").as_bytes(), DOC).unwrap();
            bearer(d.el().v, "https://p", &["me", "app"], "email", 100)
        };
        let who = "\"email\":\"a@b.c\",\"email_verified\":true";
        let good = Bearer { name: "a@b.c".into(), subject: "7".into(), audience: "app".into() };
        assert_eq!(read(&format!("\"aud\":\"app\",\"exp\":101,{who}")), Ok(good));
        assert!(read(&format!("\"aud\":[\"x\",\"me\"],\"exp\":101,\"nbf\":160,{who}")).is_ok());
        assert_eq!(read(&format!("\"aud\":\"app\",\"exp\":100,{who}")), Err(Refused::Ended));
        for wrong in ["\"aud\":\"you\",\"exp\":101,", "\"exp\":101,", "\"aud\":\"app\",", "\"aud\":\"app\",\"exp\":\"101\",", "\"aud\":\"app\",\"exp\":101,\"nbf\":161,"] {
            assert!(matches!(read(&format!("{wrong}{who}")), Err(Refused::Wrong(_))), "{wrong}");
        }
        for who in ["\"email\":\"a@b.c\"", "\"email\":\"a@b.c\",\"email_verified\":false", "\"email\":\"a@b.c\",\"email_verified\":\"false\"", "\"email_verified\":true"] {
            assert!(matches!(read(&format!("\"aud\":\"app\",\"exp\":101,{who}")), Err(Refused::Wrong(_))), "{who}");
        }
    }
}
