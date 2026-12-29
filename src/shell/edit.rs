//! The line where commands are typed: moving about in it, earlier lines, looking for one of them, and names completed with Tab.
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Mutex;

/// Lines remembered from one session to the next.
const KEPT: usize = 1000;
/// Names listed at once
const LISTED: usize = 200;
/// How the terminal was before a line was typed.
static BEFORE: Mutex<Option<libc::termios>> = Mutex::new(None);

pub enum Typed {
    Line(String),
    /// Ctrl-C
    Cancel,
    /// Ctrl-D, or the terminal is gone
    End,
}
/// Completes the end of a line: what stands there of the name, and the names it can be.
pub type Names<'a> = &'a mut dyn FnMut(&str) -> (String, Vec<String>);
#[derive(Clone, Copy, PartialEq, Debug)]
enum Key {
    Char(char),
    Ctrl(char),
    Alt(char),
    Up,
    Down,
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    Delete,
    PasteStart,
    PasteEnd,
    Other,
    Gone,
}
pub struct Editor {
    lines: Vec<String>,
    file: Option<PathBuf>,
}
/// Gives the terminal back as it was, also when the program ends in the middle of a line.
pub fn restore() {
    if let Some(t) = BEFORE.lock().unwrap_or_else(|e| e.into_inner()).take() {
        // SAFETY: the settings are those that tcgetattr gave.
        unsafe { libc::tcsetattr(0, libc::TCSADRAIN, &t) };
        let _ = std::io::stdout().write_all(b"\x1b[?2004l").and_then(|_| std::io::stdout().flush());
    }
}
/// Has keys come one by one. `echo`: Ctrl-C and line ends stay as they are, only what is typed isn't shown.
fn settings(change: impl FnOnce(&mut libc::termios)) -> bool {
    // SAFETY: tcgetattr fills the structure in, and its content is used only if it says so.
    unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(0, &mut t) != 0 {
            return false;
        }
        BEFORE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(t);
        change(&mut t);
        libc::tcsetattr(0, libc::TCSADRAIN, &t) == 0
    }
}
fn raw() -> bool {
    settings(|t| {
        t.c_iflag &= !(libc::BRKINT | libc::ICRNL | libc::INPCK | libc::ISTRIP | libc::IXON);
        t.c_lflag &= !(libc::ECHO | libc::ICANON | libc::IEXTEN | libc::ISIG);
        (t.c_cc[libc::VMIN], t.c_cc[libc::VTIME]) = (1, 0);
    })
}
/// Reads a line that isn't shown, for passwords.
pub fn secret() -> std::io::Result<String> {
    settings(|t| t.c_lflag &= !libc::ECHO);
    let mut s = String::new();
    let r = std::io::stdin().read_line(&mut s);
    restore();
    std::eprintln!();
    r?;
    Ok(s.trim_end_matches(['\r', '\n']).into())
}
fn columns() -> usize {
    // SAFETY: the kernel fills the structure in.
    let n = unsafe {
        let mut w: libc::winsize = std::mem::zeroed();
        if libc::ioctl(1, libc::TIOCGWINSZ, &mut w) == 0 { w.ws_col as usize } else { 0 }
    };
    if n < 10 { 80 } else { n }
}
/// Columns that a character takes on a terminal.
fn width(c: char) -> usize {
    match c as u32 {
        0x300..=0x36F | 0x483..=0x489 | 0x591..=0x5BD | 0x610..=0x61A | 0x64B..=0x65F | 0x93C | 0x941..=0x948 | 0x94D | 0x200B..=0x200F | 0x20D0..=0x20F0 | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F | 0x1F3FB..=0x1F3FF => 0,
        0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE6F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6 | 0x1F300..=0x1F64F | 0x1F900..=0x1F9FF | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}
fn byte() -> Option<u8> {
    let mut b = [0];
    loop {
        match std::io::stdin().lock().read(&mut b) {
            Ok(0) => return None,
            Ok(_) => return Some(b[0]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}
fn key(next: &mut dyn FnMut() -> Option<u8>) -> Key {
    let Some(b) = next() else { return Key::Gone };
    match b {
        0x1B => escape(next),
        0x7F | 8 => Key::Ctrl('H'),
        b if b < 0x20 => Key::Ctrl((b + 0x40) as char),
        b if b < 0x80 => Key::Char(b as char),
        b => {
            let n = if b >= 0xF0 { 4 } else if b >= 0xE0 { 3 } else { 2 };
            let mut all = vec![b];
            while all.len() < n {
                all.extend(match next() {
                    Some(b) => [b],
                    None => return Key::Gone,
                });
            }
            std::str::from_utf8(&all).ok().and_then(|s| s.chars().next()).map_or(Key::Other, Key::Char)
        }
    }
}
fn escape(next: &mut dyn FnMut() -> Option<u8>) -> Key {
    match next() {
        Some(b'[') => {
            let mut s = String::new();
            loop {
                match next() {
                    Some(b) if (0x40..0x7F).contains(&b) => {
                        s.push(b as char);
                        break;
                    }
                    Some(b) => s.push(b as char),
                    None => return Key::Gone,
                }
            }
            match &s[..] {
                "A" => Key::Up,
                "B" => Key::Down,
                "C" => Key::Right,
                "D" => Key::Left,
                "H" | "1~" | "7~" => Key::Home,
                "F" | "4~" | "8~" => Key::End,
                "3~" => Key::Delete,
                "1;5C" | "1;3C" => Key::WordRight,
                "1;5D" | "1;3D" => Key::WordLeft,
                "200~" => Key::PasteStart,
                "201~" => Key::PasteEnd,
                _ => Key::Other,
            }
        }
        Some(b'O') => match next() {
            Some(b'A') => Key::Up,
            Some(b'B') => Key::Down,
            Some(b'C') => Key::Right,
            Some(b'D') => Key::Left,
            Some(b'H') => Key::Home,
            Some(b'F') => Key::End,
            _ => Key::Other,
        },
        Some(0x7F | 8) => Key::Alt('\x7F'),
        Some(b) => Key::Alt(b as char),
        None => Key::Gone,
    }
}

/// The line being typed, and where in it.
#[derive(Default)]
struct Text {
    s: Vec<char>,
    at: usize,
    /// What was cut last, for Ctrl-Y
    cut: Vec<char>,
}
impl Text {
    fn set(&mut self, s: &str) {
        self.s = s.chars().collect();
        self.at = self.s.len();
    }
    fn insert(&mut self, s: &str) {
        let v: Vec<char> = s.chars().collect();
        let n = v.len();
        self.s.splice(self.at..self.at, v);
        self.at += n;
    }
    fn cut(&mut self, from: usize, to: usize) {
        self.cut = self.s.drain(from..to).collect();
        self.at = from;
    }
    fn word_left(&self) -> usize {
        let mut i = self.at;
        while i > 0 && !self.s[i - 1].is_alphanumeric() {
            i -= 1;
        }
        while i > 0 && self.s[i - 1].is_alphanumeric() {
            i -= 1;
        }
        i
    }
    fn word_right(&self) -> usize {
        let mut i = self.at;
        while i < self.s.len() && !self.s[i].is_alphanumeric() {
            i += 1;
        }
        while i < self.s.len() && self.s[i].is_alphanumeric() {
            i += 1;
        }
        i
    }
    /// Does what a key asks for, if it only changes the line. False: it asks for something else.
    fn press(&mut self, k: Key) -> bool {
        let n = self.s.len();
        match k {
            Key::Char(c) => self.insert(&c.to_string()),
            Key::Left | Key::Ctrl('B') => self.at = self.at.saturating_sub(1),
            Key::Right | Key::Ctrl('F') => self.at = (self.at + 1).min(n),
            Key::Home | Key::Ctrl('A') => self.at = 0,
            Key::End | Key::Ctrl('E') => self.at = n,
            Key::WordLeft | Key::Alt('b') => self.at = self.word_left(),
            Key::WordRight | Key::Alt('f') => self.at = self.word_right(),
            Key::Ctrl('H') if self.at > 0 => {
                self.at -= 1;
                self.s.remove(self.at);
            }
            Key::Delete | Key::Ctrl('D') if self.at < n => {
                self.s.remove(self.at);
            }
            Key::Ctrl('H') | Key::Delete | Key::Other | Key::PasteStart | Key::PasteEnd => {}
            Key::Ctrl('K') => {
                let at = self.at;
                self.cut(at, n);
            }
            Key::Ctrl('U') => self.cut(0, self.at),
            Key::Ctrl('W') => {
                // up to a space, as in other shells
                let mut i = self.at;
                while i > 0 && self.s[i - 1] == ' ' {
                    i -= 1;
                }
                while i > 0 && self.s[i - 1] != ' ' {
                    i -= 1;
                }
                self.cut(i, self.at);
            }
            Key::Alt('\x7F') => self.cut(self.word_left(), self.at),
            Key::Alt('d') => {
                let (at, to) = (self.at, self.word_right());
                self.cut(at, to);
            }
            Key::Ctrl('Y') => {
                let c: String = self.cut.iter().collect();
                self.insert(&c);
            }
            Key::Ctrl('T') if self.at > 0 && n > 1 => {
                let i = self.at.min(n - 1);
                self.s.swap(i - 1, i);
                self.at = i + 1;
            }
            _ => return false,
        }
        true
    }
    fn whole(&self) -> String {
        self.s.iter().collect()
    }
}
/// The line on the screen, which may take several rows.
#[derive(Default)]
struct Screen {
    /// The row the cursor is in, from the first of the line
    row: usize,
}
impl Screen {
    fn draw(&mut self, prompt: &str, t: &Text) {
        let cols = columns();
        let place = |s: &mut dyn Iterator<Item = char>| {
            s.fold((0, 0), |(row, col), c| {
                let w = width(c);
                if col + w > cols { (row + 1, w) } else { (row, col + w) }
            })
        };
        let shown = |c: &char| if c.is_control() { ' ' } else { *c };
        let (mut row, mut col) = place(&mut prompt.chars().chain(t.s[..t.at].iter().map(shown)));
        let (end, last) = place(&mut prompt.chars().chain(t.s.iter().map(shown)));
        let mut o = String::from("\r");
        if self.row > 0 {
            o.push_str(&format!("\x1b[{}A", self.row));
        }
        o.push_str("\x1b[J");
        o.push_str(prompt);
        o.extend(t.s.iter().map(shown));
        let mut now = end;
        if last == cols {
            // the terminal waits at the end of a full row
            o.push_str("\r\n");
            now += 1;
        }
        if col == cols {
            (row, col) = (row + 1, 0);
        }
        if now > row {
            o.push_str(&format!("\x1b[{}A", now - row));
        }
        o.push('\r');
        if col > 0 {
            o.push_str(&format!("\x1b[{col}C"));
        }
        self.row = row;
        say(&o);
    }
    /// Goes below the line, for what comes next.
    fn leave(&mut self, prompt: &str, t: &mut Text) {
        t.at = t.s.len();
        self.draw(prompt, t);
        say("\r\n");
        self.row = 0;
    }
}
fn say(s: &str) {
    let mut o = std::io::stdout().lock();
    let _ = o.write_all(s.as_bytes()).and_then(|_| o.flush());
}
/// The part that all of them begin with.
fn shared(all: &[String]) -> String {
    let mut s = all[0].clone();
    for x in all {
        let n = s.chars().zip(x.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum();
        s.truncate(n);
    }
    s
}
/// Would this line put a password into the file?
fn secret_line(l: &str) -> bool {
    let l = l.to_ascii_lowercase();
    ["pwd", "password", "auth(", "createuser", "updateuser", "mongodb://", "connect(", "mongo("].iter().any(|w| l.contains(w))
}
impl Editor {
    /// `file`: where earlier lines are kept.
    pub fn new(file: Option<PathBuf>) -> Editor {
        let text = file.as_ref().and_then(|f| std::fs::read(f).ok()).unwrap_or_default();
        let mut lines: Vec<String> = String::from_utf8_lossy(&text).lines().map(String::from).collect();
        if lines.len() > KEPT {
            lines.drain(..lines.len() - KEPT);
            // the file is made shorter now and then
            if let Some(f) = &file {
                let _ = std::fs::write(f, lines.join("\n") + "\n");
            }
        }
        Editor { lines, file }
    }
    fn remember(&mut self, l: &str) {
        if l.trim().is_empty() || self.lines.last().is_some_and(|x| x == l) {
            return;
        }
        self.lines.push(l.into());
        if let Some(f) = self.file.as_ref().filter(|_| !secret_line(l)) {
            // nobody else may read what was typed
            let _ = std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(f).and_then(|mut f| f.write_all(format!("{l}\n").as_bytes()));
        }
    }
    /// Has a line typed. The terminal is as before when this ends.
    pub fn read(&mut self, prompt: &str, names: Names) -> Typed {
        if !raw() {
            return Typed::End;
        }
        say("\x1b[?2004h");
        let r = self.type_in(prompt, names, &mut byte);
        restore();
        if let Typed::Line(l) = &r {
            self.remember(l);
        }
        r
    }
    fn type_in(&mut self, prompt: &str, names: Names, next: &mut dyn FnMut() -> Option<u8>) -> Typed {
        let (mut t, mut on) = (Text::default(), Screen::default());
        // the line of the history that is shown, and what was typed before one was
        let (mut old, mut own) = (self.lines.len(), String::new());
        let (mut paste, mut tabbed) = (false, false);
        on.draw(prompt, &t);
        loop {
            let k = key(next);
            let again = std::mem::take(&mut tabbed);
            match k {
                Key::Gone => return Typed::End,
                Key::Ctrl('D') if t.s.is_empty() => {
                    say("\r\n");
                    return Typed::End;
                }
                Key::Ctrl('C') => {
                    on.leave(prompt, &mut t);
                    return Typed::Cancel;
                }
                Key::Ctrl('M' | 'J') => {
                    on.leave(prompt, &mut t);
                    return Typed::Line(t.whole());
                }
                Key::PasteStart | Key::PasteEnd => paste = k == Key::PasteStart,
                Key::Ctrl('I') if paste => t.insert("  "),
                Key::Ctrl('I') => {
                    let before: String = t.s[..t.at].iter().collect();
                    let (start, all) = names(&before);
                    if !all.is_empty() {
                        let same = shared(&all);
                        if same.len() > start.len() {
                            t.insert(&same[start.len()..]);
                        } else if all.len() > 1 && again {
                            let at = t.at;
                            on.leave(prompt, &mut t);
                            t.at = at;
                            list(&all);
                        } else {
                            tabbed = true;
                        }
                    }
                }
                Key::Up | Key::Ctrl('P') if old > 0 => {
                    if old == self.lines.len() {
                        own = t.whole();
                    }
                    old -= 1;
                    t.set(&self.lines[old]);
                }
                Key::Down | Key::Ctrl('N') if old < self.lines.len() => {
                    old += 1;
                    t.set(self.lines.get(old).unwrap_or(&own));
                }
                Key::Ctrl('L') => {
                    say("\x1b[H\x1b[2J");
                    on.row = 0;
                }
                Key::Ctrl('R') => {
                    if let Some(k) = self.search(&mut t, &mut on, next) {
                        match k {
                            Key::Ctrl('M' | 'J') => {
                                on.leave(prompt, &mut t);
                                return Typed::Line(t.whole());
                            }
                            Key::Gone => return Typed::End,
                            k => {
                                t.press(k);
                            }
                        }
                    }
                }
                k => {
                    t.press(k);
                }
            }
            on.draw(prompt, &t);
        }
    }
    /// Looks for an earlier line with what is typed now in it. Gives the key that ended this, or nothing if it was given up.
    fn search(&self, t: &mut Text, on: &mut Screen, next: &mut dyn FnMut() -> Option<u8>) -> Option<Key> {
        let (was, mut want, mut at) = (t.whole(), String::new(), self.lines.len());
        loop {
            on.draw(&format!("(looking for '{want}'): "), t);
            let from = match key(next) {
                Key::Char(c) => {
                    want.push(c);
                    self.lines.len().min(at + 1)
                }
                Key::Ctrl('H') => {
                    want.pop();
                    self.lines.len()
                }
                Key::Ctrl('R') => at,
                Key::Ctrl('G' | 'C') => {
                    t.set(&was);
                    return None;
                }
                k => return Some(k),
            };
            if let Some(i) = self.lines[..from].iter().rposition(|l| !want.is_empty() && l.contains(&want)) {
                at = i;
                t.set(&self.lines[i]);
            }
        }
    }
}
fn list(all: &[String]) {
    let wide = all.iter().map(|n| n.chars().count()).max().unwrap_or(0) + 2;
    let n = (columns() / wide).max(1);
    let shown = &all[..all.len().min(LISTED)];
    let rows = shown.len().div_ceil(n);
    let mut o = String::new();
    for r in 0..rows {
        let line: String = shown.iter().skip(r).step_by(rows).map(|x| format!("{x:wide$}")).collect();
        o.push_str(&line.trim_end().replace(char::is_control, " "));
        o.push_str("\r\n");
    }
    if all.len() > LISTED {
        o.push_str(&format!("and {} more\r\n", all.len() - LISTED));
    }
    say(&o);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The line that these keys make, with an earlier one there.
    fn typed(keys: &str) -> String {
        let mut e = Editor { lines: vec!["db.birds.find()".into(), "show dbs".into()], file: None };
        let mut b = keys.bytes().chain([b'\r']);
        let all = ["birds", "birdhouses", "bikes"].map(String::from);
        let mut names = |l: &str| {
            let s = l.rsplit('.').next().unwrap_or("").to_string();
            let v = all.iter().filter(|n| n.starts_with(&s)).cloned().collect();
            (s, v)
        };
        match e.type_in("> ", &mut names, &mut || b.next()) {
            Typed::Line(l) => l,
            Typed::Cancel => "^C".into(),
            Typed::End => "^D".into(),
        }
    }
    #[test]
    fn keys() {
        for (keys, want) in [
            ("abc\x1b[D\x1b[DX", "aXbc"),
            ("abc\x01X\x05Y", "XabcY"),
            ("héé\x7f\x1b[D😀", "h😀é"),
            ("one two\x17three", "one three"),
            ("one.two\x1b\x7f\x1b\x7f3", "3"),
            ("one two\x15\x19\x19", "one twoone two"),
            ("one\x1b[H\x0b2", "2"),
            ("ab\x1b[D\x1b[3~c", "ac"),
            ("x\x1b[A", "show dbs"),
            ("x\x1b[A\x1b[A\x1b[A!", "db.birds.find()!"),
            ("x\x1b[A\x1b[B", "x"),
            ("\x12bir", "db.birds.find()"),
            ("x\x12bir\x07", "x"),
            ("db.bi\t", "db.bi"),
            ("db.bir\t", "db.bird"),
            ("db.birds\t", "db.birds"),
            ("db.bik\t.", "db.bikes."),
            ("\x1b[200~a\tb\x1b[201~", "a  b"),
            ("a\x1b[5;9~b", "ab"),
            ("ab\x14", "ba"),
            ("abc\x03", "^C"),
            ("\x04", "^D"),
        ] {
            assert_eq!(typed(keys), want, "{keys:?}");
        }
    }
    #[test]
    fn passwords_stay_out_of_the_file() {
        for (l, secret) in [("db.createUser({user: 'a', pwd: 'x'})", true), ("db.auth('a', 'b')", true), ("db.authors.find()", false), ("connect('mongodb://a:b@c')", true)] {
            assert_eq!(secret_line(l), secret, "{l}");
        }
    }
}
