//! What someone may do with files. Everything that asks this asks `Rights::allows`: the S3 door for each request, the dashboard for a user,
//! and whatever other door there is. It has the same answer for a key and for a user.
//!
//! Rights come from three places, and add up: what is said in short (`access`: a bucket or a folder in it, and whether to read, upload,
//! delete or manage), policies in the words of S3 (policy.rs), and both of these for each group that one is in (people.rs keeps them). A
//! policy that denies something wins over all that allow it. What nobody allows is not allowed.
use super::no::{No, denied};
use super::policy::{Policy, Verdict};
use super::{Call, Payload};
use crate::base::err::*;
use crate::commands::rights::{self, On, action};
use crate::doors::files::{BUCKETS, DB, OBJECTS};
use crate::doors::web_server::Peer;
use crate::storage::people::User;
use crate::storage::store::Catalog;
use crate::types::bson::*;
use std::net::IpAddr;
use std::sync::Arc;

/// What an action is done with.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// All buckets.
    All,
    Bucket,
    File,
}
/// Bits of what can be said in short. Nothing: whoever may do anything in a bucket may do this.
type Can = u8;
const ANY: Can = 0;
const READ: Can = 1;
const UPLOAD: Can = 2;
const DELETE: Can = 4;
const MANAGE: Can = 8;
const WRITE: Can = READ | UPLOAD | DELETE;
/// How a bucket is set, for whom it is open, what goes when, and whose pages may use it: that is for whoever sets it, and for people who read
/// the database where all of this is.
const LOOK: Can = 16;
const EVERYTHING: Can = WRITE | MANAGE | LOOK;

