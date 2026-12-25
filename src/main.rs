#![allow(dead_code)]
mod admin;
mod agg;
mod auth;
mod bson;
mod btree;
mod cmd;
mod date;
mod err;
mod exec;
mod expr;
mod index;
mod log;
mod net;
mod plan;
mod project;
mod query;
mod regex;
mod store;
mod update;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::*};

const USAGE: &str = "sandpiperdb: a small, fast database that speaks MongoDB's protocol

  --dbpath <dir>     where the data is kept (default: ./data)
  --port <n>         port to listen on (default: 27017)
  --bind_ip <addr>   address to listen on (default: 127.0.0.1; 0.0.0.0 for every one)
  --threads <n>      event loops (default: one per core)
  --auth             require users to sign in";

static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Relaxed);
}
/// Has the process been asked to stop?
pub fn stopped() -> bool {
    STOP.load(Relaxed)
}
fn fail(m: impl std::fmt::Display) -> ! {
    eprintln!("sandpiperdb: {m}");
    std::process::exit(1)
}
fn main() {
    let (mut dir, mut port, mut bind, mut auth) = ("data".to_string(), 27017u16, "127.0.0.1".to_string(), false);
    let mut threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let (k, v) = a.split_once('=').map_or((a.clone(), None), |(k, v)| (k.into(), Some(v.to_string())));
        let mut val = || v.clone().or_else(|| args.next()).unwrap_or_else(|| fail(format!("{k} needs a value")));
        match &k[..] {
            "--dbpath" => dir = val(),
            "--port" => port = val().parse().unwrap_or_else(|_| fail("--port needs a number")),
            "--bind_ip" => bind = val(),
            "--threads" => threads = val().parse().ok().filter(|n| (1..=1024).contains(n)).unwrap_or_else(|| fail("--threads needs a number from 1")),
            "--auth" => auth = true,
            "--help" | "-h" => return println!("{USAGE}"),
            "--version" => return println!("sandpiperdb {} (MongoDB {} protocol)", env!("CARGO_PKG_VERSION"), admin::VERSION),
            _ => fail(format!("unknown option {k}\n\n{USAGE}")),
        }
    }
    // SAFETY: simple process settings; the handler only sets a flag.
    unsafe {
        for s in [libc::SIGTERM, libc::SIGINT] {
            libc::signal(s, on_signal as *const () as libc::sighandler_t);
        }
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        // few arenas: idle memory in each would add up
        libc::mallopt(libc::M_ARENA_MAX, 4);
        let mut r: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) == 0 {
            r.rlim_cur = r.rlim_max;
            libc::setrlimit(libc::RLIMIT_NOFILE, &r);
        }
    }
    let start = std::time::Instant::now();
    let db = store::Db::open(&dir).unwrap_or_else(|e| fail(format!("{dir}: {e}")));
    let srv = Arc::new(cmd::Server::new(db, auth, port));
    let (n, docs) = {
        let c = srv.db.cat.read().unwrap();
        (c.colls.len(), c.colls.values().map(|c| c.read().ids.count).sum::<usize>())
    };
    eprintln!(
        "sandpiperdb {}: {docs} documents in {n} collections, ready in {} ms on {bind}:{port} with {threads} threads{}",
        env!("CARGO_PKG_VERSION"),
        start.elapsed().as_millis(),
        if auth { "" } else { ", no sign-in required" }
    );
    if let Err(e) = net::serve(srv, &bind, threads) {
        fail(format!("{bind}:{port}: {e}"));
    }
}
