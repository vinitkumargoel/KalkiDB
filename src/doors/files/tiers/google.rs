//! What is Google's own: a request shows a pass, which is good for an hour. A service account gets one for a letter that it has signed with
//! its key. Its key file, as Google gives it out, is the secret of the tier. All other things are as with S3.
use super::cloud::{Ask, Cloud, connect};
use crate::backups::vault::s3::{Host, ask};
use crate::base::base64::{put_base64, unbase64};
use crate::base::clock::now_ms;
use crate::doors::files::events::{allowed, check_address};
use crate::doors::web_server::lock;
use crate::types::bson::*;
use crate::types::ejson::{read_sent, write_plain};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use std::io::{self, Read};
use std::time::{Duration, Instant};

const SCOPE: &str = "https://www.googleapis.com/auth/devstorage.read_write";
/// A pass is asked for anew when it is good for less than this.
const REST: u64 = 300;

/// A pass, and until when it is used.
pub(super) struct Pass(String, Instant);

/// What a key file says.
struct Account {
    mail: String,
    key: RsaKeyPair,
    url: String,
}
impl Account {
    fn read(file: &str) -> Result<Account, String> {
        let d = read_sent(file.as_bytes()).map_err(|_| "The key of Google is the JSON file of a service account, as it was given out.")?;
        let text = |k| opt_str(&d, k).ok_or_else(|| format!("The key file has no {k}. It has to be that of a service account."));
        let pem: String = text("private_key")?.lines().map(str::trim).filter(|l| !l.starts_with("-----")).collect();
        let key = unbase64(&pem).and_then(|k| RsaKeyPair::from_pkcs8(&k).ok()).ok_or("The private_key in the key file can't be read.")?;
        let url = opt_str(&d, "token_uri").unwrap_or("https://oauth2.googleapis.com/token").to_string();
        check_address(&url, allowed()).map_err(|e| format!("The token_uri in the key file: {e}"))?;
        Ok(Account { mail: text("client_email")?.into(), key, url })
    }
    /// The letter: who asks, for what, and until when.
    fn letter(&self, now: i64) -> io::Result<String> {
        let mut o = vec![];
        let mut part = |d: &[u8]| {
            let mut t = vec![];
            write_plain(d, &mut t).map_err(|e| io::Error::other(e.msg.to_string()))?;
            put_base64(&t, true, &mut o);
            o.push(b'.');
            Ok::<_, io::Error>(())
        };
        part(&doc(|o| {
            o.str("alg", "RS256");
            o.str("typ", "JWT");
        }))?;
        part(&doc(|o| {
            o.str("iss", &self.mail);
            o.str("scope", SCOPE);
            o.str("aud", &self.url);
            o.i32("iat", now as i32);
            o.i32("exp", (now + 3600) as i32);
        }))?;
        o.pop();
        let mut sum = vec![0; self.key.public_modulus_len()];
        self.key.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), &o, &mut sum).map_err(|_| io::Error::other("the key of the service account signs nothing"))?;
        o.push(b'.');
        put_base64(&sum, true, &mut o);
        Ok(String::from_utf8_lossy(&o).trim_end_matches('=').to_string())
    }
    fn pass(&self, patience: Option<Duration>) -> io::Result<Pass> {
        let (host, path) = Host::read(&self.url).map_err(io::Error::other)?;
        let body = format!("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={}", self.letter(now_ms() / 1000)?);
        let headers = [("host", host.header()), ("content-type", "application/x-www-form-urlencoded".into())].map(|(k, v)| (k.to_string(), v));
        let mut a = ask(connect(&host, patience)?, "POST", path, &headers, body.as_bytes())?;
        let mut b = vec![];
        a.by_ref().take(256 << 10).read_to_end(&mut b)?;
        let d = read_sent(&b).unwrap_or(EMPTY.to_vec());
        match opt_str(&d, "access_token").filter(|_| a.code == 200) {
            Some(t) => {
                let good = (opt_int(&d, "expires_in", 3600).max(0) as u64).saturating_sub(REST);
                Ok(Pass(t.into(), Instant::now() + Duration::from_secs(good)))
            }
            None => Err(io::Error::other(format!("the service account gets no pass: {} answers {} {}", host.name, a.code, opt_str(&d, "error_description").or(opt_str(&d, "error")).unwrap_or("")))),
        }
    }
}
/// Why this can't be the key of a service account.
pub(super) fn check(file: &str) -> Result<(), String> {
    Account::read(file).map(|_| ())
}
/// The headers of a request, with the pass that it needs.
pub(super) fn signed(cloud: &Cloud, q: &Ask) -> io::Result<Vec<(String, String)>> {
    let pass = {
        let mut held = lock(&cloud.pass);
        if held.as_ref().is_none_or(|p| p.1 <= Instant::now()) {
            *held = Some(Account::read(&cloud.tier.secret).map_err(io::Error::other)?.pass(cloud.patience)?);
        }
        held.as_ref().map(|p| p.0.clone()).unwrap_or_default()
    };
    let own = [("host", cloud.host.header()), ("authorization", format!("Bearer {pass}"))];
    Ok(own.into_iter().chain(q.headers.iter().cloned()).map(|(k, v)| (k.to_string(), v)).collect())
}