macro_rules! acts {
    ($($name:ident $word:literal $kind:ident $can:ident,)*) => {
        /// The actions of S3, by the names that policies have for them. What has no name is only allowed with all others.
        #[derive(Clone, Copy, PartialEq, Debug)]
        pub enum Act { $($name,)* }
        impl Act {
            pub const ALL: &[Act] = &[$(Act::$name,)*];
            pub fn name(self) -> &'static str {
                match self { $(Act::$name => $word,)* }
            }
            pub fn kind(self) -> Kind {
                match self { $(Act::$name => Kind::$kind,)* }
            }
            /// What one has to be allowed, in short, to do this.
            fn can(self) -> Can {
                match self { $(Act::$name => $can,)* }
            }
        }
    };
}
acts! {
    ListAllMyBuckets "s3:ListAllMyBuckets" All ANY,

    GetObject "s3:GetObject" File READ,
    GetObjectVersion "s3:GetObjectVersion" File READ,
    GetObjectAttributes "s3:GetObjectAttributes" File READ,
    GetObjectAcl "s3:GetObjectAcl" File READ,
    GetObjectTagging "s3:GetObjectTagging" File READ,
    GetObjectVersionTagging "s3:GetObjectVersionTagging" File READ,
    GetObjectRetention "s3:GetObjectRetention" File READ,
    GetObjectLegalHold "s3:GetObjectLegalHold" File READ,
    ListMultipartUploadParts "s3:ListMultipartUploadParts" File READ,
    PutObject "s3:PutObject" File UPLOAD,
    PutObjectAcl "s3:PutObjectAcl" File UPLOAD,
    PutObjectTagging "s3:PutObjectTagging" File UPLOAD,
    PutObjectVersionTagging "s3:PutObjectVersionTagging" File UPLOAD,
    DeleteObjectTagging "s3:DeleteObjectTagging" File UPLOAD,
    DeleteObjectVersionTagging "s3:DeleteObjectVersionTagging" File UPLOAD,
    PutObjectRetention "s3:PutObjectRetention" File UPLOAD,
    AbortMultipartUpload "s3:AbortMultipartUpload" File UPLOAD,
    DeleteObject "s3:DeleteObject" File DELETE,
    // (whoever says that a change is itself a copy: it is not copied on)
    ReplicateObject "s3:ReplicateObject" File DELETE,
    // (what these take away is gone for good, so whoever only stores files can't do that)
    DeleteObjectVersion "s3:DeleteObjectVersion" File MANAGE,
    PutObjectLegalHold "s3:PutObjectLegalHold" File MANAGE,
    BypassGovernanceRetention "s3:BypassGovernanceRetention" File MANAGE,

    ListBucket "s3:ListBucket" Bucket READ,
    ListBucketVersions "s3:ListBucketVersions" Bucket READ,
    ListBucketMultipartUploads "s3:ListBucketMultipartUploads" Bucket READ,
    GetBucketLocation "s3:GetBucketLocation" Bucket ANY,
    GetBucketVersioning "s3:GetBucketVersioning" Bucket READ,
    GetBucketAcl "s3:GetBucketAcl" Bucket READ,
    GetBucketNotification "s3:GetBucketNotification" Bucket READ,
    GetEncryptionConfiguration "s3:GetEncryptionConfiguration" Bucket READ,
    GetReplicationConfiguration "s3:GetReplicationConfiguration" Bucket READ,
    GetBucketObjectLockConfiguration "s3:GetBucketObjectLockConfiguration" Bucket READ,
    GetBucketLogging "s3:GetBucketLogging" Bucket READ,
    GetAccelerateConfiguration "s3:GetAccelerateConfiguration" Bucket READ,
    GetBucketRequestPayment "s3:GetBucketRequestPayment" Bucket READ,
    GetBucketOwnershipControls "s3:GetBucketOwnershipControls" Bucket READ,
    GetBucketPolicy "s3:GetBucketPolicy" Bucket LOOK,
    GetBucketPolicyStatus "s3:GetBucketPolicyStatus" Bucket LOOK,
    GetBucketPublicAccessBlock "s3:GetBucketPublicAccessBlock" Bucket LOOK,
    GetBucketWebsite "s3:GetBucketWebsite" Bucket LOOK,
    GetBucketCORS "s3:GetBucketCORS" Bucket LOOK,
    GetLifecycleConfiguration "s3:GetLifecycleConfiguration" Bucket LOOK,
    GetBucketTagging "s3:GetBucketTagging" Bucket LOOK,
    CreateBucket "s3:CreateBucket" Bucket MANAGE,
    DeleteBucket "s3:DeleteBucket" Bucket MANAGE,
    PutBucketVersioning "s3:PutBucketVersioning" Bucket MANAGE,
    PutBucketAcl "s3:PutBucketAcl" Bucket MANAGE,
    PutBucketNotification "s3:PutBucketNotification" Bucket MANAGE,
    PutEncryptionConfiguration "s3:PutEncryptionConfiguration" Bucket MANAGE,
    PutReplicationConfiguration "s3:PutReplicationConfiguration" Bucket MANAGE,
    PutBucketObjectLockConfiguration "s3:PutBucketObjectLockConfiguration" Bucket MANAGE,
    PutBucketOwnershipControls "s3:PutBucketOwnershipControls" Bucket MANAGE,
    PutBucketPolicy "s3:PutBucketPolicy" Bucket MANAGE,
    DeleteBucketPolicy "s3:DeleteBucketPolicy" Bucket MANAGE,
    PutBucketPublicAccessBlock "s3:PutBucketPublicAccessBlock" Bucket MANAGE,
    PutBucketWebsite "s3:PutBucketWebsite" Bucket MANAGE,
    DeleteBucketWebsite "s3:DeleteBucketWebsite" Bucket MANAGE,
    PutBucketCORS "s3:PutBucketCORS" Bucket MANAGE,
    PutLifecycleConfiguration "s3:PutLifecycleConfiguration" Bucket MANAGE,
    PutBucketTagging "s3:PutBucketTagging" Bucket MANAGE,

    // is the bucket there? S3 has no action for that: who may list it, or ask where it is, may ask this
    HeadBucket "" Bucket ANY,
    // settings that are only refused, with a word on why
    OtherOfFile "" File READ,
    OtherToFile "" File UPLOAD,
    OtherOfBucket "" Bucket READ,
    OtherToBucket "" Bucket MANAGE,
}
impl Act {
    pub fn bit(self) -> u128 {
        1 << self as u32
    }
    pub fn changes(self) -> bool {
        self.can() & (UPLOAD | DELETE | MANAGE) != 0
    }
    /// The one for a version of a file by its id.
    pub fn of_version(self) -> Act {
        match self {
            Act::GetObject => Act::GetObjectVersion,
            Act::GetObjectTagging => Act::GetObjectVersionTagging,
            Act::PutObjectTagging => Act::PutObjectVersionTagging,
            Act::DeleteObjectTagging => Act::DeleteObjectVersionTagging,
            Act::DeleteObject => Act::DeleteObjectVersion,
            a => a,
        }
    }
    /// For a setting: a word in the query (asked.rs).
    pub fn of_setting(word: &str, of_file: bool, reads: bool, deletes: bool) -> Act {
        // reading, setting and taking away
        let [get, put, delete] = if of_file {
            match word {
                "acl" => [Act::GetObjectAcl, Act::PutObjectAcl, Act::PutObjectAcl],
                "tagging" => [Act::GetObjectTagging, Act::PutObjectTagging, Act::DeleteObjectTagging],
                "retention" => [Act::GetObjectRetention, Act::PutObjectRetention, Act::PutObjectRetention],
                "legal-hold" => [Act::GetObjectLegalHold, Act::PutObjectLegalHold, Act::PutObjectLegalHold],
                "attributes" => [Act::GetObjectAttributes, Act::OtherToFile, Act::OtherToFile],
                _ => [Act::OtherOfFile, Act::OtherToFile, Act::OtherToFile],
            }
        } else {
            let both = |get, put| [get, put, put];
            match word {
                "versions" => both(Act::ListBucketVersions, Act::OtherToBucket),
                "versioning" => both(Act::GetBucketVersioning, Act::PutBucketVersioning),
                "location" => both(Act::GetBucketLocation, Act::OtherToBucket),
                "acl" => both(Act::GetBucketAcl, Act::PutBucketAcl),
                "notification" => both(Act::GetBucketNotification, Act::PutBucketNotification),
                "encryption" => both(Act::GetEncryptionConfiguration, Act::PutEncryptionConfiguration),
                "replication" => both(Act::GetReplicationConfiguration, Act::PutReplicationConfiguration),
                "object-lock" => both(Act::GetBucketObjectLockConfiguration, Act::PutBucketObjectLockConfiguration),
                "logging" => both(Act::GetBucketLogging, Act::OtherToBucket),
                "accelerate" => both(Act::GetAccelerateConfiguration, Act::OtherToBucket),
                "requestPayment" => both(Act::GetBucketRequestPayment, Act::OtherToBucket),
                "ownershipControls" => both(Act::GetBucketOwnershipControls, Act::PutBucketOwnershipControls),
                "policy" => [Act::GetBucketPolicy, Act::PutBucketPolicy, Act::DeleteBucketPolicy],
                "policyStatus" => both(Act::GetBucketPolicyStatus, Act::OtherToBucket),
                "publicAccessBlock" => both(Act::GetBucketPublicAccessBlock, Act::PutBucketPublicAccessBlock),
                "website" => [Act::GetBucketWebsite, Act::PutBucketWebsite, Act::DeleteBucketWebsite],
                "cors" => both(Act::GetBucketCORS, Act::PutBucketCORS),
                "lifecycle" => both(Act::GetLifecycleConfiguration, Act::PutLifecycleConfiguration),
                "tagging" => both(Act::GetBucketTagging, Act::PutBucketTagging),
                _ => both(Act::OtherOfBucket, Act::OtherToBucket),
            }
        };
        match () {
            _ if reads => get,
            _ if deletes => delete,
            _ => put,
        }
    }
}

