//! Reads the SQL that S3 Select has: SELECT .. FROM S3Object .. WHERE .. LIMIT .., on one file. What S3 doesn't have there, such as GROUP BY
//! and JOIN, is refused by its name.
use super::time::Unit;
use super::value::Kind;
use super::{Done, bad};

/// Longer or larger queries than these are refused: a query runs on each line of a file.
const LONGEST: usize = 256 << 10;
const MOST_PARTS: usize = 2000;
const DEEPEST: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// A field, and whether its letters have to be just so.
    Key(String, bool),
    Index(usize),
    /// `[*]`: of a list.
    Each,
    /// `.*`: of an object.
    Fields,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sum {
    Count,
    Sum,
    Avg,
    Min,
    Max,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Func {
    Coalesce,
    NullIf,
    Length,
    Lower,
    Upper,
    Substring,
    /// From the beginning, from the end.
    Trim(bool, bool),
    DateAdd(Unit),
    DateDiff(Unit),
    Extract(Unit),
    ToString,
    ToTimestamp,
    Now,
}
#[derive(Debug)]
pub enum Expr {
    Null,
    Missing,
    Bool(bool),
    Text(String),
    Number(String),
    /// A place in the record. Empty: all of it.
    Path(Vec<Step>),
    Not(Box<Expr>),
    Minus(Box<Expr>),
    /// All or any of them.
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Joined(Vec<Expr>),
    Reckon(u8, Box<Expr>, Box<Expr>),
    Compare(Cmp, Box<Expr>, Box<Expr>),
    Between(Box<Expr>, Box<Expr>, Box<Expr>),
    In(Box<Expr>, Vec<Expr>),
    Like(Box<Expr>, Box<Expr>, Option<Box<Expr>>),
    IsNull(Box<Expr>),
    IsMissing(Box<Expr>),
    Cast(Box<Expr>, Kind),
    /// What is compared with each, the pairs, and what else.
    Case(Option<Box<Expr>>, Vec<(Expr, Expr)>, Option<Box<Expr>>),
    Call(Func, Vec<Expr>),
    /// The number of a sum over all records (Query::sums).
    Sum(usize),
}
#[derive(Debug)]
pub struct Item {
    pub what: Expr,
    pub name: String,
}
#[derive(Debug)]
pub struct Query {
    /// None: all fields.
    pub items: Option<Vec<Item>>,
    pub path: Vec<Step>,
    /// How the record may be called.
    pub alias: String,
    pub filter: Option<Expr>,
    pub limit: Option<u64>,
    /// Sums, with what they are of. None: COUNT(*).
    pub sums: Vec<(Sum, Option<Expr>)>,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    /// And whether it stood in quotes.
    Word(String, bool),
    Text(String),
    Number(String),
    Sign(&'static str),
    End,
}
fn tokens(sql: &str) -> Done<Vec<Token>> {
    const SIGNS: [&str; 24] = ["<=", ">=", "<>", "!=", "||", "==", "(", ")", "[", "]", ",", ".", "*", "+", "-", "/", "%", "<", ">", "=", ";", "@", "{", "}"];
    let (mut all, mut s) = (vec![], sql);
    loop {
        s = s.trim_start();
        if let Some(r) = s.strip_prefix("--") {
            s = r.split_once('\n').map_or("", |r| r.1);
            continue;
        }
        let Some(c) = s.chars().next() else { break };
        // (a quote inside is written twice)
        let quoted = |q: char| -> Done<(String, usize)> {
            let (mut o, mut i) = (String::new(), 1);
            loop {
                let Some(n) = s[i..].find(q) else { return bad("LexerInvalidLiteral", format!("A {q} in the query has no other one to end it.")) };
                o.push_str(&s[i..i + n]);
                i += n + 1;
                if !s[i..].starts_with(q) {
                    return Ok((o, i));
                }
                o.push(q);
                i += 1;
            }
        };
        let (t, n) = match c {
            '\'' => quoted('\'').map(|(t, n)| (Token::Text(t), n))?,
            '"' | '`' => quoted(c).map(|(t, n)| (Token::Word(t, true), n))?,
            c if c.is_alphabetic() || c == '_' || c == '$' => {
                let n = s.find(|c: char| !c.is_alphanumeric() && c != '_' && c != '$').unwrap_or(s.len());
                (Token::Word(s[..n].into(), false), n)
            }
            c if c.is_ascii_digit() || c == '.' && s[1..].starts_with(|c: char| c.is_ascii_digit()) => {
                let b = s.as_bytes();
                let run = |mut i: usize| {
                    while b.get(i).is_some_and(u8::is_ascii_digit) {
                        i += 1;
                    }
                    i
                };
                let mut n = run(0);
                if b.get(n) == Some(&b'.') {
                    n = run(n + 1);
                }
                if matches!(b.get(n), Some(b'e' | b'E')) {
                    let at = n + 1 + matches!(b.get(n + 1), Some(b'+' | b'-')) as usize;
                    if run(at) > at {
                        n = run(at);
                    }
                }
                if s[n..].starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                    let word: String = s.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '.')).take(40).collect();
                    return bad("LexerInvalidLiteral", format!("\"{word}\" in the query is no number."));
                }
                (Token::Number(s[..n].into()), n)
            }
            c => {
                let Some(g) = SIGNS.iter().find(|g| s.starts_with(**g)) else { return bad("LexerInvalidChar", format!("The query has a \"{}\" that means nothing there.", c.escape_default())) };
                (Token::Sign(g), g.len())
            }
        };
        all.push(t);
        s = &s[n..];
    }
    all.push(Token::End);
    Ok(all)
}

