//! `kalkidb shell`: a prompt for the commands that people know from mongosh, and a way to run them from a script. The language is that
//! of src/scripts/, which the server uses for $where and $function; src/terminal/shell/lib.js gives it `db` and all that belongs to it.
pub mod console;
mod edit;
mod script;
mod show;

use crate::base::err::AUTHENTICATION_FAILED;
use crate::base::flags::told;
use crate::terminal::client::{Client, Options, USAGE as CONNECTION};
use edit::{Editor, Typed};
use script::{Engine, Form, Out};
use std::io::{IsTerminal, Write};

const HELP: &str = "kalkidb shell: work with a KalkiDB server at a prompt, or from a script

  kalkidb shell [<address>] [options] [<file.js> ...]

  <address>          mongodb://user@host:port/database, or host:port/database, or only a database
                     (default: the database test on localhost:27017)
  <file.js>          files to run, one after the other, instead of showing a prompt

  --eval <code>      run this instead of showing a prompt, and show its value. Can be given several times
  -f, --file <file>  the same as a file that is named without it
  --shell            show the prompt all the same afterwards
  --json[=canonical|relaxed]          show values of --eval as extended JSON (default: canonical)
  --quiet            show nothing but what was asked for
  --norc             leave out ~/.kalkidbrc.js, which is run before the prompt is shown
  --nocolor          no colours

Ends with 0 if all went well, and with 1 if a command, a file or the connection failed.

The connection:
";
const RC: &str = ".kalkidbrc.js";
const HISTORY: &str = ".kalkidb_history";
/// Scripts may nest as deeply as in the server, which gives its threads as much.
const STACK: usize = 64 << 20;

