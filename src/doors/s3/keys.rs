//! Who may use the S3 door: a key has an id and a secret, and says what it may do in which buckets.
use crate::commands::cmd::Server;

/// What a key may do in a bucket. Each may do what those before it may.
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
pub enum Level {
    /// Get files and list them.
    Read,
    /// Store and delete them.
    Write,
    /// Make and delete the bucket itself, and change its settings.
    Manage,
}
/// A key whose signature may be believed: it has not ended, and may come from where the request comes from.
pub struct S3Key {
    pub id: String,
    pub secret: String,
    /// The buckets, and how much is allowed there. None: all buckets, also later ones.
    places: Vec<(Option<String>, Level)>,
}
impl S3Key {
    /// The one with this id.
    pub fn find(_srv: &Server, id: &str) -> Option<S3Key> {
        // Only until piece 08 has real keys: KALKIDB_S3_TEST_KEY=id:secret
        let test = std::env::var("KALKIDB_S3_TEST_KEY").ok()?;
        let (name, secret) = test.split_once(':')?;
        (name == id).then(|| S3Key { id: id.into(), secret: secret.into(), places: vec![(None, Level::Manage)] })
    }
    /// May it do this there? `bucket`: None asks whether it may in all buckets.
    pub fn may(&self, bucket: Option<&str>, level: Level) -> bool {
        self.places.iter().any(|(b, l)| *l >= level && (b.is_none() || b.as_deref() == bucket))
    }
}
