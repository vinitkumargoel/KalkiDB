//! What there is to know of a command before it runs, in one row for each: what runs it, who may send it, its options, and what
//! dispatch, sessions, replica sets and routers have to know of it. The rows stand in the lists `COMMANDS`, beside what runs them.
//! A command is looked up once, when it comes in, and everybody asks its row from then on.
use crate::base::cluster_part::{self, Part};
use crate::base::err::Res;
use crate::base::hash::xxh64;
use crate::commands::cmd::Cx;
use crate::commands::{admin, apply, cmd, failpoint, params, server, state, upkeep, users};
use std::collections::HashMap;
use std::sync::OnceLock;

pub type Handler = fn(&mut Cx, &mut Vec<u8>) -> Res<()>;

/// The right that a command takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Need {
    None,
    Signed,
    /// As Signed, but not even whoever is about to make the first user may: sessions belong to somebody.
    User,
    Ns(&'static str),
    Db(&'static str),
    Cluster(&'static str),
    /// On what the first field names in full: a collection, or a database as a whole.
    Of(&'static str),
}
/// What a member of a replica set does with it while it is not the primary.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OnSecondary {
    Runs,
    /// Runs it if the client says that a secondary will do.
    IfAsked,
    Refuses,
}
/// What a router does with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AtRouter {
    Refuses,
    /// Runs it by itself, as any server.
    Runs,
    /// Has the shards do it, each command in its own way (sharding/router.rs).
    AsksShards,
    /// Hands it to the config servers, which check the rights too.
    AsksConfig,
}
/// The counter of serverStatus, by its place after status::OPS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Insert,
    Find,
    Update,
    Delete,
    GetMore,
    Other,
    Aggregate,
}
/// Whose time it counts as, by its place after status::TIME.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sort {
    Command,
    Read,
    Write,
}

// what holds of a command, for `with`
/// Changes data or settings, and so takes a write concern.
pub const WRITES: u32 = 1;
/// Reads documents, and so takes a read concern other than "local".
pub const READS: u32 = 1 << 1;
/// May be sent again with the same transaction number.
pub const RETRYABLE: u32 = 1 << 2;
/// May run in a transaction.
pub const IN_TXN: u32 = 1 << 3;
pub const ENDS_TXN: u32 = 1 << 4;
/// Has nothing to do with sessions.
pub const NO_SESSION: u32 = 1 << 5;
/// Never changes what others may be waiting for.
pub const QUIET: u32 = 1 << 6;
/// Writes nothing, or only as an exception: a disk that is held up does not hold it up.
pub const NO_DISK: u32 = 1 << 7;
/// Has to come through on a server that is out of threads or memory.
pub const URGENT: u32 = 1 << 8;
/// Ends when its client has left.
pub const ENDS_WITH_CLIENT: u32 = 1 << 9;
/// Takes `collectionUUID`.
pub const UUID: u32 = 1 << 10;
/// Dispatch compares that with the collection. The others with UUID do so themselves.
pub const UUID_FIRST: u32 = 1 << 11;
/// Takes `rawData`. On a time series, whose buckets that means, it is refused without BUCKETS.
pub const RAW: u32 = 1 << 12;
/// Belongs to version 1 of MongoDB's stable API.
pub const STABLE: u32 = 1 << 13;
/// Holds a password or the like, which nobody else is shown.
pub const SECRET: u32 = 1 << 14;
/// MongoDB's profiler passes over it, as it uses no database.
pub const UNPROFILED: u32 = 1 << 15;
/// Runs on the admin database alone. bring() adds it to those of which MongoDB says so.
pub const ADMIN: u32 = 1 << 16;
/// Exists only on a server that was started with enableTestCommands.
pub const FOR_TESTS: u32 = 1 << 17;
/// Does with the buckets of a time series what `rawData` asks for, or has nothing to do with what is in a collection.
pub const BUCKETS: u32 = 1 << 18;
/// Changes users or roles.
pub const PEOPLE: u32 = 1 << 19;

