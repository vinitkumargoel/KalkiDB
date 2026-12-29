//! Load for both servers: connections that each send a request and wait for the answer. load ADDR COUNT CONNECTIONS SECONDS
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

const CITIES: [&str; 8] = ["Pune", "Delhi", "Mumbai", "Bengaluru", "Chennai", "Jaipur", "Kochi", "Indore"];
fn mix(x: u64) -> u64 {
    let mut z = x.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
fn email(i: u64) -> String {
    format!("{:x}@example.com", mix(i))
}
/// About 280 bytes, with 12 fields.
pub fn doc(i: u64) -> Vec<u8> {
    let r = mix(i);
    let mut o = vec![0; 4];
    let str = |o: &mut Vec<u8>, k: &str, v: &str| {
        o.push(2);
        o.extend_from_slice(k.as_bytes());
        o.push(0);
        o.extend_from_slice(&(v.len() as u32 + 1).to_le_bytes());
        o.extend_from_slice(v.as_bytes());
        o.push(0);
    };
    let num = |o: &mut Vec<u8>, t: u8, k: &str, v: &[u8]| {
        o.push(t);
        o.extend_from_slice(k.as_bytes());
        o.push(0);
        o.extend_from_slice(v);
    };
    num(&mut o, 0x12, "_id", &i.to_le_bytes());
    str(&mut o, "name", &format!("user {}", r % 100_000));
    str(&mut o, "email", &email(i));
    num(&mut o, 0x10, "age", &((r % 80) as i32).to_le_bytes());
    str(&mut o, "city", CITIES[(r >> 8) as usize % 8]);
    num(&mut o, 0x08, "active", &[(r >> 11) as u8 & 1]);
    num(&mut o, 0x09, "createdAt", &(1_700_000_000_000 + r % 100_000_000_000).to_le_bytes());
    str(&mut o, "description", &format!("order {} of customer {} from {}", r % 977, r % 1009, CITIES[(r >> 20) as usize % 8]));
    let at = o.len();
    num(&mut o, 0x03, "address", &[0; 4]);
    let inner = at + 9;
    str(&mut o, "street", &format!("{} Main Road", r % 300));
    num(&mut o, 0x10, "zip", &((r % 900_000) as i32 + 100_000).to_le_bytes());
    o.push(0);
    let n = (o.len() - inner) as u32;
    o[inner..inner + 4].copy_from_slice(&n.to_le_bytes());
    num(&mut o, 0x01, "amount", &((r % 100_000) as f64 / 100.0).to_le_bytes());
    num(&mut o, 0x01, "score", &((r >> 30) as f64 / 7.0).to_le_bytes());
    o.push(0);
    let n = o.len() as u32;
    o[..4].copy_from_slice(&n.to_le_bytes());
    o
}
fn request(o: &mut Vec<u8>, op: u8, body: &[u8]) {
    o.extend_from_slice(&(body.len() as u32 + 1).to_le_bytes());
    o.push(op);
    o.extend_from_slice(body);
}
fn reply(s: &mut TcpStream, b: &mut Vec<u8>) {
    let mut n = [0; 4];
    s.read_exact(&mut n).unwrap();
    b.resize(u32::from_le_bytes(n) as usize, 0);
    s.read_exact(b).unwrap();
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    if a[0] == "docs" {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&a[1]).unwrap());
        (0..a[2].parse().unwrap()).for_each(|i| f.write_all(&doc(i)).unwrap());
        return;
    }
    let (addr, count, conns, secs): (_, u64, u64, u64) = (a[0].clone(), a[1].parse().unwrap(), a[2].parse().unwrap(), a[3].parse().unwrap());
    let open = || {
        let s = TcpStream::connect(&addr).unwrap();
        s.set_nodelay(true).unwrap();
        s
    };
    // load: hundreds of requests at once over one connection
    let (mut s, mut b) = (open(), vec![]);
    let at = Instant::now();
    for from in (0..count).step_by(200) {
        let mut o = vec![];
        let to = (from + 200).min(count);
        (from..to).for_each(|i| request(&mut o, b'i', &doc(i)));
        s.write_all(&o).unwrap();
        (from..to).for_each(|_| {
            reply(&mut s, &mut b);
            assert_eq!(b, [1]);
        });
    }
    println!("bulk {:.0}", count as f64 / at.elapsed().as_secs_f64());
    for kind in ["get", "email", "mixed", "insert"] {
        // no two connections or rounds insert the same number
        let base = count + (["get", "email", "mixed", "insert"].iter().position(|k| *k == kind).unwrap() as u64) * 1_000_000_000;
        let end = Instant::now() + Duration::from_secs(secs);
        let all: Vec<_> = (0..conns)
            .map(|c| {
                let mut s = open();
                std::thread::spawn(move || {
                    let (mut took, mut o, mut b, mut i) = (vec![], vec![], vec![], c);
                    loop {
                        let r = mix(i + 1_000_003 * c + 5);
                        let id = r % count;
                        o.clear();
                        let mut want = None;
                        if kind == "insert" || kind == "mixed" && i / conns % 2 == 0 {
                            request(&mut o, b'i', &doc(base + i));
                        } else if kind == "email" {
                            request(&mut o, b'e', email(id).as_bytes());
                            want = Some(id);
                        } else {
                            request(&mut o, b'g', &id.to_le_bytes());
                            want = Some(id);
                        }
                        let at = Instant::now();
                        s.write_all(&o).unwrap();
                        reply(&mut s, &mut b);
                        let now = Instant::now();
                        took.push((now - at).as_nanos() as u32);
                        match want {
                            Some(id) => assert_eq!(b[9..17], id.to_le_bytes(), "wrong document"),
                            None => assert_eq!(b, [1]),
                        }
                        if now > end {
                            return took;
                        }
                        i += conns;
                    }
                })
            })
            .collect();
        let mut took: Vec<u32> = all.into_iter().flat_map(|t| t.join().unwrap()).collect();
        took.sort();
        let n = took.len();
        println!("{kind} {:.0} {} {} {} {}", n as f64 / secs as f64, took[n / 2], took[n * 99 / 100], took[n * 999 / 1000], took[n - 1]);
    }
}
