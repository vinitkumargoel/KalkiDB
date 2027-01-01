//! Starting over: some things a member can only do before its data is opened, so its process begins again.
use crate::base::clock::now_ms;
use crate::commands::cmd::Server;
use crate::replication::kept::Copying;

/// Starts this process over: what is on disk is all that counts. The clients connect again.
pub fn start_over(srv: &Server, why: &str) -> ! {
    if crate::base::report::is_inside() {
        crate::base::fail::stop(format_args!("replication has to start over: {why}")); // the process is not ours
    }
    srv.db.log.sync();
    again(why)
}
/// The same for a process that has not opened its data.
pub fn again(why: &str) -> ! {
    eprintln!("replication: starting over: {why}");
    crate::commands::diary::stop("starting over");
    let mut args = std::env::args_os();
    let name = args.next().unwrap_or_default();
    let e = crate::base::sys::again(crate::base::sys::program(), name, args);
    crate::base::fail::stop(format_args!("cannot start over: {e}"))
}
/// Before the data is opened: moves away what the first copy is to replace.
pub fn make_way(dir: &std::path::Path, copying: Copying) -> std::io::Result<()> {
    let to = dir.join(format!("before-first-copy-{}", now_ms()));
    let mut moved = false;
    for f in std::fs::read_dir(dir)?.flatten() {
        let name = f.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".idx") || name == "start" {
            std::fs::remove_file(f.path())?; // of no use without the rest
            continue;
        }
        if !(name.ends_with(".seg") || name == "list" || name == "reached" || name == "snapshots" || name == crate::storage::txn::KEPT || name.starts_with("catalog")) {
            continue;
        }
        if copying == Copying::Half {
            std::fs::remove_file(f.path())?; // half a copy
            continue;
        }
        if !moved {
            std::fs::create_dir(&to)?;
            moved = true;
        }
        std::fs::rename(f.path(), to.join(&*name))?;
    }
    if moved {
        eprintln!("replication: the data this server had before the copy is in {}", to.display());
    }
    Ok(())
}