// the kinds of servers in a cluster, for `only_at`
const ALONE: u8 = 1 << Part::None as u8;
pub const ROUTER: u8 = 1 << Part::Router as u8;
pub const SHARD: u8 = 1 << Part::Shard as u8;
pub const CONFIG: u8 = 1 << Part::Config as u8;

#[derive(Clone, Copy)]
pub struct Command {
    pub name: &'static str,
    /// Older names that clients may use too. Beyond dispatch only `name` is seen.
    aliases: &'static [&'static str],
    pub run: Handler,
    need: Need,
    /// It always leaves the network thread.
    pub pooled: bool,
    /// What it takes besides the options of all commands. None: whatever it is given.
    pub options: Option<&'static [&'static str]>,
    traits: u32,
    at: u8,
    pub on_secondary: OnSecondary,
    pub at_router: AtRouter,
    pub op: Op,
    pub sort: Sort,
    /// What it counts as for `top`, a place in store::USES. None: it is not counted, or does so itself.
    pub usage: Option<usize>,
    /// Its place among the names of MongoDB's commands. None: MongoDB doesn't have it.
    pub place: Option<usize>,
}
/// A row, to be completed with what is not usual.
pub const fn row(name: &'static str, run: Handler, need: Need) -> Command {
    Command {
        name,
        aliases: &[],
        run,
        need,
        pooled: false,
        options: None,
        traits: 0,
        at: ALONE | ROUTER | SHARD | CONFIG,
        on_secondary: OnSecondary::Runs,
        at_router: AtRouter::Refuses,
        op: Op::Other,
        sort: Sort::Command,
        usage: None,
        place: None,
    }
}
impl Command {
    pub const fn alias(self, aliases: &'static [&'static str]) -> Command {
        Command { aliases, ..self }
    }
    pub const fn pooled(self) -> Command {
        Command { pooled: true, ..self }
    }
    pub const fn options(self, options: &'static [&'static str]) -> Command {
        Command { options: Some(options), ..self }
    }
    pub const fn with(self, traits: u32) -> Command {
        Command { traits: self.traits | traits, ..self }
    }
    /// The other kinds of servers don't have it.
    pub const fn only_at(self, at: u8) -> Command {
        Command { at, ..self }
    }
    pub const fn secondary(self, on_secondary: OnSecondary) -> Command {
        Command { on_secondary, ..self }
    }
    pub const fn router(self, at_router: AtRouter) -> Command {
        Command { at_router, ..self }
    }
    pub const fn counts(self, op: Op, sort: Sort, usage: Option<usize>) -> Command {
        Command { op, sort, usage, ..self }
    }
    pub const fn usage(self, usage: usize) -> Command {
        Command { usage: Some(usage), ..self }
    }

    /// Has it all of these traits?
    pub const fn has(&self, traits: u32) -> bool {
        self.traits & traits == traits
    }
    pub fn is_retryable(&self) -> bool {
        self.has(RETRYABLE)
    }
    pub fn runs_in_txn(&self) -> bool {
        self.has(IN_TXN)
    }
    pub fn ends_txn(&self) -> bool {
        self.has(ENDS_TXN)
    }
    pub fn uses_session(&self) -> bool {
        !self.has(NO_SESSION)
    }
    /// Is it about the cluster, so that only the config servers can do it?
    pub fn is_clusters(&self) -> bool {
        self.at == CONFIG && self.at_router == AtRouter::AsksConfig
    }
    /// Does this server have it?
    fn is_here(&self) -> bool {
        let part = cluster_part::part();
        (self.at & 1 << part as u8 != 0 || part == Part::Router && self.at_router == AtRouter::AsksConfig) && (!self.has(FOR_TESTS) || params::on("enableTestCommands"))
    }
    pub fn need(&self) -> Need {
        if cluster_part::part() == Part::Router && self.is_clusters() { Need::None } else { self.need }
    }
    /// The word for it in the profiler and in currentOp.
    pub fn kind(&self) -> &'static str {
        match self.op {
            Op::Insert => "insert",
            Op::Find => "query",
            Op::Update => "update",
            Op::Delete => "remove",
            Op::GetMore => "getmore",
            Op::Other | Op::Aggregate => "command",
        }
    }
}

