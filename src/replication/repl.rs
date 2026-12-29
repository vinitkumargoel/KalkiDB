//! Replica sets: who the members are, which state this one is in, and the commands about it.
use crate::base::cluster_part::part;
use crate::base::err::*;
use crate::base::lock::Mutex;
use crate::base::own::own;
use crate::commands::cmd::{Cx, Server};
use crate::replication::again::make_way;
use crate::replication::config::Config;
use crate::replication::kept::{Copying, Kept};
use crate::replication::role::Role;
use crate::replication::serve::Mark;
use crate::replication::state::State;
use crate::storage::log::Snap;
use crate::storage::store::Db;
use crate::types::bson::*;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::*;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Condvar, MutexGuard, OnceLock};

// What the table of commands names (commands/admin.rs).
pub use super::commands::{abort_catch_up, freeze, is_self, maintenance, note, resize_oplog, rollback_id, sync_from};
pub use super::handover::{stepdown, stepup};
pub use super::membership::{get_config, initiate, reconfig};
pub use super::status::status;

pub struct Repl {
    pub name: String,
    path: PathBuf,
    /// Tells this process from others, and from itself before a restart.
    pub process: [u8; 12],
    st: Mutex<State>,
    pub(super) news: Condvar,
    pub(super) beats: Condvar,
    pub(super) told: Condvar,
    /// Changes when the member to copy from may be another one.
    pub(super) moves: AtomicU64,
    /// There are other members.
    pub(super) several: AtomicBool,
    /// They could go on without this one, as far as is known.
    pub(super) spare: AtomicBool,
    /// The election timeout in milliseconds.
    pub(super) limit: AtomicU64,
    /// Since when what is kept is being written, by log::millis(). 0: it is not.
    pub(super) keeping: AtomicU64,
    /// Transactions are to be ended, now that this member is no longer primary.
    pub(super) purge: AtomicBool,
    /// It became primary, and may have to clear away what others left.
    pub(super) sweep: AtomicBool,
    /// Keeps readable what a majority has.
    pub(super) base: Mutex<Option<Snap>>,
    /// Where members that copy from this one will go on.
    pub(super) marks: Mutex<HashMap<i64, Mark>>,
    /// Counts the changes of what hello shows.
    pub counter: AtomicU64,
    /// Takes up what the primary before this one has promised to other shards. Only the start of a shard sets it, see `take_up_with`.
    pub(super) reopen: OnceLock<fn(&Server) -> Res<()>>,
}

/// A replica set and the state of this member of it.
pub struct Standing {
    /// The id of the set, and its name.
    pub id: Vec<u8>,
    pub name: String,
    pub role: Role,
}

