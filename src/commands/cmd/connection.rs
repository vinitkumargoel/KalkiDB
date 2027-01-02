//! What the server knows about one connection, and who has signed in on it.
use crate::commands::auth::{self, Scram};
use crate::commands::cmd::instance::Who;
use crate::commands::rights::Priv;
use crate::storage::store::Catalog;
use crate::types::bson::*;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
/// What the server knows about one connection.
pub struct Session {
    pub id: i64,
    pub who: Arc<Who>,
    /// Both ends of the connection, as address restrictions see them.
    pub client: IpAddr,
    pub server: IpAddr,
    pub local: bool,
    /// The client's certificate, once that has been checked.
    pub cert: Option<Box<crate::network::tls::Cert>>,
    /// What only the two ends of this connection know, if it is encrypted.
    pub line: Option<[u8; 32]>,
    pub users: Vec<(String, String)>,
    /// The ids of those users: one that was dropped and made again is someone else. BY_CERT: the certificate itself gives
    /// the rights, and there is no such user.
    pub ids: Vec<[u8; 16]>,
    pub privs: Vec<Priv>,
    /// The roles of the users, those they inherit too, as $$USER_ROLES has them.
    pub roles: Option<Arc<V<'static>>>,
    pub ver: u64,
    /// A router's connection, whose last command counted as one of a user's.
    pub acts: bool,
    /// That router has seen to it that whoever is at its machine may make the first user.
    pub vouched: bool,
    /// The server itself runs the command, to change what a key may do (doors/keys.rs). Nothing that a client sends sets this.
    pub makes_keys: bool,
    /// A person runs the command by hand, on the dashboard: the change log notes what they change (commands/history.rs).
    pub person: bool,
    /// No document may be larger than this after a change of its (only findAndModify asks).
    pub largest: Option<usize>,
    /// What its commands read has fields that the one who sent them may learn nothing of.
    pub apart: Option<Arc<crate::engine::exec::Apart>>,
    /// It came over an encrypted connection, as far as the dashboard knows. Policies for files can ask for that.
    pub safe: bool,
    pub scram: Option<Scram>,
    /// How many wrong passwords came here.
    pub wrong: u32,
    /// Raised when the client leaves while a command of its runs.
    pub gone: Arc<AtomicBool>,
    /// Which versions of the API its commands asked for: 1 for version 1, 2 for none.
    pub apis: u8,
    /// It has said hello. Only then may a client say what it is.
    pub met: bool,
    /// The ways to compress messages that it and this server both know.
    pub packs: Vec<&'static str>,
    /// The sender of its message takes any number of replies.
    pub exhaust: bool,
    /// The message that is taken as sent once the reply before it is out.
    pub next: Option<Vec<u8>>,
    /// The session of its newest command, and when that was noted.
    pub last: ([u8; 16], i64),
}
impl Session {
    /// Of nobody yet. `local` lets in who has no user while there are none: say it for each kind of connection, never by default.
    pub fn new(who: Arc<Who>, local: bool, met: bool) -> Session {
        let here = IpAddr::from([127, 0, 0, 1]);
        Session { id: 0, who, client: here, server: here, local, cert: None, line: None, users: vec![], ids: vec![], privs: vec![], roles: None, ver: 0, acts: false, vouched: false, makes_keys: false, person: false, largest: None, apart: None, safe: false, scram: None, wrong: 0, gone: Default::default(), apis: 0, met, packs: vec![], exhaust: false, next: None, last: Default::default() }
    }
}
pub(super) fn roles_of(cat: &Catalog, s: &Session) -> Vec<(String, String)> {
    if s.ids == [auth::BY_CERT] {
        return s.cert.as_ref().map_or(vec![], |c| c.roles.clone());
    }
    cat.users.iter().filter(|u| s.ids.contains(&u.id)).flat_map(|u| u.roles.clone()).collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_session() {
        for (local, met) in [(false, false), (false, true), (true, false), (true, true)] {
            let s = Session::new(Arc::new(Who { addr: String::new(), ..Default::default() }), local, met);
            assert_eq!((s.local, s.met, s.id), (local, met, 0));
            assert!(s.users.is_empty() && s.ids.is_empty() && s.privs.is_empty() && s.roles.is_none() && s.cert.is_none());
        }
    }
}