/// A text as a terminal may have it: what comes from the database can change its colours, but not clear it or write elsewhere.
fn tame(s: &str) -> std::borrow::Cow<'_, str> {
    let odd = |c: char| c.is_control() && !matches!(c, '\n' | '\t');
    if !s.contains(odd) {
        return s.into();
    }
    let (mut o, mut rest) = (String::with_capacity(s.len() + 16), s);
    while let Some(i) = rest.find(odd) {
        o.push_str(&rest[..i]);
        rest = &rest[i..];
        let colour = rest.strip_prefix("\x1b[").and_then(|r| Some(3 + r.find(|c: char| !c.is_ascii_digit() && c != ';').filter(|&n| r[n..].starts_with('m'))?));
        let n = match colour {
            Some(n) => {
                o.push_str(&rest[..n]);
                n
            }
            None => {
                let c = rest.chars().next().unwrap();
                if !rest.starts_with("\r\n") {
                    o.extend(c.escape_default());
                }
                c.len_utf8()
            }
        };
        rest = &rest[n..];
    }
    o.push_str(rest);
    o.into()
}
#[test]
fn a_terminal_gets_colours_and_lines_alone() {
    for (s, t) in [("a\tb\r\nc", "a\tb\nc"), ("\x1b[1;31mred\x1b[0m", "\x1b[1;31mred\x1b[0m"), ("x\x1b[2Jy\x07", "x\\u{1b}[2Jy\\u{7}"), ("é\u{9b}2J\x1b[", "é\\u{9b}2J\\u{1b}[")] {
        assert_eq!(tame(s), t);
    }
}
/// An empty screen.
const CLEAR: &str = "\x1b[H\x1b[2J\x1b[3J";
/// Writes to the standard output. When nobody reads it any more, as behind `| head`, the shell ends.
fn put_text(s: &str) {
    let mut o = std::io::stdout().lock();
    let end = if s == CLEAR { "" } else { "\n" };
    // (a program that reads this gets what there is)
    let s = if s != CLEAR && o.is_terminal() { tame(s) } else { s.into() };
    if o.write_all(s.as_bytes()).and_then(|_| o.write_all(end.as_bytes())).and_then(|_| o.flush()).is_err() {
        std::process::exit(1);
    }
}
fn ask_password(what: &str) -> Result<String, String> {
    if !std::io::stdin().is_terminal() {
        return Err("a password is needed, and there is no terminal to ask for it: set KALKIDB_PASSWORD, or use --passwordFile".into());
    }
    std::eprint!("{what}: ");
    let _ = std::io::stderr().flush();
    edit::secret().map_err(|e| e.to_string())
}
struct Asked {
    /// Code, or the name of a file
    todo: Vec<(bool, String)>,
    prompt: bool,
    json: Option<bool>,
    quiet: bool,
    rc: bool,
    colors: bool,
}
pub fn command(args: impl Iterator<Item = String>) {
    let args: Vec<String> = args.collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        return println!("{HELP}{CONNECTION}");
    }
    let r = std::thread::Builder::new().stack_size(STACK).spawn(move || start(args)).map(|t| t.join());
    match r {
        Ok(Ok(code)) => std::process::exit(code),
        Ok(Err(_)) => {
            edit::restore();
            std::process::exit(101)
        }
        Err(e) => crate::base::stop::quit(e),
    }
}
/// What an option of --eval and --file is followed by stays with it when the options of the connection are taken out.
fn read(args: Vec<String>) -> Result<(Options, Asked), String> {
    let mut ask = Asked { todo: vec![], prompt: false, json: None, quiet: false, rc: true, colors: true };
    let (mut rest, mut it) = (vec![], args.into_iter());
    while let Some(a) = it.next() {
        let (k, v) = match a.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k, Some(v.to_string())),
            _ => (&a[..], None),
        };
        let mut val = || v.clone().or_else(|| it.next()).ok_or(format!("{k} needs a value"));
        match k {
            "--eval" => ask.todo.push((true, val()?)),
            "--file" | "-f" => ask.todo.push((false, val()?)),
            _ => rest.push(a),
        }
    }
    let mut o = Options::take(&mut rest)?;
    for a in rest {
        match &a[..] {
            "--shell" => ask.prompt = true,
            "--json" | "--json=canonical" => ask.json = Some(false),
            "--json=relaxed" => ask.json = Some(true),
            "--quiet" => ask.quiet = true,
            "--norc" => ask.rc = false,
            "--nocolor" | "--no-color" => ask.colors = false,
            a if a.starts_with('-') => return Err(format!("unknown option {}. kalkidb shell --help lists them", told(a))),
            a if a.ends_with(".js") || a.ends_with(".mongodb") => ask.todo.push((false, a.into())),
            a => o.address(a)?,
        }
    }
    o.app = if o.app == "kalkidb" { "kalkidb shell".into() } else { o.app };
    o.done()?;
    if ask.json.is_some() && !ask.todo.iter().any(|t| t.0) {
        return Err("--json goes with --eval".into());
    }
    Ok((o, ask))
}
fn start(args: Vec<String>) -> i32 {
    let (mut o, mut ask) = read(args).unwrap_or_else(|e| crate::base::stop::quit(format!("shell: {e}")));
    if o.needs_password() {
        let user = o.user.clone().unwrap_or_default();
        o.password = Some(ask_password(&format!("Password for {user}")).unwrap_or_else(|e| crate::base::stop::quit(format!("shell: {e}"))));
    }
    let tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    ask.prompt |= ask.todo.is_empty();
    let talks = ask.prompt && tty && !ask.quiet;
    let shown = o.shown();
    let c = Client::connect(o).unwrap_or_else(|e| crate::base::stop::quit(format!("shell: {}", if e.code == AUTHENTICATION_FAILED { format!("the sign-in failed: {}", e.msg) } else { e.msg })));
    if ask.prompt && tty {
        script::catch_signals();
    }
    let colors = ask.colors && tty && std::env::var_os("NO_COLOR").is_none() && (cfg!(windows) || std::env::var("TERM").is_ok_and(|t| t != "dumb"));
    if tty {
        crate::base::sys::terminal::colors();
    }
    let mut e = Engine::new(c, colors);
    let todo = std::mem::take(&mut ask.todo);
    e.json = ask.json;
    let last = todo.iter().rposition(|t| t.0);
    for (i, (code, t)) in todo.iter().enumerate() {
        let r = if *code {
            // mongosh shows the value of the last one only
            let form = match ask.json {
                _ if Some(i) != last => Form::Nothing,
                Some(relaxed) => Form::Json { relaxed },
                None => Form::Shell,
            };
            e.run(t, form, None)
        } else {
            match std::fs::read_to_string(t) {
                Ok(s) => e.run(script::source(&s), Form::Nothing, Some(t)),
                Err(e) => Out::Failed(format!("{t}: {e}")),
            }
        };
        if let (Out::Failed(m), Some(_)) = (&r, ask.json) {
            // whoever reads JSON looks for it in one place
            put_text(m);
            return 1;
        }
        if !tell(r) {
            return 1;
        }
    }
    e.json = None;
    if !ask.prompt {
        return 0;
    }
    let home = std::env::home_dir().filter(|h| h.is_dir());
    if let Some(rc) = home.as_ref().map(|h| h.join(RC)).filter(|p| ask.rc && tty && p.exists()) {
        let name = rc.display().to_string();
        match std::fs::read_to_string(&rc) {
            Ok(s) => _ = tell(e.run(script::source(&s), Form::Nothing, Some(&name))),
            Err(e) => std::eprintln!("{name}: {e}"),
        }
    }
    if !tty {
        return lines(&mut e);
    }
    if talks {
        put_text(&format!("kalkidb shell {}, connected to {shown}\nType help for what there is, and exit to leave.\n", env!("CARGO_PKG_VERSION")));
        // what the server warned about when it started, for those who may see it
        let warned = "(() => { try { return db.adminCommand({ getLog: 'startupWarnings' }).log.map(l => { try { return JSON.parse(l).msg } catch { return l } }).join('\\n') } catch { return '' } })()";
        if let Out::Done(Some(w)) = e.run(warned, Form::Shell, None)
            && !w.is_empty()
        {
            put_text(&format!("The server warned when it started:\n{w}\n"));
        }
    }
    prompt(&mut e, Editor::new(home.map(|h| h.join(HISTORY))));
    0
}
/// Shows what came out. Did it go well?
fn tell(r: Out) -> bool {
    match r {
        Out::Done(Some(t)) if !t.is_empty() => put_text(&t),
        Out::Done(_) => {}
        Out::Failed(m) => {
            std::eprintln!("{}", tame(&m));
            return false;
        }
        Out::Ended => std::eprintln!("Stopped."),
    }
    true
}
fn prompt(e: &mut Engine, mut ed: Editor) {
    let mut all = String::new();
    loop {
        let p = if all.is_empty() { e.prompt() } else { "... ".into() };
        // only the last line of a prompt is drawn again and again
        let (above, p) = p.rsplit_once('\n').map_or((None, &p[..]), |(a, b)| (Some(a), b));
        if let Some(a) = above {
            put_text(a);
        }
        match ed.read(p, &mut |l| e.names(l)) {
            Typed::End => return,
            Typed::Cancel => all.clear(),
            Typed::Line(l) => {
                all.push_str(&l);
                if script::unfinished(&all) {
                    all.push('\n');
                    continue;
                }
                let src = std::mem::take(&mut all);
                if !src.trim().is_empty() {
                    tell(e.run(&src, Form::Shell, None));
                }
            }
        }
    }
}
/// Commands from a file or another program, on the standard input: each runs as soon as it is complete, and one that fails doesn't
/// keep the next from running.
fn lines(e: &mut Engine) -> i32 {
    let (mut all, mut code) = (String::new(), 0);
    for l in std::io::stdin().lines() {
        let Ok(l) = l else { break };
        all.push_str(&l);
        if script::unfinished(&all) {
            all.push('\n');
            continue;
        }
        let src = std::mem::take(&mut all);
        if !src.trim().is_empty() && !tell(e.run(&src, Form::Shell, None)) {
            code = 1;
        }
    }
    if !all.trim().is_empty() && !tell(e.run(&all, Form::Shell, None)) {
        code = 1;
    }
    code
}
