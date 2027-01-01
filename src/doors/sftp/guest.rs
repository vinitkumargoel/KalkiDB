//! Who has signed in, and what they may do. The S3 door refuses the same: a key may do here what it may do there, and a user of the
//! database what they may do on the dashboard's page "Files". s3/allow.rs decides that, and is asked anew each time, so a change of their rights
//! holds at once. Whoever is not let in any more loses the connection too.
use super::NAME;
use super::wire::{Code, Did, No, denied, failure};
use crate::base::err::*;
use crate::commands::admin::{guesses, refused};
use crate::commands::cmd::Server;
use crate::doors::files::Files;
use crate::doors::passwords::{self, Person};
use crate::doors::s3::S3Key;
use crate::doors::s3::allow::{Act, Facts, Need, Rights};
use crate::doors::web_server::Peer;
use aws_lc_rs::constant_time::verify_slices_are_equal;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
pub struct Guest {
    pub srv: Arc<Server>,
    pub peer: Peer,
    who: Who,
}
#[derive(Clone)]
enum Who {
    /// The id and the secret of a key.
    Key(String, String),
    User(Person),
}
impl Guest {
    /// The one with this key and secret, or this user name and password. An error: how long the answer has to wait.
    pub fn sign_in(srv: &Arc<Server>, peer: &Peer, name: &str, pw: &str) -> Result<Guest, Duration> {
        let guest = |who| Guest { srv: srv.clone(), peer: peer.clone(), who };
        let Some(key) = S3Key::find(srv, name) else { 
            let found = Person::sign_in(srv, NAME, peer, name, pw);
            return found.map(|p| guest(Who::User(p))).map_err(|no| if let passwords::No::Wait(d) = no { d } else { Duration::ZERO });
        };
        guesses::arrives(peer.client, name, false)?;
        let right = verify_slices_are_equal(key.secret.as_bytes(), pw.as_bytes()).is_ok();
        guesses::judged(peer.client, name, right);
        if !right {
            refused::note(name, &peer.addr, NAME, "the secret of this key is another one");
            return Err(Duration::ZERO);
        }
        // (that it was stopped, or may not be used from there, is in the log)
        key.enter(srv, peer).map_err(|_| Duration::ZERO)?;
        Ok(guest(Who::Key(key.id, key.secret)))
    }
    /// The name for the list of requests, and the id.
    pub fn name(&self) -> (String, String) {
        match &self.who {
            Who::Key(id, _) => (S3Key::find(&self.srv, id).map_or(String::new(), |k| k.label().into()), id.clone()),
            Who::User(p) => (p.user.0.0.clone(), String::new()),
        }
    }
    /// What counts as one person, of whom there may be so many sessions.
    pub fn id(&self) -> String {
        match &self.who {
            Who::Key(id, _) => id.clone(),
            Who::User(p) => format!("{}@{}", p.user.0.0, p.user.0.1),
        }
    }
    fn key(&self) -> Option<S3Key> {
        let Who::Key(id, secret) = &self.who else { return None };
        S3Key::find(&self.srv, id).filter(|k| k.secret == *secret)
    }
    /// Is that key or user still let in? An error with UNAUTHORIZED: no. Any other: nobody knows just now.
    pub fn still_in(&self) -> Res<()> {
        drop(self.srv.db.catalog()?);
        let is = match &self.who {
            Who::Key(..) => return self.key().map_or_else(|| err(UNAUTHORIZED, "This key is not there any more."), |k| k.still(&self.srv, &self.peer, vec![], self.facts())()),
            Who::User(p) => p.is_there(&self.srv, &self.peer),
        };
        if is { Ok(()) } else { err(UNAUTHORIZED, "This user is not there any more, or has another password.") }
    }
    /// Counts one more request of this key.
    pub fn counts(&self) {
        if let Some(k) = self.key() {
            _ = k.enter(&self.srv, &self.peer);
        }
    }
    /// What they may do at this moment.
    pub fn now(&self) -> Did<Now> {
        Ok(Now { rights: self.rights()?, facts: self.facts() })
    }
    fn rights(&self) -> Res<Rights> {
        let gone = || fault(UNAUTHORIZED, "Permission denied");
        match &self.who {
            Who::Key(..) => self.key().map(|k| k.rights).ok_or_else(gone),
            Who::User(p) => {
                let cat = self.srv.db.catalog()?;
                let u = cat.users.iter().find(|u| u.id == p.user.1).ok_or_else(gone)?;
                Ok(Rights::of_user(&cat, u))
            }
        }
    }
    fn facts(&self) -> Facts {
        // (SSH encrypts all)
        Facts::from(&self.peer).with("aws:securetransport", "true")
    }
    /// The files, for something that is done with them. Each step that changes something asks first whether all of this may still be done.
    pub fn files(&self, needs: Vec<Need>) -> Files {
        let mut files = Files::new(&self.srv);
        if !needs.is_empty() {
            let me = self.clone();
            files.only_while(Arc::new(move || {
                me.still_in()?;
                let (rights, facts) = (me.rights()?, me.facts());
                if needs.iter().all(|n| rights.has(n, &facts)) { Ok(()) } else { err(UNAUTHORIZED, "Permission denied") }
            }));
        }
        files
    }
    /// Can files be changed here? Only the primary of a replica set takes writes.
    pub fn may_change_here(&self) -> Did<()> {
        match crate::replication::files::elsewhere(&self.srv) {
            None => Ok(()),
            Some(p) if p.is_empty() => failure("This replica set has no primary just now, so nothing can be changed."),
            Some(p) => failure(format!("Files are changed on the primary of the replica set, which is {p} now.")),
        }
    }
    /// Is what this server has new enough to be shown?
    pub fn may_show(&self) -> Did<()> {
        if crate::replication::files::too_old(&self.srv) { Err(No(Code::Failure, "This member of the replica set has not had the newest files for a while.".into())) } else { Ok(()) }
    }
}
/// Someone's rights at a moment.
pub struct Now {
    rights: Rights,
    facts: Facts,
}
impl Now {
    /// `key`: of the file.
    pub fn can(&self, act: Act, bucket: &str, key: &str) -> bool {
        self.rights.allows(act, bucket, key, &self.facts)
    }
    pub fn may(&self, act: Act, bucket: &str, key: &str) -> Did<()> {
        if self.can(act, bucket, key) { Ok(()) } else { denied() }
    }
    /// The names in this folder. `inside`: what the keys in it begin with.
    pub fn lists(&self, bucket: &str, inside: &str) -> bool {
        self.rights.allows(Act::ListBucket, bucket, "", &self.facts.clone().list(inside))
    }
    pub fn may_list(&self, bucket: &str, inside: &str) -> Did<()> {
        if self.lists(bucket, inside) { Ok(()) } else { denied() }
    }
    /// Whoever may do something in a folder further down has to get there: such a folder is seen, and in it only those that lead on. But
    /// where something is allowed already, as storing files, the way has ended: what is there is only seen by whoever may list it.
    pub fn leads_on(&self, bucket: &str, inside: &str) -> bool {
        self.rights.reaches(bucket, inside, &self.facts) && !self.does_something(bucket, inside)
    }
    fn does_something(&self, bucket: &str, key: &str) -> bool {
        [Act::GetObject, Act::PutObject, Act::DeleteObject].iter().any(|a| self.can(*a, bucket, key))
    }
    /// Is this a folder on the way, or the one where it ends? `path`: without a slash at its end.
    pub fn passes(&self, bucket: &str, path: &str) -> bool {
        self.rights.reaches(bucket, &format!("{path}/"), &self.facts) && !self.does_something(bucket, path)
    }
    /// Is there anything for them in this bucket?
    pub fn sees(&self, bucket: &str) -> bool {
        self.can(Act::HeadBucket, bucket, "") || self.rights.reaches(bucket, "", &self.facts)
    }
}
