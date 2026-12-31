//! Whose rights a job has: a user of the database, or a key of the S3 door.
use super::may;
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::doors::files::Still;
use crate::doors::run::{self, Known};
use crate::doors::s3::{Level, S3Key};
use crate::doors::web_server::{Peer, lock};
use crate::types::bson::*;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Who {
    /// A server without --auth asks nobody who he is.
    #[default]
    Anyone,
    /// Name, database and id: a new user with the same name is another one.
    User(Known),
    /// The id of the key, from where it was used, and at which of this machine's addresses.
    Key(String, IpAddr, IpAddr),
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
    pub(super) fn write(&self) -> Vec<u8> {
        doc(|o| match self {
            Who::Anyone => {}
            Who::User(((name, db), id)) => {
                o.str("user", name);
                o.str("db", db);
                o.bin("id", 4, id);
            }
            Who::Key(id, client, server) => {
                o.str("key", id);
                o.str("client", &client.to_string());
                o.str("server", &server.to_string());
            }
        })
    }
    pub(super) fn read(d: &[u8]) -> Option<Who> {
        let ip = |k| opt_str(d, k)?.parse().ok();
        Some(match (opt_str(d, "user"), opt_str(d, "key")) {
            (Some(u), _) => Who::User(((u.into(), opt_str(d, "db")?.into()), uuid_in(&get(d, b"id")?)?)),
            (_, Some(k)) => Who::Key(k.into(), ip("client")?, ip("server")?),
            _ if is_empty(d) => Who::Anyone,
            _ => return None,
        })
    }
    /// Says each time whether this one may still read these buckets and write to those.
    pub(super) fn still(&self, srv: &Arc<Server>, needs: Vec<(String, Level)>) -> Res<Still> {
        let gone = || fault(UNAUTHORIZED, "Whoever has made this job may not do that any more.");
        match self {
            // (the server may have been started with --auth since then)
            Who::Anyone => {
                let srv = srv.clone();
                Ok(Arc::new(move || if srv.auth { Err(gone()) } else { Ok(()) }))
            }
            Who::User(u) => {
                let (srv, sess) = (srv.clone(), Mutex::new(run::session(srv, "KalkiDB files", &run::here(), Some(u))));
                Ok(Arc::new(move || may(&srv, &mut lock(&sess), true).map_err(|e| if e.code == UNAUTHORIZED || e.code == USER_NOT_FOUND { gone() } else { e })))
            }
            Who::Key(id, client, server) => {
                let key = S3Key::find(srv, id).ok_or_else(gone)?;
                let peer = Peer { addr: format!("{client}:0"), client: *client, server: *server };
                Ok(key.still(srv, &peer, needs))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn it_comes_back() {
        let ip = |s: &str| s.parse().unwrap();
        for w in [Who::Anyone, Who::User((("a".into(), "admin".into()), [7; 16])), Who::Key("K".into(), ip("::1"), ip("127.0.0.1"))] {
            assert_eq!(Who::read(&w.write()), Some(w));
        }
        assert_eq!(Who::read(&doc(|o| o.str("other", "x"))), None);
    }
}
