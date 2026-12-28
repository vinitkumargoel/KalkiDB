//! The functions of kalkidb.h, which says what they do. All of it happens in the engine; here pointers become slices.
use crate::embed::{Database, Options, Pace, Ran, log_to};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

const OK: c_int = 0;
const ERROR: c_int = 1;
const LATER: c_int = 2;
const UNFLUSHED: c_int = 3;
const TRANSACTIONS: c_int = 1;
const QUICK: c_int = 1;
const BRIEF: c_int = 2;
const TURNS: c_int = 4;

/// A Vec taken apart. All zeros: an empty one.
#[repr(C)]
pub struct Reply {
    data: *mut u8,
    length: usize,
    capacity: usize,
}
impl Reply {
    /// SAFETY: `self` is as `put` left it, or all zeros.
    unsafe fn take(&mut self) -> Vec<u8> {
        let r = std::mem::replace(self, Reply { data: std::ptr::null_mut(), length: 0, capacity: 0 });
        if r.data.is_null() { vec![] } else { unsafe { Vec::from_raw_parts(r.data, r.length.min(r.capacity), r.capacity) } }
    }
    fn put(&mut self, v: Vec<u8>) {
        let mut v = std::mem::ManuallyDrop::new(v);
        // an empty Vec points nowhere
        let data = if v.capacity() == 0 { std::ptr::null_mut() } else { v.as_mut_ptr() };
        *self = Reply { data, length: v.len(), capacity: v.capacity() };
    }
}
/// Memory of one large reply is not kept for the small ones after it.
const KEEP: usize = 1 << 20;

/// SAFETY: p points to n bytes, or n is 0.
unsafe fn slice<'a>(p: *const u8, n: usize) -> &'a [u8] {
    if p.is_null() || n == 0 { &[] } else { unsafe { std::slice::from_raw_parts(p, n) } }
}
/// Fills a reply through f. No panic may leave the library.
unsafe fn fill(reply: *mut Reply, f: impl FnOnce(&mut Vec<u8>) -> Ran) -> c_int {
    let Some(reply) = (unsafe { reply.as_mut() }) else { return ERROR };
    let mut o = unsafe { reply.take() };
    o.clear();
    if o.capacity() > KEEP {
        o = vec![];
    }
    let r = catch_unwind(AssertUnwindSafe(|| f(&mut o)));
    reply.put(o);
    match r {
        Ok(Ran::Done) => OK,
        Ok(Ran::Later) => LATER,
        Ok(Ran::Unflushed) => UNFLUSHED,
        Err(_) => ERROR,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kalkidb_open(directory: *const c_char, flags: c_int, db: *mut *mut Database, error: *mut c_char, size: usize) -> c_int {
    let fail = |why: &str| {
        if !error.is_null() && size > 0 {
            // cut at the end of a letter
            let n = (0..=why.len().min(size - 1)).rev().find(|&n| why.is_char_boundary(n)).unwrap_or(0);
            unsafe {
                std::ptr::copy_nonoverlapping(why.as_ptr(), error.cast(), n);
                *error.add(n) = 0;
            }
        }
        ERROR
    };
    if directory.is_null() || db.is_null() {
        return fail("a directory and a place for the database are needed");
    }
    let dir = unsafe { CStr::from_ptr(directory) };
    let dir = std::os::unix::ffi::OsStrExt::from_bytes(dir.to_bytes());
    let dir: &std::ffi::OsStr = dir;
    unsafe { *db = std::ptr::null_mut() };
    match catch_unwind(|| Database::open(Path::new(dir), Options { transactions: flags & TRANSACTIONS != 0 })) {
        Ok(Ok(d)) => {
            unsafe { *db = Box::into_raw(Box::new(d)) };
            OK
        }
        Ok(Err(e)) => fail(&format!("{}: {e}", Path::new(dir).display())),
        Err(_) => fail("internal error while opening the database"),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kalkidb_run(db: *const Database, command: *const u8, length: usize, reply: *mut Reply) -> c_int {
    unsafe { kalkidb_call(db, command, length, std::ptr::null(), std::ptr::null(), 0, 0, reply) }
}
/// Does this command take turns? Some(true): from its beginning. Nobody waits for such a query but its caller, whereas what a transaction reads
/// keeps others from what it has changed for as long as it takes, and a getMore may be a change stream's.
fn turns(command: &[u8]) -> Option<bool> {
    match crate::bson::iter(command).next()?.key {
        _ if crate::bson::get(command, b"autocommit").is_some() => None,
        b"find" | b"aggregate" | b"count" | b"distinct" => Some(true),
        b"getMore" => Some(false),
        _ => None,
    }
}
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn kalkidb_call(db: *const Database, command: *const u8, length: usize, list: *const c_char, items: *const u8, size: usize, flags: c_int, reply: *mut Reply) -> c_int {
    let Some(db) = (unsafe { db.as_ref() }) else { return ERROR };
    let list = if list.is_null() {
        None
    } else {
        match unsafe { CStr::from_ptr(list) }.to_str() {
            Ok(name) => Some((name, unsafe { slice(items, size) })),
            Err(_) => return ERROR,
        }
    };
    let pace = match flags {
        f if f & BRIEF != 0 => Pace::Brief,
        f if f & QUICK != 0 => Pace::Quick,
        _ => Pace::Any,
    };
    let run = |o: &mut Vec<u8>| db.handle(unsafe { slice(command, length) }, list, pace, o);
    let query = if flags & TURNS != 0 { turns(unsafe { slice(command, length) }) } else { None };
    unsafe { fill(reply, |o| if let Some(first) = query { crate::turns::playing(first, || run(o)) } else { run(o) }) }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kalkidb_run_json(db: *const Database, command: *const c_char, reply: *mut Reply) -> c_int {
    let (Some(db), false) = (unsafe { db.as_ref() }, command.is_null()) else { return ERROR };
    let command = unsafe { CStr::from_ptr(command) };
    let r = unsafe {
        fill(reply, |o| {
            *o = db.run_json(command.to_bytes());
            o.push(0);
            Ran::Done
        })
    };
    if r == OK {
        unsafe { (*reply).length -= 1 };
    }
    r
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kalkidb_flush(db: *const Database) -> c_int {
    let Some(db) = (unsafe { db.as_ref() }) else { return ERROR };
    match catch_unwind(AssertUnwindSafe(|| db.flush())) {
        Ok(Ok(())) => OK,
        _ => ERROR,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kalkidb_close(db: *const Database) {
    if let Some(db) = unsafe { db.as_ref() } {
        _ = catch_unwind(AssertUnwindSafe(|| db.close()));
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kalkidb_free(db: *mut Database) {
    if !db.is_null() {
        _ = catch_unwind(AssertUnwindSafe(|| drop(unsafe { Box::from_raw(db) })));
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kalkidb_reply_free(reply: *mut Reply) {
    if let Some(r) = unsafe { reply.as_mut() } {
        drop(unsafe { r.take() });
    }
}
struct Context(*mut c_void);
// SAFETY: the header says that the function is called from any thread.
unsafe impl Send for Context {}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kalkidb_log(hear: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>, context: *mut c_void) {
    let context = Context(context);
    log_to(hear.map(|f| -> Box<dyn Fn(&str) + Send> {
        Box::new(move |line| {
            let context = &context;
            let line = std::ffi::CString::new(line.replace('\0', " ")).unwrap_or_default();
            unsafe { f(context.0, line.as_ptr()) }
        })
    }));
}
#[unsafe(no_mangle)]
pub extern "C" fn kalkidb_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}
