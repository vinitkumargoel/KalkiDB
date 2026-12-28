# Helpers defined in src/cmd.rs
- write_error, :525 - put ok/errmsg/code/codeName/extra of an Err into a reply
- sent / direct, :697 / :714 - validate and run a command that does not come off the wire
- pack, :590 - compress a finished reply message
- by_id, :1978 - does a filter name one _id
- generic / options / known, :1982 / :1989 / :2064 - command option names, unknown-field check
- collation / collate, :2077 / :2086 - read and apply a collation
- hint / natural / sort / projection, :2119 / :2134 / :2143 / :2215 - parse query options
- field_path (private), :2195 - validate a field path as MongoDB does
- reads, :2923 - collections a pipeline reads
- empty_element (private), :2930 - the document {"": {}}
- list, :3126 - iterate BSON documents laid end to end
- ready / fit, :3314 / :3360 - add _id and apply validator before storing
- may_write, :3347 - can clients write this namespace
- Cx::ns/fields/need/meant/list/docs/vars/filter/later/stmt, :1383-:1958 - common command plumbing
- Cx::within / Cx::own, :1362 / :1370 - run a command inside another, or one of the server's own

# Private re-implementations of generic jobs seen
- "first pipeline stage is X" / "last stage is $out|$merge" tests: cmd.rs:1304, 1551, 1653, 3000, 3076, 3118; also state.rs:84, router.rs:1271
- TIMEOUT error literal: cmd.rs:1609, 1641 (also exec.rs, state.rs, failpoint.rs)
- hand-written empty $clusterTime signature, cmd.rs:1273-1279 (compare mesh::put_times)
