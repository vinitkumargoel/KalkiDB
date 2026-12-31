//! What a person may do with files here. It is asked as for a key (doors/s3/allow.rs), with S3's names for what is done: whoever may read
//! the database of the cards sees all files, whoever may write to it changes them, and beside that there is what the user was given for
//! buckets and folders, alone or with a group. What a policy refuses, it refuses to all of them.
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::commands::cmd::{Server, Session};
use crate::commands::rights::On;
use crate::doors::files::{BUCKETS, DB};
use crate::doors::run;
use crate::doors::s3::allow::{Act, Facts, Rights};
use crate::doors::s3::rights_of;
use crate::types::bson::*;

#[derive(Default)]
pub struct May {
    /// The server asks nobody to sign in.
    all: bool,
    /// What the roles say, and what was given beside them. Someone can be several users.
    of: Vec<Rights>,
    /// The same without the roles.
    given: Vec<Rights>,
    facts: Facts,
    /// Someone who manages the database of the files: he opens buckets for everyone.
    manages: bool,
}
impl May {
    /// As it is now.
    pub fn of(srv: &Server, sess: &mut Session) -> Res<May> {
        if part() != Part::None {
            return bad("Files can't be stored in a sharded cluster yet.");
        }
        if !srv.auth {
            return Ok(May { all: true, manages: true, ..May::default() });
        }
        let (places, manages) = run::with_rights(srv, sess, EMPTY, DB, |cx| {
            // (`may` keeps some from reading that `granted` would let in, and says no to all who write, as nobody but the server does)
            let places = Rights::of_roles(|on, act| if act == "find" { cx.may(on, act) } else { cx.granted(on, act) });
            Ok((places, cx.granted(&On::Ns(DB, BUCKETS), "collMod")))
        })?;
        let cat = srv.db.catalog()?;
        let mut of: Vec<Rights> = sess.users.iter().zip(&sess.ids).map(|((name, db), id)| rights_of(&cat, name, db, id)).collect();
        let given = of.clone();
        if let Some(one) = of.first_mut() {
            one.places.extend(places);
        }
        let mut facts = Facts::default().with("aws:securetransport", if sess.safe { "true" } else { "false" });
        facts.from = Some(sess.client);
        Ok(May { all: false, of, given, facts, manages })
    }
    fn any(&self, f: impl Fn(&Rights) -> bool) -> bool {
        self.all || self.of.iter().any(f)
    }
    /// Neither a role nor anything else says something of files.
    pub fn has_nothing(&self) -> bool {
        !self.any(|r| r.broken || !r.places.is_empty() || !r.policies.is_empty())
    }
    /// `key`: empty if it is not about a file.
    pub fn does(&self, act: Act, bucket: &str, key: &str) -> bool {
        self.any(|r| r.allows(act, bucket, key, &self.facts))
    }
    /// Refuses what this person may not do.
    pub fn need(&self, act: Act, bucket: &str, key: &str) -> Res<()> {
        if self.does(act, bucket, key) { Ok(()) } else { no(if key.is_empty() { bucket } else { key }, act) }
    }
    /// A list of what begins so.
    pub fn lists(&self, act: Act, bucket: &str, prefix: &str) -> bool {
        self.any(|r| r.allows(act, bucket, "", &self.facts.clone().list(prefix)))
    }
    pub fn need_list(&self, act: Act, bucket: &str, prefix: &str) -> Res<()> {
        if self.lists(act, bucket, prefix) { Ok(()) } else { no(if prefix.is_empty() { bucket } else { prefix }, act) }
    }
    /// Is there anything for this person in the files that begin so? Then the way to it is shown.
    pub fn reaches(&self, bucket: &str, begin: &str) -> bool {
        self.any(|r| r.reaches(bucket, begin, &self.facts))
    }
    /// Can this be done with some file whose name begins so? For what the page shows: each file is asked about when it comes to it.
    pub fn might(&self, act: Act, bucket: &str, begin: &str) -> bool {
        self.any(|r| r.might(act, bucket, begin))
    }
    /// Whoever works with the data can store and delete files, but what strangers may see is for those who manage the database, and for
    /// those whom it was given for this bucket.
    pub fn opens(&self, bucket: &str) -> bool {
        self.beyond(Act::PutBucketPolicy, bucket, "")
    }
    /// The same for all that takes more than the right to change files, as to pass by a lock.
    pub fn beyond(&self, act: Act, bucket: &str, key: &str) -> bool {
        self.does(act, bucket, key) && (self.manages || self.given.iter().any(|r| r.allows(act, bucket, key, &self.facts)))
    }
}
fn no<T>(what: &str, act: Act) -> Res<T> {
    let word = if act.name().is_empty() { String::new() } else { format!(": it needs {}", act.name()) };
    err(UNAUTHORIZED, format!("Your user may not do this with {what}{word}."))
}