struct Parser {
    all: Vec<Token>,
    at: usize,
    parts: usize,
    deep: usize,
    sums: Vec<(Sum, Option<Expr>)>,
    /// A sum may stand here.
    may_sum: bool,
}
pub fn read(sql: &str) -> Done<Query> {
    if sql.len() > LONGEST {
        return bad("ExpressionTooLong", "A query can have 256 KB.");
    }
    let mut p = Parser { all: tokens(sql)?, at: 0, parts: 0, deep: 0, sums: vec![], may_sum: false };
    p.query()
}
const RESERVED: [&str; 34] = [
    "select", "from", "where", "limit", "group", "order", "having", "join", "union", "and", "or", "not", "between", "in", "like", "escape", "is", "null", "missing", "as", "case", "when", "then", "else", "end", "true",
    "false", "cast", "distinct", "on", "inner", "left", "right", "offset",
];
impl Parser {
    fn peek(&self) -> &Token {
        &self.all[self.at]
    }
    fn next(&mut self) -> Token {
        let t = self.all[self.at].clone();
        if self.at + 1 < self.all.len() {
            self.at += 1;
        }
        t
    }
    fn is_word(&self, at: usize, w: &str) -> bool {
        matches!(self.all.get(at), Some(Token::Word(s, false)) if s.eq_ignore_ascii_case(w))
    }
    fn word(&mut self, w: &str) -> bool {
        let yes = self.is_word(self.at, w);
        self.at += yes as usize;
        yes
    }
    fn sign(&mut self, s: &str) -> bool {
        let yes = matches!(self.peek(), Token::Sign(x) if *x == s);
        self.at += yes as usize;
        yes
    }
    fn here(&self) -> String {
        match self.peek() {
            Token::Word(s, _) | Token::Number(s) => format!("\"{}\"", s.chars().take(40).collect::<String>()),
            Token::Text(s) => format!("'{}'", s.chars().take(40).collect::<String>()),
            Token::Sign(s) => format!("\"{s}\""),
            Token::End => "the end".into(),
        }
    }
    fn unexpected<T>(&self, wanted: &str) -> Done<T> {
        const NOT: [&str; 9] = ["group", "order", "having", "join", "union", "distinct", "offset", "inner", "left"];
        if let Token::Word(w, false) = self.peek()
            && NOT.iter().any(|n| n.eq_ignore_ascii_case(w))
        {
            return bad("ParseUnsupportedSyntax", format!("{} is not a part of the SQL for files: there are SELECT, FROM, WHERE and LIMIT.", w.to_ascii_uppercase()));
        }
        bad("ParseUnexpectedToken", format!("The query has {} where it should have {wanted}.", self.here()))
    }
    fn need(&mut self, s: &str) -> Done<()> {
        if self.sign(s) { Ok(()) } else { self.unexpected(&format!("\"{s}\"")) }
    }
    fn need_word(&mut self, w: &str) -> Done<()> {
        if self.word(w) { Ok(()) } else { self.unexpected(w) }
    }

