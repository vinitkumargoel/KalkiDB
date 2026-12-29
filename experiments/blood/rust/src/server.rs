//! A small server around the components, the same as blood/server.blood, where the protocol is described.
use crate::bson::{self, I64, STR};
use crate::btree::{Pos, Tree};
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::os::fd::AsRawFd;

#[derive(Default)]
struct Db {
    docs: Vec<u8>,
    at: Vec<u64>,
    ids: Tree,
    mails: Tree,
    key: Vec<u8>,
}
impl Db {
    fn id_key(&mut self, id: u64) {
        self.key.clear();
        self.key.push(0x20);
        self.key.extend_from_slice(&id.to_be_bytes());
    }
    fn mail_key(&mut self, mail: &[u8]) {
        self.key.clear();
        self.key.push(0x30);
        self.key.extend_from_slice(mail);
        self.key.extend_from_slice(&[0, 0]);
    }
    fn insert(&mut self, doc: &[u8]) -> bool {
        let (Some(id), Some(mail)) = (bson::get(doc, b"_id"), bson::get(doc, b"email")) else { return false };
        if id.t != I64 || mail.t != STR {
            return false;
        }
        let rid = (self.at.len() as u32).to_be_bytes();
        self.at.push(self.docs.len() as u64);
        self.docs.extend_from_slice(doc);
        self.id_key(bson::rd64(id.v));
        self.key.extend_from_slice(&rid);
        self.ids.insert(&self.key);
        self.mail_key(&mail.v[4..mail.v.len() - 1]);
        self.key.extend_from_slice(&rid);
        self.mails.insert(&self.key);
        true
    }
    /// The document of the first entry of the tree that begins with the key.
    fn find(&self, t: &Tree, k: &mut Vec<u8>) -> &[u8] {
        let p = t.seek(&self.key);
        if p == Pos::END || !t.read(p, k) || k.len() != self.key.len() + 4 || !k.starts_with(&self.key) {
            return &[];
        }
        let from = self.at[t.rid_at(p) as usize] as usize;
        &self.docs[from..from + bson::rd32(&self.docs[from..]) as usize]
    }
}

/// Answers all whole requests in rx.
fn answer(db: &mut Db, rx: &mut Vec<u8>, tx: &mut Vec<u8>, k: &mut Vec<u8>) {
    let mut at = 0;
    while rx.len() - at >= 5 {
        let len = bson::rd32(&rx[at..]) as usize;
        if rx.len() - at - 4 < len || len == 0 {
            break;
        }
        let (op, body) = (rx[at + 4], &rx[at + 5..at + 4 + len]);
        if op == b'i' {
            let ok = db.insert(body);
            tx.extend_from_slice(&(ok as u32).to_le_bytes());
            if ok {
                tx.push(1);
            }
        } else {
            if op == b'g' { db.id_key(bson::rd64(body)) } else { db.mail_key(body) }
            let doc = db.find(if op == b'g' { &db.ids } else { &db.mails }, k);
            tx.extend_from_slice(&(doc.len() as u32).to_le_bytes());
            tx.extend_from_slice(doc);
        }
        at += 4 + len;
    }
    rx.drain(..at);
}

struct Conn {
    s: TcpStream,
    rx: Vec<u8>,
}
/// Sockets wait: they are read only when something is there, and a client that sends one request at a time takes its answer.
pub fn serve(port: u16) {
    let mut db = Db::default();
    let listener = TcpListener::bind(("0.0.0.0", port)).unwrap();
    // SAFETY: plain system calls, with a list of events that is as long as they are told.
    let ep = unsafe { libc::epoll_create1(0) };
    let watch = |fd: i32, token: u64| {
        let mut e = libc::epoll_event { events: libc::EPOLLIN as u32, u64: token };
        assert_eq!(unsafe { libc::epoll_ctl(ep, libc::EPOLL_CTL_ADD, fd, &mut e) }, 0);
    };
    watch(listener.as_raw_fd(), 0);
    let mut conns: Vec<Option<Conn>> = vec![];
    let (mut tx, mut k) = (Vec::with_capacity(65536), vec![]);
    let mut events = vec![libc::epoll_event { events: 0, u64: 0 }; 512];
    loop {
        let n = unsafe { libc::epoll_wait(ep, events.as_mut_ptr(), 512, -1) }.max(0) as usize;
        for e in &events[..n] {
            let token = e.u64 as usize;
            if token == 0 {
                let (s, _) = listener.accept().unwrap();
                s.set_nodelay(true).unwrap();
                watch(s.as_raw_fd(), conns.len() as u64 + 1);
                conns.push(Some(Conn { s, rx: vec![] }));
                continue;
            }
            let Some(c) = &mut conns[token - 1] else { continue };
            c.rx.reserve(65536);
            let old = c.rx.len();
            // SAFETY: the bytes behind the end are reserved, and only those that were read are counted.
            let n = unsafe {
                let n = libc::read(c.s.as_raw_fd(), c.rx.as_mut_ptr().add(old).cast(), 65536).max(0) as usize;
                c.rx.set_len(old + n);
                n
            };
            tx.clear();
            if n > 0 {
                answer(&mut db, &mut c.rx, &mut tx, &mut k);
            }
            if n == 0 || c.s.write_all(&tx).is_err() {
                conns[token - 1] = None; // closing takes it off the list
            }
        }
    }
}
