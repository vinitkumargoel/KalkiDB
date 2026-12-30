//! What stands behind options on a command line, read the same way by the server and by the tools.

/// Is an option that is either there or not switched on? It may say so (`--auth=true`). Whoever writes `=false` means it, so anything that
/// is neither of the two is a mistake and no "yes".
pub fn is_on(name: &str, value: Option<&str>) -> Result<bool, String> {
    match value {
        None | Some("true") => Ok(true),
        Some("false") => Ok(false),
        Some(_) => Err(format!("{name} takes no value but true or false")),
    }
}
/// An option as an error may repeat it: without its value, which can be a password, also where it is stuck to a short one (`-pSecret`).
pub fn told(option: &str) -> String {
    let name = option.split('=').next().unwrap_or("");
    if name.starts_with("--") { name.into() } else { name.chars().take(2).collect() }
}
/// Says so in the log when others than its owner may read a file with a secret. It is used all the same: a container has its secrets as it gets them.
pub fn look_at(file: &str, what: &str) {
    if std::fs::metadata(file).is_ok_and(|m| !super::sys::is_private(&m)) {
        super::report::say('W', "ACCESS", &format!("permissions on {file} are too open: others on this machine can read {what}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_yes_is_yes() {
        assert_eq!([None, Some("true"), Some("false")].map(|v| is_on("--x", v)), [Ok(true), Ok(true), Ok(false)]);
        assert!([Some(""), Some("no"), Some("0"), Some("False")].iter().all(|v| is_on("--x", *v).is_err()));
        assert_eq!(["-pSecret", "--password=x", "--pasword", "-p"].map(told), ["-p", "--password", "--pasword", "-p"]);
    }
}
