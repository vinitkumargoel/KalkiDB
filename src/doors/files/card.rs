//! What is known of a file beside its content.
use super::locks::{self, Lock};
use crate::storage::blobs::Id;
use crate::types::bson::*;
use crate::types::convert_bin::unhex;

/// A part of a file's content: a whole blob.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub id: Id,
    pub len: u64,
}
/// Where the content of a file is that was moved to cheaper storage (tiers.rs). Its card names no blobs then.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Far {
    /// t: the name of that storage.
    pub tier: String,
    /// o: the name that it has there. No other card has the same one, but for the double of a version.
    pub name: String,
    /// p: the lengths of its pieces, if it had more than one.
    pub lens: Vec<u64>,
    /// s: a checksum of each block of its content (tiers/proof.rs), eight bytes for each. None for those that were moved by older versions.
    pub sums: Vec<i64>,
    /// l: how long those blocks are. The last one may be shorter.
    pub block: u64,
    /// i: the first of the blobs that it was in, by which messages about the file still know it.
    pub first: Id,
}
impl Far {
    fn write(&self) -> Vec<u8> {
        doc(|o| {
            o.str("t", &self.tier);
            o.str("o", &self.name);
            if !self.lens.is_empty() {
                o.raw(ARRAY, b"p", &V::array(self.lens.iter().map(|n| V::i64(*n as i64))).b);
            }
            if !self.sums.is_empty() {
                o.raw(BIN, b"s", &binary(0, &self.sums.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<_>>()));
                o.i64("l", self.block as i64);
            }
            o.raw(OID, b"i", &self.first);
        })
    }
    fn read(d: &[u8]) -> Option<Far> {
        let lens = get(d, b"p").iter().flat_map(|p| p.items()).map(|n| n.as_i64()?.try_into().ok()).collect::<Option<_>>()?;
        let sums = get(d, b"s").filter(|s| s.t == BIN).map_or(vec![], |s| s.v[5..].chunks_exact(8).map(|n| i64::from_le_bytes(n.try_into().unwrap())).collect());
        Some(Far { tier: opt_str(d, "t")?.into(), name: opt_str(d, "o")?.into(), lens, sums, block: opt_int(d, "l", 0).try_into().ok()?, first: get(d, b"i")?.v.try_into().ok()? })
    }
}
/// The document of a file, without its _id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    /// b
    pub bucket: String,
    /// k
    pub key: String,
    /// n
    pub size: u64,
    /// e: the MD5 of the content in hex, or for an upload in parts that of the MD5s of its parts, and how many they were: "9f..-3".
    /// Without quotes.
    pub etag: String,
    /// t
    pub kind: String,
    /// h: headers that go back as they came, by their names in small letters: cache-control, content-disposition, content-encoding,
    /// content-language, expires.
    pub headers: Vec<(String, String)>,
    /// m: what the sender has said of it (x-amz-meta-...), by the names without that beginning.
    pub meta: Vec<(String, String)>,
    /// s: a checksum that the sender has given and we have checked, as ("crc32", base64).
    pub sums: Vec<(String, String)>,
    /// cs: that of each of its pieces, one after the other as plain bytes, if it came in parts that had one of the same kind.
    pub part_sums: Vec<u8>,
    /// g: its tags, by their names.
    pub tags: Vec<(String, String)>,
    /// v: which version of the file this is. Empty, and then not in the document: the one that S3 calls "null".
    pub version: String,
    /// o: which of the versions of its key is newer: the one with the higher number. 0, and then not in the document: it was stored when
    /// its bucket kept no versions. See versions.rs.
    pub order: i64,
    /// lock: what keeps this version from being deleted, if anything does. See locks.rs.
    pub lock: Lock,
    /// gone: this is no file, but says that there is none since then. Only among the versions.
    pub gone: bool,
    /// at: when it was stored, in milliseconds.
    pub at: i64,
    /// c: its content, in order. An empty file has none, nor has one that was moved.
    pub pieces: Vec<Piece>,
    /// far: where the content is instead.
    pub far: Option<Far>,
}
impl Card {
    /// The MD5 of its content, if the card says it.
    pub fn md5(&self) -> Option<[u8; 16]> {
        let mut o = [0; 16];
        (self.etag.len() == 32 && unhex(self.etag.as_bytes(), &mut o).is_ok()).then_some(o)
    }
    pub fn ids(&self) -> Vec<Id> {
        self.pieces.iter().map(|p| p.id).collect()
    }
    /// The lengths of the pieces of its content, wherever that is.
    pub fn lens(&self) -> Vec<u64> {
        match &self.far {
            Some(f) if f.lens.is_empty() => vec![self.size],
            Some(f) => f.lens.clone(),
            None => self.pieces.iter().map(|p| p.len).collect(),
        }
    }
    /// The first of the blobs that its content is in, or was in before it was moved.
    pub fn first(&self) -> Option<Id> {
        self.far.as_ref().map(|f| f.first).or_else(|| self.pieces.first().map(|p| p.id))
    }
    /// The condition that a document has this content and no other. (A blob belongs to one file, so the first one tells.)
    pub fn put_content(&self, o: &mut Vec<u8>) {
        match (&self.far, self.pieces.first()) {
            (Some(f), _) => o.str("far.o", &f.name),
            (None, Some(p)) => o.raw(OID, b"c.0.i", &p.id),
            (None, None) => o.i64("n", self.size as i64),
        }
    }
    /// What of its content the other card has not, to be let go.
    pub fn without(mut self, other: &Card) -> Card {
        self.pieces.retain(|p| !other.pieces.contains(p));
        if self.far == other.far {
            self.far = None;
        }
        self
    }
    /// Its class of storage, as S3 names it.
    pub fn class(&self) -> &str {
        self.far.as_ref().map_or(super::tiers::STANDARD, |f| &f.tier)
    }
    /// Its version as S3 names it.
    pub fn version_id(&self) -> &str {
        if self.version.is_empty() { "null" } else { &self.version }
    }
    /// How many parts it was uploaded in. None: it came in one.
    pub fn parts(&self) -> Option<usize> {
        self.etag.contains('-').then(|| self.lens().len())
    }
    /// The checksum of one of its parts, counted from 0, by its name and its bytes.
    pub fn part_sum(&self, i: usize) -> Option<(&str, &[u8])> {
        let (name, _) = self.sums.first()?;
        let len = self.part_sums.len().checked_div(self.lens().len()).filter(|n| *n > 0)?;
        self.part_sums.chunks_exact(len).nth(i).map(|s| (&name[..], s))
    }
    /// The fields by which a write finds this card and no later one of the same key: not if the file was replaced, nor if anything that
    /// is known of it was changed.
    pub fn same(&self) -> Vec<u8> {
        let d = self.write();
        doc(|o| {
            for k in ["e", "t", "h", "m", "g", "v", "o", locks::FIELD, "at"] {
                match get(&d, k.as_bytes()) {
                    Some(e) => o.el(&e),
                    None => o.doc(k, &doc(|o| o.bool("$exists", false))),
                }
            }
            self.put_content(o);
        })
    }
    pub fn write(&self) -> Vec<u8> {
        // (pairs in a list, as a name may have dots or begin with $)
        let pairs = |o: &mut Vec<u8>, name: &str, all: &[(String, String)]| {
            if !all.is_empty() {
                o.raw(ARRAY, name.as_bytes(), &V::array(all.iter().map(|(k, v)| V::array([V::str(k), V::str(v)]))).b);
            }
        };
        doc(|o| {
            o.str("b", &self.bucket);
            o.str("k", &self.key);
            o.i64("n", self.size as i64);
            o.str("e", &self.etag);
            o.str("t", &self.kind);
            pairs(o, "h", &self.headers);
            pairs(o, "m", &self.meta);
            pairs(o, "s", &self.sums);
            if !self.part_sums.is_empty() {
                o.raw(BIN, b"cs", &binary(0, &self.part_sums));
            }
            pairs(o, "g", &self.tags);
            if !self.version.is_empty() {
                o.str("v", &self.version);
            }
            if self.order != 0 {
                o.i64("o", self.order);
            }
            if !self.lock.is_none() {
                o.doc(locks::FIELD, &self.lock.write());
            }
            if self.gone {
                o.bool("gone", true);
            }
            o.date("at", self.at);
            let pieces = self.pieces.iter().map(|p| {
                V::own(
                    DOC,
                    doc(|o| {
                        o.raw(OID, b"i", &p.id);
                        o.i64("n", p.len as i64);
                    }),
                )
            });
            o.raw(ARRAY, b"c", &V::array(pieces).b);
            if let Some(f) = &self.far {
                o.doc("far", &f.write());
            }
        })
    }
    /// None: this is no card.
    pub fn read(d: &[u8]) -> Option<Card> {
        let text = |k| opt_str(d, k).map(String::from);
        let pairs = |k: &[u8]| -> Vec<(String, String)> {
            let one = |e: El| {
                let mut i = e.items().map(|x| x.as_str().unwrap_or("").to_string());
                Some((i.next()?, i.next()?))
            };
            get(d, k).iter().flat_map(|l| l.items()).filter_map(one).collect()
        };
        Some(Card {
            bucket: text("b")?,
            key: text("k")?,
            size: opt_int(d, "n", -1).try_into().ok()?,
            etag: text("e")?,
            kind: text("t")?,
            headers: pairs(b"h"),
            meta: pairs(b"m"),
            sums: pairs(b"s"),
            part_sums: get(d, b"cs").filter(|e| e.t == BIN).map_or(vec![], |e| e.v[5..].to_vec()),
            tags: pairs(b"g"),
            version: text("v").unwrap_or_default(),
            order: opt_int(d, "o", 0),
            lock: Lock::of(d)?,
            gone: opt_bool(d, "gone", false),
            at: get(d, b"at").filter(|e| e.t == DATE)?.millis(),
            pieces: Card::pieces_of(d)?,
            far: get(d, b"far").map_or(Some(None), |f| Far::read(f.v).map(Some))?,
        })
    }
    /// The blobs that a document names in its field c: a card, or a part of an upload.
    pub fn pieces_of(d: &[u8]) -> Option<Vec<Piece>> {
        get(d, b"c")?.items().map(|p| Some(Piece { id: get(p.v, b"i").filter(|i| i.t == OID)?.v.try_into().ok()?, len: opt_int(p.v, "n", -1).try_into().ok()? })).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_card_comes_back() {
        let pair = |a: &str, b: &str| vec![(a.to_string(), b.to_string())];
        let c = Card {
            bucket: "b".into(),
            key: "a/ü $.txt".into(),
            size: 1 << 40,
            etag: "0-2".into(),
            kind: "text/plain".into(),
            headers: pair("cache-control", "no-store"),
            meta: pair("$a.b", ""),
            sums: vec![],
            part_sums: vec![1, 2, 3, 4],
            tags: pair("a", "b"),
            version: "7".into(),
            order: 1 << 40,
            lock: Lock { until: Some((locks::Mode::Governance, 7)), held: true },
            gone: true,
            at: 5,
            pieces: vec![Piece { id: [7; 12], len: 1 << 40 }, Piece { id: [8; 12], len: 0 }],
            far: None,
        };
        assert_eq!(Card::read(&c.write()), Some(c.clone()));
        let far = Far { tier: "COLD".into(), name: "b/1".into(), lens: vec![5, 1 << 40], sums: vec![-3, 9], block: 1 << 39, first: [7; 12] };
        let moved = Card { pieces: vec![], far: Some(far.clone()), ..c.clone() };
        assert_eq!(Card::read(&moved.write()), Some(moved.clone()));
        assert_eq!((moved.lens(), moved.parts(), moved.first()), (vec![5, 1 << 40], Some(2), c.first()));
        assert_eq!(get(&moved.same(), b"far.o").and_then(|n| n.as_str().map(String::from)).as_deref(), Some("b/1"));
        assert_eq!((moved.clone().without(&moved).far, c.clone().without(&moved).pieces.len()), (None, 2));
        // (one that says so in a way that this server doesn't know is no card, and not an empty file)
        assert_eq!(
            Card::read(&doc(|o| {
                iter(&c.write()).for_each(|e| o.el(&e));
                o.doc("far", &doc(|o| o.str("t", "COLD")));
            })),
            None
        );
        assert_eq!(Card::read(EMPTY), None);
    }
}
