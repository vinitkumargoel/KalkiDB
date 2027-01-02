//! When a replica set of the cluster says that its members are at new addresses. A copy of its data says the same: one that was started from a copied
//! folder or restored from a backup to look at it, or the old machine of a set that was restored elsewhere. None of them may take its place.
use super::set::{Set, members};
use crate::base::err::*;
use crate::types::bson::*;
use std::time::Duration;

/// A member that doesn't answer for so long counts as gone. Whoever tells of the new addresses waits two seconds.
const MOST: Duration = Duration::from_millis(1000);

fn hosts(at: &str) -> Vec<String> {
    let mut h = Set::read(at).map_or(vec![], |r| r.1);
    h.sort();
    h
}
/// Do two addresses name the same members?
pub fn same(a: &str, b: &str) -> bool {
    hosts(a) == hosts(b)
}
/// What one of the members known so far says: where the members are, and whether it is primary.
type Said = (Vec<String>, bool);

/// Do those who were known until now bear out that the members are at `now`? None: nobody of them is there.
fn borne_out(said: &[Said], now: &[String]) -> Option<bool> {
    let (agree, lead) = (|s: &&Said| s.0 == now, |s: &&Said| s.1);
    if said.is_empty() {
        return None;
    }
    // (a primary counts more than those that may not have heard of the change yet, and two that don't agree prove nothing)
    Some(said.iter().filter(lead).all(|s| agree(&s)) && said.iter().any(|s| agree(&s)))
}
impl Set {
    /// The id that the set was given when it began. One that was restored and begun anew has another.
    pub fn given_id(self: &std::sync::Arc<Set>) -> Option<Vec<u8>> {
        let d = doc(|o| {
            o.i32("replSetGetConfig", 1);
            o.str("$db", "admin");
        });
        let d = self.ask(&d, Duration::from_secs(2)).ok()?;
        get(opt_doc(opt_doc(&d, "config"), "settings"), b"replicaSetId").map(|e| e.v.to_vec())
    }
    /// May this set be at the address that `d` names as `host` from now on? `was`: where it is as far as is noted, and `id` the id that it had there.
    /// Those who are known decide. Where none of them is left, all of them may have been replaced while nobody asked: then it has to be the same
    /// set by its id, and each change one that a majority agreed to, which no copy gets.
    pub fn may_be_at(&self, was: &str, id: Option<&[u8]>, d: &[u8]) -> Res<()> {
        let at = opt_str(d, "host").unwrap_or("");
        let now = hosts(at);
        let mut known = hosts(was);
        known.extend(self.hosts().into_iter().filter(|h| !hosts(was).contains(h)));
        let said: Vec<Said> = std::thread::scope(|s| {
            let all: Vec<_> = known.iter().map(|h| s.spawn(move || self.hello_of(h, MOST))).collect();
            let all = all.into_iter().filter_map(|t| t.join().ok()?.ok());
            all.filter(|d| opt_str(d, "setName") == Some(&self.name)).map(|d| (members(&d), opt_bool(&d, "isWritablePrimary", false))).filter(|s| !s.0.is_empty()).map(|(mut h, p)| { h.sort(); (h, p) }).collect()
        });
        let why = match borne_out(&said, &now) {
            Some(true) => return Ok(()),
            Some(false) => "its members are somewhere else, by what they say themselves",
            None if id.is_none() || get(d, b"setId").map(|e| e.v) != id => "none of the members that are known answers, and it is not known to be the same set: it has another id, as a restored one has",
            None if opt_bool(d, "forced", false) => "none of the members that are known answers, and its configuration was forced, as that of a copy is",
            None => return Ok(()),
        };
        err(ILLEGAL_OPERATION, format!("{at} is not taken for the new address of {}: {why}", if self.id == "config" { "the config servers".into() } else { format!("the shard {}. If it is to take the place of {was}, run addShard with this address and name: \"{}\"", self.id, self.id) }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn those_who_are_known_decide() {
        let h = |s: &str| s.split(',').map(str::to_string).collect::<Vec<_>>();
        let (old, new) = (h("a:1,b:1"), h("b:1,c:1"));
        assert_eq!(borne_out(&[], &new), None);
        assert_eq!(borne_out(&[(old.clone(), false), (new.clone(), true)], &new), Some(true));
        assert_eq!(borne_out(&[(new.clone(), false)], &new), Some(true));
        // one that has not heard of it yet: it is asked again
        assert_eq!(borne_out(&[(old.clone(), false)], &new), Some(false));
        // two that both lead, as where a member was made a set of its own by force
        assert_eq!(borne_out(&[(old, true), (new.clone(), true)], &new), Some(false));
        assert!(same("s/a:1,b:1", "s/b:1,a:1") && !same("s/a:1", "s/a:1,b:1"));
    }
}
