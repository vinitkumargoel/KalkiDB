use bson::{Bson, Document};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    /// The directory cannot be opened: perhaps another process has it.
    Open(std::io::Error),
    Closed(String),
    /// The database refused a command, or could not carry it out.
    Command {
        /// MongoDB's number for it.
        code: i32,
        message: String,
        reply: Document,
    },
    /// Some values were not written.
    Write {
        errors: Vec<WriteError>,
        /// How many were.
        done: u64,
    },
    /// A value cannot be turned into a document, or a document into the value.
    Bson(String),
    /// A call that makes no sense.
    Usage(String),
}
#[derive(Debug, Clone)]
pub struct WriteError {
    /// Which of the values it was, from 0.
    pub index: usize,
    pub code: i32,
    pub message: String,
    /// All that the database says about it.
    pub details: Document,
}
impl WriteError {
    pub(crate) fn of(e: &Document) -> Option<WriteError> {
        Some(WriteError { index: super::number(e, "index") as usize, code: super::number(e, "code") as i32, message: e.get_str("errmsg").ok()?.into(), details: e.clone() })
    }
}
impl Error {
    pub(crate) fn of(reply: Document) -> Error {
        let (code, message) = (super::number(&reply, "code") as i32, reply.get_str("errmsg").unwrap_or_default().to_string());
        if code == 91 { Error::Closed(message) } else { Error::Command { code, message, reply } }
    }
    /// The error of a command that had one statement.
    pub(crate) fn single(self) -> Error {
        match self {
            Error::Write { mut errors, .. } if errors.len() == 1 => {
                let e = errors.remove(0);
                Error::Command { code: e.code, message: e.message, reply: e.details }
            }
            e => e,
        }
    }
    /// MongoDB's number for the error, or for the first of several.
    pub fn code(&self) -> Option<i32> {
        match self {
            Error::Command { code, .. } => Some(*code),
            Error::Write { errors, .. } => errors.first().map(|e| e.code),
            _ => None,
        }
    }
    /// Is a key taken that has to be unique?
    pub fn is_duplicate_key(&self) -> bool {
        self.code() == Some(11000)
    }
    /// Did a transaction come into conflict with another one, so that it would work if it began again?
    pub fn is_transient(&self) -> bool {
        matches!(self, Error::Command { reply, .. } if reply.get_array("errorLabels").is_ok_and(|a| a.contains(&Bson::from("TransientTransactionError"))))
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Open(e) => write!(f, "cannot open the database: {e}"),
            Error::Command { code, message, .. } => write!(f, "{message} (error {code})"),
            Error::Write { errors, .. } => write!(f, "{} not written; the first: {}", errors.len(), errors.first().map_or("", |e| &e.message)),
            Error::Closed(m) | Error::Bson(m) | Error::Usage(m) => f.write_str(m),
        }
    }
}
impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Open(e) => Some(e),
            _ => None,
        }
    }
}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::Open(e)
    }
}
impl From<bson::error::Error> for Error {
    fn from(e: bson::error::Error) -> Error {
        Error::Bson(e.to_string())
    }
}
