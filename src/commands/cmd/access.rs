//! Who may do what: the rights of the users who have signed in on the connection.
use crate::base::cluster_part::{self, Part};
use crate::base::err::*;
use crate::commands::{admin, auth, bulk, closed, guard, users};
use crate::commands::cmd::aggregate::{may_modify, may_run, may_upsert};
use crate::commands::cmd::connection::roles_of;
use crate::commands::cmd::context::{Cx, shown};
use crate::commands::rights::{self, On, Place};
use crate::commands::table::{Need, RAW};
use crate::language::expr;
use crate::pipeline::parse::{self, At};
use crate::types::show;
use crate::types::bson::*;
use std::sync::Arc;
impl<'a> Cx<'a> {
    /// Works the signed-in users' rights out again after any change to users or roles. The thread may have served somebody else before,
    /// so it takes on these users' roles in any case.
    pub fn refresh(&mut self) -> Res<()> {
        let r = self.rights_anew();
        expr::set_roles(if r.is_ok() { self.sess.roles.clone() } else { None });
        r
    }
    fn rights_anew(&mut self) -> Res<()> {
        let v = self.srv.db.people_version();
        if self.sess.ver != v {
            if self.sess.ids.iter().any(auth::is_member) {
                (self.sess.privs, self.sess.roles, self.sess.ver) = (rights::all(), None, v);
                self.tell_who();
                return Ok(());
            }
            let cat = self.srv.db.catalog()?;
            let s = &mut *self.sess;
            if s.ids != [auth::BY_CERT] {
                s.ids.retain(|id| cat.users.iter().any(|u| u.id == *id && auth::admits(&cat, u, s.client, s.server)));
                s.users = s.ids.iter().filter_map(|id| cat.users.iter().find(|u| u.id == *id)).map(|u| (u.name.clone(), u.db.clone())).collect();
            } else if s.cert.as_ref().is_none_or(|c| !auth::roles_admit(&cat, &c.roles, s.client, s.server)) {
                (s.users, s.ids) = (vec![], vec![]);
            }
            let roles = roles_of(&cat, s);
            s.privs = rights::privileges(&cat, &roles);
            s.roles = Some(Arc::new(users::listed(&rights::closure(&cat, &roles))));
            self.sess.ver = v;
            self.tell_who();
        }
        Ok(())
    }
    /// Lets others know whose connection this is.
    fn tell_who(&self) {
        self.sess.who.users.lock().unwrap_or_else(|e| e.into_inner()).clone_from(&self.sess.users);
    }
    /// Nobody but the server itself changes the trail of what agents did, and only who may see agents reads it.
    pub(super) fn trail(&self, on: &On, act: &str) -> bool {
        let On::Ns(db, coll) = on else { return true };
        !crate::commands::trail::is_trail(db, coll) || self.own_server() || matches!(act, "find" | "listIndexes" | "collStats" | "indexStats" | "validate") && self.may(&On::Db("$external"), "viewUser")
    }
    pub fn own_server(&self) -> bool {
        !self.srv.auth || self.sess.ids.iter().any(auth::is_member)
    }
    /// Would this change the files' database behind the server's back? Nobody has the right to that, and no server lets it pass, whether or
    /// not it asks for a sign-in.
    fn meddles(&self, on: &On, act: &str) -> bool {
        closed::is_closed(on, act) && !self.sess.ids.iter().any(auth::is_member)
    }
    /// For what reaches a collection by another way than its name.
    pub fn untouched(&mut self, ns: &str) -> Res<()> {
        let on = ns.split_once('.').filter(|(db, coll)| *db == closed::FILES || crate::commands::trail::is_trail(db, coll) && !self.own_server());
        on.map_or(Ok(()), |(db, coll)| self.need(On::Ns(db, coll), "update"))
    }
    pub fn may(&self, on: &On, act: &str) -> bool {
        if self.meddles(on, act) || !self.trail(on, act) {
            return false;
        }
        !self.srv.auth || rights::action(act).is_some_and(|a| rights::allows(&self.sess.privs, on, a)) || (act == "replSetGetStatus" && users::newcomer(self) || matches!(act, "grantRole" | "listDatabases" | "replSetConfigure") && users::nobody(self))
    }
    /// The same for the server's own doors, which change the files' database as they should on behalf of whoever has the right to it.
    pub fn granted(&self, on: &On, act: &str) -> bool {
        !self.srv.auth || rights::action(act).is_some_and(|a| rights::allows(&self.sess.privs, on, a))
    }
    /// The roles given to the signed-in users.
    pub fn roles(&self) -> Res<Vec<(String, String)>> {
        Ok(roles_of(&*self.srv.db.catalog()?, self.sess))
    }
    /// Notes a right that the command was given its answer for. If it leaves a cursor, later batches take that right again: it may have been
    /// taken away meanwhile.
    pub fn notes(&mut self, on: Place, act: &str) {
        let act = rights::action(act).unwrap_or_default();
        if !self.needs.contains(&(on.clone(), act)) {
            self.needs.push((on, act));
        }
    }
    /// Does the user still have what a command needed when it opened a cursor?
    pub(super) fn still(&self, needs: &[(Place, rights::Acts)]) -> bool {
        needs.iter().all(|(on, act)| {
            let on = match on {
                Place::Ns(d, c) => On::Ns(d, c),
                Place::Db(d) => On::Db(d),
                Place::Cluster => On::Cluster,
                Place::All => On::All,
                Place::In(d) => return rights::any_in(&self.sess.privs, d),
            };
            self.trail(&on, "find") && rights::allows(&self.sess.privs, &on, *act)
        })
    }
    pub fn need(&mut self, on: On, act: &str) -> Res<()> {
        if self.may(&on, act) {
            if self.srv.auth && matches!(self.name, "aggregate" | "listCollections" | "listIndexes" | "bulkWrite") {
                self.notes(Place::of(&on), act);
            }
            return Ok(());
        }
        if self.srv.auth && self.sess.users.is_empty() {
            return err(UNAUTHORIZED, format!("Command {} requires authentication", self.name));
        }
        if self.meddles(&on, act) {
            return err(UNAUTHORIZED, closed::WHY);
        }
        err(UNAUTHORIZED, format!("not authorized on {} to execute command {}", self.db, show::json(&El { t: DOC, key: b"", v: &shown(self.command, self.body) })))
    }
    /// Refuses a statement of a transaction that is malformed or that its user may not run, before the transaction hears of it: only what
    /// fails while it is carried out ends that. What a command checks by itself in this way has to be asked here too.
    pub(super) fn sound(&mut self) -> Res<()> {
        match self.name {
            "insert" => self.docs("documents").map(|_| ()),
            "update" => {
                self.many("updates")?;
                may_upsert(self)
            }
            "delete" => self.many("deletes").map(|_| ()),
            "bulkWrite" => bulk::read_all(self).map(|_| ()),
            "findAndModify" => may_modify(self),
            "aggregate" if self.srv.auth => {
                let at = At { db: self.db, coll: self.arg.as_str() };
                let p = get(self.body, b"pipeline").unwrap_or(El::MISSING);
                let r = parse::parse(&p, &at).map_or(Ok(()), |s| may_run(self, &s, &at));
                self.needs.clear();
                r
            }
            _ => Ok(()),
        }
    }
    /// Who has no right to it learns that first, and not whether this member would do it.
    pub(super) fn unsigned(&mut self, e: Err) -> Err {
        if self.srv.auth && matches!(e.code, NOT_PRIMARY | NOT_PRIMARY_NO_SECONDARY_OK | NOT_READY) {
            // these look into their rights by themselves
            let r = match self.name {
                "listCollections" => admin::sees_own(self).map(|_| ()),
                "aggregate" => {
                    let at = At { db: self.db, coll: self.arg.as_str() };
                    let p = get(self.body, b"pipeline").unwrap_or(El::MISSING);
                    parse::parse(&p, &at).and_then(|s| may_run(self, &s, &at))
                }
                _ => users::may(self),
            };
            if let Err(e) = r
                && e.code == UNAUTHORIZED
            {
                return e;
            }
        }
        if self.srv.auth && self.sess.users.is_empty() && matches!(e.code, NOT_PRIMARY | NOT_PRIMARY_NO_SECONDARY_OK | NOT_READY) && !users::newcomer(self) {
            return Err { code: UNAUTHORIZED, msg: format!("Command {} requires authentication", self.name), extra: vec![] };
        }
        e
    }
    pub fn allowed(&mut self, n: Need) -> Res<()> {
        if !self.srv.auth {
            // (commands that name another database ask for it themselves)
            return if self.db == closed::FILES && self.writes() { self.need(On::Db(self.db), "update") } else { Ok(()) };
        }
        guard::restore(self);
        self.refresh()?;
        if n != Need::None && cluster_part::part() == Part::Router && !self.sess.users.is_empty() {
            crate::sharding::permit::fresh(self)?;
        }
        if cluster_part::part() == Part::Config && self.sess.ids.iter().any(auth::is_member) {
            guard::act_as(self)?;
        }
        let c = self.arg.as_str().unwrap_or("");
        if self.raw() && self.command.has(RAW) {
            let named = |s: &str| s.split_once('.').map(|(d, c)| (d.to_string(), c.to_string()));
            let all = self.named_ns().into_iter().filter_map(named);
            for (db, coll) in self.arg.as_str().map(|c| (self.db.to_string(), c.to_string())).into_iter().chain(all) {
                self.need(On::Ns(&db, &coll), "performRawDataOperations")?;
            }
        }
        match n {
            Need::None => Ok(()),
            Need::Signed | Need::User if self.sess.users.is_empty() && !users::nobody(self) => err(UNAUTHORIZED, format!("Command {} requires authentication", self.name)),
            Need::User if self.srv.auth && self.sess.users.is_empty() => err(UNAUTHORIZED, "Logical sessions require authentication"),
            Need::Signed | Need::User => Ok(()),
            Need::Ns(a) => self.need(On::Ns(self.db, c), a),
            Need::Db(a) => self.need(On::Db(self.db), a),
            Need::Cluster(a) => self.need(On::Cluster, a),
            Need::Of(a) => self.need(c.split_once('.').map_or(On::Db(c), |(d, c)| On::Ns(d, c)), a),
        }
    }
}
