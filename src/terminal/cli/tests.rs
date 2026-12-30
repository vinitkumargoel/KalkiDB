use super::*;
use crate::language::ejson;
use crate::terminal::cli::look::note;
use crate::terminal::cli::manage::index_name;
use crate::terminal::cli::output::documents;
use std::collections::HashSet;

fn d(s: &str) -> Vec<u8> {
    ejson::read_document(s.as_bytes()).unwrap_or_else(|e| panic!("{s}: {}", e.msg))
}
#[test]
fn only_what_reads_passes_as_read_only() {
    for s in [r#"{"find": "c"}"#, r#"{"aggregate": "c", "pipeline": [{"$match": {"a": 1}}], "cursor": {}}"#, r#"{"explain": {"aggregate": "c", "pipeline": []}}"#, r#"{"listDatabases": 1}"#] {
        assert!(check::reads(&d(s)), "{s}");
    }
    for s in [
        r#"{"insert": "c", "documents": []}"#,
        r#"{"findAndModify": "c", "remove": true}"#,
        r#"{"aggregate": "c", "pipeline": [{"$match": {}}, {"$out": "d"}]}"#,
        r#"{"aggregate": "c", "pipeline": [{"$merge": {"into": "d"}}]}"#,
        r#"{"aggregate": "c", "pipeline": [], "pipeline": [{"$out": "d"}]}"#,
        r#"{"aggregate": "c", "pipeline": [{"$lookup": {"pipeline": [{"$out": "d"}]}}]}"#,
        r#"{"explain": {"delete": "c", "deletes": []}}"#,
        r#"{"mapReduce": "c", "out": "d"}"#,
        r#"{"setParameter": 1}"#,
        r#"{"dropDatabase": 1}"#,
        r#"{"nonsense": 1, "find": "c"}"#,
    ] {
        assert!(!check::reads(&d(s)), "{s}");
    }
}
#[test]
fn documents_come_in_three_forms() {
    let n = |s: &str| documents("x", s).map(|v| v.len()).map_err(|f| f.exit);
    assert_eq!(n(r#"{"a": 1}"#), Ok(1));
    assert_eq!(n(r#"[{"a": 1}, {"a": 2}]"#), Ok(2));
    assert_eq!(n("{\"a\": 1}\n\n{\"a\": 2}\r\n{\"a\": 3}\n"), Ok(3));
    assert_eq!(n("{\n\"a\": 1\n}"), Ok(1));
    assert_eq!(n("[]"), Ok(0));
    for s in ["{a: 1}", "[1]", "5", "{\"a\": 1} {\"a\": 2}", "{\"a\": 1}, \"b\": {\"c\": 2}", "{\"a\": 1}\n{\"a\": }"] {
        assert_eq!(n(s), Err(USAGE), "{s}");
    }
}
#[test]
fn fields_are_counted_once_for_each_document() {
    let mut all = BTreeMap::new();
    for s in [r#"{"a": 1, "l": [{"x": 1}, {"x": "t"}]}"#, r#"{"a": null}"#] {
        note(&d(s), "", 6, &mut HashSet::new(), &mut all);
    }
    let of = |p: &str| all.get(p).map(|f| (f.docs, f.types.clone().into_iter().collect::<Vec<_>>()));
    assert_eq!(of("a"), Some((2, vec![("int", 1), ("null", 1)])));
    assert_eq!(of("l"), Some((1, vec![("array", 1)])));
    assert_eq!(of("l.x"), Some((1, vec![("int", 1), ("string", 1)])));
}
#[test]
fn indexes_are_named_as_drivers_name_them() {
    assert_eq!(index_name(&d(r#"{"a": 1, "b.c": -1, "t": "text"}"#)), "a_1_b.c_-1_t_text");
}
/// The table and the program must not part: each option of an operation is described, and each operation that takes words says which.
#[test]
fn the_help_is_whole() {
    for v in help::VERBS {
        assert!(v.options.iter().all(|o| help::OPTIONS.iter().any(|x| x.name == *o)), "{}", v.name);
        assert!(v.example.starts_with(&format!("kalkidb {}", v.name)), "{}", v.name);
        assert!(help::text(v.name).is_some());
    }
    assert!(help::OPTIONS.iter().all(|o| help::VERBS.iter().any(|v| v.options.contains(&o.name))));
}
