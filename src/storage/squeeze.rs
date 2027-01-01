//! zstd for the blocks of data files (shred.rs), with a dictionary: pieces of text from all over a data file that its blocks refer
//! to. A block is small, so that a single document is read fast, and by itself it has seen too little of what repeats in a file.
//!
//! Files that hold the same kind of documents mostly share one dictionary. Each has a copy, so that it can be read alone, but in
//! memory there is only one.
use crate::types::bson::hash_bytes;
use std::cell::RefCell;
use std::io::Cursor;
use std::sync::{Arc, Mutex, Weak};
use zstd_safe::{CCtx, CDict, CParameter, DCtx, DDict, DParameter, FrameFormat};

/// How hard it tries. Level 1 is hardly faster here, and makes far less of a dictionary. Level 9 saves 7% more and takes three times as long.
const LEVEL: i32 = 3;
/// The most a dictionary may have. It takes a fifth to a third of that in the file, and all of it in memory.
pub const MOST: usize = 512 << 10;

pub struct Dict {
    pub hash: u64,
    pub size: usize,
    to_read: DDict<'static>,
}
/// Those in use.
static ALL: Mutex<Vec<Weak<Dict>>> = Mutex::new(vec![]);
/// See fork::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    crate::base::fork::renew(&ALL, vec![]);
}
impl Dict {
    /// The one with this content, which `get` gives when it is not in memory yet.
    pub fn find(hash: u64, get: impl FnOnce() -> Option<Vec<u8>>) -> Option<Arc<Dict>> {
        let mut all = ALL.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(d) = all.iter().filter_map(Weak::upgrade).find(|d| d.hash == hash) {
            return Some(d);
        }
        // (two that ask at once must not both keep one)
        let raw = get().filter(|r| hash_bytes(7, r) == hash)?;
        let d = Arc::new(Dict { hash, size: raw.len(), to_read: DDict::try_create(&raw)? });
        all.retain(|d| d.strong_count() > 0);
        all.push(Arc::downgrade(&d));
        Some(d)
    }
}
/// A dictionary for writing.
pub struct Writer {
    pub dict: Arc<Dict>,
    /// What a file holds of it.
    pub packed: Vec<u8>,
    to_write: CDict<'static>,
}
impl Writer {
    /// Makes a dictionary: the best of the texts, if there are enough, and all of `common`, which should be short. None: there is nothing for it.
    pub fn train(texts: &[u8], common: &[u8]) -> Option<Writer> {
        let common = &common[..common.len().min(MOST / 8)];
        let mut raw = Self::best_of(texts, MOST - common.len()).unwrap_or_default();
        raw.extend_from_slice(common);
        if raw.len() < 64 {
            return None;
        }
        let mut packed = vec![];
        CCtx::create().compress(&mut behind(&mut packed, 0, zstd_safe::compress_bound(raw.len())), &raw, 12).ok()?;
        let to_write = CDict::try_create(&raw, LEVEL)?;
        Some(Writer { dict: Dict::find(hash_bytes(7, &raw), || Some(raw))?, packed, to_write })
    }
    fn best_of(texts: &[u8], most: usize) -> Option<Vec<u8>> {
        let most = most.min(texts.len() / 8);
        if most < 4096 {
            return None;
        }
        let sizes: Vec<usize> = texts.chunks(2048).map(<[u8]>::len).collect();
        let mut raw = Vec::with_capacity(most);
        zstd_safe::train_from_buffer(&mut raw, texts, &sizes).ok()?;
        // What it knows about how often bytes occur is right for no field, as each has bytes of its own.
        // SAFETY: a plain look at our own memory. A result that is no size is an error code, larger than any.
        let head = unsafe { zstd_safe::zstd_sys::ZDICT_getDictHeaderSize(raw.as_ptr().cast(), raw.len()) };
        raw.get(head..).map(<[u8]>::to_vec)
    }
}
/// What a file holds of a dictionary, as it was.
pub fn unpack_dict(packed: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut raw = vec![];
    let n = DCtx::create().decompress(&mut behind(&mut raw, 0, size.min(MOST)), packed).ok()?;
    (n == size).then_some(raw)
}
/// `n` bytes of room behind the first `at` bytes of a vector, for the library to write to.
fn behind(out: &mut Vec<u8>, at: usize, n: usize) -> Cursor<&mut Vec<u8>> {
    out.reserve(at + n - out.len());
    let mut c = Cursor::new(out);
    c.set_position(at as u64);
    c
}
thread_local! {
    static PACK: RefCell<Option<CCtx<'static>>> = const { RefCell::new(None) };
    static UNPACK: RefCell<Option<DCtx<'static>>> = const { RefCell::new(None) };
}
/// Appends d in compressed form, without what is known anyway: that it is zstd, and its size.
pub fn squeeze(with: Option<&Writer>, d: &[u8], out: &mut Vec<u8>) {
    PACK.with_borrow_mut(|c| {
        let c = c.get_or_insert_with(|| {
            let mut c = CCtx::create();
            for p in [CParameter::Format(FrameFormat::Magicless), CParameter::ContentSizeFlag(false), CParameter::DictIdFlag(false), CParameter::CompressionLevel(LEVEL)] {
                c.set_parameter(p).expect("the library knows it");
            }
            c
        });
        if let Some(w) = with {
            c.ref_cdict(&w.to_write).expect("nothing is being compressed");
        }
        let at = out.len();
        c.compress2(&mut behind(out, at, zstd_safe::compress_bound(d.len())), d).expect("there is room for all that it may write");
        if with.is_some() {
            // the next one may come when this dictionary is gone
            c.disable_dictionary().expect("nothing is being compressed");
        }
    })
}
/// Appends the n bytes that z stands for. False: it doesn't.
pub fn restore(with: Option<&Dict>, z: &[u8], n: usize, out: &mut Vec<u8>) -> bool {
    UNPACK.with_borrow_mut(|c| {
        let c = c.get_or_insert_with(|| {
            let mut c = DCtx::create();
            c.set_parameter(DParameter::Format(FrameFormat::Magicless)).expect("the library knows it");
            c
        });
        let at = out.len();
        let mut to = behind(out, at, n);
        let r = match with {
            Some(d) => c.decompress_using_ddict(&mut to, z, &d.to_read),
            None => c.decompress(&mut to, z),
        };
        let good = r == Ok(n);
        if !good {
            out.truncate(at);
        }
        good
    })
}
