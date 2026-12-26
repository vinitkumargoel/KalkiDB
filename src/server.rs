//! Commands about the server itself rather than its data.
use crate::bson::*;
use crate::cmd::{self, Cx, Need, Spec};
use crate::err::*;

pub fn spec(name: &str) -> Option<Spec> {
    use Need::*;
    Some(match name {
        "listCommands" => Spec(list_commands, None, false),
        _ => return Option::None,
    })
}
/// The options of these commands, for the check of unknown ones.
pub fn options(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "listCommands" => &[],
        _ => return None,
    })
}

/// What MongoDB says about its commands: a name, letters for what holds of it, and the help text.
const TABLE: &str = include_str!("commands.txt");

/// Is this a command for the admin database alone?
pub fn admin_only(name: &str) -> bool {
    static NAMES: std::sync::LazyLock<Vec<&str>> = std::sync::LazyLock::new(|| TABLE.lines().filter_map(|l| l.split_once(' ')).filter(|(_, r)| r.starts_with('a')).map(|(n, _)| n).collect());
    NAMES.binary_search(&name).is_ok()
}
fn list_commands(_: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let d = o.begin_el(DOC, b"commands");
    for l in TABLE.lines() {
        let mut w = l.splitn(3, ' ');
        let (name, traits, help) = (w.next().unwrap_or(""), w.next().unwrap_or(""), w.next().unwrap_or(""));
        if cmd::spec(name).is_none() {
            continue;
        }
        let is = |c: char| traits.contains(c);
        let x = o.begin_el(DOC, name.as_bytes());
        o.str("help", &help.replace("\\n", "\n"));
        o.bool("requiresAuth", is('r'));
        o.bool("requiresAuthzChecks", is('z'));
        o.bool("secondaryOk", is('s'));
        o.bool("adminOnly", is('a'));
        if is('o') {
            o.bool("secondaryOverrideOk", true);
        }
        let api = |c| V::array(is(c).then(|| V::str("1"))).b;
        o.raw(ARRAY, b"apiVersions", &api('1'));
        o.raw(ARRAY, b"deprecatedApiVersions", &api('d'));
        o.end(x);
    }
    o.end(d);
    Ok(())
}
