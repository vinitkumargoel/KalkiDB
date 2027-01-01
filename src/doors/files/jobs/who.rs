//! Whose rights a job has: a user of the database, or a key of the S3 door.
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::doors::files::Still;
use crate::doors::run::Known;
use crate::doors::s3::S3Key;
use crate::doors::s3::allow::{Facts, Need, Rights};
use crate::doors::web_server::Peer;
use crate::types::bson::*;
use std::net::IpAddr;
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Who {
    /// A server without --auth asks nobody who he is.
    #[default]
    Anyone,
    /// Name, database and id: a new user with the same name is another one.
    User(Known),
    /// The id of the key, the token of a temporary one (which is of no use without its secret), from where it was used, and at which of this
    /// machine's addresses. And what tells its secret from the next one: a key that got a new one does nothing more for whoever knew the old.
    Key(String, Option<String>, IpAddr, IpAddr, String),
}
impl Who {
    pub(super) fn user(cx: &Cx) -> Who {
        match (cx.sess.users.first(), cx.sess.ids.first()) {
            (Some(u), Some(id)) if cx.srv.auth => Who::User((u.clone(), *id)),
            _ => Who::Anyone,
        }
    }
    pub fn name(&self) -> &str {
        match self {
            Who::Anyone => "",
            Who::User(u) => &u.0.0,
            Who::Key(id, ..) => id,
        }
    }
    /// Whose share of the places his jobs take: temporary keys have that of the one they come from.
    pub(super) fn owner(&self, srv: &Server) -> String {
        match self {
            Who::Anyone => String::new(),
            Who::User(((name, db), _)) => format!("{name}@{db}"),
            Who::Key(id, token, ..) => S3Key::any(srv, id, token.as_deref()).map_or(id.clone(), |k| k.behind()),
        }
    }
    pub(super) fn write(&self) -> Vec<u8> {
        doc(|o| match self {
            Who::Anyone => {}
            Who::User(((name, db), id)) => {
                o.str("user", name);
                o.str("db", db);
                o.bin("id", 4, id);
            }
            Who::Key(id, token, client, server, mark) => {
                o.str("key", id);
                o.str("mark", mark);
                token.iter().for_each(|t| o.str("token", t));
                o.str("client", &client.to_string());
                o.str("server", &server.to_string());
            }
        })
    }
    pub(super) fn read(d: &[u8]) -> Option<Who> {
        let ip = |k| opt_str(d, k)?.parse().ok();
        Some(match (opt_str(d, "user"), opt_str(d, "key")) {
            (Some(u), _) => Who::User(((u.into(), opt_str(d, "db")?.into()), uuid_in(&get(d, b"id")?)?)),
            (_, Some(k)) => Who::Key(k.into(), opt_str(d, "token").map(String::from), ip("client")?, ip("server")?, opt_str(d, "mark").unwrap_or("").into()),
            _ if is_empty(d) => Who::Anyone,
            _ => return None,
        })
    }
    /// Says each time whether this one may still do all of this. `prefix`: which files are listed for it.
    pub(super) fn still(&self, srv: &Arc<Server>, needs: Vec<Need>, prefix: &str) -> Res<Still> {
        Ok(match self {
            // (the server may have been started with --auth since then)
            Who::Anyone => {
                let srv = srv.clone();
                Arc::new(move || if srv.auth { Err(gone()) } else { Ok(()) })
            }
            Who::User(u) => {
                let (srv, u, facts) = (srv.clone(), u.clone(), Facts::default().list(prefix));
                Arc::new(move || {
                    let r = rights(&srv, &u)?;
                    if needs.iter().all(|n| r.has(n, &facts)) { Ok(()) } else { Err(gone()) }
                })
            }
            Who::Key(id, token, client, server, mark) => {
                // (older versions have not written it down)
                let key = S3Key::any(srv, id, token.as_deref()).filter(|k| mark.is_empty() || k.mark() == *mark).ok_or_else(gone)?;
                let peer = Peer { addr: format!("{client}:0"), client: *client, server: *server };
                let facts = Facts::from(&peer).list(prefix);
                key.still(srv, &peer, needs, facts)
            }
        })
    }
    /// The same, for now.
    pub(super) fn may(&self, srv: &Arc<Server>, needs: Vec<Need>, prefix: &str) -> Res<()> {
        self.still(srv, needs, prefix)?().map_err(|e| if e.code == UNAUTHORIZED { fault(UNAUTHORIZED, "You may not do this with files.") } else { e })
    }
    /// Refuses a user who may do nothing at all with files.
    pub(super) fn has_some(&self, srv: &Arc<Server>) -> Res<()> {
        let Who::User(u) = self else { return Ok(()) };
        let r = rights(srv, u)?;
        if r.places.is_empty() && r.policies.is_empty() { err(UNAUTHORIZED, "Your user may not do this with files.") } else { Ok(()) }
    }
}
fn gone() -> Err {
    fault(UNAUTHORIZED, "Whoever has made this job may not do that, or not any more.")
}
/// What the user may do with files now: by roles, and by what the user and the user's groups were given.
fn rights(srv: &Server, (name, id): &Known) -> Res<Rights> {
    let cat = srv.db.catalog()?;
    let u = cat.users.iter().find(|u| u.id == *id && (&u.name, &u.db) == (&name.0, &name.1)).ok_or_else(gone)?;
    Ok(Rights::of_user(&cat, u))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn it_comes_back() {
        let ip = |s: &str| s.parse().unwrap();
        for w in [Who::Anyone, Who::User((("a".into(), "admin".into()), [7; 16])), Who::Key("K".into(), None, ip("::1"), ip("127.0.0.1"), "m".into()), Who::Key("T".into(), Some("t".into()), ip("::1"), ip("::1"), String::new())] {
            assert_eq!(Who::read(&w.write()), Some(w));
        }
        assert_eq!(Who::read(&doc(|o| o.str("other", "x"))), None);
    }
}
