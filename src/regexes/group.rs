//! Reads what stands in parentheses: groups, looks, conditions, options and verbs.
use crate::regexes::parse::{BAD_COND, LONG_NUMBER, NO_CLOSE, NO_GROUP, Opts, Parser, R, e};
use crate::regexes::tree::{If, Look, Node, Ref, Verb};

impl Parser {
    fn capture(&mut self, name: Option<String>) -> R<Node> {
        if self.groups >= 65535 {
            return e("too many capturing groups (maximum 65535)");
        }
        self.groups += 1;
        let c = self.groups;
        if let Some(name) = name {
            if self.names.iter().any(|x| x.1 == c && x.0 != name) {
                return e("different names for subpatterns of the same number are not allowed");
            }
            match self.names.iter().find(|x| x.0 == name) {
                Some(x) if x.1 != c && !self.o.dup_names => return e("two named subpatterns have the same name (PCRE2_DUPNAMES not set)"),
                Some(x) if x.1 == c => {}
                _ => self.names.push((name, c)),
            }
        }
        Ok(Node::Group(Box::new(self.inside()?), Some(c)))
    }
    fn look(&mut self, l: Look) -> R<Node> {
        let n = self.inside()?;
        Ok(Node::Look(l, Box::new(n)))
    }
    pub(super) fn group(&mut self) -> R<Option<Node>> {
        const LETTERS: &str = "abcdefghijklmnopqrstuvwxyz_";
        if self.peek() == Some('*') && self.at(1).is_some_and(|c| LETTERS.contains(c)) {
            self.i += 1;
            return self.alpha().map(Some);
        }
        if self.peek() == Some('*') && self.at(1).is_some_and(|c| c != ')') {
            self.i += 1;
            return self.verb().map(Some);
        }
        if !self.eat('?') {
            return Ok(Some(if self.o.no_groups { Node::Group(Box::new(self.inside()?), None) } else { self.capture(None)? }));
        }
        let look = |ahead, neg, atomic| Look { ahead, neg, atomic };
        let Some(c) = self.peek() else { return e(NO_CLOSE) };
        self.i += 1;
        Ok(Some(match c {
            ':' => Node::Group(Box::new(self.inside()?), None),
            '|' => self.same_numbers()?,
            '>' => Node::Atomic(Box::new(self.inside()?)),
            '=' => self.look(look(true, false, true))?,
            '!' => self.look(look(true, true, true))?,
            '*' => self.look(look(true, false, false))?,
            '<' if self.eat('=') => self.look(look(false, false, true))?,
            '<' if self.eat('!') => self.look(look(false, true, true))?,
            '<' if self.eat('*') => self.look(look(false, false, false))?,
            '<' | '\'' => {
                let name = self.name(if c == '<' { '>' } else { c })?;
                self.capture(Some(name))?
            }
            'P' => match self.peek() {
                None => return e(NO_CLOSE),
                Some('<') => {
                    self.i += 1;
                    let name = self.name('>')?;
                    self.capture(Some(name))?
                }
                Some('=') => {
                    self.i += 1;
                    Node::Back(Ref::Name(self.name(')')?), self.o.i)
                }
                Some('>') => {
                    self.i += 1;
                    Node::Call(Ref::Name(self.name(')')?))
                }
                _ => return e("unrecognized character after (?P"),
            },
            '&' => Node::Call(Ref::Name(self.name(')')?)),
            'R' => {
                if !self.eat(')') {
                    return e("(?R (recursive pattern call) must be followed by a closing parenthesis");
                }
                Node::Call(Ref::Num(0))
            }
            'C' => return self.callout().map(|()| None),
            '(' => self.condition()?,
            '+' | '-' | '0'..='9' if c != '-' || self.peek().is_some_and(|c| c.is_ascii_digit()) => {
                self.i -= 1;
                let Some(n) = self.group_number()? else { return e("digit expected after (?+ or (?-") };
                if !self.eat(')') {
                    return e(NO_CLOSE);
                }
                Node::Call(Ref::Num(n))
            }
            _ => {
                self.i -= 1;
                return self.options();
            }
        }))
    }
    /// (?|: each alternative counts its groups from the same number.
    fn same_numbers(&mut self) -> R<Node> {
        self.deeper()?;
        let (o, from) = (self.o, self.groups);
        let (mut most, mut alts) = (from, vec![]);
        loop {
            self.groups = from;
            alts.push(self.seq()?);
            most = most.max(self.groups);
            if !self.eat('|') {
                break;
            }
        }
        (self.o, self.groups) = (o, most);
        self.depth -= 1;
        if !self.eat(')') {
            return e(NO_CLOSE);
        }
        Ok(Node::Group(Box::new(if alts.len() == 1 { alts.pop().unwrap() } else { Node::Alt(alts) }), None))
    }
    fn options(&mut self) -> R<Option<Node>> {
        let saved = self.o;
        let mut o = self.o;
        let hat = self.eat('^');
        if hat {
            o = Opts { dup_names: o.dup_names, ungreedy: o.ungreedy, ..Opts::default() };
        }
        let mut on = true;
        loop {
            let c = self.peek().ok_or(NO_CLOSE)?;
            self.i += 1;
            match c {
                '-' if hat || !on => return e("invalid hyphen in option setting"),
                '-' => on = false,
                'J' => o.dup_names = on,
                'U' => o.ungreedy = on,
                'i' => o.i = on,
                'm' => o.m = on,
                'n' => o.no_groups = on,
                's' => o.s = on,
                'x' => {
                    o.x = on;
                    o.xx = on && self.eat('x');
                }
                ')' => {
                    // for the rest of the group around it
                    self.o = o;
                    return Ok(None);
                }
                ':' => break,
                _ => return e("unrecognized character after (? or (?-"),
            }
        }
        self.o = o;
        let n = self.inside()?;
        self.o = saved;
        Ok(Some(Node::Group(Box::new(n), None)))
    }
    fn callout(&mut self) -> R<()> {
        const CLOSE: &str = "closing parenthesis for (?C expected";
        if let Some(q) = self.peek().filter(|c| "`'\"^%#${".contains(*c)) {
            let end = if q == '{' { '}' } else { q };
            self.i += 1;
            loop {
                match self.peek() {
                    None => return e("missing terminating delimiter for callout with string argument"),
                    Some(c) if c == end => {
                        self.i += 1;
                        if !self.eat(end) {
                            break;
                        }
                    }
                    _ => self.i += 1,
                }
            }
        } else {
            self.number(255, "number after (?C is greater than 255")?;
        }
        if self.eat(')') { Ok(()) } else { e(CLOSE) }
    }
    /// (*positive_lookahead:...) and other names for what symbols say too.
    fn alpha(&mut self) -> R<Node> {
        let was = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_lowercase() || c == '_') {
            self.i += 1;
        }
        let name: String = self.s[was..self.i].iter().collect();
        const UNKNOWN: &str = "(*alpha_assertion) not recognized";
        if !self.eat(':') {
            return e(UNKNOWN);
        }
        let look = |ahead, neg, atomic| Look { ahead, neg, atomic };
        match &name[..] {
            "atomic" => Ok(Node::Atomic(Box::new(self.inside()?))),
            "pla" | "positive_lookahead" => self.look(look(true, false, true)),
            "nla" | "negative_lookahead" => self.look(look(true, true, true)),
            "plb" | "positive_lookbehind" => self.look(look(false, false, true)),
            "nlb" | "negative_lookbehind" => self.look(look(false, true, true)),
            "napla" | "non_atomic_positive_lookahead" => self.look(look(true, false, false)),
            "naplb" | "non_atomic_positive_lookbehind" => self.look(look(false, false, false)),
            "sr" | "script_run" => Ok(Node::Script(Box::new(self.inside()?))),
            "asr" | "atomic_script_run" => Ok(Node::Script(Box::new(Node::Atomic(Box::new(self.inside()?))))),
            _ => e(UNKNOWN),
        }
    }
    /// Does the pattern set a mark of this name somewhere?
    fn marked(&self, name: &str) -> bool {
        let all: String = self.s.iter().collect();
        all.contains(&format!("(*MARK:{name})")) || all.contains(&format!("(*:{name})"))
    }
    fn verb(&mut self) -> R<Node> {
        let was = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_uppercase()) {
            self.i += 1;
        }
        let name: String = self.s[was..self.i].iter().collect();
        let mut arg = None;
        if self.eat(':') {
            let at = self.i;
            while self.peek().is_some_and(|c| c != ')') {
                self.i += 1;
            }
            arg = Some(self.s[at..self.i].iter().collect::<String>()).filter(|n| !n.is_empty());
        }
        if !self.eat(')') {
            return e("(*VERB) not recognized or malformed");
        }
        Ok(Node::Verb(match (&name[..], arg) {
            ("" | "MARK", None) => return e("(*MARK) must have an argument"),
            ("" | "MARK", _) => return Ok(Node::Seq(vec![])),
            ("ACCEPT", _) => {
                self.accepts = true;
                Verb::Accept
            }
            ("F" | "FAIL", _) => Verb::Fail,
            ("COMMIT", _) => Verb::Commit,
            ("PRUNE", _) => Verb::Prune,
            ("THEN", _) => Verb::Then,
            ("SKIP", None) => Verb::Skip,
            // a name that no mark has is passed over
            ("SKIP", Some(n)) if !self.marked(&n) => return Ok(Node::Seq(vec![])),
            ("SKIP", _) => return e("(*SKIP) with a name is not supported"),
            _ => return e("(*VERB) not recognized or malformed"),
        }))
    }
    fn condition(&mut self) -> R<Node> {
        const CLOSE: &str = "missing closing parenthesis for condition";
        let Some(c) = self.peek() else { return e(NO_CLOSE) };
        let mut define = false;
        let test = if c == '?' || c == '*' {
            self.i -= 1; // on the parenthesis
            if self.looking("(?C") {
                self.i += 3;
                self.callout()?;
                if self.peek() != Some('(') {
                    return e(BAD_COND);
                }
            }
            self.i += 1;
            if !(self.peek() == Some('*') && self.at(1).is_some_and(|c| c.is_ascii_lowercase())) && !["?=", "?!", "?*", "?<=", "?<!", "?<*"].iter().any(|t| self.looking(t)) {
                return e(BAD_COND);
            }
            match self.group()? {
                Some(Node::Look(l, n)) if l.atomic => If::Look(l, n),
                Some(Node::Look(..)) => return e("atomic assertion expected after (?( or (?(?C)"),
                _ => return e(BAD_COND),
            }
        } else if let Some(n) = self.group_number()? {
            if n == 0 {
                return e(NO_GROUP);
            }
            if !self.eat(')') {
                return e(CLOSE);
            }
            If::Group(Ref::Num(n))
        } else if self.looking("VERSION") && self.at(7).is_some_and(|c| c == '>' || c == '=') {
            const BAD: &str = "syntax error or number too big in (?(VERSION condition";
            self.i += 7;
            let above = self.eat('>');
            if !self.eat('=') {
                return e(BAD);
            }
            let major = self.number(1000, BAD)?.ok_or(BAD)?;
            let mut minor = 0;
            if self.eat('.') {
                let at = self.i;
                minor = self.number(99, BAD)?.ok_or(BAD)?;
                minor *= if self.i - at == 1 { 10 } else { 1 };
            }
            if !self.eat(')') {
                return e(BAD);
            }
            let (want, have) = ((major, minor), (10, 40)); // the version MongoDB 9.0 has
            if want == have || above && want < have { If::Always } else { If::Never }
        } else if self.take("R&") {
            If::Call(Some(Ref::Name(self.name(')')?)))
        } else {
            let end = match c {
                '<' => '>',
                '\'' => '\'',
                _ => ')',
            };
            self.i += (end != ')') as usize;
            let name = self.bare_name()?;
            if !self.eat(end) {
                return e("syntax error in subpattern name (missing terminator?)");
            }
            if end != ')' && !self.eat(')') {
                return e(CLOSE);
            }
            let known = |n: &str| self.names.iter().any(|x| x.0 == n);
            match name.strip_prefix('R').filter(|r| end == ')' && r.chars().all(|c| c.is_ascii_digit()) && !known(&name)) {
                Some("") => If::Call(None),
                Some(n) => If::Call(Some(Ref::Num(n.parse().map_err(|_| LONG_NUMBER)?))),
                None if end == ')' && name == "DEFINE" && !known(&name) => {
                    define = true;
                    If::Never
                }
                None => If::Group(Ref::Name(name)),
            }
        };
        let (yes, no) = match self.inside()? {
            Node::Alt(mut v) => {
                if define {
                    self.late.get_or_insert("DEFINE subpattern contains more than one branch");
                }
                if v.len() > 2 {
                    self.late.get_or_insert("conditional subpattern contains more than two branches");
                    v.truncate(2);
                }
                let no = v.pop().unwrap();
                (v.pop().unwrap(), no)
            }
            n => (n, Node::Seq(vec![])),
        };
        Ok(Node::If(test, Box::new(yes), Box::new(no)))
    }
}
