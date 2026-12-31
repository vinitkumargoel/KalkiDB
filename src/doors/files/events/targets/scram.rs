//! Signing in with SCRAM (RFC 5802), as the one who has the password. The other side proves that it knows it, too.
use crate::base::base64::{base64, unbase64};
use crate::types::bson::random_bytes;
use aws_lc_rs::{digest, hmac, pbkdf2};
use std::num::NonZeroU32;

#[derive(Clone, Copy)]
pub(super) enum Hash {
    Sha256,
    Sha512,
}
pub(super) struct Scram {
    hash: Hash,
    password: String,
    nonce: String,
    first: String,
    /// What the server's last word has to be.
    pub(super) proof: String,
}
/// More rounds than this would keep a thread busy for long.
const MOST_ROUNDS: u32 = 1_000_000;

impl Scram {
    pub(super) fn new(hash: Hash, user: &str, password: &str) -> Scram {
        let nonce = base64(&random_bytes::<18>());
        Scram::with(hash, user, password, nonce)
    }
    fn with(hash: Hash, user: &str, password: &str, nonce: String) -> Scram {
        let first = format!("n={},r={nonce}", user.replace('=', "=3D").replace(',', "=2C"));
        // (what can't be prepared is taken as it is, as servers do)
        let password = stringprep::saslprep(password).map_or(password.to_string(), |p| p.into_owned());
        Scram { hash, password, nonce, first, proof: String::new() }
    }
    pub(super) fn first(&self) -> String {
        format!("n,,{}", self.first)
    }
    /// The answer to the server's first word. None: that makes no sense.
    pub(super) fn answer(&mut self, server: &str) -> Option<String> {
        let part = |k: &str| server.split(',').find_map(|p| p.strip_prefix(k));
        let (nonce, salt) = (part("r=")?, unbase64(part("s=")?)?);
        let rounds = part("i=")?.parse::<NonZeroU32>().ok().filter(|n| n.get() <= MOST_ROUNDS)?;
        if !nonce.starts_with(&self.nonce) || nonce.len() == self.nonce.len() {
            return None;
        }
        let (kdf, mac, sum) = match self.hash {
            Hash::Sha256 => (pbkdf2::PBKDF2_HMAC_SHA256, hmac::HMAC_SHA256, &digest::SHA256),
            Hash::Sha512 => (pbkdf2::PBKDF2_HMAC_SHA512, hmac::HMAC_SHA512, &digest::SHA512),
        };
        let mut salted = vec![0; sum.output_len()];
        pbkdf2::derive(kdf, rounds, &salt, self.password.as_bytes(), &mut salted);
        let sign = |key: &[u8], b: &[u8]| hmac::sign(&hmac::Key::new(mac, key), b);
        let client = sign(&salted, b"Client Key");
        let last = format!("c=biws,r={nonce}");
        let all = format!("{},{server},{last}", self.first);
        let signature = sign(digest::digest(sum, client.as_ref()).as_ref(), all.as_bytes());
        let proof: Vec<u8> = client.as_ref().iter().zip(signature.as_ref()).map(|(a, b)| a ^ b).collect();
        self.proof = format!("v={}", base64(sign(sign(&salted, b"Server Key").as_ref(), all.as_bytes()).as_ref()));
        Some(format!("{last},p={}", base64(&proof)))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_example_of_rfc_7677() {
        let mut s = Scram::with(Hash::Sha256, "user", "pencil", "rOprNGfwEbeRWgbNEkqO".into());
        assert_eq!(s.first(), "n,,n=user,r=rOprNGfwEbeRWgbNEkqO");
        let last = s.answer("r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096").unwrap();
        assert_eq!(last, "c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=");
        assert_eq!(s.proof, "v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=");
        assert!(s.answer("r=other,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096").is_none());
    }
}