// ---- what conditions look at ----

/// What is known of a request beside what it does. Conditions of policies look at it.
#[derive(Clone, Default, Debug)]
pub struct Facts {
    /// Who sends it.
    pub from: Option<IpAddr>,
    /// Names, in small letters, and values.
    all: Vec<(String, String)>,
    /// Nobody has sent it yet, so what is not here is not known: conditions that allow count as fulfilled, and those that deny don't.
    pub unknown: bool,
}
impl Facts {
    pub fn from(peer: &Peer) -> Facts {
        Facts { from: Some(peer.client), ..Facts::default() }
    }
    /// For a request that somebody may send later, as with a link.
    pub fn unknown() -> Facts {
        Facts { unknown: true, ..Facts::default() }
    }
    /// `name`: as policies have it, in small letters.
    pub fn with(mut self, name: &str, value: impl Into<String>) -> Facts {
        self.all.retain(|f| f.0 != name);
        self.all.push((name.into(), value.into()));
        self
    }
    pub fn get(&self, name: &str) -> Option<String> {
        match name {
            "aws:sourceip" => self.from.map(|ip| ip.to_canonical().to_string()),
            _ => self.all.iter().find(|f| f.0 == name).map(|f| f.1.clone()),
        }
    }
    /// For a list of what begins so. Without a word it is of all, which is no other list than that of the empty beginning.
    pub fn list(self, prefix: &str) -> Facts {
        self.with("s3:prefix", prefix)
    }
    /// `proxied`: it comes from a web server whose word is believed.
    pub fn of(c: &Call, proxied: bool) -> Facts {
        let mut f = Facts::from(&c.peer).list(c.q.get("prefix").unwrap_or(""));
        let safe = c.v.encrypted() || proxied && c.r.header("x-forwarded-proto").is_some_and(|p| p.eq_ignore_ascii_case("https"));
        f = f.with("aws:securetransport", if safe { "true" } else { "false" });
        let how = match c.signed.payload {
            Payload::Form(_) => "POST",
            _ if c.r.header("authorization").is_some() => "REST-HEADER",
            _ => "REST-QUERY-STRING",
        };
        if !c.signed.key.id.is_empty() {
            f = f.with("s3:authtype", how);
        }
        for (name, word) in [("s3:delimiter", "delimiter"), ("s3:max-keys", "max-keys"), ("s3:versionid", "versionId")] {
            if let Some(v) = c.q.get(word) {
                f = f.with(name, v);
            }
        }
        for (name, header) in [
            ("aws:referer", "referer"),
            ("aws:useragent", "user-agent"),
            ("s3:x-amz-acl", "x-amz-acl"),
            ("s3:x-amz-storage-class", "x-amz-storage-class"),
            ("s3:x-amz-metadata-directive", "x-amz-metadata-directive"),
            ("s3:x-amz-server-side-encryption", "x-amz-server-side-encryption"),
        ] {
            if let Some(v) = c.r.header(header) {
                f = f.with(name, v);
            }
        }
        f
    }
}

