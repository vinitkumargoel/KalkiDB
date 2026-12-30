//! What MongoDB 9.0.9 answered to these documents and searches.
use super::*;

/// BSON of a JSON text with plain strings, small numbers, true and false.
fn bson(json: &str) -> Vec<u8> {
    fn value(s: &mut &str, name: &str, o: &mut Vec<u8>) {
        *s = s.trim_start_matches([' ', '\n', ',', ':']);
        let c = s.as_bytes()[0];
        if c == b'{' || c == b'[' {
            let at = if name == "\0" { o.begin() } else { o.begin_el(if c == b'{' { DOC } else { ARRAY }, name.as_bytes()) };
            *s = &s[1..];
            for i in 0.. {
                *s = s.trim_start_matches([' ', '\n', ',']);
                if s.starts_with(['}', ']']) {
                    break;
                }
                let key = if c == b'{' { string(s) } else { i.to_string() };
                value(s, &key, o);
            }
            *s = &s[1..];
            o.end(at);
        } else if c == b'"' {
            let v = string(s);
            o.str(name, &v);
        } else {
            let (v, rest) = s.split_at(s.find([' ', ',', '}', ']']).unwrap());
            *s = rest;
            match v {
                "true" | "false" => o.bool(name, v == "true"),
                _ => o.i32(name, v.parse().unwrap()),
            }
        }
    }
    fn string(s: &mut &str) -> String {
        let mut end = 1;
        while s.as_bytes()[end] != b'"' {
            end += 1 + (s.as_bytes()[end] == b'\\') as usize;
        }
        let v = s[1..end].replace("\\\"", "\"");
        *s = &s[end + 1..];
        v
    }
    let (mut o, mut s) = (vec![], json);
    value(&mut s, "\0", &mut o);
    o
}
fn spec(json: &str) -> Res<Spec> {
    Spec::parse(&bson(json))
}
fn search(json: &str, spec: &Spec) -> Res<Query> {
    let q = bson(json);
    Query::parse(&El { t: DOC, key: b"$text", v: &q }, spec)
}

/// Sentences and their terms, cut and without the common words, in each language.
const STEMS: [(&str, &str, &str); 16] = [
    ("danish", "Børnene løber gennem skovene og SKOVEN", "børn gennem løb skov"),
    ("dutch", "De kinderen lopen door de bossen, mogelijkheden", "boss kinder lop mogelijk"),
    ("english", "The children were running; don't generously YOYOING skies' O'Neil's", "children generous o'neil run ski yoyo"),
    ("finnish", "Lapset juoksevat metsissä ja taloissaan", "juoksev laps mets talo"),
    ("french", "Les enfants couraient l'été dans les forêts nationales", "cour enfant foret national"),
    ("german", "Die Kinder liefen durch die Wälder, Straße Möglichkeiten", "kind lief moglich strass wald"),
    ("hungarian", "A gyerekek az erdőkben futottak házaikkal", "erdo futott gyerek haz"),
    ("italian", "I bambini correvano nell'acqua dei boschi velocemente", "acqua bambin bosc corr veloc"),
    ("norwegian", "Barna løper gjennom skogene ikke mulighetene", "barn gjennom løp mul skog"),
    ("portuguese", "As crianças corriam pelas florestas rapidamente ação", "aca corr crianc florest rapid"),
    ("romanian", "Copiii alergau prin pădurile naționale", "alerg copii national padur"),
    ("russian", "Дети бежали через лесами и возможностей ещё", "бежа возможн дет еще лес через"),
    ("spanish", "Los niños corrían por los bosques rápidamente", "bosqu corr nin rapid"),
    ("swedish", "Barnen springer genom skogarna och möjligheterna", "barn genom moj skog spring"),
    ("turkish", "Çocuklar IŞIKLI ormanlarda İstanbul'dan koşuyorlardı ve", "cocuk dan istanbul kosuyor orman ısıklı"),
    ("none", "The Running Éclairs IŞIK", "eclairs isik running the"),
];
/// Searches with their terms, negated terms, phrases and negated phrases, each split by |.
const PARSED: [(&str, [&str; 4]); 10] = [
    ("-one two", ["two", "one", "", ""]),
    ("one-two -three four", ["four|one|two", "three", "", ""]),
    ("one -\"two three\" four", ["four|one", "", "", "two three"]),
    ("\"one two\" three", ["one|three|two", "", "one two", ""]),
    ("-\"a \"b c", ["c", "b", "", "a "]),
    ("x\t-y", ["x|y", "", "", ""]),
    ("one -two \"three", ["one|three", "two", "", ""]),
    ("-- a -", ["", "", "", ""]),
    ("the -the \"the\" cats", ["cat", "", "the", ""]),
    ("-\"\" cats", ["cat", "", "", ""]),
];

