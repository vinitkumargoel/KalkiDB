//! Users who show their name and password to a door at each visit, as programs do that know no other way.
use super::run::{self, Known};
use super::web_server::Peer;
use crate::commands::admin::guesses;
use crate::commands::auth::Check;
use crate::commands::cmd::{Server, Session};
use crate::commands::status;
use std::time::Duration;

/// Who has signed in.
pub struct Person {
    pub user: Known,
}
impl Person {
    /// The one with this name and password. A name is that of a user of `admin`, or else it says the database behind an @, as bob@shop. It takes
    /// some milliseconds. An error: how long the answer has to wait, since many wrong passwords came from there.
    pub fn sign_in(srv: &Server, door: &str, peer: &Peer, name: &str, pw: &str) -> Result<Person, Duration> {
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
            Some(Person { user: ((u.name.clone(), u.db.clone()), u.id) })
        };
        find().ok_or_else(|| guesses::wrong(peer.client))
    }
    /// A session with the rights that this user has at each moment.
    pub fn session(&self, srv: &Server, door: &str, peer: &Peer) -> Session {
        run::session(srv, door, peer, Some(&self.user))
    }
}
