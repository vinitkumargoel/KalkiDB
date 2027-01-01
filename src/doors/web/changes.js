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
  moveChunk: "Moved a chunk", split: "Split a chunk", "API key: new": "Created an API key", "API key: change": "Changed an API key", "API key: key": "Replaced an API key", "API key: stop": "Paused or resumed an API key", "API key: delete": "Deleted an API key", "agent: new": "Created an agent", "agent: change": "Changed an agent", "agent: key": "Replaced the key of an agent", "agent: stop": "Paused or resumed an agent", "agent: stopAll": "Paused all agents", "agent: delete": "Deleted an agent", "agent: approve": "Approved a change by an agent", "agent: refuse": "Refused a change by an agent",
  temporaryS3Keys: "Created or ended a temporary key", manageFileTiers: "Changed cheaper storage", manageFileJobs: "Started or stopped a job on files", "files: make": "Created a bucket", "files: drop": "Deleted a bucket", "files: remove": "Deleted files", "files: link": "Made a link to a file", "files: undelete": "Brought back deleted files", "files: bringBack": "Brought back an older version", "files: endVersion": "Deleted a version of a file", "files: lock": "Locked files", "files: hold": "Changed the hold on files", "files: describe": "Changed what a file says of itself", "files: carry": "Moved or copied files", "files: end": "Uploaded a file", "bucket: set": "Changed a bucket", "bucket: setPolicy": "Changed the policy of a bucket", balancerStart: "Turned the balancer on", balancerStop: "Turned the balancer off", configureCollectionBalancing: "Changed the balancing of a collection", replSetStepUp: "Changed the primary" };
const who = c => c.by ? esc(plain(c.by.replace(/@admin\b/g, ""))) : '<span class="help">No sign-in</span>';
/** The sign of a change: by what it is about. */
const KINDS = [[/two|signin/i, "shield"], [/agent/i, "agents"], [/API key|temporary/i, "api-keys"], [/User|Role/, "users"], [/Index/, "search"], [/^file|bucket|S3|File/i, "buckets"], [/alert/i, "alerts"], [/backup/i, "backups"], [/Parameter|killOp|shutdown/, "settings"], [/shard|chunk|balanc|split|Primary|replSet|Zone/i, "replication"], [/dropDatabase/, "databases"]];
const signOf = did => (KINDS.find(k => k[0].test(did)) || [, "collections"])[1];
const GONE = /^(drop|delete|remove)|: (delete|drop|remove|endVersion)$/;
const dayOf = t => { const at = d => new Date(d).toDateString(), n = Date.now(); return at(t) === at(n) ? "Today" : at(t) === at(n - 86400000) ? "Yesterday" : day(t) };
/** What was done, in words. Each key and each agent has a role of the server's own making. */
const worded = c => { const of = /Role$/.test(c.did) && /^(agent|app|s3)\.[0-9a-f]{12}$/.exec(c.what || "")?.[1]; return of ? `${c.did === "dropRole" ? "Took away" : "Set"} the rights of ${{ agent: "an agent", app: "an API key", s3: "an S3 key" }[of]}` : WORDS[c.did] || c.did };
/** The changes, newest first, with a line where each day begins. */
function rows() {
  let last = "";
  const all = C.all.flatMap(c => {
    const d = dayOf(c.t), begins = d !== last; last = d;
    return [...begins ? [`<tr class="c-day"><th colspan="5" scope="rowgroup">${d}</th></tr>`] : [], `<tr><td class="c-did"><span class="c-sign ${GONE.test(c.did) ? "gone" : ""}">${sign(signOf(c.did))}</span><span><b>${esc(worded(c))}</b>${c.what || c.n != null ? `<span class="help">${[c.n != null && many(c.n, "document"), c.what && esc(plain(c.what))].filter(Boolean).join(" · ")}</span>` : ""}</span></td><td class="mono">${esc(plain(c.on || ""))}</td><td class="nowrap">${who(c)}</td><td class="help">${esc([c.via, c.from].filter(Boolean).join(", "))}</td><td class="n" title="${esc(moment(c.t))}">${c.t.toLocaleTimeString("en-GB")}</td></tr>`];
  });
  return table(["Change", "On", "By", "From", ">Time"], all, C.find ? "No change matches." : "Nothing has been changed yet.", "c-table") + (C.more ? `<div class="foot">${btn("cmore", "Show older", "small")}</div>` : "");
}
const moment = d => `${day(d)}, ${d.toLocaleTimeString("en-GB")}`;
V.changes = {
  load: () => load(),
  html: () => head("Change log", "What people changed here, and what programs changed beside documents.", btn("reload", sign("refresh") + "Refresh"))
    + (C.shy ? alert(explained(C.shy), "info") : !C.on ? alert("This server keeps no change log. Its log says why.", "warn")
      : `<section><div class="toolbar">${searchBox("cfind", "Find a user, action or collection", C.find)}</div><div id="changes">${rows()}</div></section>`),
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
