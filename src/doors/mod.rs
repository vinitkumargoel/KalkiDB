//! What people and programs use beside MongoDB's protocol: the dashboard, the HTTP API and the door for agents. Each is a service of the
//! same small web server and runs ordinary commands as the user who has signed in or whose key was shown.
pub mod agents;
pub mod dashboard;
pub mod http;
mod keys;
mod limits;
mod run;
pub mod web_server;

/// Where `commands` finds manageApiKeys.
pub use http::apps;