    fn query(&mut self) -> Done<Query> {
        self.need_word("SELECT")?;
        let mut items: Option<Vec<(Expr, Option<String>)>> = Some(vec![]);
        // (`alias.*` is all of it, too)
        let all_of = matches!((&self.all.get(self.at), &self.all.get(self.at + 1), &self.all.get(self.at + 2)), (Some(Token::Word(..)), Some(Token::Sign(".")), Some(Token::Sign("*")))).then(|| self.next());
        if let Some(Token::Word(w, _)) = &all_of {
            self.at += 2;
            // checked against the alias below
            items = None;
            let q = self.rest(items, Some(w.clone()))?;
            return Ok(q);
        }
        if self.sign("*") {
            items = None;
        } else {
            self.may_sum = true;
            loop {
                let e = self.expr()?;
                let name = if self.word("AS") { Some(self.name("a name")?) } else { self.maybe_name() };
                items.as_mut().unwrap().push((e, name));
                if !self.sign(",") {
                    break;
                }
                if matches!(self.peek(), Token::Sign("*")) {
                    return bad("ParseAsteriskIsNotAloneInSelectList", "A * stands alone behind SELECT.");
                }
            }
            self.may_sum = false;
        }
        self.rest(items, None)
    }
    fn name(&mut self, what: &str) -> Done<String> {
        match self.peek().clone() {
            Token::Word(s, q) if q || !RESERVED.iter().any(|r| r.eq_ignore_ascii_case(&s)) => {
                self.at += 1;
                Ok(s)
            }
            _ => self.unexpected(what),
        }
    }
    fn maybe_name(&mut self) -> Option<String> {
        if matches!(self.peek(), Token::Word(..)) { self.name("").ok() } else { None }
    }
    /// All from FROM on. `of`: what stood before `.*`.
    fn rest(&mut self, items: Option<Vec<(Expr, Option<String>)>>, of: Option<String>) -> Done<Query> {
        if !self.word("FROM") {
            return if *self.peek() == Token::End { bad("ParseSelectMissingFrom", "The query has no FROM: write FROM S3Object.") } else { self.unexpected("FROM") };
        }
        if !self.word("S3Object") {
            return bad("InvalidDataSource", "What a query reads is called S3Object: SELECT * FROM S3Object.");
        }
        let mut path = self.steps()?;
        if path.first().is_some_and(|s| *s != Step::Each) {
            return bad("InvalidKeyPath", "A path begins with S3Object[*], as in FROM S3Object[*].orders[*].");
        }
        // (the first star stands for the documents of the file)
        let short = path.is_empty();
        if !short {
            path.remove(0);
        }
        let given = if self.word("AS") { Some(self.name("a name")?) } else { self.maybe_name() };
        // (without a name of its own a record is called as the last part of its path)
        let alias = given.unwrap_or_else(|| match path.last() {
            _ if short => "S3Object".into(),
            Some(Step::Key(k, _)) => k.clone(),
            None => "S3Object".into(),
            _ => "_1".into(),
        });
        if of.is_some_and(|o| !o.eq_ignore_ascii_case(&alias)) {
            return bad("InvalidTableAlias", "What stands before .* is not what the query calls the file.");
        }
        let filter = if self.word("WHERE") { Some(self.expr()?) } else { None };
        let limit = if self.word("LIMIT") {
            if self.sign("-") {
                return bad("EvaluatorNegativeLimit", "LIMIT can't be negative.");
            }
            match self.next() {
                Token::Number(n) if n.bytes().all(|c| c.is_ascii_digit()) => Some(n.parse().unwrap_or(u64::MAX)),
                _ => return bad("ParseExpectedNumber", "Behind LIMIT stands a whole number."),
            }
        } else {
            None
        };
        self.sign(";");
        if *self.peek() != Token::End {
            return self.unexpected("its end");
        }
        // names are looked for once it is known what the record is called
        let mut filter = filter;
        filter.iter_mut().for_each(|e| unnamed(e, &alias));
        let mut sums = std::mem::take(&mut self.sums);
        let items = items.map(|all| {
            all.into_iter()
                .enumerate()
                .map(|(i, (mut what, name))| {
                    unnamed(&mut what, &alias);
                    let name = name.unwrap_or_else(|| match &what {
                        Expr::Path(p) => match p.last() {
                            Some(Step::Key(k, _)) => k.clone(),
                            None => alias.clone(),
                            _ => format!("_{}", i + 1),
                        },
                        _ => format!("_{}", i + 1),
                    });
                    Item { what, name }
                })
                .collect::<Vec<_>>()
        });
        sums.iter_mut().filter_map(|s| s.1.as_mut()).for_each(|e| unnamed(e, &alias));
        if !sums.is_empty() && items.iter().flatten().any(|i| reads(&i.what)) {
            return bad("UnsupportedSqlStructure", "A query that sums up can't also name fields of single records: that would take GROUP BY, which there is none of.");
        }
        Ok(Query { items, path, alias, filter, limit, sums })
    }
    /// What may follow a name: .name, ['name'], [3], [*] and .*
    fn steps(&mut self) -> Done<Vec<Step>> {
        let mut o = vec![];
        loop {
            self.count()?;
            if self.sign(".") {
                match self.next() {
                    Token::Word(w, q) => o.push(Step::Key(w, q)),
                    Token::Sign("*") => o.push(Step::Fields),
                    _ => return bad("ParseInvalidPathComponent", "Behind the point of a path stands a name."),
                }
            } else if self.sign("[") {
                match self.next() {
                    Token::Text(w) => o.push(Step::Key(w, true)),
                    Token::Sign("*") => o.push(Step::Each),
                    Token::Number(n) if n.parse::<usize>().is_ok() => o.push(Step::Index(n.parse().unwrap())),
                    _ => return bad("ParseInvalidPathComponent", "In the brackets of a path stands a number from 0, a name in ' or a star."),
                }
                self.need("]")?;
            } else {
                return Ok(o);
            }
        }
    }

