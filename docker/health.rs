//! What Docker runs to see whether the server in the container is alive: it says hello and waits for an answer. Ends with 0 if one
//! came. The image has no shell or client that could do this.
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::process::ExitCode;
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(5);

/// The command {hello: 1, $db: "admin"} as an OP_MSG.
fn hello() -> Vec<u8> {
    let mut doc = b"\x10hello\0\x01\0\0\0\x02$db\0\x06\0\0\0admin\0\0".to_vec();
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
    s.write_all(&hello())?;
    match s.read(&mut [0; 512]) {
        // with --tlsMode requireTLS the server hangs up on us, which only a living one does
        Err(e) if e.kind() != ErrorKind::ConnectionReset => Err(e),
        _ => Ok(()),
    }
}
fn main() -> ExitCode {
    let port = std::env::args().nth(1).map_or(Ok(27017), |p| p.parse());
    match port.map_err(|_| "usage: sandpiperdb-health [port]".to_string()).and_then(|p| ask(p).map_err(|e| format!("no answer on port {p}: {e}"))) {
        Ok(()) => ExitCode::SUCCESS,
        Err(m) => {
            eprintln!("{m}");
            ExitCode::FAILURE
        }
    }
}
