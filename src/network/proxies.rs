//! Web servers and tunnels in front of this server, which pass on the requests and connections of others: whose word is believed on where
//! these come from.
use crate::commands::auth;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// Their addresses and networks.
#[derive(Default)]
pub struct Proxies(Vec<String>);
impl Proxies {
    /// `list`: separated by commas.
    pub fn read(list: &str) -> Result<Proxies, String> {
        let all: Vec<String> = list.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
        match all.iter().find(|p| auth::range(p).is_err()) {
            Some(p) => Err(format!("{p} is no address or network")),
            None => Ok(Proxies(all)),
        }
    }
    /// Is one of this machine's own addresses among them?
    pub fn is_here(&self) -> bool {
        self.has(Ipv4Addr::LOCALHOST.into()) || self.has(Ipv6Addr::LOCALHOST.into())
    }
    /// Is this one of them?
    pub fn has(&self, ip: IpAddr) -> bool {
        self.0.iter().any(|p| auth::within(ip, p))
    }
    /// Where a request really comes from: the last address in the list `via` that no trusted server has. Anyone can write the ones before it.
    /// 0.0.0.0 if a trusted server wrote something that is no address: then nobody knows.
    pub fn sender(&self, via: &str, from: IpAddr) -> IpAddr {
        let mut at = from;
        for hop in via.split(',').rev().filter(|_| !via.trim().is_empty()) {
            if !self.has(at) {
                break;
            }
            let hop = hop.trim();
            // some write the port as well
            let ip = hop.parse::<IpAddr>().or_else(|_| hop.parse::<SocketAddr>().map(|a| a.ip()));
            at = ip.map_or(Ipv4Addr::UNSPECIFIED.into(), |ip| ip.to_canonical());
        }
        at
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn who_sends_it() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let from = |all: &Proxies, via: &str, peer: &str| all.sender(via, ip(peer)).to_string();
        let (none, one) = (Proxies::read("").unwrap(), Proxies::read("127.0.0.1, 10.0.0.0/8").unwrap());
        assert_eq!(from(&none, "1.2.3.4", "127.0.0.1"), "127.0.0.1");
        assert_eq!(from(&one, "1.2.3.4", "9.9.9.9"), "9.9.9.9");
        assert_eq!(from(&one, "6.6.6.6, 1.2.3.4", "127.0.0.1"), "1.2.3.4");
        assert_eq!(from(&one, "6.6.6.6, 1.2.3.4, 10.0.0.5", "127.0.0.1"), "1.2.3.4");
        assert_eq!(from(&one, "", "10.1.1.1"), "10.1.1.1");
        assert_eq!(from(&one, "1.2.3.4, 6.6.6.6:443", "10.1.1.1"), "6.6.6.6");
        assert_eq!(from(&one, "[2001:db8::1]:443", "10.1.1.1"), "2001:db8::1");
        for unknown in ["1.2.3.4, nonsense", "unknown", "1.2.3.4,"] {
            assert_eq!(from(&one, unknown, "10.1.1.1"), "0.0.0.0");
        }
        assert!(Proxies::read("example.com").is_err() && Proxies::read("10.0.0.0/33").is_err());
    }
}