#[test]
fn stems() {
    let spec = spec(r#"{"key": {"a": "text"}}"#).unwrap();
    for (language, text, want) in STEMS {
        let q = search(&format!(r#"{{"$search": "{text}", "$language": "{language}"}}"#), &spec).unwrap();
        assert_eq!(q.terms.join(" "), want, "{language}");
    }
}
#[test]
fn parsed() {
    let spec = spec(r#"{"key": {"a": "text"}}"#).unwrap();
    for (text, want) in PARSED {
        let q = search(&format!(r#"{{"$search": "{}"}}"#, text.replace('"', "\\\"")), &spec).unwrap();
        assert_eq!([&q.terms, &q.negated_terms, &q.phrases, &q.negated_phrases].map(|l| l.join("|")), want, "{text}");
    }
}
/// An index, its documents, and searches with the documents found and their scores.
type Found = (&'static str, &'static str, &'static [(&'static str, &'static [(usize, f64)])]);
const FOUND: [Found; 4] = [
    (
        r#"{"key": {"a": "text", "b.c": "text"}, "weights": {"a": 3}}"#,
        r#"[{"a": "Cat", "b": {"c": ["cats and dogs", "a dog, a dog; the dog"]}}, {"a": "le chat des Chats", "language": "fr", "b": {"c": "cats", "language": "en"}}]"#,
        &[
            (r#"{"$search": "cat"}"#, &[(0, 4.050000000000001), (1, 1.0)]),
            (r#"{"$search": "dog -cat"}"#, &[]),
            (r#"{"$search": "\"a DOG\""}"#, &[(0, 2.5)]),
            (r#"{"$search": "chats"}"#, &[(1, 4.5)]),
            (r#"{"$search": "chat", "$language": "fr"}"#, &[(1, 4.5)]),
            (r#"{"$search": "Cat", "$caseSensitive": true}"#, &[(0, 4.050000000000001)]),
            (r#"{"$search": "cat dog"}"#, &[(0, 6.550000000000001), (1, 1.0)]),
        ],
    ),
    (
        r#"{"key": {"$**": "text"}, "weights": {"t": 10}}"#,
        r#"[{"t": "Blue skies", "u": [["skies", {"v": "SKY"}]]}, {"t": "Été blue_sky", "language": "none"}]"#,
        &[
            (r#"{"$search": "sky"}"#, &[(0, 9.6)]),
            (r#"{"$search": "ete"}"#, &[(1, 7.5)]),
            (r#"{"$search": "\"blue sky\" skies"}"#, &[]),
            (r#"{"$search": "été", "$diacriticSensitive": true}"#, &[(1, 7.5)]),
            (r#"{"$search": "été", "$language": "none", "$diacriticSensitive": true}"#, &[(1, 7.5)]),
            (r#"{"$search": "-blue sky"}"#, &[]),
        ],
    ),
    (
        r#"{"key": {"a": "text"}, "default_language": "tr"}"#,
        r#"[{"a": "IŞIK İstanbul'da ışık"}]"#,
        &[(r#"{"$search": "ışık"}"#, &[(0, 1.25)]), (r#"{"$search": "istanbul"}"#, &[(0, 0.6666666666666666)]), (r#"{"$search": "\"IŞIK\"", "$caseSensitive": true}"#, &[(0, 1.25)])],
    ),
    (
        r#"{"key": {"a": "text"}, "textIndexVersion": 1, "language_override": "l"}"#,
        r#"[{"a": ["Été runs", "cat"], "l": "french"}, {"a": "running cat", "l": "english"}]"#,
        &[(r#"{"$search": "run"}"#, &[(0, 0.75), (1, 0.75)]), (r#"{"$search": "cat"}"#, &[(0, 1.1), (1, 0.75)]), (r#"{"$search": "Été"}"#, &[(0, 0.75)])],
    ),
];
#[test]
fn found() {
    for (index, docs, searches) in FOUND {
        let spec = spec(index).unwrap();
        let docs = bson(&format!(r#"{{"d": {docs}}}"#));
        let mut reader = Reader::new(&spec);
        for (text, want) in searches {
            let q = search(text, &spec).unwrap();
            let mut found = vec![];
            for (i, d) in opt_items(&docs).iter().enumerate() {
                let mut scores = std::collections::BTreeMap::new();
                reader.each(&spec, d, |t, s| _ = scores.insert(t.to_string(), s)).unwrap();
                let score = q.lookup.iter().filter_map(|t| scores.get(t)).fold(0.0, |a, s| a + s);
                if score > 0.0 && q.matches(&spec, d, &mut Seen::default()) {
                    found.push((i, score));
                }
            }
            assert_eq!(&found, want, "{index} {text}");
        }
    }
}
fn opt_items(docs: &[u8]) -> Vec<&[u8]> {
    get(docs, b"d").unwrap().items().map(|d| d.v).collect()
}
#[test]
fn options() {
    let s = spec(r#"{"key": {"p": 1, "b": "text", "a": "text", "s": -1}, "weights": {"c": 3, "b": 5}, "default_language": "FR"}"#).unwrap();
    let mut o = vec![];
    let at = o.begin();
    o.raw(DOC, b"key", &s.key);
    s.write(&mut o);
    o.end(at);
    let want = r#"{"key": {"p": 1, "_fts": "text", "_ftsx": 1, "s": -1}, "weights": {"a": 1, "b": 5, "c": 3},
        "default_language": "FR", "language_override": "language", "textIndexVersion": 3}"#;
    assert_eq!(o, bson(want));
    assert_eq!(spec(want).unwrap().weights, s.weights);
    assert_eq!((s.around().0.len(), s.around().1.len()), (1, 1));
    for (json, code, msg) in [
        (r#"{"key": {"a": "text", "s": 1, "b": "text"}}"#, 67, "'text' fields in index must all be adjacent"),
        (r#"{"key": {"a": "text"}, "weights": {"a": 0}}"#, 67, "text index weight must be in the exclusive interval (0,100000) but found: 0"),
        (r#"{"key": {"a": "text"}, "default_language": "xx"}"#, 67, "default_language is not valid"),
        (r#"{"key": {"a": "text"}, "language_override": "a.b"}"#, 67, "language_override is not valid"),
        (r#"{"key": {"a": "text"}, "textIndexVersion": 4}"#, 67, "bad textIndexVersion: 4"),
    ] {
        let e = spec(json).unwrap_err();
        assert_eq!((e.code, &e.msg[..]), (code, msg));
    }
}
#[test]
fn languages() {
    let s = spec(r#"{"key": {"$**": "text"}}"#).unwrap();
    let fail = |doc: &str| terms(&s, &bson(doc)).map_err(|e| (e.code, e.msg.to_string())).unwrap_err();
    assert_eq!(fail(r#"{"a": {"language": "xx"}}"#), (17262, "language override unsupported: xx".to_string()));
    assert_eq!(fail(r#"{"language": 5}"#), (17261, "found language override field in document with non-string type".to_string()));
    let e = search(r#"{"$search": "x", "$language": "zz"}"#, &s).unwrap_err();
    assert_eq!((e.code, &e.msg[..]), (2, "unsupported language: \"zz\" for text index version 3"));
}
#[test]
fn a_table_grown_by_many_words_is_not_cleared_for_a_few() {
    let mut names = Names::default();
    for i in 0..50_000 {
        names.number(&format!("w{i}"));
    }
    // each change of language clears the list of words, and the table with it
    names.clear();
    names.number("x");
    names.clear();
    assert!(names.slots.len() <= 1024, "a table of {} places is filled with zeros for one word", names.slots.len());
    assert_eq!(names.number("x"), (0, true));
    assert_eq!(names.number("y"), (1, true));
    assert_eq!(names.number("x"), (0, false));
}
