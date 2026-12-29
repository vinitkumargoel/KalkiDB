//! Numbers as JavaScript writes and reads them.

/// Digits and decimal exponent of a finite positive number: d.ddd * 10^e, the shortest that read back the same.
fn shortest(d: f64) -> (Vec<u8>, i32) {
    let s = format!("{d:e}");
    let (m, e) = s.split_once('e').unwrap();
    (m.bytes().filter(|b| *b != b'.').collect(), e.parse().unwrap())
}
fn text(b: Vec<u8>) -> String {
    String::from_utf8(b).unwrap()
}
pub fn show(d: f64) -> String {
    if d.fract() == 0.0 && d.abs() < 1e15 {
        return (d as i64).to_string(); // also -0
    }
    if !d.is_finite() {
        return if d.is_nan() {
            "NaN"
        } else if d > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .into();
    }
    let (mut b, e) = shortest(d.abs());
    let n = b.len() as i32;
    let s = if e >= 21 || e < -6 {
        if n > 1 {
            b.insert(1, b'.');
        }
        format!("{}e{e:+}", text(b))
    } else if e < 0 {
        format!("0.{}{}", "0".repeat((-e - 1) as usize), text(b))
    } else if n <= e + 1 {
        b.resize(e as usize + 1, b'0');
        text(b)
    } else {
        b.insert(e as usize + 1, b'.');
        text(b)
    };
    if d < 0.0 { format!("-{s}") } else { s }
}
/// The number with p digits after the point, where Rust rounds halves to even and JavaScript away from zero.
fn fixed(d: f64, p: usize) -> String {
    let long = format!("{d:.*}", p + 30);
    let cut = long.len() - 30;
    let tie = long.as_bytes()[cut] == b'5' && long.as_bytes()[cut + 1..].iter().all(|b| *b == b'0');
    if !tie {
        return format!("{d:.p$}");
    }
    up(long[..cut].trim_end_matches('.').as_bytes().to_vec())
}
/// Adds one to the last digit.
fn up(mut b: Vec<u8>) -> String {
    for i in (0..b.len()).rev() {
        match b[i] {
            b'9' => b[i] = b'0',
            b'0'..=b'8' => {
                b[i] += 1;
                return text(b);
            }
            _ => {}
        }
    }
    b.insert(0, b'1');
    text(b)
}
pub fn to_fixed(d: f64, p: usize) -> String {
    if d.is_nan() || d.abs() >= 1e21 {
        return show(d);
    }
    let s = fixed(d.abs(), p);
    if d < 0.0 { format!("-{s}") } else { s }
}
/// p digits after the first.
fn digits(d: f64, p: usize) -> (String, i32) {
    if d == 0.0 {
        return ("0".repeat(p + 1), 0);
    }
    let split = |s: String| {
        let (m, e) = s.split_once('e').unwrap();
        (m.replace('.', ""), e.parse::<i32>().unwrap())
    };
    let (long, e) = split(format!("{d:.*e}", p + 30));
    let (head, tail) = long.split_at(p + 1);
    if tail.starts_with('5') && tail[1..].bytes().all(|b| b == b'0') {
        let r = up(head.as_bytes().to_vec());
        return if r.len() > p + 1 { (r[..p + 1].into(), e + 1) } else { (r, e) };
    }
    split(format!("{d:.p$e}"))
}
pub fn to_exponential(d: f64, p: Option<usize>) -> String {
    if !d.is_finite() {
        return show(d);
    }
    let (b, e) = match p {
        Some(p) => digits(d.abs(), p),
        None if d == 0.0 => ("0".into(), 0),
        None => {
            let (b, e) = shortest(d.abs());
            (text(b), e)
        }
    };
    format!("{}{}{}{}e{e:+}", if d < 0.0 { "-" } else { "" }, &b[..1], if b.len() > 1 { "." } else { "" }, &b[1..])
}
pub fn to_precision(d: f64, p: usize) -> String {
    if !d.is_finite() {
        return show(d);
    }
    let (b, e) = digits(d.abs(), p - 1);
    let sign = if d < 0.0 { "-" } else { "" };
    if e < -6 || e >= p as i32 {
        return to_exponential(d, Some(p - 1));
    }
    if e < 0 {
        return format!("{sign}0.{}{b}", "0".repeat((-e - 1) as usize));
    }
    let (h, t) = b.split_at(e as usize + 1);
    format!("{sign}{h}{}{t}", if t.is_empty() { "" } else { "." })
}
/// A number in another base, with as many digits as tell it from its neighbours.
pub fn to_radix(d: f64, base: u32) -> String {
    if !d.is_finite() {
        return show(d);
    }
    let digit = |n: u32| char::from_digit(n, base).unwrap() as u8;
    let b = base as f64;
    let v = d.abs();
    let (mut whole, mut part) = (v.trunc(), v.fract());
    let mut delta = (0.5 * (v.next_up() - v)).max(f64::from_bits(1));
    let mut frac = vec![];
    if part >= delta {
        loop {
            part *= b;
            delta *= b;
            let n = part as u32;
            frac.push(digit(n));
            part -= n as f64;
            if part > 0.5 || part == 0.5 && n & 1 == 1 {
                if part + delta > 1.0 {
                    // rounds up, and may carry
                    loop {
                        let Some(c) = frac.pop() else {
                            whole += 1.0;
                            break;
                        };
                        let n = (c as char).to_digit(base).unwrap() + 1;
                        if n < base {
                            frac.push(digit(n));
                            break;
                        }
                    }
                    break;
                }
            }
            if part < delta {
                break;
            }
        }
    }
    let mut int = vec![];
    // what is past the precision of a double is written as zeros
    while whole >= 9007199254740992.0 * b {
        whole = (whole / b).trunc();
        int.push(b'0');
    }
    loop {
        let r = whole % b;
        int.push(digit(r as u32));
        whole = (whole - r) / b;
        if whole <= 0.0 {
            break;
        }
    }
    if d < 0.0 {
        int.push(b'-');
    }
    int.reverse();
    if !frac.is_empty() {
        int.push(b'.');
        int.extend(frac);
    }
    text(int)
}
/// The longest start of s that is a decimal number, as parseFloat reads it, and its length.
pub fn prefix(s: &str) -> Option<(f64, usize)> {
    let b = s.as_bytes();
    let mut i = matches!(b.first(), Some(b'+' | b'-')) as usize;
    if s[i..].starts_with("Infinity") {
        return Some((if b[0] == b'-' { f64::NEG_INFINITY } else { f64::INFINITY }, i + 8));
    }
    let run = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let from = i;
    i = run(i);
    let mut n = i - from;
    if b.get(i) == Some(&b'.') {
        let e = run(i + 1);
        n += e - i - 1;
        i = e;
    }
    if n == 0 {
        return None;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let at = i + 1 + matches!(b.get(i + 1), Some(b'+' | b'-')) as usize;
        let e = run(at);
        if e > at {
            i = e;
        }
    }
    s[..i].parse().ok().map(|d| (d, i))
}
/// Text as a number, the way Number("...") reads it.
pub fn read(s: &str) -> f64 {
    let s = s.trim_matches(crate::scripts::js_parse::space);
    if s.is_empty() {
        return 0.0;
    }
    if s.len() > 2 && s.as_bytes()[0] == b'0' {
        let base = match s.as_bytes()[1] | 32 {
            b'x' => 16,
            b'o' => 8,
            b'b' => 2,
            _ => 10,
        };
        if base != 10 {
            return if s[2..].chars().all(|c| c.is_digit(base)) { crate::scripts::js_parse::radix(&s[2..], base) } else { f64::NAN };
        }
    }
    prefix(s).filter(|x| x.1 == s.len()).map_or(f64::NAN, |x| x.0)
}
/// As the bit operators see a number.
pub fn int32(d: f64) -> i32 {
    let i = d as i64;
    if i as f64 == d {
        return i as i32;
    }
    if !d.is_finite() {
        return 0;
    }
    if d.abs() < 9.2e18 {
        return i as i32;
    }
    d.trunc().rem_euclid(4294967296.0) as u32 as i32
}
