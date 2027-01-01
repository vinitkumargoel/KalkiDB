//! The door for programs that speak SFTP: FileZilla, WinSCP, scp, rclone and others see buckets as folders. It is off until --sftp opens it.
//!
//! SSH itself is russh's (Cargo.toml says why), which runs on tokio: a few threads for all connections (ssh.rs). Of SSH there is only what
//! SFTP needs, and no shell, no commands and no tunnels. Each session of SFTP has a thread (talk.rs), which works on the files like
//! a request over S3 does. Who may do what is decided in one place for both, s3/allow.rs.
mod change;
mod content;
mod guest;
mod host_key;
mod look;
mod path;
mod ssh;
mod talk;
mod wire;

use crate::base::report;
use crate::commands::cmd::Server;
use crate::doors::limits::Meter;
use crate::doors::shares::Shares;
use crate::doors::web_server::lock;
use crate::network::proxies::Proxies;
use russh::MethodKind;
use russh::keys::HashAlg;
use russh::server::Config;
use std::io;
use std::net::{SocketAddr, TcpListener};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

/// The name of its sessions, as other tools show it.
const NAME: &str = "KalkiDB SFTP";
/// Threads that encrypt and decrypt.
const THREADS: usize = 4;
/// A program that says nothing for so long, not even that it is still there when it is asked, is gone.
const SILENT: Duration = Duration::from_secs(120);
/// It is asked so often.
const ASKED: Duration = Duration::from_secs(30);

/// What sessions keep in memory for later and can't do without: files on their way, and what was asked while the answers were not taken.
static HELD: Shares = Shares::new(16, 32 << 20, 1 << 30, 16 << 20);
/// What makes them faster: pieces of files that are read, and names of folders. Who gets no room for it reads again what he needs. So nobody
/// who may only read takes the room of those who write.
static KEPT: Shares = Shares::new(16, 32 << 20, 1 << 30, 16 << 20);

/// Lets programs in from now on, at the address that it returns and the others. `proxies`: what passes on connections, and says first on each
/// where it comes from.
pub fn open(srv: &Arc<Server>, all: Vec<TcpListener>, proxies: Proxies) -> io::Result<SocketAddr> {
    let first = all[0].local_addr()?;
    let key = host_key::of(srv.db.dir.as_ref())?;
    let print = key.public_key().fingerprint(HashAlg::Sha256);
    let mut config = Config::default();
    config.server_id = russh::SshId::Standard("SSH-2.0-KalkiDB".into());
    config.methods = (&[MethodKind::Password][..]).into();
    config.keys = vec![key];
    config.max_auth_attempts = crate::commands::admin::guesses::EACH as usize;
    config.auth_rejection_time = Duration::from_millis(300);
    config.auth_rejection_time_initial = Some(Duration::ZERO);
    config.max_channels = ssh::CHANNELS;
    // (so many packets wait for a session that is busy, each of 32 KB at the most)
    config.channel_buffer_size = 4;
    config.inactivity_timeout = Some(SILENT);
    config.keepalive_interval = Some(ASKED);
    config.nodelay = true;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(THREADS);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(threads).max_blocking_threads(threads).thread_name("sftp").enable_io().enable_time().build()?;
    let door = Arc::new(ssh::Door::new(srv.clone(), config, rt.handle().clone(), proxies));
    for l in all {
        let at = l.local_addr()?;
        l.set_nonblocking(true)?;
        let l = {
            let _in = rt.enter();
            tokio::net::TcpListener::from_std(l)?
        };
        rt.spawn(ssh::accept(door.clone(), l));
        let shown = if at.ip().is_unspecified() || at.ip().is_loopback() { format!("localhost:{}", at.port()) } else { at.to_string() };
        report::say('I', "CONTROL", &format!("programs can store files at sftp://{shown}, and see there a server with the key {print}"));
    }
    // (it lives as long as the server)
    std::mem::forget(rt);
    Ok(first)
}
/// Something is wrong here that no other request would change.
fn broken(why: &str) {
    static TOLD: LazyLock<Mutex<Meter>> = LazyLock::new(Mutex::default);
    if lock(&TOLD).tells() {
        report::say('W', "STORAGE", &format!("sftp: a request failed: {why}. Others that fail soon after it are not told of"));
    }
}