impl Repl {
    /// Reads what this member knew when it stopped. The second part is what Db::open has to undo.
    pub fn load(dir: &str, name: &str) -> io::Result<(Repl, Option<u64>)> {
        own().in_a_set.store(true, Relaxed);
        crate::storage::log::readable(Path::new(dir))?; // before make_way()
        let path = Path::new(dir).join("replset");
        let kept = Kept::read(&path)?;
        kept.config.iter().try_for_each(|c| c.fits(part())).map_err(|e| io::Error::other(format!("replset: {}", e.msg)))?;
        if let Some(c) = kept.config.as_ref().filter(|c| c.name != name) {
            return Err(io::Error::other(format!("this data belongs to the replica set '{}', not '{name}'", c.name)));
        }
        if kept.copying != Copying::No {
            make_way(Path::new(dir), kept.copying)?;
        }
        let cut = kept.cut;
        // from the start: what is on this disk alone says nothing about a majority
        let several = kept.config.as_ref().is_some_and(|c| c.members.len() > 1);
        let r = Repl {
            name: name.into(),
            path,
            process: random_bytes(),
            st: Mutex::new(State::new(kept)),
            news: Condvar::new(),
            beats: Condvar::new(),
            told: Condvar::new(),
            moves: AtomicU64::new(0),
            several: AtomicBool::new(several),
            spare: AtomicBool::new(false),
            limit: AtomicU64::new(0),
            keeping: AtomicU64::new(0),
            purge: AtomicBool::new(false),
            sweep: AtomicBool::new(false),
            base: Mutex::default(),
            marks: Mutex::default(),
            counter: AtomicU64::new(0),
            reopen: OnceLock::new(),
        };
        Ok((r, cut))
    }
    /// For a shard: what it does as the new primary, before anybody can write.
    pub fn take_up_with(&self, reopen: fn(&Server) -> Res<()>) {
        _ = self.reopen.set(reopen);
    }
    /// Sets how much of the oplog the database keeps, if a command has.
    pub fn limit(&self, db: &Db) {
        self.lock().kept.limit(db);
    }
    /// The cut that load() asked for has been made.
    pub fn was_cut(&self) -> io::Result<()> {
        let mut st = self.st.lock().unwrap();
        st.kept.cut = None;
        st.kept.rollbacks += 1;
        st.kept.write(&self.path)
    }
    pub fn config(&self) -> Option<Config> {
        self.lock().kept.config.clone()
    }
    /// The address of this member in the configuration.
    pub fn own_host(&self) -> Option<String> {
        let st = self.lock();
        Some(st.kept.config.as_ref()?.members.get(st.me?)?.host.clone())
    }
    /// What this member is, for those who copy what it has to elsewhere. None: its set has not been started.
    pub fn standing(&self) -> Option<Standing> {
        let st = self.lock();
        let c = st.kept.config.as_ref()?;
        Some(Standing { id: c.id.map_or(vec![], |i| i.to_vec()), name: c.name.clone(), role: st.role })
    }
    pub(super) fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap()
    }
    /// Something hello shows has changed.
    pub(super) fn changed(&self, srv: &Server) {
        self.counter.fetch_add(1, AcqRel);
        self.news.notify_all();
        srv.turned();
    }
    /// Changes what is kept: on disk first, then in memory. When it cannot be written nothing changes.
    pub(super) fn update(&self, st: &mut State, change: impl FnOnce(&mut Kept)) -> Res<()> {
        if st.health.stuck.is_some() {
            return err(NOT_READY, "this member's disk does not answer"); // whoever asks for the state would wait as well
        }
        let mut next = st.kept.clone();
        change(&mut next);
        self.keep(&next)?;
        st.kept = next;
        Ok(())
    }
    pub(super) fn keep(&self, k: &Kept) -> Res<()> {
        self.keeping.store(crate::storage::log::millis(), Relaxed);
        let r = k.write(&self.path);
        self.keeping.store(0, Relaxed);
        r.map_err(|e| e.into())
    }
    /// Are there other members?
    pub fn several(&self) -> bool {
        self.several.load(Acquire)
    }
    /// Is what is in a directory half of a first copy from another member?
    pub fn half(dir: &Path) -> io::Result<bool> {
        Ok(Kept::read(&dir.join("replset"))?.copying != Copying::No)
    }
    /// Writes what data that leaves its set takes along: the size of its oplog, and the term, as later records must not have an
    /// earlier one. It knows no other members, so replSetInitiate can make it the first member of a new set.
    pub fn alone_from_here(from: &Path, to: &Path, term: u32) -> io::Result<()> {
        let k = Kept::read(&from.join("replset"))?;
        Kept { config: None, term: k.term.max(term as i64), vote: None, cut: None, copying: Copying::No, copied: None, led: false, ..k }.write(&to.join("replset"))
    }
    /// The optime behind which everything has to go when the data in a directory is opened.
    pub fn to_cut(dir: &Path) -> io::Result<Option<u64>> {
        Ok(Kept::read(&dir.join("replset"))?.cut)
    }
    /// The name of the replica set that the data in a directory belongs to.
    pub fn known(dir: &str) -> io::Result<Option<String>> {
        crate::storage::log::readable(Path::new(dir))?;
        Ok(Kept::read(&Path::new(dir).join("replset"))?.config.map(|c| c.name))
    }
    /// Where the primary is, when this member knows of one.
    pub fn primary_host(&self) -> Option<String> {
        let st = self.lock();
        Some(st.kept.config.as_ref()?.members.get(st.primary?)?.host.clone())
    }
    pub fn primary(&self) -> bool {
        self.lock().role == Role::Primary
    }
    pub fn term(&self) -> i64 {
        self.lock().kept.term
    }
}

