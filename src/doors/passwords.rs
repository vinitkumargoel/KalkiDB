//! Users who show their name and password to a door at each visit, as programs do that know no other way.
use super::run::{self, Known};
use super::web_server::Peer;
use crate::commands::admin::{guesses, refused};
use crate::commands::auth::{self, Check, Mech};
use crate::commands::cmd::{Server, Session};
use crate::commands::status;
use crate::storage::people::User;
use std::time::Duration;

/// Who has signed in, and what was kept of the password then: a new one ends what the old one had opened.
#[derive(Clone)]
pub struct Person {
    pub user: Known,
    password: Vec<u8>,
}
/// Why someone is not let in.
pub enum No {
    Wrong,
    /// Too many wrong passwords came from there: it can be tried again after this.
    Wait(Duration),
}
impl Person {
    /// The one with this name and password. A name is that of a user of `admin`, or else it says the database behind an @, as bob@shop. It takes
    /// some milliseconds. An error: nobody, or many wrong passwords came from there, and it has not been looked at.
    pub fn sign_in(srv: &Server, door: &str, peer: &Peer, name: &str, pw: &str) -> Result<Person, No> {
        let asked = name;
        guesses::arrives(peer.client, asked, false).map_err(No::Wait)?;
        let find = || {
            let cat = srv.db.catalog().ok()?;
            let there = |db: &str, name: &str| cat.users.iter().any(|u| u.db == db && u.name == name);
            let (name, db) = name.rsplit_once('@').filter(|(n, db)| !there("admin", name) && there(db, n)).unwrap_or((name, "admin"));
            let check = Check::of(&cat, db, name);
            drop(cat);
            status::signed_in(check.mech.name(), false, None);
            // (nothing may be locked meanwhile)
            let holds = check.holds(pw);
            let cat = srv.db.catalog().ok()?;
            let mut sess = run::session(srv, door, peer, None);
            let known = holds && check.admit(&cat, &mut sess).is_ok();
            status::signed_in(check.mech.name(), false, Some(known));
            let u = cat.users.iter().find(|u| known && sess.ids == [u.id])?;
            Some(Person { user: ((u.name.clone(), u.db.clone()), u.id), password: kept(u) })
        };
        let found = find();
        guesses::judged(peer.client, asked, found.is_some());
        found.ok_or_else(|| {
            refused::note(asked, &peer.addr, door, "the name or the password is wrong");
            No::Wrong
        })
    }
    /// Is this user still there, with the same password, and welcome from there?
    pub fn is_there(&self, srv: &Server, peer: &Peer) -> bool {
        srv.db.catalog().is_ok_and(|c| c.users.iter().any(|u| u.id == self.user.1 && kept(u) == self.password && auth::admits(&c, u, peer.client, peer.server)))
    }
    /// A session with the rights that this user has at each moment.
    pub fn session(&self, srv: &Server, door: &str, peer: &Peer) -> Session {
        run::session(srv, door, peer, Some(&self.user))
    }
}
/// What tells a user's password from the next one.
fn kept(u: &User) -> Vec<u8> {
    Mech::ALL.into_iter().filter_map(|m| u.cred(m)).flat_map(|c| c.stored.clone()).collect()
}
