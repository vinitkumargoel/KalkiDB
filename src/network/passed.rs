//! The PROXY protocol, versions 1 and 2: what a program that passes on TCP connections says first on each, to tell where it comes from.
//! `tailscale serve --proxy-protocol=2`, HAProxy, nginx (`proxy_protocol on`) and the load balancers of clouds send it. Only who was named
//! with --proxy or --sftpProxy is asked for it: anyone could write these few bytes.
use std::net::{IpAddr, Ipv6Addr, SocketAddr};

const ONE: &[u8] = b"PROXY ";
const TWO: &[u8] = b"\r\n\r\n\0\r\nQUIT\n";
/// The longest line of version 1.
const LINE: usize = 107;
/// The addresses in version 2, and what may be added to them.
const MOST: usize = 4096;

#[derive(Debug, PartialEq)]
pub enum Head {
    /// It may be one, and there is more to come.
    Part,
    /// None is there.
    None,
    /// So many bytes, and where the connection comes from. None: from the one who passes on, as when it asks whether the server is there.
    Whole(usize, Option<SocketAddr>),
    /// It begins as one, and is none.
    Broken,
}
/// Reads the beginning of a connection.
pub fn head(b: &[u8]) -> Head {
    let begins = |with: &[u8]| b.iter().zip(with).all(|(a, b)| a == b);
    match () {
        _ if b.is_empty() => Head::Part,
        _ if begins(ONE) => if b.len() < ONE.len() { Head::Part } else { first(b) },
        _ if begins(TWO) => if b.len() < TWO.len() + 4 { Head::Part } else { second(b) },
        _ => Head::None,
    }
}
fn first(b: &[u8]) -> Head {
    let Some(end) = b.iter().take(LINE).position(|c| *c == b'\n') else { return if b.len() < LINE { Head::Part } else { Head::Broken } };
    let Some(line) = b[ONE.len()..end].strip_suffix(b"\r").and_then(|l| std::str::from_utf8(l).ok()) else { return Head::Broken };
    let words: Vec<&str> = line.split(' ').collect();
    let from = match words[..] {
        ["UNKNOWN", ..] => None,
        ["TCP4" | "TCP6", from, _, port, _] => match (from.parse::<IpAddr>(), port.parse()) {
            (Ok(ip), Ok(port)) if ip.is_ipv4() == (words[0] == "TCP4") => Some(SocketAddr::new(ip.to_canonical(), port)),
            _ => return Head::Broken,
        },
        _ => return Head::Broken,
    };
    Head::Whole(end + 1, from)
}
fn second(b: &[u8]) -> Head {
    let (what, family, len) = (b[12], b[13], u16::from_be_bytes([b[14], b[15]]) as usize);
    if what >> 4 != 2 || what & 15 > 1 || len > MOST {
        return Head::Broken;
    }
    let Some(said) = b.get(16..16 + len) else { return Head::Part };
    let port = |at: usize| u16::from_be_bytes([said[at], said[at + 1]]);
    let from = match family {
        _ if what & 15 == 0 => None,
        0x11 if len >= 12 => Some(SocketAddr::new(IpAddr::from([said[0], said[1], said[2], said[3]]), port(8))),
        0x21 if len >= 36 => Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(&said[..16]).unwrap())).to_canonical(), port(32))),
        0x11 | 0x21 => return Head::Broken,
        _ => None,
    };
    Head::Whole(16 + len, from)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn two(what: u8, family: u8, said: &[u8]) -> Vec<u8> {
        [TWO, &[what, family, 0, said.len() as u8], said].concat()
    }
    #[test]
    fn both_versions_in_any_pieces() {
        let four = [100, 64, 0, 7, 127, 0, 0, 1, 0x30, 0x39, 0x69, 0x89];
        let mut six = vec![0; 36];
        (six[0], six[1], six[15], six[33]) = (0xfd, 0x7a, 9, 80);
        for (h, from) in [
            (b"PROXY TCP4 100.64.0.7 127.0.0.1 12345 27017\r\n".to_vec(), Some("100.64.0.7:12345")),
            (b"PROXY TCP6 fd7a::9 ::1 80 27017\r\n".to_vec(), Some("[fd7a::9]:80")),
            (b"PROXY TCP6 ::ffff:1.2.3.4 ::1 80 27017\r\n".to_vec(), Some("1.2.3.4:80")),
            (b"PROXY UNKNOWN\r\n".to_vec(), None),
            (two(0x21, 0x11, &four), Some("100.64.0.7:12345")),
            (two(0x21, 0x11, &[&four[..], b"\x03\0\x04abcd"].concat()), Some("100.64.0.7:12345")),
            (two(0x21, 0x21, &six), Some("[fd7a::9]:80")),
            (two(0x20, 0, &[]), None),
            (two(0x21, 0x31, &[0; 216]), None),
        ] {
            (0..h.len()).for_each(|n| assert_eq!(head(&h[..n]), Head::Part, "{n} of {h:?}"));
            let whole = Head::Whole(h.len(), from.map(|f| f.parse().unwrap()));
            assert_eq!((head(&h), head(&[&h[..], b"more"].concat())), (whole, Head::Whole(h.len(), from.map(|f| f.parse().unwrap()))));
        }
    }
    #[test]
    fn what_is_none() {
        // a message of MongoDB's protocol, the greetings of TLS and SSH
        for b in [&[58, 0, 0, 0, 1, 0, 0, 0][..], &[0x16, 3, 1], b"SSH-2.0-x\r\n", b"PROXX", b"\r\n\r\nQ"] {
            assert_eq!(head(b), Head::None, "{b:?}");
        }
        let long = [b"PROXY UNKNOWN ".to_vec(), vec![b'x'; 200]].concat();
        for b in [&b"PROXY TCP4 1.2.3.4\r\n"[..], b"PROXY TCP4 ::1 ::1 1 2\r\n", b"PROXY TCP4 1.2.3.4 1.1.1.1 99999 1\r\n", b"PROXY \xff\xff\r\n", b"PROXY UNKNOWN\n", &long, &two(0x31, 0x11, &[0; 12]), &two(0x22, 0x11, &[0; 12]), &two(0x21, 0x11, &[0; 11]), &two(0x21, 0x21, &[0; 35])] {
            assert_eq!(head(b), Head::Broken, "{b:?}");
        }
        assert_eq!(head(&[TWO, &[0x21, 0x11, 0xff, 0xff]].concat()), Head::Broken);
    }
}
