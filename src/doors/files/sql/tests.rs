//! Whole queries.
use super::*;

fn json() -> Output {
    Output::Json { line: "\n".into() }
}
fn csv() -> Output {
    Output::Csv { line: "\n".into(), field: ",".into(), quote: "\"".into(), escape: "\"".into(), always: false }
}
fn run(sql: &str, input: Input, output: Output, range: Option<Range>, file: &str) -> Result<String, &'static str> {
    let part = |from: u64| Box::new(std::io::Cursor::new(file.as_bytes()[from as usize..].to_vec())) as Box<dyn Read + Send>;
    let mut o = vec![];
    // (the test takes any place, however many there are)
    let place = Place("test".into());
    lock(&RUNNING).push("test".into());
    let mut r = Run::new(sql, input.clone(), output, range, part(start(&input, range)), Some(part(0)), place, Duration::from_secs(60)).map_err(|e| e.code)?;
    while !r.is_over() {
        r.go_on(&mut o, 1 << 30, Instant::now() + Duration::from_secs(9)).map_err(|e| e.code)?;
    }
    Ok(String::from_utf8(o).unwrap())
}
fn used() -> Input {
    Input::Csv(Csv { head: Head::Use, ..Csv::default() })
}
const PEOPLE: &str = "name,age,City\nAnn,31,Oslo\nBo,9,\nCy,100,\"Rome, Italy\"\n";