enum Access {
    Any,
    Read,
    Write,
}
fn access(name: &str) -> Access {
    match name {
        "insert"
        | "update"
        | "delete"
        | "findAndModify"
        | "findandmodify"
        | "bulkWrite"
        | "create"
        | "drop"
        | "dropDatabase"
        | "createIndexes"
        | "dropIndexes"
        | "deleteIndexes"
        | "collMod"
        | "renameCollection"
        | "convertToCapped"
        | "cloneCollectionAsCapped"
        | "applyOps"
        | "commitTransaction"
        | "abortTransaction"
        | "setDefaultRWConcern"
        | "setFeatureCompatibilityVersion"
        | "createUser"
        | "updateUser"
        | "dropUser"
        | "dropAllUsersFromDatabase"
        | "grantRolesToUser"
        | "revokeRolesFromUser"
        | "createRole"
        | "updateRole"
        | "dropRole"
        | "dropAllRolesFromDatabase"
        | "grantPrivilegesToRole"
        | "revokePrivilegesFromRole"
        | "grantRolesToRole"
        | "revokeRolesFromRole" => Access::Write,
        "find"
        | "aggregate"
        | "count"
        | "distinct"
        | "mapReduce"
        | "listCollections"
        | "listIndexes"
        | "listDatabases"
        | "collStats"
        | "collstats"
        | "dbStats"
        | "dbstats"
        | "dataSize"
        | "explain"
        | "usersInfo"
        | "rolesInfo"
        | "validate"
        | "dbHash"
        | "dbhash"
        | "planCacheListFilters" => Access::Read,
        _ => Access::Any,
    }
}
/// May this command run on this member, in the state it is in?
pub fn readable(cx: &Cx) -> Res<()> {
    let Some(r) = &cx.srv.repl else { return Ok(()) };
    let a = access(cx.name);
    if matches!(a, Access::Any) || cx.db == "local" || cx.srv.db.log.can_write() {
        return Ok(());
    }
    if matches!(a, Access::Write) {
        return err(NOT_PRIMARY, "not primary");
    }
    let mode = opt_str(opt_doc(cx.body, "$readPreference"), "mode");
    let st = r.lock();
    if st.resting() && st.role != Role::Primary {
        return err(NOT_READY, "node is recovering");
    }
    match st.role {
        Role::Secondary | Role::Primary if mode.is_some_and(|m| m != "primary") => Ok(()),
        Role::Secondary | Role::Primary => err(NOT_PRIMARY_NO_SECONDARY_OK, "not primary and secondaryOk=false"),
        _ => err(NOT_READY, "node is not in primary or recovering state"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The bytes of the file are a stored format: a checksum, then the document.
    #[test]
    fn the_replset_file_is_the_document_behind_its_checksum() {
        let dir = std::env::temp_dir().join(format!("replset-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("replset");
        let kept = Kept { term: 3, vote: Some(1), rollbacks: 2, cut: Some(7), size: Some(990), ..Default::default() };
        kept.write(&path).unwrap();
        let d = doc(|o| {
            for (k, v) in [("term", 3), ("vote", 1), ("rollbacks", 2), ("cut", 7), ("size", 990)] {
                o.i64(k, v);
            }
        });
        let by_hand = [&hash_bytes(7, &d).to_le_bytes()[..], &d].concat();
        assert_eq!(std::fs::read(&path).unwrap(), by_hand);
        let back = Kept::read(&path).unwrap();
        assert_eq!((back.term, back.vote, back.rollbacks, back.cut, back.size), (3, Some(1), 2, Some(7), Some(990)));
        std::fs::write(&path, &by_hand[..by_hand.len() - 1]).unwrap();
        assert!(Kept::read(&path).is_err_and(|e| e.to_string() == "replset: the file is damaged"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
