//! What Docker runs to see whether the server in the container is alive: it asks something and waits for an answer. Ends with 0 if
//! one came. The image has no shell or client that could do this.
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::process::ExitCode;
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(5);

/// The first step of a sign-in as a user who isn't there, as an OP_MSG. Anyone may send it, and unlike hello it looks into the
/// catalog of the database, so a server that has locked itself out of its data does not answer.
fn question() -> Vec<u8> {
    const SAYS: &[u8] = b"n,,n=health,r=kalkidb-health";
    let mut doc = b"\x10saslStart\0\x01\0\0\0\x02mechanism\0\x0e\0\0\0SCRAM-SHA-256\0\x05payload\0".to_vec();
    doc.extend((SAYS.len() as u32).to_le_bytes());
    doc.push(0);
    doc.extend(SAYS);
    doc.extend(b"\x02$db\0\x06\0\0\0admin\0\0");
    doc.splice(0..0, (doc.len() as u32 + 4).to_le_bytes());
    let mut msg = (doc.len() as u32 + 21).to_le_bytes().to_vec();
    for x in [1u32, 0, 2013, 0] {
        msg.extend(x.to_le_bytes()); // number, answer to, kind of message, flags
    }
    msg.push(0);
    msg.extend(doc);
    msg
}
fn ask(port: u16) -> std::io::Result<()> {
    let mut s = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), PATIENCE)?;
    s.set_read_timeout(Some(PATIENCE))?;
    s.write_all(&question())?;
    match s.read(&mut [0; 512]) {
        // with --tlsMode requireTLS the server hangs up on us, which only a living one does
        Err(e) if e.kind() != ErrorKind::ConnectionReset => Err(e),
        _ => Ok(()),
    }
}
/// The port in the options of the server, which is the first process of the container, or stands in the options of that one.
fn given(options: &[u8]) -> Option<u16> {
    let all: Vec<&str> = options.split(|c| *c == 0).filter_map(|a| std::str::from_utf8(a).ok()).collect();
    let at = all.iter().position(|a| *a == "--port" || a.starts_with("--port="))?;
    all[at].strip_prefix("--port=").or(all.get(at + 1).copied())?.parse().ok().filter(|p| *p > 0)
}
fn main() -> ExitCode {
    let port = std::env::args().nth(1).map_or_else(|| Ok(std::fs::read("/proc/1/cmdline").ok().and_then(|o| given(&o)).unwrap_or(27017)), |p| p.parse());
    match port.map_err(|_| "usage: kalkidb-health [port]".to_string()).and_then(|p| ask(p).map_err(|e| format!("no answer on port {p}: {e}"))) {
        Ok(()) => ExitCode::SUCCESS,
        Err(m) => {
            eprintln!("{m}");
            ExitCode::FAILURE
        }
    }
}
