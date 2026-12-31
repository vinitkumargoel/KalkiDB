//! What the operations are, for the command line to go by and for `kalkidb help` to tell.
use std::fmt::Write;

pub struct Verb {
    pub name: &'static str,
    /// The words after the name; those in [] may be left out.
    pub takes: &'static str,
    pub options: &'static [&'static str],
    pub writes: bool,
    pub about: &'static str,
    pub example: &'static str,
}
pub struct Opt {
    pub name: &'static str,
    /// Empty for a flag
    pub value: &'static str,
    pub about: &'static str,
}
const fn v(name: &'static str, takes: &'static str, options: &'static [&'static str], writes: bool, about: &'static str, example: &'static str) -> Verb {
    Verb { name, takes, options, writes, about, example }
}
pub const VERBS: &[Verb] = &[
    v("status", "", &["--timeout"], false, "the server, who is signed in, and whether there are transactions", "kalkidb status"),
    v("databases", "", &["--timeout"], false, "all databases", "kalkidb databases"),
    v("collections", "[database]", &["--timeout"], false, "the collections and views of a database, and how many documents they hold", "kalkidb collections shop"),
    v("describe", "<collection>", &["--sample", "--timeout"], false, "the fields of a collection with their types, from a sample of its documents, and its indexes and options", "kalkidb describe shop.orders"),
    v("indexes", "<collection>", &["--timeout"], false, "the indexes of a collection", "kalkidb indexes shop.orders"),
    v(
        "find",
        "<collection> [filter]",
        &["--projection", "--sort", "--skip", "--limit", "--maxBytes", "--lines", "--collation", "--hint", "--timeout"],
        false,
        "documents that fit a filter",
        "kalkidb find shop.orders '{\"total\": {\"$gt\": 100}}' --sort '{\"_id\": -1}' --limit 5",
    ),
    v("count", "<collection> [filter]", &["--collation", "--hint", "--timeout"], false, "how many documents fit a filter", "kalkidb count shop.orders '{\"paid\": true}'"),
    v("distinct", "<collection> <field> [filter]", &["--collation", "--timeout"], false, "the different values of a field", "kalkidb distinct shop.orders city"),
    v(
        "aggregate",
        "<collection> <pipeline>",
        &["--limit", "--maxBytes", "--lines", "--collation", "--hint", "--timeout"],
        false,
        "the result of an aggregation pipeline. One with $out or $merge writes",
        "kalkidb aggregate shop.orders '[{\"$group\": {\"_id\": \"$city\", \"n\": {\"$sum\": 1}}}]'",
    ),
    v(
        "explain",
        "<collection> [filter-or-pipeline]",
        &["--verbosity", "--projection", "--sort", "--skip", "--limit", "--collation", "--hint", "--timeout"],
        false,
        "how a find or an aggregation is worked out, and which index it takes",
        "kalkidb explain shop.orders '{\"city\": \"Pune\"}'",
    ),
    v(
        "watch",
        "[collection] [pipeline]",
        &["--seconds", "--after", "--fullDocument", "--limit", "--maxBytes", "--lines"],
        false,
        "changes as they happen, for some seconds: of a collection, a database or, without a name, everything. Needs a replica set",
        "kalkidb watch shop.orders --seconds 30 --limit 1",
    ),
    v("insert", "<collection> <documents>", &["--unordered", "--timeout"], true, "adds documents: one, an array, or one on each line", "kalkidb insert shop.orders '[{\"item\": \"tea\"}, {\"item\": \"milk\"}]'"),
    v(
        "update",
        "<collection> <filter> <update>",
        &["--many", "--upsert", "--arrayFilters", "--collation", "--hint", "--timeout"],
        true,
        "changes the first document that fits, or with --many all of them",
        "kalkidb update shop.orders '{\"item\": \"tea\"}' '{\"$set\": {\"paid\": true}}' --many",
    ),
    v(
        "replace",
        "<collection> <filter> <document>",
        &["--upsert", "--collation", "--hint", "--timeout"],
        true,
        "puts a new document in place of the first that fits",
        "kalkidb replace shop.orders '{\"_id\": 7}' '{\"item\": \"tea\", \"amount\": 2}'",
    ),
    v(
        "delete",
        "<collection> <filter>",
        &["--many", "--collation", "--hint", "--timeout"],
        true,
        "deletes the first document that fits, or with --many all of them",
        "kalkidb delete shop.orders '{\"item\": \"milk\"}' --many",
    ),
    v(
        "create",
        "<collection> [options]",
        &["--timeout"],
        true,
        "creates a collection, or a view, with the options of the command create",
        "kalkidb create shop.paid '{\"viewOn\": \"orders\", \"pipeline\": [{\"$match\": {\"paid\": true}}]}'",
    ),
    v("create-index", "<collection> <key> [options]", &["--timeout"], true, "creates an index", "kalkidb create-index shop.users '{\"email\": 1}' '{\"unique\": true}'"),
    v("drop-index", "<collection> <name>", &["--timeout"], true, "drops an index by its name", "kalkidb drop-index shop.users email_1"),
    v("rename", "<collection> <collection>", &["--timeout"], true, "gives a collection another name", "kalkidb rename shop.orders shop.orders_2026"),
    v("drop", "<collection>", &["--timeout"], true, "drops a collection and all that is in it", "kalkidb drop shop.orders_2026"),
    v("drop-database", "<database>", &["--timeout"], true, "drops a database and all that is in it", "kalkidb drop-database shop"),
    v(
        "run",
        "[database] <command>",
        &["--timeout"],
        false,
        "any other command of the server, with its whole answer: users, roles, settings, validation, and all else",
        "kalkidb run shop '{\"collMod\": \"orders\", \"validationLevel\": \"moderate\"}'",
    ),
    v(
        "batch",
        "<commands>",
        &["--transaction", "--unordered", "--timeout"],
        false,
        "several commands over one connection: an array, or one on each line. With --transaction either all happen or none",
        "kalkidb batch @commands.json --db shop --transaction",
    ),
];
const fn o(name: &'static str, value: &'static str, about: &'static str) -> Opt {
    Opt { name, value, about }
}
pub const OPTIONS: &[Opt] = &[
    o("--projection", "<object>", "the fields to show, as {\"name\": 1}"),
    o("--sort", "<object>", "the order, as {\"age\": -1}"),
    o("--skip", "<n>", "leave out the first n"),
    o("--limit", "<n>", "show at most n documents, 0 for all (default: 100)"),
    o("--maxBytes", "<n>", "show at most so many bytes of documents, 0 for any amount (default: 1000000)"),
    o("--lines", "", "one document on each line and nothing else, for other programs to read"),
    o("--hint", "<index>", "the index to take, by its name or key"),
    o("--collation", "<object>", "how text is compared, as {\"locale\": \"en\", \"strength\": 2}"),
    o("--sample", "<n>", "how many documents to look at (default: 100)"),
    o("--verbosity", "<how>", "queryPlanner, executionStats (the default) or allPlansExecution"),
    o("--seconds", "<n>", "how long to wait for changes (default: 10)"),
    o("--after", "<token>", "go on after this resumeToken of an earlier answer"),
    o("--fullDocument", "", "show the whole document with each update"),
    o("--many", "", "all documents that fit, not only the first"),
    o("--upsert", "", "add a document when none fits"),
    o("--arrayFilters", "<array>", "which items of an array an update such as {\"$set\": {\"list.$[x].a\": 1}} changes"),
    o("--unordered", "", "go on after an error"),
    o("--transaction", "", "all commands together or none. Needs a replica set"),
    o("--timeout", "<seconds>", "how long the operation may take (default: 60 for what only reads, any time for the others)"),
];