    // ---- expressions, the loosest first ----

    fn count(&mut self) -> Done<()> {
        self.parts += 1;
        if self.parts > MOST_PARTS { bad("MaxOperatorsExceeded", "The query has too many parts.") } else { Ok(()) }
    }
    fn expr(&mut self) -> Done<Expr> {
        self.deep += 1;
        if self.deep > DEEPEST {
            return bad("MaxOperatorsExceeded", "The query has too many brackets inside each other.");
        }
        let mut all = vec![self.and()?];
        while self.word("OR") {
            all.push(self.and()?);
        }
        self.deep -= 1;
        Ok(if all.len() == 1 { all.pop().unwrap() } else { Expr::Or(all) })
    }
    fn and(&mut self) -> Done<Expr> {
        let mut all = vec![self.not()?];
        while self.word("AND") {
            all.push(self.not()?);
        }
        Ok(if all.len() == 1 { all.pop().unwrap() } else { Expr::And(all) })
    }
    fn not(&mut self) -> Done<Expr> {
        let mut no = false;
        while self.word("NOT") {
            self.count()?;
            no = !no;
        }
        let e = self.compared()?;
        Ok(if no { Expr::Not(e.into()) } else { e })
    }
    fn compared(&mut self) -> Done<Expr> {
        let mut a = self.sum()?;
        loop {
            self.count()?;
            const ALL: [(&str, Cmp); 8] = [("=", Cmp::Eq), ("==", Cmp::Eq), ("!=", Cmp::Ne), ("<>", Cmp::Ne), ("<", Cmp::Lt), ("<=", Cmp::Le), (">", Cmp::Gt), (">=", Cmp::Ge)];
            if let Token::Sign(s) = self.peek()
                && let Some((_, c)) = ALL.iter().find(|c| c.0 == *s)
            {
                self.at += 1;
                a = Expr::Compare(*c, a.into(), self.sum()?.into());
                continue;
            }
            if self.word("IS") {
                let no = self.word("NOT");
                a = if self.word("NULL") {
                    Expr::IsNull(a.into())
                } else if self.word("MISSING") {
                    Expr::IsMissing(a.into())
                } else {
                    return self.unexpected("NULL or MISSING");
                };
                a = if no { Expr::Not(a.into()) } else { a };
                continue;
            }
            let no = self.is_word(self.at, "NOT") && ["BETWEEN", "IN", "LIKE"].iter().any(|w| self.is_word(self.at + 1, w));
            self.at += no as usize;
            a = if self.word("BETWEEN") {
                let b = self.sum()?;
                self.need_word("AND")?;
                Expr::Between(a.into(), b.into(), self.sum()?.into())
            } else if self.word("IN") {
                let end = if self.sign("[") { "]" } else { self.need("(").map(|()| ")")? };
                let mut all = vec![self.expr()?];
                while self.sign(",") {
                    all.push(self.expr()?);
                }
                self.need(end)?;
                Expr::In(a.into(), all)
            } else if self.word("LIKE") {
                let b = self.sum()?;
                let escape = if self.word("ESCAPE") { Some(self.sum()?.into()) } else { None };
                Expr::Like(a.into(), b.into(), escape)
            } else {
                return Ok(a);
            };
            a = if no { Expr::Not(a.into()) } else { a };
        }
    }
    fn sum(&mut self) -> Done<Expr> {
        let mut a = self.product()?;
        loop {
            self.count()?;
            if self.sign("||") {
                let mut all = vec![a, self.product()?];
                while self.sign("||") {
                    all.push(self.product()?);
                }
                a = Expr::Joined(all);
            } else if self.sign("+") {
                a = Expr::Reckon(b'+', a.into(), self.product()?.into());
            } else if self.sign("-") {
                a = Expr::Reckon(b'-', a.into(), self.product()?.into());
            } else {
                return Ok(a);
            }
        }
    }
    fn product(&mut self) -> Done<Expr> {
        let mut a = self.single()?;
        loop {
            self.count()?;
            let op = match self.peek() {
                Token::Sign("*") => b'*',
                Token::Sign("/") => b'/',
                Token::Sign("%") => b'%',
                _ => return Ok(a),
            };
            self.at += 1;
            a = Expr::Reckon(op, a.into(), self.single()?.into());
        }
    }
    fn single(&mut self) -> Done<Expr> {
        self.count()?;
        let mut minus = false;
        loop {
            if self.sign("-") {
                minus = !minus;
            } else if !self.sign("+") {
                break;
            }
            self.count()?;
        }
        let e = self.plain()?;
        Ok(match (minus, e) {
            (true, Expr::Number(n)) => Expr::Number(n.strip_prefix('-').map_or_else(|| format!("-{n}"), str::to_string)),
            (true, e) => Expr::Minus(e.into()),
            (_, e) => e,
        })
    }
    fn plain(&mut self) -> Done<Expr> {
        let calls = matches!(self.all.get(self.at + 1), Some(Token::Sign("(")));
        match self.peek().clone() {
            Token::Text(s) => {
                self.at += 1;
                Ok(Expr::Text(s))
            }
            Token::Number(n) => {
                self.at += 1;
                Ok(Expr::Number(n))
            }
            Token::Sign("(") => {
                self.at += 1;
                let e = self.expr()?;
                self.need(")")?;
                Ok(e)
            }
            Token::Word(w, false) if calls => {
                self.at += 2;
                self.call(&w.to_ascii_uppercase())
            }
            Token::Word(w, false) if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(&w)) => {
                let e = match &w.to_ascii_lowercase()[..] {
                    "null" => Expr::Null,
                    "missing" => Expr::Missing,
                    "true" => Expr::Bool(true),
                    "false" => Expr::Bool(false),
                    "case" => {
                        self.at += 1;
                        return self.case();
                    }
                    "from" => return bad("ParseEmptySelect", "The query doesn't say what to SELECT."),
                    _ => return self.unexpected("a value"),
                };
                self.at += 1;
                Ok(e)
            }
            Token::Word(w, q) => {
                self.at += 1;
                let mut path = vec![Step::Key(w, q)];
                path.extend(self.steps()?);
                if path.iter().any(|s| matches!(s, Step::Each | Step::Fields)) {
                    return bad("ParseInvalidContextForWildcardInSelectList", "A star in a path stands only behind FROM.");
                }
                Ok(Expr::Path(path))
            }
            _ => self.unexpected("a value"),
        }
    }
    fn case(&mut self) -> Done<Expr> {
        let of = if self.is_word(self.at, "WHEN") { None } else { Some(self.expr()?.into()) };
        let mut all = vec![];
        while self.word("WHEN") {
            let a = self.expr()?;
            self.need_word("THEN")?;
            all.push((a, self.expr()?));
        }
        if all.is_empty() {
            return bad("ParseExpectedWhenClause", "CASE needs a WHEN.");
        }
        let other = if self.word("ELSE") { Some(self.expr()?.into()) } else { None };
        self.need_word("END")?;
        Ok(Expr::Case(of, all, other))
    }
    fn unit(&mut self) -> Done<Unit> {
        match self.next() {
            Token::Word(w, false) if Unit::named(&w).is_some() => Ok(Unit::named(&w).unwrap()),
            _ => bad("ParseExpectedDatePart", "A part of a time is wanted here: YEAR, MONTH, DAY, HOUR, MINUTE, SECOND, TIMEZONE_HOUR or TIMEZONE_MINUTE."),
        }
    }
    /// What is between the brackets, with commas, and the closing one.
    fn arguments(&mut self) -> Done<Vec<Expr>> {
        let mut all = vec![];
        if self.sign(")") {
            return Ok(all);
        }
        loop {
            all.push(self.expr()?);
            if !self.sign(",") {
                break;
            }
        }
        self.need(")")?;
        Ok(all)
    }
    /// Behind the opening bracket of a function.
    fn call(&mut self, name: &str) -> Done<Expr> {
        let sum = match name {
            "COUNT" => Some(Sum::Count),
            "SUM" => Some(Sum::Sum),
            "AVG" => Some(Sum::Avg),
            "MIN" => Some(Sum::Min),
            "MAX" => Some(Sum::Max),
            _ => None,
        };
        if let Some(s) = sum {
            if !std::mem::take(&mut self.may_sum) {
                return bad("UnsupportedSqlStructure", format!("{name} can only stand behind SELECT, and not inside another sum."));
            }
            let of = if self.sign("*") {
                if s != Sum::Count {
                    return bad("ParseUnsupportedCallWithStar", "Only COUNT takes a *.");
                }
                None
            } else {
                Some(self.expr()?)
            };
            if matches!(self.peek(), Token::Sign(",")) {
                return bad("ParseNonUnaryAgregateFunctionCall", format!("{name} takes one value."));
            }
            self.need(")")?;
            self.may_sum = true;
            self.sums.push((s, of));
            return Ok(Expr::Sum(self.sums.len() - 1));
        }
        let (f, least, most) = match name {
            "CAST" => {
                let e = self.expr()?;
                self.need_word("AS")?;
                let k = self.kind()?;
                self.need(")")?;
                return Ok(Expr::Cast(e.into(), k));
            }
            "EXTRACT" => {
                let u = self.unit()?;
                self.need_word("FROM")?;
                let e = self.expr()?;
                self.need(")")?;
                return Ok(Expr::Call(Func::Extract(u), vec![e]));
            }
            "DATE_ADD" | "DATE_DIFF" => {
                let u = self.unit()?;
                if matches!(u, Unit::ZoneHour | Unit::ZoneMinute) {
                    return bad("ParseExpectedDatePart", format!("{name} doesn't reckon with time zones."));
                }
                self.need(",")?;
                (if name == "DATE_ADD" { Func::DateAdd(u) } else { Func::DateDiff(u) }, 2, 2)
            }
            "TRIM" => return self.trim(),
            "SUBSTRING" => {
                let mut all = vec![self.expr()?];
                for word in ["FROM", "FOR"] {
                    if self.sign(",") || self.word(word) {
                        all.push(self.expr()?);
                    }
                }
                self.need(")")?;
                if all.len() < 2 {
                    return bad("EvaluatorInvalidArguments", "SUBSTRING needs to know from where.");
                }
                return Ok(Expr::Call(Func::Substring, all));
            }
            "COALESCE" => (Func::Coalesce, 1, usize::MAX),
            "NULLIF" => (Func::NullIf, 2, 2),
            "CHAR_LENGTH" | "CHARACTER_LENGTH" => (Func::Length, 1, 1),
            "LOWER" => (Func::Lower, 1, 1),
            "UPPER" => (Func::Upper, 1, 1),
            "TO_STRING" => (Func::ToString, 2, 2),
            "TO_TIMESTAMP" => (Func::ToTimestamp, 1, 1),
            "UTCNOW" => (Func::Now, 0, 0),
            _ => return bad("UnsupportedFunction", format!("There is no function {}.", name.chars().take(40).collect::<String>())),
        };
        let all = self.arguments()?;
        if all.len() < least || all.len() > most {
            return bad("EvaluatorInvalidArguments", format!("{name} has another number of values."));
        }
        Ok(Expr::Call(f, all))
    }
    /// TRIM([[LEADING | TRAILING | BOTH] [letters] FROM] text)
    fn trim(&mut self) -> Done<Expr> {
        let sides = [("LEADING", (true, false)), ("TRAILING", (false, true)), ("BOTH", (true, true))];
        let side = sides.iter().find(|s| self.is_word(self.at, s.0) && !matches!(self.all.get(self.at + 1), Some(Token::Sign(")" | "."))));
        self.at += side.is_some() as usize;
        let (a, b) = side.map_or((true, true), |s| s.1);
        let mut all = vec![];
        if !self.word("FROM") {
            all.push(self.expr()?);
            if !self.word("FROM") {
                self.need(")")?;
                return Ok(Expr::Call(Func::Trim(a, b), all));
            }
        }
        // (the text first, then the letters)
        all.insert(0, self.expr()?);
        self.need(")")?;
        Ok(Expr::Call(Func::Trim(a, b), all))
    }
    fn kind(&mut self) -> Done<Kind> {
        let Token::Word(w, false) = self.next() else { return bad("ParseExpectedTypeName", "Behind AS stands the name of a type.") };
        let mut sizes = vec![];
        if self.sign("(") {
            loop {
                match self.next() {
                    Token::Number(n) if n.parse::<i32>().is_ok_and(|n| n <= 1000) => sizes.push(n.parse::<i32>().unwrap()),
                    _ => return bad("ParseInvalidTypeParam", "The size of a type is a whole number."),
                }
                if !self.sign(",") {
                    break;
                }
            }
            self.need(")")?;
        }
        Ok(match &w.to_ascii_uppercase()[..] {
            "BOOL" | "BOOLEAN" => Kind::Bool,
            "INT" | "INTEGER" | "BIGINT" | "SMALLINT" => Kind::Int,
            "STRING" | "VARCHAR" | "CHAR" | "TEXT" => Kind::Str,
            "FLOAT" | "DOUBLE" | "REAL" => Kind::Float,
            "DECIMAL" | "NUMERIC" => Kind::Dec(sizes.first().map(|_| sizes.get(1).copied().unwrap_or(0))),
            "TIMESTAMP" => Kind::Time,
            _ => return bad("InvalidDataType", format!("There is no type {}: they are BOOL, INTEGER, STRING, FLOAT, DECIMAL and TIMESTAMP.", w.chars().take(40).collect::<String>())),
        })
    }
}
/// Calls `f` with each part of an expression that is one itself.
pub(super) fn parts<'a>(e: &'a mut Expr, f: &mut dyn FnMut(&'a mut Expr)) {
    use Expr::*;
    match e {
        Null | Missing | Bool(_) | Text(_) | Number(_) | Path(_) | Sum(_) => {}
        Not(a) | Minus(a) | IsNull(a) | IsMissing(a) | Cast(a, _) => f(a),
        And(l) | Or(l) | Joined(l) | Call(_, l) => l.iter_mut().for_each(f),
        Reckon(_, a, b) | Compare(_, a, b) => [a, b].into_iter().for_each(|x| f(x)),
        Between(a, b, c) => [a, b, c].into_iter().for_each(|x| f(x)),
        In(a, l) => {
            f(a);
            l.iter_mut().for_each(f)
        }
        Like(a, b, c) => {
            [a, b].into_iter().for_each(|x| f(x));
            c.iter_mut().for_each(|x| f(x))
        }
        Case(a, l, b) => {
            a.iter_mut().for_each(|x| f(x));
            l.iter_mut().for_each(|(x, y)| {
                f(x);
                f(y)
            });
            b.iter_mut().for_each(|x| f(x))
        }
    }
}
/// Takes the name of the record away from the beginning of paths.
fn unnamed(e: &mut Expr, alias: &str) {
    if let Expr::Path(p) = e
        && matches!(p.first(), Some(Step::Key(k, _)) if k.eq_ignore_ascii_case(alias))
    {
        p.remove(0);
    }
    parts(e, &mut |x| unnamed(x, alias));
}
/// Does it look at a record itself?
fn reads(e: &Expr) -> bool {
    use Expr::*;
    match e {
        Path(_) => true,
        Null | Missing | Bool(_) | Text(_) | Number(_) | Sum(_) => false,
        Not(a) | Minus(a) | IsNull(a) | IsMissing(a) | Cast(a, _) => reads(a),
        And(l) | Or(l) | Joined(l) | Call(_, l) => l.iter().any(reads),
        Reckon(_, a, b) | Compare(_, a, b) => reads(a) || reads(b),
        Between(a, b, c) => reads(a) || reads(b) || reads(c),
        In(a, l) => reads(a) || l.iter().any(reads),
        Like(a, b, c) => reads(a) || reads(b) || c.as_ref().is_some_and(|c| reads(c)),
        Case(a, l, b) => [a, b].iter().any(|x| x.as_ref().is_some_and(|x| reads(x))) || l.iter().any(|(x, y)| reads(x) || reads(y)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn code(s: &str) -> &'static str {
        read(s).map_or_else(|e| e.code, |_| "")
    }
    #[test]
    fn queries() {
        for good in [
            "select * from s3object",
            "SELECT s.* FROM S3Object AS s WHERE s._1 = 'a''b' LIMIT 5;",
            "SELECT _1, s.\"Total\" total, a.b['c d'][0].e FROM S3Object[*].x.y[*] s -- a word\n WHERE NOT a IN (1, 2) AND b NOT LIKE '%x' ESCAPE '!'",
            "SELECT COUNT(*), SUM(CAST(_1 AS INT)) / COUNT(_1) FROM S3Object",
            "SELECT CASE x WHEN 1 THEN 'a' ELSE 'b' END, TRIM(LEADING '0' FROM y), TRIM(y), SUBSTRING(z FROM 2 FOR 3), SUBSTRING(z, 2) FROM S3Object",
            "SELECT DATE_ADD(year, 1, x), EXTRACT(MONTH FROM y), UTCNOW() FROM S3Object WHERE x IS NOT MISSING AND y IS NULL OR z BETWEEN 1 AND 2 AND 1.5e3 > -.5",
        ] {
            assert_eq!(code(good), "", "{good}");
        }
        for (wrong, why) in [
            ("", "ParseUnexpectedToken"),
            ("SELECT", "ParseUnexpectedToken"),
            ("SELECT a", "ParseSelectMissingFrom"),
            ("SELECT FROM S3Object", "ParseEmptySelect"),
            ("SELECT * FROM other", "InvalidDataSource"),
            ("SELECT * FROM S3Object.a", "InvalidKeyPath"),
            ("SELECT x.* FROM S3Object s", "InvalidTableAlias"),
            ("SELECT a FROM S3Object GROUP BY a", "ParseUnsupportedSyntax"),
            ("SELECT a FROM S3Object ORDER BY a", "ParseUnsupportedSyntax"),
            ("SELECT a, * FROM S3Object", "ParseAsteriskIsNotAloneInSelectList"),
            ("SELECT a, COUNT(*) FROM S3Object", "UnsupportedSqlStructure"),
            ("SELECT SUM(MAX(a)) FROM S3Object", "UnsupportedSqlStructure"),
            ("SELECT * FROM S3Object WHERE COUNT(*) > 1", "UnsupportedSqlStructure"),
            ("SELECT SUM(*) FROM S3Object", "ParseUnsupportedCallWithStar"),
            ("SELECT f(a) FROM S3Object", "UnsupportedFunction"),
            ("SELECT CAST(a AS BLOB) FROM S3Object", "InvalidDataType"),
            ("SELECT 'a FROM S3Object", "LexerInvalidLiteral"),
            ("SELECT 1a FROM S3Object", "LexerInvalidLiteral"),
            ("SELECT 1é FROM S3Object", "LexerInvalidLiteral"),
            ("SELECT a ? b FROM S3Object", "LexerInvalidChar"),
            ("SELECT * FROM S3Object LIMIT -1", "EvaluatorNegativeLimit"),
            ("SELECT * FROM S3Object LIMIT 1.5", "ParseExpectedNumber"),
        ] {
            assert_eq!(code(wrong), why, "{wrong}");
        }
        assert_eq!(code(&format!("SELECT {}a FROM S3Object", "(".repeat(500))), "MaxOperatorsExceeded");
        assert_eq!(code(&format!("SELECT a{} FROM S3Object", "+a".repeat(5000))), "MaxOperatorsExceeded");
        assert_eq!(code(&format!("SELECT a FROM S3Object WHERE {} a", "NOT ".repeat(5000))), "MaxOperatorsExceeded");
    }
    #[test]
    fn names() {
        let q = |s: &str| read(s).unwrap();
        let of = |s: &str| q(s).items.unwrap().into_iter().map(|i| i.name).collect::<Vec<_>>();
        assert_eq!(of("SELECT a, s.b.c, s.d[1], 1+1, e AS f, g h FROM S3Object s"), ["a", "c", "_3", "_4", "f", "h"]);
        assert_eq!(of("SELECT id FROM S3Object[*].Rules[*].id"), ["id"]);
        let id = q("SELECT id FROM S3Object[*].Rules[*].id");
        assert!(matches!(&id.items.unwrap()[0].what, Expr::Path(p) if p.is_empty()) && id.path.len() == 3);
    }
}
