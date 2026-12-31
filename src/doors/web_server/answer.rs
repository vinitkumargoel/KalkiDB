//! What goes back to whoever has sent a request.

pub struct Answer {
    pub code: &'static str,
    pub kind: &'static str,
    /// More headers, each with its line break.
    pub more: String,
    pub body: Vec<u8>,
}
pub fn answer(kind: &'static str, body: Vec<u8>) -> Answer {
    Answer { code: "200 OK", kind, more: String::new(), body }
}
/// An answer in words, which the dashboard shows.
pub fn refuse(code: &'static str, why: &str) -> Answer {
    Answer { code, kind: "text/plain; charset=utf-8", more: String::new(), body: why.as_bytes().to_vec() }
}
/// For what is no request, or one that no door of this kind takes.
pub fn not_understood() -> Answer {
    refuse("400 Bad Request", "This is no request that this server understands.")
}