// ---- said in short ----

/// A bucket, or a folder in it, and what is allowed there.
#[derive(Clone, PartialEq, Debug)]
pub struct Place {
    /// None: all buckets, also later ones.
    bucket: Option<String>,
    /// Only files whose names begin so. Empty: all of the bucket.
    folder: String,
    can: Can,
}
const LEVELS: [(&str, Can); 3] = [("read", READ), ("write", WRITE), ("manage", EVERYTHING)];
const PARTS: [(&str, Can); 3] = [("read", READ), ("upload", UPLOAD), ("delete", DELETE)];
impl Place {
    fn allows(&self, act: Act, bucket: &str, key: &str, facts: &Facts) -> bool {
        if self.bucket.as_deref().is_some_and(|b| b != bucket) || act.can() & !self.can != 0 {
            return false;
        }
        self.folder.is_empty()
            || match act {
                Act::ListBucket | Act::ListBucketVersions | Act::ListBucketMultipartUploads => facts.get("s3:prefix").map_or(facts.unknown, |p| p.starts_with(&self.folder)),
                Act::GetBucketLocation | Act::GetBucketVersioning | Act::HeadBucket => true,
                a => a.kind() == Kind::File && key.starts_with(&self.folder),
            }
    }
    /// Is anything allowed for files whose names begin so?
    fn reaches(&self, bucket: &str, begin: &str) -> bool {
        self.bucket.as_deref().is_none_or(|b| b == bucket) && (self.folder.starts_with(begin) || begin.starts_with(&self.folder))
    }
    fn to_doc(&self) -> Vec<u8> {
        doc(|o| {
            match &self.bucket {
                Some(b) => o.str("bucket", b),
                None => o.raw(NULL, b"bucket", &[]),
            }
            if !self.folder.is_empty() {
                o.str("folder", &self.folder);
            }
            match LEVELS.iter().find(|l| l.1 == self.can) {
                Some(l) => o.str("level", l.0),
                None => o.raw(ARRAY, b"can", &V::array(PARTS.iter().filter(|p| self.can & p.1 != 0).map(|p| V::str(p.0))).b),
            }
        })
    }
    fn read(d: &[u8]) -> Res<Place> {
        // whoever leaves out or mistypes "bucket" or "folder" would open more than was meant
        let fits = iter(d).all(|x| matches!((x.key, x.t), (b"bucket", STR | NULL) | (b"folder" | b"level", STR) | (b"can", ARRAY)));
        let one = get(d, b"level").is_some() != get(d, b"can").is_some();
        let Some(b) = get(d, b"bucket").filter(|_| fits && one) else {
            return bad("\"access\" has a list of {bucket, folder, level} or {bucket, folder, can}. The bucket is a name, or null for all buckets, and the folder can be left out.");
        };
        if let Some(b) = b.as_str().filter(|b| b.is_empty() || b.len() > 63 || !b.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'-'))) {
            return bad(format!("\"{b}\" is no name of a bucket."));
        }
        let can = match opt_str(d, "level") {
            Some(word) => match LEVELS.iter().find(|l| l.0 == word) {
                Some(l) => l.1,
                None => return bad(format!("\"{word}\" is nothing that a key may do: it is read, write or manage.")),
            },
            None => {
                let mut can = 0;
                for e in get(d, b"can").iter().flat_map(|c| c.items()) {
                    let Some(p) = PARTS.iter().find(|p| Some(p.0) == e.as_str()) else { return bad("\"can\" is a list of \"read\", \"upload\" and \"delete\".") };
                    can |= p.1;
                }
                can
            }
        };
        if can == 0 {
            return bad("\"can\" is a list of \"read\", \"upload\" and \"delete\", with at least one of them.");
        }
        let folder = get(d, b"folder").and_then(|f| f.as_str().map(String::from));
        if let Some(f) = &folder {
            // (without the slash, "in" would open "invoices" too)
            if !f.ends_with('/') || f.len() > 1024 || f.contains('\0') {
                return bad("A folder ends with a slash, as \"uploads/\", and has at most 1024 bytes.");
            }
            if b.as_str().is_none() {
                return bad("A folder needs the name of its bucket.");
            }
            if can & MANAGE != 0 {
                return bad("Only a whole bucket can be managed. In a folder one can read, upload and delete.");
            }
        }
        Ok(Place { bucket: b.as_str().map(str::to_string), folder: folder.unwrap_or_default(), can })
    }
}
/// The field `access` of a key, a user or a group.
pub fn places(d: &[u8]) -> Res<Vec<Place>> {
    get(d, b"access").filter(|a| a.t == ARRAY).iter().flat_map(|a| a.items()).map(|e| Place::read(e.v)).collect()
}
pub fn put_places(o: &mut Vec<u8>, all: &[Place]) {
    o.raw(ARRAY, b"access", &V::array(all.iter().map(|p| V::own(DOC, p.to_doc()))).b);
}

