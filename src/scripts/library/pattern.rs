//! What JavaScript means by a pattern, spelled out for the engine of $regex.

const SPACES: &str = r"\t-\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";
const NOT_SPACES: &str = r"\x{0}-\x08\x0E-\x1F!-\x{9F}\x{A1}-\x{167F}\x{1681}-\x{1FFF}\x{200B}-\x{2027}\x{202A}-\x{202E}\x{2030}-\x{205E}\x{2060}-\x{2FFF}\x{3001}-\x{FEFE}\x{FF00}-\x{10FFFF}";
pub(super) struct Tr<'a> {
    pub(super) s: Vec<char>,
    pub(super) i: usize,
    pub(super) o: String,
    pub(super) groups: usize,
    pub(super) unicode: bool,
    pub(super) flags: &'a str,
}
pub(super) type Bad<T> = Result<T, String>;
impl Tr<'_> {
    fn has(&self, k: usize, c: char) -> bool {
        self.s.get(self.i + k) == Some(&c)
    }
    fn put(&mut self, c: char) {
        if c.is_ascii_alphanumeric() { self.o.push(c) } else { self.o.push_str(&format!("\\x{{{:X}}}", c as u32)) }
    }
    fn hex(&mut self, n: usize) -> Option<u32> {
        let t: String = self.s.get(self.i..self.i + n)?.iter().collect();
        // from_str_radix takes a sign too
        if !t.bytes().all(|d| d.is_ascii_hexdigit()) {
            return None;
        }
        let v = u32::from_str_radix(&t, 16).ok()?;
        self.i += n;
        Some(v)
    }
    /// What an escape stands for, when that is one character. The backslash and c have been read.
    fn char(&mut self, c: char, class: bool) -> Bad<char> {
        Ok(match c {
            't' => '\t',
            'n' => '\n',
            'r' => '\r',
            'f' => '\x0C',
            'v' => '\x0B',
            'b' if class => '\x08',
            'c' if self.s.get(self.i).is_some_and(|c| c.is_ascii_alphabetic()) => {
                self.i += 1;
                (self.s[self.i - 1] as u8 & 31) as char
            }
            'x' => self.hex(2).and_then(char::from_u32).unwrap_or('x'),
            'u' if self.unicode && self.has(0, '{') => {
                let t: String = self.s[self.i + 1..].iter().take_while(|c| **c != '}').collect();
                self.i += t.len() + 2;
                u32::from_str_radix(&t, 16).ok().and_then(char::from_u32).ok_or("invalid Unicode escape")?
            }
            'u' => match self.hex(4) {
                None => 'u',
                Some(h) if (0xD800..0xDC00).contains(&h) && self.has(0, '\\') && self.has(1, 'u') => {
                    self.i += 2;
                    match self.hex(4) {
                        Some(l) if (0xDC00..0xE000).contains(&l) => char::from_u32(0x10000 + ((h - 0xD800) << 10) + (l - 0xDC00)).unwrap(),
                        _ => '\u{FFFD}',
                    }
                }
                Some(h) => char::from_u32(h).unwrap_or('\u{FFFD}'),
            },
            '0'..='7' => {
                // octal, as old scripts write it
                let mut n = c as u32 - 48;
                while let Some(d) = self.s.get(self.i).and_then(|c| c.to_digit(8))
                    && n * 8 + d < 256
                {
                    n = n * 8 + d;
                    self.i += 1;
                }
                char::from_u32(n).unwrap()
            }
            c if self.unicode && c.is_ascii_alphanumeric() => return Err("invalid identity escape in regular expression".into()),
            c => c,
        })
    }
    fn class(&mut self) -> Bad<()> {
        let neg = self.has(0, '^');
        self.i += neg as usize;
        if self.has(0, ']') {
            self.i += 1;
            self.o.push_str(if neg { r"[\x{0}-\x{10FFFF}]" } else { "(?!)" });
            return Ok(());
        }
        self.o.push_str(if neg { "[^" } else { "[" });
        // the last single character, which may start a range
        let mut from: Option<char> = None;
        loop {
            let Some(&c) = self.s.get(self.i) else { return Err("unterminated character class".into()) };
            self.i += 1;
            let mut one = None;
            match c {
                ']' => break,
                '\\' => {
                    let Some(&e) = self.s.get(self.i) else { return Err("\\ at end of pattern".into()) };
                    self.i += 1;
                    match e {
                        'd' | 'D' | 'w' | 'W' => self.o.push_str(&format!("\\{e}")),
                        's' => self.o.push_str(SPACES),
                        'S' => self.o.push_str(NOT_SPACES),
                        'p' | 'P' if self.unicode => self.property(e),
                        e => one = Some(self.char(e, true)?),
                    }
                }
                '-' if from.is_some() && !self.has(0, ']') && self.i < self.s.len() => {
                    let mut to = self.s[self.i];
                    self.i += 1;
                    if to == '\\' && self.i < self.s.len() {
                        let e = self.s[self.i];
                        self.i += 1;
                        if matches!(e, 'd' | 'D' | 'w' | 'W' | 's' | 'S') {
                            // no range after all
                            self.put('-');
                            self.i -= 2;
                            from = None;
                            continue;
                        }
                        to = self.char(e, true)?;
                    }
                    if to < from.unwrap() {
                        return Err("invalid range in character class".into());
                    }
                    self.o.push('-');
                    self.put(to);
                    from = None;
                    continue;
                }
                c => one = Some(c),
            }
            if let Some(c) = one {
                self.put(c);
            }
            from = one;
        }
        self.o.push(']');
        Ok(())
    }
    fn property(&mut self, e: char) {
        self.o.push('\\');
        self.o.push(e);
        while let Some(&c) = self.s.get(self.i) {
            self.i += 1;
            self.o.push(c);
            if c == '}' {
                break;
            }
        }
    }
    fn quantifier(&self) -> bool {
        match self.s.get(self.i) {
            Some('*' | '+' | '?') => true,
            Some('{') => {
                let t: String = self.s[self.i + 1..].iter().take(24).take_while(|c| **c != '}').collect();
                let num = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
                self.s.get(self.i + 1 + t.chars().count()) == Some(&'}') && t.split_once(',').map_or(num(&t), |(a, b)| num(a) && (b.is_empty() || num(b)))
            }
            _ => false,
        }
    }
    pub(super) fn run(&mut self, total: usize) -> Bad<()> {
        let mut depth = 0;
        while let Some(&c) = self.s.get(self.i) {
            if self.quantifier() {
                return Err("nothing to repeat".into());
            }
            self.i += 1;
            let mut item = true;
            match c {
                '\\' => {
                    let Some(&e) = self.s.get(self.i) else { return Err("\\ at end of pattern".into()) };
                    self.i += 1;
                    match e {
                        'd' | 'D' | 'w' | 'W' => self.o.push_str(&format!("\\{e}")),
                        'b' | 'B' => {
                            self.o.push_str(&format!("\\{e}"));
                            item = false;
                        }
                        's' => self.o.push_str(&format!("[{SPACES}]")),
                        'S' => self.o.push_str(&format!("[^{SPACES}]")),
                        'p' | 'P' if self.unicode => self.property(e),
                        'k' if self.has(0, '<') => {
                            let name: String = self.s[self.i + 1..].iter().take_while(|c| **c != '>').collect();
                            self.i += name.chars().count() + 2;
                            match self.names().iter().position(|n| *n == Some(name.clone())) {
                                Some(n) => self.back(n + 1),
                                None => return Err("invalid capture group name in regular expression".into()),
                            }
                        }
                        '1'..='9' => {
                            let digits: String = std::iter::once(e).chain(self.s[self.i..].iter().copied().take_while(char::is_ascii_digit)).take(4).collect();
                            let n = (1..=digits.len()).rev().filter_map(|l| digits[..l].parse::<usize>().ok().filter(|n| *n <= total).map(|n| (l, n))).next();
                            match n {
                                Some((l, n)) => {
                                    self.i += l - 1;
                                    self.back(n);
                                }
                                None => {
                                    let c = self.char(e, false)?;
                                    self.put(c);
                                }
                            }
                        }
                        e => {
                            let c = self.char(e, false)?;
                            self.put(c);
                        }
                    }
                }
                '[' => self.class()?,
                '.' => self.o.push_str(if self.flags.contains('s') { r"[\x{0}-\x{10FFFF}]" } else { r"[^\n\r\x{2028}\x{2029}]" }),
                '^' => {
                    self.o.push('^');
                    item = false;
                }
                '$' => {
                    self.o.push_str(if self.flags.contains('m') { "$" } else { "\\z" });
                    item = false;
                }
                '|' => {
                    self.o.push('|');
                    item = false;
                }
                '(' => {
                    depth += 1;
                    self.o.push('(');
                    if self.has(0, '?') {
                        let t: String = self.s[self.i + 1..].iter().take(2).collect();
                        let n = match &t[..] {
                            "<=" | "<!" => 3,
                            _ if t.starts_with([':', '=', '!']) => 2,
                            _ if t.starts_with('<') => {
                                self.groups += 1;
                                // its number is enough for the engine
                                self.i += self.s[self.i..].iter().take_while(|c| **c != '>').count() + 1;
                                continue;
                            }
                            _ => return Err("invalid regexp group".into()),
                        };
                        self.o.extend(&self.s[self.i..self.i + n]);
                        self.i += n;
                    } else {
                        self.groups += 1;
                    }
                    continue;
                }
                ')' => {
                    if depth == 0 {
                        return Err("unmatched ) in regular expression".into());
                    }
                    depth -= 1;
                    self.o.push(')');
                }
                c => self.put(c),
            }
            if item && self.quantifier() {
                let from = self.i;
                self.i += 1;
                if self.s[from] == '{' {
                    self.i += self.s[self.i..].iter().take_while(|c| **c != '}').count() + 1;
                }
                let q: String = self.s[from..self.i].iter().collect();
                if let Some((a, b)) = q[1..].trim_end_matches('}').split_once(',')
                    && let (Ok(a), Ok(b)) = (a.parse::<f64>(), b.parse::<f64>())
                    && a > b
                {
                    return Err("numbers out of order in {} quantifier.".into());
                }
                // more than the engine can count is as good as no end
                self.o.push_str(&q);
                if self.has(0, '?') {
                    self.i += 1;
                    self.o.push('?');
                }
            }
        }
        if depth > 0 { Err("unterminated parenthetical".into()) } else { Ok(()) }
    }
    fn back(&mut self, n: usize) {
        self.o.push_str(&format!("(?:\\{n})"));
    }
    /// The groups of the whole pattern with their names.
    fn names(&self) -> Vec<Option<String>> {
        groups(&self.s)
    }
}
pub(super) fn groups(s: &[char]) -> Vec<Option<String>> {
    let (mut v, mut i, mut class) = (vec![], 0, false);
    while i < s.len() {
        match s[i] {
            '\\' => i += 1,
            '[' => class = true,
            ']' => class = false,
            '(' if !class => {
                if s.get(i + 1) != Some(&'?') {
                    v.push(None);
                } else if s.get(i + 2) == Some(&'<') && !matches!(s.get(i + 3), Some('=' | '!')) {
                    v.push(Some(s[i + 3..].iter().take_while(|c| **c != '>').collect()));
                }
            }
            _ => {}
        }
        i += 1;
    }
    v
}