const REST: &str = "
Collections are written <database>.<collection>, or with --db <database> only <collection>.
JSON is MongoDB's extended JSON, with double quotes: {\"_id\": {\"$oid\": \"...\"}}, {\"$date\": \"2026-12-29T00:00:00Z\"}. Put it in single quotes. In
place of any JSON, - reads it from the standard input and @file from a file.

Answers are one line of JSON on the standard output, with \"ok\": 1. \"more\": true says that there are documents which were not shown.
Errors are one line of JSON on the standard error: {\"ok\":0,\"error\":{\"code\":..,\"name\":..,\"message\":..}}. The program ends with
  0  done                     1  the server refused it, or a part of it     2  the command line is wrong; nothing was sent
  3  no connection            4  the sign-in failed                         5  it would write, and --readOnly forbids that

--readOnly, or KALKIDB_READ_ONLY=1 in the environment, refuses all that would change something.
";

pub fn names() -> String {
    VERBS.iter().map(|v| v.name).collect::<Vec<_>>().join(", ")
}
/// The help for one operation, or for all when it has no name.
pub fn text(of: &str) -> Option<String> {
    let mut s = String::new();
    if of.is_empty() {
        s.push_str("kalkidb <operation>: one operation on a running server, for AI agents and scripts\n\n");
        for v in VERBS {
            let _ = writeln!(s, "  {:<48} {}", format!("{} {}", v.name, v.takes), v.about);
        }
        s.push_str(REST);
        let _ = writeln!(
            s,
            "\nWhere the server is: mongodb://<user>:<password>@<host>:<port>/<database>, best in KALKIDB_URI, or\n{}\n  The operations never ask for a password: a missing one is an error.",
            crate::terminal::client::USAGE
        );
        s.push_str("\nkalkidb <operation> --help shows its options and an example. kalkidb --help is about starting a server.\n");
        return Some(s);
    }
    let v = VERBS.iter().find(|v| v.name == of)?;
    let _ = writeln!(s, "kalkidb {} {}: {}\n", v.name, v.takes, v.about);
    for x in v.options.iter().filter_map(|n| OPTIONS.iter().find(|x| x.name == *n)) {
        let _ = writeln!(s, "  {:<26} {}", format!("{} {}", x.name, x.value), x.about);
    }
    let _ = writeln!(s, "\nExample:\n  {}\n\nkalkidb help tells how to connect, and what answers and errors look like.", v.example);
    Some(s)
}
