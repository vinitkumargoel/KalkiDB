//! The tools that there are, with what a model reads about them.
use super::super::{Agent, changes};
use super::{Call, data, plans, quoted, server, slow};
use crate::base::err::Res;

/// An argument of a tool.
pub(super) struct Arg {
    pub name: &'static str,
    pub needed: bool,
    /// What it is, as JSON Schema.
    pub schema: &'static str,
}
const fn needed(name: &'static str, schema: &'static str) -> Arg {
    Arg { name, needed: true, schema }
}
const fn optional(name: &'static str, schema: &'static str) -> Arg {
    Arg { name, needed: false, schema }
}
/// Who may use a tool.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum For {
    Data,
    Perf,
    Log,
    /// Who may change something: one of changes::ACTS.
    Change(usize),
    /// Who may change anything at all.
    Changes,
}
pub(super) struct Tool {
    pub name: &'static str,
    pub title: &'static str,
    pub who: For,
    pub about: &'static str,
    pub args: &'static [Arg],
    pub run: fn(&mut Call) -> Res<String>,
}
const DB: Arg = needed("database", r#"{"type":"string","description":"Name of the database."}"#);
const COLL: Arg = needed("collection", r#"{"type":"string","description":"Name of the collection or view."}"#);
const FILTER: Arg = optional("filter", r#"{"type":"object","description":"MongoDB filter. Dates and ids are written as extended JSON: {\"$date\":\"2026-01-31T00:00:00Z\"}, {\"$oid\":\"...\"}."}"#);
const MEANT: Arg = needed("filter", FILTER.schema);
const SORT: Arg = optional("sort", r#"{"type":"object","description":"Fields to sort by, each with 1 or -1."}"#);
const PIPELINE: &str = r#"{"type":"array","items":{"type":"object"},"description":"Stages of a MongoDB aggregation pipeline. Values are extended JSON. $out, $merge and server-side JavaScript are not available."}"#;
pub(super) const TOOLS: &[Tool] = &[
    Tool {
        name: "list_collections",
        title: "List collections",
        who: For::Data,
        about: "Lists the databases and collections that you may read, with the number of documents in each. Start here.",
        args: &[],
        run: data::list_collections,
    },
    Tool {
        name: "describe_collection",
        title: "Describe a collection",
        who: For::Data,
        about: "Shows how a collection is built: its size, its indexes, and the names and types of its fields as found in some of its documents. Use it before you write a query.",
        args: &[DB, COLL],
        run: data::describe,
    },
    Tool {
        name: "find",
        title: "Find documents",
        who: For::Data,
        about: "Reads documents of one collection. Prefer filters on indexed fields, and ask only for the fields you need.",
        args: &[
            DB,
            COLL,
            FILTER,
            optional("projection", r#"{"type":"object","description":"Fields to return, each with 1, or to leave out, each with 0."}"#),
            SORT,
            optional("skip", r#"{"type":"integer","minimum":0,"description":"Documents to pass over first."}"#),
            optional("limit", r#"{"type":"integer","minimum":1,"description":"The most documents to return."}"#),
        ],
        run: data::find,
    },
    Tool {
        name: "aggregate",
        title: "Run an aggregation",
        who: For::Data,
        about: "Runs an aggregation pipeline that only reads: to count, group, join and calculate. Put $match first, on indexed fields where that is possible.",
        args: &[DB, COLL, needed("pipeline", PIPELINE)],
        run: data::aggregate,
    },
    Tool {
        name: "explain",
        title: "Explain a query",
        who: For::Data,
        about: "Shows how the database would run a query: which index it uses and whether it has to read the whole collection. Give a filter and sort, or a pipeline. With run set to true, it also runs the query and tells how much it read and how long that took.",
        args: &[DB, COLL, FILTER, SORT, optional("limit", r#"{"type":"integer","minimum":1}"#), optional("pipeline", PIPELINE), optional("run", r#"{"type":"boolean","description":"Run the query and measure it."}"#)],
        run: plans::explain,
    },
    Tool {
        name: "server_health",
        title: "Server health",
        who: For::Perf,
        about: "Shows how the server is doing: operations per second and response times over the last minutes, connections, memory, what operations wait for, and the state of the replica set.",
        args: &[],
        run: server::server_health,
    },
    Tool {
        name: "slow_queries",
        title: "Slow queries",
        who: For::Perf,
        about: "Lists the latest slow operations, the newest first: how long each took, how many documents it read and returned, its plan, and an index that would help if there is one.",
        args: &[
            optional("database", r#"{"type":"string"}"#),
            optional("collection", r#"{"type":"string"}"#),
            optional("min_ms", r#"{"type":"integer","minimum":0,"description":"Only operations that took at least so many milliseconds."}"#),
            optional("limit", r#"{"type":"integer","minimum":1,"maximum":200,"description":"20 unless given."}"#),
        ],
        run: slow::slow_queries,
    },
    Tool { name: "running_operations", title: "Running operations", who: For::Perf, about: "Lists what the server is doing at this moment, the longest running first.", args: &[], run: server::running_operations },
    Tool {
        name: "suggest_indexes",
        title: "Suggest indexes",
        who: For::Perf,
        about: "Works out from the slow operations which indexes are missing, the most useful first, with the command that makes each. It makes none: show the commands to the person you work for.",
        args: &[],
        run: slow::suggest_indexes,
    },
    Tool {
        name: "read_log",
        title: "Read the server log",
        who: For::Log,
        about: "Shows the latest lines of the server's log, the oldest first.",
        args: &[
            optional("contains", r#"{"type":"string","description":"Only lines with this text, in upper or lower case."}"#),
            optional("severity", r#"{"type":"string","enum":["E","W","I"],"description":"E: errors only. W: warnings and errors. I: everything."}"#),
            optional("limit", r#"{"type":"integer","minimum":1,"maximum":500,"description":"50 unless given."}"#),
        ],
        run: server::read_log,
    },
    Tool {
        name: "insert_documents",
        title: "Insert documents",
        who: For::Change(0),
        about: "Adds documents to a collection. Depending on what the person who runs the database has set, a person has to approve it first.",
        args: &[DB, COLL, needed("documents", r#"{"type":"array","items":{"type":"object"},"description":"The documents, as extended JSON. Those without an _id get one."}"#)],
        run: changes::insert,
    },
    Tool {
        name: "update_documents",
        title: "Update documents",
        who: For::Change(1),
        about: "Changes all documents that a filter finds, and never adds one. Look with find first at what the filter finds. A person may have to approve it first.",
        args: &[
            DB,
            COLL,
            MEANT,
            needed("update", r#"{"type":["object","array"],"description":"MongoDB update operators such as {\"$set\":{\"status\":\"paid\"}}, or a list of the stages $set, $unset and $replaceWith."}"#),
        ],
        run: changes::update,
    },
    Tool {
        name: "delete_documents",
        title: "Delete documents",
        who: For::Change(2),
        about: "Deletes all documents that a filter finds. Look with find first at what the filter finds. A person may have to approve it first.",
        args: &[DB, COLL, MEANT],
        run: changes::delete,
    },
    Tool { name: "create_collection", title: "Create a collection", who: For::Change(3), about: "Creates an empty collection. A person may have to approve it first.", args: &[DB, COLL], run: changes::create_collection },
    Tool {
        name: "create_index",
        title: "Create an index",
        who: For::Change(3),
        about: "Creates an index. suggest_indexes, if you have it, tells which are missing. A person may have to approve it first.",
        args: &[
            DB,
            COLL,
            needed("keys", r#"{"type":"object","description":"The fields in their order, each with 1, -1 or a kind such as \"text\"."}"#),
            optional("name", r#"{"type":"string"}"#),
            optional("unique", r#"{"type":"boolean"}"#),
            optional("sparse", r#"{"type":"boolean"}"#),
        ],
        run: changes::create_index,
    },
    Tool {
        name: "drop",
        title: "Drop a collection or an index",
        who: For::Change(4),
        about: "Drops a collection with everything in it, or only one of its indexes. A person has to approve it first.",
        args: &[DB, COLL, optional("index", r#"{"type":"string","description":"Name of the index. Without it, the whole collection goes."}"#)],
        run: changes::drop_any,
    },
    Tool {
        name: "check_approval",
        title: "Check an approval",
        who: For::Changes,
        about: "Tells whether a person has approved or refused a change that you asked for, and what came of it.",
        args: &[needed("number", r#"{"type":"string","description":"The number that you got when you asked for the change."}"#)],
        run: changes::check_approval,
    },
];

/// Can this agent use anything of this kind?
pub(super) fn may(a: &Agent, who: For) -> bool {
    match who {
        For::Data => !a.access.is_empty(),
        For::Perf => a.perf,
        For::Log => a.log,
        For::Change(i) => a.changes(i),
        For::Changes => (0..changes::ACTS.len()).any(|i| a.changes(i)),
    }
}
/// The list of tools that this agent has, as JSON.
pub fn list(a: &Agent) -> String {
    let text = |s: &str| quoted(s);
    let one = |t: &Tool| {
        let args: Vec<_> = t.args.iter().map(|a| format!("\"{}\":{}", a.name, a.schema)).collect();
        let must: Vec<_> = t.args.iter().filter(|a| a.needed).map(|a| format!("\"{}\"", a.name)).collect();
        format!(
            r#"{{"name":"{}","title":{},"description":{},"inputSchema":{{"type":"object","properties":{{{}}},"required":[{}],"additionalProperties":false}},"annotations":{{"title":{},"readOnlyHint":{},"destructiveHint":{},"idempotentHint":{},"openWorldHint":false}}}}"#,
            t.name,
            text(t.title),
            text(t.about),
            args.join(","),
            must.join(","),
            text(t.title),
            !matches!(t.who, For::Change(_)),
            matches!(t.who, For::Change(1 | 2 | 4)),
            t.who != For::Change(0),
        )
    };
    let all: Vec<_> = TOOLS.iter().filter(|t| may(a, t.who)).map(one).collect();
    format!("[{}]", all.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::ejson;
    #[test]
    fn descriptions_are_json() {
        for t in TOOLS {
            for a in t.args {
                assert!(ejson::read_document(a.schema.as_bytes()).is_ok(), "{} {}", t.name, a.name);
            }
        }
    }
}
