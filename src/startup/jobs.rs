//! What a member of a replica set and a server of a sharded cluster do beside answering clients.
use crate::base::cluster_part::Part;
use crate::commands::cmd::Server;
use crate::network::net::Job;
use crate::sharding::{balance, cluster, router, shard};

pub fn of(srv: &Server) -> Vec<Job> {
    let mut all = vec![];
    if srv.repl.is_some() {
        all.push(Job::new("replication", |srv| srv.repl.as_ref().unwrap().run(srv)).vital());
    }
    match srv.mesh.as_ref().map(|m| m.part) {
        None => {}
        Some(Part::Shard) => all.push(Job::new("sharding", |srv| shard::run(srv))),
        Some(Part::Config) => {
            // (as large as the standard library makes them)
            all.push(Job::new("balancer", |srv| balance::run(srv)).stack(2 << 20));
            all.push(Job::new("sharding", |srv| cluster::run(srv)));
        }
        Some(_) => all.push(Job::new("sharding", |srv| router::chores(srv))),
    }
    all
}
