//! What is kept of a password, for each way to prove one.
use crate::base::base64::{base64, unbase64};
use crate::types::bson::*;

/// The two ways to prove a password, which differ in the hash function.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mech {
    Sha1,
    Sha256,
}
impl Mech {
    pub const ALL: [Mech; 2] = [Mech::Sha1, Mech::Sha256];
    pub fn name(self) -> &'static str {
        match self {
            Mech::Sha1 => "SCRAM-SHA-1",
            Mech::Sha256 => "SCRAM-SHA-256",
        }
    }
    pub fn of(name: &str) -> Option<Mech> {
        Mech::ALL.into_iter().find(|m| m.name() == name)
    }
    /// Length of a hash.
    pub fn len(self) -> usize {
        match self {
            Mech::Sha1 => 20,
            Mech::Sha256 => 32,
        }
    }
}
/// What the server keeps to check a password: neither the password nor enough to sign in with.
#[derive(Clone, Default, PartialEq)]
pub struct Cred {
    pub rounds: u32,
    pub salt: Vec<u8>,
    pub stored: Vec<u8>,
    pub server: Vec<u8>,
}
impl Cred {
    pub fn to_doc(&self) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        o.i32("iterationCount", self.rounds as i32);
        o.str("salt", &base64(&self.salt));
        o.str("storedKey", &base64(&self.stored));
        o.str("serverKey", &base64(&self.server));
        o.end(d);
        o
    }
    pub fn parse(d: &[u8], m: Mech) -> Option<Cred> {
        let bin = |k| unbase64(opt_str(d, k)?);
        let c = Cred { rounds: opt_int(d, "iterationCount", 0).try_into().ok()?, salt: bin("salt")?, stored: bin("storedKey")?, server: bin("serverKey")? };
        (c.rounds > 0 && !c.salt.is_empty() && c.stored.len() == m.len() && c.server.len() == m.len()).then_some(c)
    }
}