#[test]
fn csv_files() {
    let q = |sql: &str| run(sql, used(), csv(), None, PEOPLE);
    for (sql, is) in [
        ("SELECT * FROM S3Object", "Ann,31,Oslo\nBo,9,\nCy,100,\"Rome, Italy\"\n"),
        ("SELECT s.name FROM S3Object s WHERE s.age > 30", "Ann\nCy\n"),
        ("SELECT name FROM S3Object WHERE CAST(age AS INT) BETWEEN 9 AND 31 LIMIT 1", "Ann\n"),
        ("SELECT _3, NAME FROM S3Object WHERE city LIKE '%me_ I%' OR city = ''", ",Bo\n\"Rome, Italy\",Cy\n"),
        ("SELECT COUNT(*), SUM(age), AVG(CAST(age AS FLOAT)), MIN(age), MAX(name) FROM S3Object", "3,140,46.666666666666664,9,Cy\n"),
        ("SELECT COUNT(*) FROM S3Object WHERE age > 1000", "0\n"),
        ("SELECT MAX(age) FROM S3Object WHERE age > 1000", "\n"),
        ("SELECT LOWER(name) || '-' || UPPER(city), age + 1, age / 2, age * 0.1, -age, 7 % 4 FROM S3Object LIMIT 1", "ann-OSLO,32,15,3.1,-31,3\n"),
        ("SELECT CASE WHEN age < 18 THEN 'child' ELSE 'adult' END FROM S3Object", "adult\nchild\nadult\n"),
        ("SELECT name FROM S3Object WHERE age IN (9, 100) AND NOT name = 'Bo'", "Cy\n"),
        ("SELECT SUBSTRING(name FROM 2), SUBSTRING('héllo', 0, 3), TRIM('  a '), TRIM(LEADING 'xy' FROM 'xyxab'), CHAR_LENGTH('é') FROM S3Object LIMIT 1", "nn,hé,a,ab,1\n"),
        ("SELECT NULLIF(name, 'Ann'), COALESCE(NULL, MISSING, 5) FROM S3Object LIMIT 1", ",5\n"),
        ("SELECT CAST('0.1' AS DECIMAL) + 0.2, CAST(1.99 AS INT), CAST(2.345 AS DECIMAL(5, 2)), CAST(1 AS BOOL) FROM S3Object LIMIT 1", "0.3,1,2.34,true\n"),
        ("SELECT EXTRACT(YEAR FROM DATE_ADD(month, 1, TO_TIMESTAMP('2019-12-31'))) FROM S3Object LIMIT 1", "2020\n"),
        ("SELECT name FROM S3Object LIMIT 0", ""),
        ("SELECT -(-1), -(-(-2.5)), -(-1) + 1 FROM S3Object WHERE -(-1) = 1 LIMIT 1", "1,-2.5,2\n"),
    ] {
        assert_eq!(q(sql).as_deref(), Ok(is), "{sql}");
    }
    for (sql, why) in [
        ("SELECT none FROM S3Object", "MissingHeaders"),
        ("SELECT name.x FROM S3Object", "InvalidKeyPath"),
        ("SELECT \"NAME\" FROM S3Object", "MissingHeaders"),
        ("SELECT CAST(name AS INT) FROM S3Object", "CastFailed"),
        ("SELECT TO_TIMESTAMP(name) FROM S3Object", "ValueParseFailure"),
        ("SELECT 1 / 0 FROM S3Object", "ExternalEvalException"),
        ("SELECT CAST('1e400' AS FLOAT) FROM S3Object", "CastFailed"),
        ("SELECT * FROM S3Object[*].a", "InvalidKeyPath"),
        ("SELECT * FROM S3Object WHERE name LIKE 'a' ESCAPE 'ab'", "EvaluatorLikePatternInvalidEscapeSequence"),
    ] {
        assert_eq!(q(sql), Err(why), "{sql}");
    }
    assert_eq!(run("SELECT a FROM S3Object", used(), csv(), None, "a,A\n1,2\n"), Err("AmbiguousFieldName"));
    assert_eq!(run("SELECT s.\"A\" FROM S3Object s", used(), json(), None, "a,A\n1,2\n").as_deref(), Ok("{\"A\":\"2\"}\n"));
    assert_eq!(run("SELECT * FROM S3Object", Input::Csv(Csv::default()), json(), None, "\u{feff}a,A\n1,2,\n").as_deref(), Ok("{\"_1\":\"a\",\"_2\":\"A\"}\n{\"_1\":\"1\",\"_2\":\"2\",\"_3\":\"\"}\n"));
    assert_eq!(run("SELECT _2 FROM S3Object", Input::Csv(Csv { head: Head::Ignore, ..Csv::default() }), json(), None, "a,A\n1\n").as_deref(), Ok("{}\n"));
    // in whatever order the rows come, and a cell without anything in it is no value
    for rows in ["9\n10\n5x\n\" \"\n", "5x\n\" \"\n10\n9\n", "\" \"\n10\n5x\n9\n"] {
        assert_eq!(run("SELECT MIN(v), MAX(v) FROM S3Object", used(), csv(), None, &format!("v\n{rows}")).as_deref(), Ok("9,5x\n"), "{rows}");
    }
    // times go by the moment, not by how they are written
    let rows = "t\n2020-01-01T10:00:00+05:00\n2020-01-01T08:00:00Z\n2019-12-31T23:00:00-08:00\n";
    assert_eq!(run("SELECT MIN(TO_TIMESTAMP(t)), MAX(TO_TIMESTAMP(t)) FROM S3Object", used(), csv(), None, rows).as_deref(), Ok("2020-01-01T10:00:00+05:00,2020-01-01T08:00:00Z\n"));
    // (an empty file has nothing, and that is no error)
    assert_eq!(run("SELECT COUNT(*) FROM S3Object", used(), csv(), None, "").as_deref(), Ok("0\n"));
}
#[test]
fn json_files() {
    let q = |sql: &str, file: &str| run(sql, Input::Json { lines: true }, json(), None, file);
    // the example of Amazon's manual
    let rules = "{\"Rules\":[{\"id\":\"1\"},{\"expr\":\"y > x\"},{\"id\":\"2\",\"expr\":\"z = DEBUG\"}]}\n{\"created\":\"June 27\",\"modified\":\"July 6\"}";
    assert_eq!(q("SELECT id FROM S3Object[*].Rules[*].id", rules).as_deref(), Ok("{\"id\":\"1\"}\n{}\n{\"id\":\"2\"}\n{}\n"));
    assert_eq!(q("SELECT id FROM S3Object[*].Rules[*].id WHERE id IS NOT MISSING", rules).as_deref(), Ok("{\"id\":\"1\"}\n{\"id\":\"2\"}\n"));
    let shop = "{\"n\":1,\"who\":{\"Name\":\"Ann\"},\"items\":[{\"p\":1.50},{\"p\":2}]}\n{\"n\":2,\"who\":null,\"items\":[]}\n";
    for (sql, is) in [
        ("SELECT * FROM S3Object", shop),
        ("SELECT s.who.name, s.items[1].p FROM S3Object s", "{\"name\":\"Ann\",\"p\":2}\n{}\n"),
        ("SELECT SUM(p) FROM S3Object[*].items[*].p", "{\"_1\":3.50}\n"),
        ("SELECT _1.p FROM S3Object[*].items[*] WHERE _1.p >= 2", "{\"p\":2}\n"),
        ("SELECT i.p AS price FROM S3Object[*].items[0] i", "{\"price\":1.50}\n{}\n"),
        ("SELECT COUNT(*) FROM S3Object[*].*", "{\"_1\":6}\n"),
        ("SELECT s.n FROM S3Object s WHERE s.who IS NULL AND s.who IS NOT MISSING", "{\"n\":2}\n"),
        ("SELECT s.who FROM S3Object s LIMIT 1", "{\"who\":{\"Name\":\"Ann\"}}\n"),
    ] {
        assert_eq!(q(sql, shop).as_deref(), Ok(is), "{sql}");
    }
    assert_eq!(q("SELECT _1.a FROM S3Object[*][*]", "[{\"a\":1}, {\"a\":2}]").as_deref(), Ok("{\"a\":1}\n{\"a\":2}\n"));
    assert_eq!(q("SELECT * FROM S3Object", "[1]").as_deref(), Ok("{\"_1\":[1]}\n"));
    for broken in ["{\"a\":1", "{\"a\" 1}", "{\"a\":[1 2]}", "{a:1}", "]", "{\"a\":1}}", ","] {
        assert_eq!(q("SELECT * FROM S3Object", broken), Err("JSONParsingError"), "{broken}");
        assert_eq!(q("SELECT * FROM S3Object[*].a[*]", broken), Err("JSONParsingError"), "{broken}");
    }
    // a list may be larger than a record, and what the path passes over too
    let large = format!("{{\"skip\":\"{}\",\"all\":[{}1]}}", "x".repeat(3 << 20), "1,".repeat(1 << 20));
    assert_eq!(q("SELECT SUM(x) FROM S3Object[*].\"all\"[*] x", &large).as_deref(), Ok("{\"_1\":1048577}\n"));
    assert_eq!(q("SELECT * FROM S3Object", &large), Err("OverMaxRecordSize"));
    assert_eq!(run("SELECT * FROM S3Object", Input::Json { lines: true }, csv(), None, shop).as_deref(), Ok("1,\"{\"\"Name\"\":\"\"Ann\"\"}\",\"[{\"\"p\"\":1.50},{\"\"p\"\":2}]\"\n2,,[]\n"));
}
#[test]
fn ranges_make_the_whole() {
    let lines: String = (0..200).map(|i| format!("{i},{}\r\n", "x".repeat(i % 7))).collect();
    let docs: String = (0..200).map(|i| format!("{{\"_1\":{i}}}\n")).collect();
    for (input, file) in [(Input::Csv(Csv { line: b"\r\n".into(), ..Csv::default() }), &lines), (Input::Csv(Csv::default()), &lines), (Input::Json { lines: true }, &docs)] {
        for size in [1, 7, 10, 64, 999, 5000] {
            let all: String = (0..file.len() as u64).step_by(size).map(|from| run("SELECT _1 FROM S3Object", input.clone(), csv(), Some(Range { from, to: from + size as u64 - 1 }), file).unwrap()).collect();
            assert!(all == (0..200).map(|i| format!("{i}\n")).collect::<String>(), "{input:?} {size}");
        }
    }
    let names = run("SELECT age FROM S3Object", used(), csv(), Some(Range { from: 20, to: 99 }), PEOPLE);
    assert_eq!(names.as_deref(), Ok("9\n100\n"));
}