struct Table {
    rows: Vec<Command>,
    /// Where they stand, by their names and aliases.
    names: HashMap<u64, usize, std::hash::BuildHasherDefault<crate::base::hash::Hash64>>,
}
impl Table {
    /// The commands of this folder and those of `higher` ones.
    fn new(higher: &[&[Command]]) -> Table {
        let own = [cmd::COMMANDS, admin::COMMANDS, server::COMMANDS, users::COMMANDS, upkeep::COMMANDS, state::COMMANDS, apply::COMMANDS, failpoint::COMMANDS];
        let mut t = Table { rows: own.iter().chain(higher).flat_map(|l| l.iter().copied()).collect(), names: HashMap::default() };
        for (i, c) in t.rows.iter_mut().enumerate() {
            c.place = server::place(c.name);
            if c.place.is_some_and(|p| server::traits(p).starts_with('a')) {
                c.traits |= ADMIN;
            }
            for name in c.aliases.iter().chain([&c.name]) {
                let twice = t.names.insert(xxh64(name.as_bytes()), i);
                assert!(twice.is_none(), "two commands have the name {name}");
            }
        }
        t
    }
    fn named(&self, name: &str) -> Option<&Command> {
        self.names.get(&xxh64(name.as_bytes())).map(|i| &self.rows[*i]).filter(|c| c.name == name || c.aliases.contains(&name))
    }
}
/// The same for all databases in this process: it holds what the program can do. The start of the server and of the library fills it,
/// because the higher folders bring commands too.
static TABLE: OnceLock<Table> = OnceLock::new();

/// Puts the table together, once for the process.
pub fn bring(higher: &[&[Command]]) {
    TABLE.get_or_init(|| Table::new(higher));
}
fn table() -> &'static Table {
    TABLE.get().expect("the start has brought the commands")
}
#[cfg(test)]
pub fn all() -> &'static [Command] {
    &table().rows
}
/// The command with this name or alias, whether this server has it or not.
pub fn named(name: &str) -> Option<&'static Command> {
    table().named(name)
}
/// The same if this server has it.
pub fn find(name: &str) -> Option<&'static Command> {
    named(name).filter(|c| c.is_here())
}
/// Stands for what the server does by itself and calls by a name that is no command.
pub static NONE: Command = row("", |_, _| Ok(()), Need::None);

#[cfg(test)]
mod tests {
    use super::*;
    /// What follows from one thing being true of a command.
    #[test]
    fn rows_agree_with_themselves() {
        let t = Table::new(&[]);
        for c in &t.rows {
            let implies = |a: bool, b: bool| assert!(!a || b, "{}", c.name);
            implies(c.has(RETRYABLE), c.has(IN_TXN | WRITES));
            implies(c.has(ENDS_TXN), c.has(IN_TXN | WRITES | URGENT));
            implies(c.has(UUID_FIRST), c.has(UUID));
            implies(c.has(UUID), c.options.is_some_and(|o| o.contains(&"collectionUUID")));
            implies(c.sort == Sort::Read, c.has(READS | QUIET | NO_DISK));
            assert!(c.aliases.iter().all(|a| std::ptr::eq(t.named(a).unwrap(), c)), "{}", c.name);
        }
    }
    /// MongoDB's listCommands says what a secondary does with each command, but for two that look for themselves.
    #[test]
    fn secondaries_do_as_mongodb_says() {
        for c in Table::new(&[]).rows.iter().filter(|c| !matches!(c.name, "mapReduce" | "validate")) {
            let Some(traits) = c.place.map(server::traits) else { continue };
            let want = if traits.contains('o') {
                OnSecondary::IfAsked
            } else if traits.contains('s') {
                OnSecondary::Runs
            } else {
                OnSecondary::Refuses
            };
            assert_eq!(c.on_secondary, want, "{}", c.name);
        }
    }
}
