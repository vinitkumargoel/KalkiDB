//! Who may make the first user. A server with --auth that has none yet lets a connection from its own machine do it, as MongoDB does. Programs
//! that carry connections in from elsewhere (tunnels) open them on this machine too, so what comes from far away looks the same as what comes
//! from a terminal here. So nobody may make the first user over the network while such a program runs here, or where the server was told that
//! one is in front of it, unless the command line asks for it in so many words.
use crate::base::report;
use crate::base::sys;
use crate::commands::params;
use crate::types::bson::get;
use std::cell::Cell;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::{Duration, Instant};

const PARAMETER: &str = "enableLocalhostAuthBypass";
/// Programs that bring connections from other machines to this one's own address. Tailscale does it for `tailscale serve`, and for everything
/// where it runs without a network device of its own, as in most containers. Its apps for macOS do it in an extension of the system.
const TUNNELS: [&str; 12] = ["tailscaled", "tailscale", "IPNExtension", "cloudflared", "ngrok", "frpc", "rathole", "chisel", "bore", "zrok", "pagekite", "inlets"];
/// What the names of Tailscale's extensions begin with.
const EXTENSION: &str = "io.tailscale.ipn";
/// What was found holds for so long.
const LOOK: Duration = Duration::from_secs(2);

/// --proxy names an address of this machine: one of its own programs passes on connections to the port for drivers.
static PASSED_ON: AtomicBool = AtomicBool::new(false);

pub fn passed_on() {
    PASSED_ON.store(true, Relaxed);
}
thread_local! {
    static OWN: Cell<bool> = const { Cell::new(false) };
}
/// Does something as the server itself, which makes the user that the environment names: that one comes from no connection.
pub fn as_server<T>(f: impl FnOnce() -> T) -> T {
    OWN.set(true);
    let r = f();
    OWN.set(false);
    r
}
/// May someone on this machine make the first user, as far as the settings and the machine are concerned?
pub fn may_come() -> bool {
    OWN.get() || params::on(PARAMETER) && (get(&params::given(), PARAMETER.as_bytes()).is_some() || obstacle().is_none())
}
/// Why it can't be told who is on this machine.
fn obstacle() -> Option<String> {
    static SEEN: Mutex<Option<(Instant, Option<String>)>> = Mutex::new(None);
    if PASSED_ON.load(Relaxed) {
        return Some("--proxy names an address of this machine".into());
    }
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.as_ref().is_none_or(|s| s.0.elapsed() > LOOK) {
        let all = sys::programs();
        let is = |p: &String, t: &str| p.strip_suffix(".exe").unwrap_or(p).eq_ignore_ascii_case(t);
        let found = match all {
            None => Some("the system doesn't show this server which programs run on this machine, so a tunnel could be among them".into()),
            Some(all) => TUNNELS.iter().find(|t| all.iter().any(|p| is(p, t) || p.starts_with(EXTENSION))).map(|t| format!("{t} runs on this machine")),
        };
        *seen = Some((Instant::now(), found));
    }
    seen.as_ref().and_then(|s| s.1.clone())
}
/// What to tell whoever is refused for that.
pub fn refusal() -> Option<String> {
    let why = obstacle().filter(|_| params::on(PARAMETER) && !may_come())?;
    Some(format!(
        "{why}, and can bring in connections from elsewhere that look like ones from here. So the first user can't be made over the network. Name it with KALKIDB_ROOT_USERNAME and \
         KALKIDB_ROOT_PASSWORD_FILE, or stop the tunnel for that time, or start with --setParameter {PARAMETER}=true if nobody else can come in that way (docs/tunnels.md)"
    ))
}
/// Has the log say so, once.
pub fn tell() {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if !TOLD.load(Relaxed)
        && let Some(why) = refusal()
        && !TOLD.swap(true, Relaxed)
    {
        report::say('W', "ACCESS", &format!("there are no users yet, and {why}"));
    }
}
