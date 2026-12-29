//! Resume tokens of change streams: where a stream is, as a client hands it back.
use crate::types::bson::*;
use crate::base::err::*;

/// Marks a point between two events. The bytes, and so their hexadecimal form, sort in the order of the events.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Debug)]
pub struct Token {
    pub ts: u64,
    /// Over several shards: which of them it comes from. Events of the same optime go by this.
    pub(super) at: u32,
    /// Not an event, but the promise that all from before this optime have been given.
    pub(super) event: bool,
    /// The number of the event among those with the same optime.
    pub(super) n: u32,
    /// The stream's own end, behind the event that caused it.
    pub(super) end: bool,
    /// The part of an event that was split.
    pub fragment: u32,
}
impl Token {
    pub fn before(ts: u64) -> Token {
        Token { ts, ..Token::default() }
    }
    /// The first optime that nothing is known of, for who has seen all up to here.
    pub fn past(&self) -> u64 {
        self.ts + self.event as u64
    }
    pub fn hex(&self) -> String {
        let mut s = format!("82{:016X}", self.ts);
        let place = if self.at > 0 { format!("02{:08X}", self.at) } else { "01".into() };
        s += &if self.event { format!("2B042C{place}{:08X}{}", self.n, if self.end { "6F" } else { "6E" }) } else { "2B0429".into() };
        if self.fragment > 0 {
            s += &format!("29{:08X}", self.fragment);
        }
        s + "04"
    }
    pub fn read(s: &str) -> Option<Token> {
        Token::parse(s).filter(|t| t.hex() == s)
    }
    /// A token from a client. Like MongoDB it overlooks what comes behind the last part, even when its end is not there.
    pub(super) fn given(s: &str) -> Res<Token> {
        let s = s.to_ascii_uppercase();
        if !s.starts_with("82") {
            return err(50811, format!("KeyString format error: Unknown type: {}", u8::from_str_radix(&s[..2], 16).unwrap_or(0)));
        }
        match Token::parse(&s) {
            Some(t) => Ok(t),
            None if s.len() == 18 => err(50796, "Resume Token does not contain version"),
            None if s.len() < 38 => err(OVERFLOW, "Invalid advance (1) past end of buffer[0] at offset: 0"),
            None => err(50811, "KeyString format error: the resume token was not made by this server"),
        }
    }
    fn parse(s: &str) -> Option<Token> {
        let (ts, rest) = s.strip_prefix("82")?.split_at_checked(16)?;
        let mut t = Token::before(u64::from_str_radix(ts, 16).ok()?);
        if rest.starts_with("2B0429") {
            return Some(t);
        }
        let mut rest = rest.strip_prefix("2B042C")?;
        if let Some(r) = rest.strip_prefix("02") {
            let (at, r) = r.split_at_checked(8)?;
            t.at = u32::from_str_radix(at, 16).ok()?;
            rest = r;
        } else {
            rest = rest.strip_prefix("01")?;
        }
        let (n, rest) = rest.split_at_checked(8)?;
        (t.event, t.n) = (true, u32::from_str_radix(n, 16).ok()?);
        let (end, rest) = rest.split_at_checked(2)?;
        t.end = match end {
            "6E" => false,
            "6F" => true,
            _ => return None,
        };
        if let Some(r) = rest.strip_prefix("29") {
            t.fragment = u32::from_str_radix(r.get(..8)?, 16).ok()?;
        }
        Some(t)
    }
    pub fn put(&self, key: &str, o: &mut Vec<u8>) {
        let d = o.begin_el(DOC, key.as_bytes());
        o.str("_data", &self.hex());
        o.end(d);
    }
    /// The token in a document's _id.
    pub fn of(doc: &[u8]) -> Option<Token> {
        let id = get(doc, b"_id").filter(|e| e.t == DOC && iter(e.v).nth(1).is_none())?;
        Token::read(opt_str(id.v, "_data")?)
    }
}
