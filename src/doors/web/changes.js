"use strict";
// The page Change log: who changed what, and when. The server notes it in commands/history.rs.

(() => {
const C = { find: "", all: [], more: false, on: true, shy: null };
async function load(skip = 0) {
  C.shy = null;
  try {
    const r = await own("changes", { find: C.find, skip });
    C.all = skip ? [...C.all, ...r.changes] : r.changes; C.more = r.more; C.on = r.on;
  } catch (e) { if (e.code !== 13) throw e; C.shy = e }
}
/** A command in words. What has none keeps its name. */
const WORDS = { insert: "Added documents", update: "Changed documents", delete: "Deleted documents", findAndModify: "Changed a document", create: "Created a collection", drop: "Deleted a collection", dropDatabase: "Deleted a database",
  renameCollection: "Renamed a collection", createIndexes: "Created an index", dropIndexes: "Deleted an index", createSearchIndexes: "Created a search index", updateSearchIndex: "Changed a search index", dropSearchIndex: "Deleted a search index", collMod: "Changed a collection", createUser: "Added a user", updateUser: "Changed a user", dropUser: "Deleted a user",
  grantRolesToUser: "Gave roles to a user", revokeRolesFromUser: "Took roles from a user", createRole: "Added a role", updateRole: "Changed a role", dropRole: "Deleted a role", twoStep: "Two-step sign-in", setParameter: "Changed a setting",
  setClusterParameter: "Changed a setting", replSetReconfig: "Changed the replica set", replSetStepDown: "Stepped down the primary", killOp: "Stopped an operation",
  restoreBackup: "Restored a backup", manageAlerts: "Changed the alerts", manageS3Access: "Changed access to files", manageFileEvents: "Changed whom a bucket tells of files", manageBucketCopies: "Changed the copies of a bucket", manageFileTargets: "Changed an event target", manageFileFunctions: "Changed the functions for files", addShard: "Added a shard", removeShard: "Removed a shard", shardCollection: "Sharded a collection", reshardCollection: "Changed a shard key", movePrimary: "Moved a database",
  moveChunk: "Moved a chunk", split: "Split a chunk", balancerStart: "Turned the balancer on", balancerStop: "Turned the balancer off", configureCollectionBalancing: "Changed the balancing of a collection", replSetStepUp: "Changed the primary" };
const who = c => c.by ? esc(plain(c.by.replace(/@admin\b/g, ""))) : '<span class="help">No sign-in</span>';
const rows = () => table(["When", "Who", "Did", "On", "From"], C.all.map(c => `<tr><td class="nowrap" title="${esc(moment(c.t))}">${since(c.t)}</td><td>${who(c)}</td><td>${esc(WORDS[c.did] || c.did)}${c.n != null ? ` <span class="help">${many(c.n, "document")}</span>` : ""}${c.what ? `<p class="help">${esc(plain(c.what))}</p>` : ""}</td><td class="mono">${esc(plain(c.on || ""))}</td><td class="help">${esc([c.via, c.from].filter(Boolean).join(", "))}</td></tr>`), C.find ? "No change matches." : "Nothing has been changed yet.")
  + (C.more ? `<div>${btn("cmore", "Show older")}</div>` : "");
const moment = d => `${day(d)}, ${d.toLocaleTimeString("en-GB")}`;
V.changes = {
  load: () => load(),
  html: () => head("Change log", "What people changed here, and changes to users, collections, indexes and settings from any program. Documents that programs write are not listed.", btn("reload", "Refresh"))
    + (C.shy ? alert(explained(C.shy), "info") : !C.on ? alert("This server keeps no change log. Its log says why.", "warn")
      : `<section><div class="a-tools">${searchBox("cfind", "Find a user, action or collection", C.find)}</div><div id="changes">${rows()}</div></section>`),
};
ACT.cmore = async () => { await load(C.all.length); put("changes", rows()) };
let waits = 0;
document.addEventListener("input", e => {
  if (e.target.id !== "cfind") return;
  C.find = e.target.value;
  clearTimeout(waits);
  waits = setTimeout(async () => { try { await load() } catch (x) { return say(x.message) } put("changes", rows()) }, 200);
});
})();
