//! What people and programs use beside MongoDB's protocol: the dashboard, the HTTP API, the door for files and the one for agents. Each is a service of the
//! same small web server and runs ordinary commands as the user who has signed in or whose key was shown.
pub mod agents;
pub(crate) mod alerts;
pub mod dashboard;
pub mod files;
pub mod http;
mod keys;
mod limits;
#[cfg(not(feature = "embed"))]
pub mod metrics;
#[cfg(not(feature = "embed"))]
mod passwords;
pub mod proxies;
pub mod run;
pub mod s3;
#[cfg(not(feature = "embed"))]
pub mod sftp;
mod shares;
pub mod web_server;

use crate::commands::table::{ADMIN, Command, Need, QUIET, SECRET, row};

/// Starts the thread that looks for what to alert about.
pub fn watch_alerts(srv: &std::sync::Arc<crate::commands::cmd::Server>) {
    alerts::start(srv);
}

/// The commands of this folder.
pub const COMMANDS: &[Command] = &[
    row("manageApiKeys", http::apps::command, Need::Signed).pooled().with(ADMIN),
    row("filesStatus", files::status::command, Need::Signed).pooled().with(ADMIN),
    row("_fileDrive", files::lend::serve, Need::Cluster("internal")).pooled().with(QUIET),
    row("manageFileDrives", files::drives::command, Need::Signed).pooled().with(ADMIN),
    row("manageS3Keys", s3::command, Need::Signed).pooled().with(ADMIN),
    row("temporaryS3Keys", s3::temporary, Need::Signed).pooled().with(ADMIN),
    row("manageS3Access", s3::access, Need::Signed).pooled().with(ADMIN),
    row("manageFileEvents", files::events::command, Need::Signed).pooled().with(ADMIN),
    row("manageFileTiers", files::tiers::command, Need::Signed).pooled().with(ADMIN | SECRET),
    row("manageFileJobs", files::jobs::command, Need::Signed).pooled().with(ADMIN),
    row("manageBucketCopies", files::copies::command, Need::Signed).pooled().with(ADMIN | SECRET),
    row("manageFileFunctions", files::functions::command, Need::Signed).pooled().with(ADMIN),
    row("manageFileTargets", files::events::targets::command, Need::Signed).pooled().with(ADMIN | SECRET),
    row("manageAlerts", alerts::command, Need::Signed).pooled().with(ADMIN | SECRET),
];