// ---- the answer ----

/// Something that is to be done, for asking again later whether it is still allowed.
#[derive(Clone, Debug)]
pub struct Need {
    pub act: Act,
    pub bucket: String,
    /// None: some file of the bucket. Which one is only known later.
    pub key: Option<String>,
}
pub fn need(act: Act, bucket: &str, key: &str) -> Need {
    Need { act, bucket: bucket.into(), key: Some(key.into()) }
}
/// All that someone may do.
#[derive(Clone, Default, Debug)]
pub struct Rights {
    /// For ${aws:username}: the id of a key, or the name of a user.
    pub name: String,
    /// The same as a Principal in the policy of a bucket has it: a user of another database than admin has that before the name.
    pub principal: String,
    pub places: Vec<Place>,
    pub policies: Vec<Arc<Policy>>,
    /// All of these have to allow it as well. They give nothing.
    pub within: Vec<Arc<Policy>>,
    /// What the policies of buckets say for this one. Each counts in its own bucket only.
    pub buckets: Vec<(String, Arc<Policy>)>,
    /// A policy or a group that should count can't be read. It may be one that denies something, so nothing is allowed.
    pub broken: bool,
}
impl Rights {
    /// Is this allowed? `key`: empty if it is not about a file.
    pub fn allows(&self, act: Act, bucket: &str, key: &str, facts: &Facts) -> bool {
        if act == Act::HeadBucket {
            return self.allows(Act::GetBucketLocation, bucket, "", facts) || self.allows(Act::ListBucket, bucket, "", facts);
        }
        let says = |p: &Arc<Policy>| p.verdict(act, bucket, key, &self.name, facts);
        let mut said: Vec<Verdict> = self.policies.iter().map(says).collect();
        // (whoever may set the policy of a bucket can always take it away again: it could shut out everyone for good)
        let sets = matches!(act, Act::GetBucketPolicy | Act::PutBucketPolicy | Act::DeleteBucketPolicy);
        said.extend(self.of_bucket(bucket).map(says).filter(|v| !(sets && *v == Verdict::Denied)));
        // (whoever asks for all buckets gets those that he may see, so nobody has to allow that)
        let granted = act.kind() == Kind::All || said.contains(&Verdict::Allowed) || self.places.iter().any(|p| p.allows(act, bucket, key, facts));
        let within = self.within.iter().map(says).all(|v| v == Verdict::Allowed || act.kind() == Kind::All && v == Verdict::Nothing);
        granted && within && !self.broken && !said.contains(&Verdict::Denied)
    }
    /// Is anything allowed for files in this bucket whose names begin so? For whoever goes down from the top: he sees the folders on the way
    /// to his own, and buckets with something for him. It opens nothing, so each step still has to be asked for.
    pub fn reaches(&self, bucket: &str, begin: &str, facts: &Facts) -> bool {
        let list = facts.clone().list(begin);
        let denied = || self.policies.iter().chain(&self.within).chain(self.of_bucket(bucket)).any(|p| p.verdict(Act::ListBucket, bucket, "", &self.name, &list) == Verdict::Denied);
        let may = |p: &Arc<Policy>| {
            let any = |a: &Act| a.kind() == Kind::File && p.may_allow(*a, bucket, begin, &self.name);
            Act::ALL.iter().any(any) || p.verdict(Act::ListBucket, bucket, "", &self.name, &list) == Verdict::Allowed
        };
        !self.broken && (self.places.iter().any(|p| p.reaches(bucket, begin)) || self.policies.iter().chain(self.of_bucket(bucket)).any(may)) && self.within.iter().all(may) && !denied()
    }
    /// Could this be allowed for some file of the bucket whose name begins so?
    pub fn might(&self, act: Act, bucket: &str, begin: &str) -> bool {
        let place = |p: &Place| p.reaches(bucket, begin) && act.can() & !p.can == 0;
        let policy = |p: &Arc<Policy>| p.may_allow(act, bucket, begin, &self.name);
        !self.broken && (self.places.iter().any(place) || self.policies.iter().chain(self.of_bucket(bucket)).any(policy)) && self.within.iter().all(policy)
    }
    /// What the policy of this bucket says for this one.
    fn of_bucket<'a>(&'a self, bucket: &'a str) -> impl Iterator<Item = &'a Arc<Policy>> {
        self.buckets.iter().filter(move |b| b.0 == bucket).map(|b| &b.1)
    }
    /// Does the policy of the bucket refuse this to everyone, also to those without a key?
    pub fn is_refused(&self, act: Act, bucket: &str, key: &str, facts: &Facts) -> bool {
        self.broken || self.of_bucket(bucket).any(|p| p.verdict(act, bucket, key, &self.name, facts) == Verdict::Denied)
    }
    pub fn has(&self, n: &Need, facts: &Facts) -> bool {
        match &n.key {
            Some(k) => self.allows(n.act, &n.bucket, k, facts),
            None => self.might(n.act, &n.bucket, ""),
        }
    }
    /// Can anything be changed with these?
    pub fn changes(&self) -> bool {
        self.places.iter().any(|p| p.can & !(READ | LOOK) != 0) || self.policies.iter().any(|p| p.changes())
    }
    /// What the roles of a database user allow: whoever may read the database of the files sees all of them, and whoever may write there
    /// changes them. (dashboard/stored.rs has asked for these rights since there are files.)
    pub fn of_roles(may: impl Fn(&On, &str) -> bool) -> Vec<Place> {
        let all = |act: &str| [OBJECTS, BUCKETS].iter().all(|c| may(&On::Ns(DB, c), act));
        let can = match () {
            _ if !all("find") => return vec![],
            _ if ["insert", "update", "remove"].iter().all(|a| all(a)) => EVERYTHING,
            _ => READ | LOOK,
        };
        vec![Place { bucket: None, folder: String::new(), can }]
    }
    /// The rights of a database user as they are now: those of the roles, and what was given to the user and the user's groups.
    pub fn of_user(cat: &Catalog, u: &User) -> Rights {
        let have = rights::privileges(cat, &u.roles);
        let mut all = super::people::of_user(cat, u);
        all.places.extend(Rights::of_roles(|on, act| action(act).is_some_and(|a| rights::allows(&have, on, a))));
        all
    }
}
/// `act`: what is missing. The request asked for it, by itself or with one of its headers, so this tells nobody anything new.
pub fn refusal(act: Act) -> No {
    let word = if act.name().is_empty() { String::new() } else { format!(": it needs {}", act.name()) };
    denied(format!("This key may not do that in this bucket{word}."))
}
impl Call<'_> {
    /// Refuses what the key may not do.
    pub fn allow(&self, act: Act, bucket: &str, key: &str) -> Result<(), No> {
        if self.signed.key.rights.allows(act, bucket, key, &self.facts) {
            return Ok(());
        }
        Err(refusal(act))
    }
    /// From now on each step that changes something asks first whether all of this is still allowed.
    pub fn only_while(&mut self, needs: Vec<Need>) {
        let still = self.signed.key.still(self.v.server(), &self.peer, needs, self.facts.clone());
        self.files.only_while(still);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn place(bucket: Option<&str>, folder: &str, can: Can) -> Place {
        Place { bucket: bucket.map(String::from), folder: folder.into(), can }
    }
    fn of(places: Vec<Place>, policies: &[&str]) -> Rights {
        let read = |p: &&str| Arc::new(Policy::read(&format!("{{\"Statement\":[{p}]}}")).unwrap());
        Rights { name: "me".into(), places, policies: policies.iter().map(read).collect(), ..Rights::default() }
    }
    const ALL: &str = r#"{"Effect":"Allow","Action":"*","Resource":"*"}"#;
    #[test]
    fn levels_are_as_they_were() {
        let f = Facts::default().list("");
        let may = |r: &Rights, b: &str| [Act::GetObject, Act::ListBucket, Act::PutObject, Act::DeleteObject, Act::DeleteObjectVersion, Act::PutBucketPolicy, Act::GetBucketPolicy].map(|a| r.allows(a, b, "x", &f));
        let r = of(vec![place(Some("a"), "", READ), place(Some("b"), "", WRITE)], &[]);
        assert_eq!(may(&r, "a"), [true, true, false, false, false, false, false]);
        assert_eq!(may(&r, "b"), [true, true, true, true, false, false, false]);
        assert_eq!((may(&r, "c"), r.allows(Act::HeadBucket, "a", "", &f), r.allows(Act::HeadBucket, "c", "", &f)), ([false; 7], true, false));
        assert_eq!(may(&of(vec![place(None, "", EVERYTHING)], &[]), "x"), [true; 7]);
        assert_eq!(may(&Rights::default(), "a"), [false; 7]);
    }
    #[test]
    fn a_folder_is_all_there_is() {
        let r = of(vec![place(Some("a"), "in/", READ | UPLOAD)], &[]);
        let f = |p: &str| Facts::default().list(p);
        assert!(r.allows(Act::GetObject, "a", "in/x", &f("")) && r.allows(Act::PutObject, "a", "in/x", &f("")) && !r.allows(Act::DeleteObject, "a", "in/x", &f("")));
        assert!(!r.allows(Act::GetObject, "a", "inn", &f("")) && !r.allows(Act::GetObject, "a", "x", &f("in/")));
        assert!(
            r.allows(Act::ListBucket, "a", "", &f("in/"))
                && r.allows(Act::ListBucketVersions, "a", "", &f("in/b"))
                && !r.allows(Act::ListBucket, "a", "", &f(""))
                && !r.allows(Act::ListBucket, "a", "", &Facts::default())
        );
        assert!(r.allows(Act::HeadBucket, "a", "", &f("")) && !r.allows(Act::GetBucketAcl, "a", "", &f("")) && !r.allows(Act::GetBucketPolicy, "a", "", &f("in/")));
        assert!(r.reaches("a", "", &f("")) && r.reaches("a", "in/", &f("")) && r.reaches("a", "in/deep/", &f("")) && !r.reaches("a", "out/", &f("")) && !r.reaches("b", "", &f("")));
        assert!(r.might(Act::PutObject, "a", "") && !r.might(Act::DeleteObject, "a", ""));
    }
    #[test]
    fn a_refusal_wins() {
        let f = Facts::default().list("");
        let no = r#"{"Effect":"Deny","Action":"s3:GetObject","Resource":"arn:aws:s3:::a/secret/*"}"#;
        let r = of(vec![place(None, "", EVERYTHING)], &[ALL, no]);
        assert!(r.allows(Act::GetObject, "a", "x", &f) && !r.allows(Act::GetObject, "a", "secret/x", &f) && r.allows(Act::ListAllMyBuckets, "", "", &f));
        assert!(!of(vec![], &[no]).allows(Act::GetObject, "a", "x", &f));
        assert!(!Rights { broken: true, ..r.clone() }.allows(Act::GetObject, "a", "x", &f) && !Rights { broken: true, ..r.clone() }.reaches("a", "", &f));
        // what has to allow it as well gives nothing
        let only = Arc::new(Policy::read(r#"{"Statement":{"Effect":"Allow","Action":"s3:GetObject","Resource":"arn:aws:s3:::a/*"}}"#).unwrap());
        let less = Rights { within: vec![only.clone()], ..r };
        assert!(less.allows(Act::GetObject, "a", "x", &f) && !less.allows(Act::PutObject, "a", "x", &f) && !less.allows(Act::GetObject, "a", "secret/x", &f) && !less.allows(Act::GetObject, "b", "x", &f));
        assert!(less.reaches("a", "", &f) && !less.reaches("b", "", &f) && less.might(Act::GetObject, "a", "") && !less.might(Act::DeleteObject, "a", ""));
        assert!(!Rights { within: vec![only], ..Rights::default() }.allows(Act::GetObject, "a", "x", &f));
    }
    #[test]
    fn the_policy_of_a_bucket() {
        let f = Facts::default().list("");
        let p =
            |effect: &str, act: &str| Arc::new(Policy::of_bucket(&format!(r#"{{"Statement":{{"Effect":"{effect}","Principal":"*","Action":"{act}","Resource":["arn:aws:s3:::a","arn:aws:s3:::a/*"]}}}}"#), "a").unwrap());
        let given = Rights { buckets: vec![("a".into(), p("Allow", "s3:GetObject"))], ..Rights::default() };
        assert!(given.allows(Act::GetObject, "a", "x", &f) && !given.allows(Act::GetObject, "b", "x", &f) && !given.allows(Act::PutObject, "a", "x", &f) && given.reaches("a", "", &f) && !given.reaches("b", "", &f));
        let taken = Rights { buckets: vec![("a".into(), p("Deny", "s3:*"))], ..of(vec![place(None, "", EVERYTHING)], &[]) };
        assert!(!taken.allows(Act::GetObject, "a", "x", &f) && taken.allows(Act::GetObject, "b", "x", &f) && !taken.reaches("a", "", &f) && taken.allows(Act::DeleteBucketPolicy, "a", "", &f));
        assert!(taken.is_refused(Act::GetObject, "a", "x", &f) && !given.is_refused(Act::GetObject, "a", "x", &f));
    }
    #[test]
    fn mistakes_open_nothing() {
        let read = |json: &str| Place::read(&crate::types::json_text::read(json.as_bytes(), DOC).unwrap().b);
        for wrong in [
            r#"{"Bucket":"a","level":"read"}"#,
            r#"{"bucket":"","level":"read"}"#,
            r#"{"bucket":"a","level":"all"}"#,
            r#"{"bucket":"a"}"#,
            r#"{"bucket":"a","level":"read","can":["read"]}"#,
            r#"{"bucket":"a","can":[]}"#,
            r#"{"bucket":"a","can":["read","manage"]}"#,
            r#"{"bucket":"a","folder":"in","level":"read"}"#,
            r#"{"bucket":"a","folder":"","level":"read"}"#,
            r#"{"bucket":"a","folder":"in/","level":"manage"}"#,
            r#"{"bucket":null,"folder":"in/","level":"read"}"#,
            r#"{"bucket":"a","Folder":"in/","level":"read"}"#,
        ] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
        for (good, p) in [
            (r#"{"bucket":null,"level":"read"}"#, place(None, "", READ)),
            (r#"{"bucket":"a","level":"write"}"#, place(Some("a"), "", WRITE)),
            (r#"{"bucket":"a","folder":"in/","can":["upload"]}"#, place(Some("a"), "in/", UPLOAD)),
            (r#"{"bucket":"a","can":["read","upload","delete"]}"#, place(Some("a"), "", WRITE)),
        ] {
            assert_eq!(read(good).unwrap(), p);
            assert_eq!(Place::read(&p.to_doc()).unwrap(), p);
        }
    }
    #[test]
    fn every_action_has_a_bit() {
        assert!(Act::ALL.len() <= 128 && Act::ALL.iter().fold(0, |b, a| b | a.bit()).count_ones() as usize == Act::ALL.len());
        assert!(Act::PutObject.changes() && Act::DeleteBucket.changes() && !Act::GetBucketPolicy.changes() && !Act::ListBucket.changes());
    }
}
