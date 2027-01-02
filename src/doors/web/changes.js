"use strict";
// The page Change log: who changed what, and when. The server notes it in commands/history.rs.

(() => {
const C = { find: "", kind: "", days: "", by: "", on1: "", all: [], runs: [], more: false, on: true, shy: null };
/** Kinds of changes, each with what tells them. The first that fits has it. */
const ABOUT_CHANGES = [["access", "Users and keys", /User|Role|Authz|^API key|ApiKeys|S3Keys|manageS3Access|twoStep/], ["agents", "Agents", /^agent/], ["files", "Buckets and files", /^(files|bucket): |manageFile|manageBucket/], ["data", "Documents", /^(insert|update|delete|findAndModify)$/],
  ["build", "Collections and indexes", /^(create|drop|dropDatabase|renameCollection|collMod|compact|convertToCapped|reIndex)$|Index/], ["server", "Server and cluster", /./]];
/** Each key and each agent has a role of the server's own making, which is set with it. */
const innerRole = c => /Role$/.test(c.did) ? /^(agent|app|s3)\.[0-9a-f]{12}$/.exec(c.what || "")?.[1] : undefined;
const kindOf = c => innerRole(c) === "agent" ? "agents" : ABOUT_CHANGES.find(k => k[2].test(c.did))[0];
const SPANS = [["", "Any time"], ["1", "Last 24 hours"], ["7", "Last 7 days"], ["30", "Last 30 days"], ["90", "Last 90 days"]];
const sieved = () => !!(C.kind || C.days || C.by || C.on1);
const fits = c => (!C.kind || kindOf(c) === C.kind) && (!C.days || c.t > Date.now() - C.days * 86400000) && (!C.by || c.by === C.by) && (!C.on1 || c.on === C.on1);
/** The server knows the words that one looks for. The other filters are here, and so it is asked on until there is a page of what fits, or 2,000 changes have been looked at. */
let asks = 0;
async function load(more = false) {
  const mine = ++asks;
  C.shy = null;
  const all = more ? [...C.all] : [];
  try {
    for (let asked = 0, had = all.filter(fits).length; ; ) {
      const r = await own("changes", { find: C.find, skip: all.length });
      if (mine !== asks) return false;   // other filters have been chosen meanwhile
      all.push(...r.changes); C.more = r.more; C.on = r.on;
      if (!r.more || !r.changes.length || ++asked === 10 || all.filter(fits).length - had >= 50) break;
      if (C.days && all.at(-1).t < Date.now() - C.days * 86400000) { C.more = false; break }
    }
  } catch (e) { if (e.code !== 13) throw e; C.shy = e }
  C.all = all;
  return true;
}
/** A command in words. What has none keeps its name. */
const WORDS = {
  dropAllUsersFromDatabase: "Deleted all users of a database", dropAllRolesFromDatabase: "Deleted all roles of a database", grantPrivilegesToRole: "Gave permissions to a role", revokePrivilegesFromRole: "Took permissions from a role", grantRolesToRole: "Included roles in a role", revokeRolesFromRole: "Took roles out of a role", _mergeAuthzCollections: "Restored users and roles",
  manageApiKeys: "Changed API keys", manageS3Keys: "Changed S3 keys", manageFileDrives: "Changed the drives for files", convertToCapped: "Gave a collection a fixed size", cloneCollectionAsCapped: "Copied a collection to one of a fixed size", compact: "Freed space in a collection", autoCompact: "Changed the freeing of space", reIndex: "Built the indexes again", validate: "Repaired a collection", setIndexCommitQuorum: "Changed how an index is finished",
  profile: "Changed what counts as slow", setQuerySettings: "Set how a query runs", removeQuerySettings: "Removed how a query runs", planCacheSetFilter: "Limited the indexes of a query", planCacheClearFilters: "Removed limits on the indexes of queries", configureQueryAnalyzer: "Changed the sampling of queries", rotateCertificates: "Read new certificates", logRotate: "Began a new log file", createBackup: "Made a backup", shutdown: "Stopped the server", fsync: "Wrote all to disk", fsyncUnlock: "Let writes go on", setUserWriteBlockMode: "Blocked or allowed writes", dropConnections: "Closed connections", killAllSessions: "Ended sessions", killAllSessionsByPattern: "Ended sessions",
  setDefaultRWConcern: "Changed the default safety of reads and writes", setFeatureCompatibilityVersion: "Changed the compatibility version", applyOps: "Applied operations", replSetInitiate: "Created the replica set", replSetFreeze: "Kept a member from becoming primary", replSetMaintenance: "Turned maintenance of a member on or off", replSetSyncFrom: "Changed whom a member copies from", replSetResizeOplog: "Changed the size of the oplog", replSetAbortPrimaryCatchUp: "Ended the catch-up of a primary",
  addShardToZone: "Added a shard to a zone", removeShardFromZone: "Removed a shard from a zone", updateZoneKeyRange: "Changed the range of a zone", enableSharding: "Turned sharding on for a database", refineCollectionShardKey: "Extended a shard key", unshardCollection: "Put a collection back on one shard", moveCollection: "Moved a collection", moveRange: "Moved a range", mergeChunks: "Merged chunks", mergeAllChunksOnShard: "Merged chunks", clearJumboFlag: "Cleared the mark of a large chunk",
  insert: "Added documents", update: "Changed documents", delete: "Deleted documents", findAndModify: "Changed a document", create: "Created a collection", drop: "Deleted a collection", dropDatabase: "Deleted a database",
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
const worded = c => { const of = innerRole(c); return of ? `${c.did === "dropRole" ? "Took away" : "Set"} the rights of ${{ agent: "an agent", app: "an API key", s3: "an S3 key" }[of]}` : WORDS[c.did] || c.did };
const moment = d => `${day(d)}, ${d.toLocaleTimeString("en-GB")}`;
/** The same thing done again and again by the same one is one line. */
function gathered(all) {
  const o = [];
  for (const c of all) {
    const r = o.at(-1), l = r?.at(-1);
    if (l && innerRole(c) && /^(API key|agent|temporary)/.test(l.did) && l.by === c.by && l.t - c.t < 3000) { (r.also ??= []).push(c); continue }
    if (l && !r.also && ["did", "on", "by", "via", "from"].every(k => l[k] === c[k]) && l.t - c.t < 600000 && dayOf(l.t) === dayOf(c.t)) r.push(c); else o.push([c]);
  }
  return o;
}
const docsOf = r => r.some(c => c.n != null) ? r.reduce((n, c) => n + Number(c.n || 0), 0) : null;
/** The changes, newest first, with a line where each day begins. */
function rows() {
  let last = "";
  const shown = C.all.filter(fits), runs = C.runs = gathered(shown);
  const all = runs.flatMap((r, i) => {
    const c = r[0], d = dayOf(c.t), begins = d !== last, n = docsOf(r), whats = [...new Set(r.map(x => x.what).filter(Boolean))]; last = d;
    return [...begins ? [`<tr class="c-day"><th colspan="5" scope="rowgroup">${d}</th></tr>`] : [], `<tr data-act="changed" data-arg="${i}" tabindex="0"><td class="c-did"><span class="c-sign ${GONE.test(c.did) ? "gone" : ""}">${sign(signOf(c.did))}</span><span><b>${esc(worded(c))}${r.length > 1 ? ` <span class="c-times">${num(r.length)} times</span>` : ""}</b>${whats.length || n != null ? `<span class="help">${[n != null && many(n, "document"), whats.length && esc(plain(whats.slice(0, 2).join(", "))) + (whats.length > 2 ? ` and ${num(whats.length - 2)} more` : "")].filter(Boolean).join(" · ")}</span>` : ""}</span></td><td class="mono">${esc(plain(c.on || ""))}</td><td class="nowrap">${who(c)}</td><td class="help">${esc([c.via, c.from].filter(Boolean).join(", "))}</td><td class="n" title="${esc(moment(c.t))}">${c.t.toLocaleTimeString("en-GB")}</td></tr>`];
  });
  return table(["Change", "On", "By", "From", ">Time"], all, C.find || sieved() ? "No change matches." : "Nothing has been changed yet.", "c-table")
    + (C.all.length ? `<div class="foot"><span>${C.more ? `Looked back to ${esc(moment(C.all.at(-1).t))}.` : C.days ? "" : "This is the beginning of the log."}</span>${C.more ? btn("cmore", "Look further back", "small") : ""}</div>` : "");
}
/** One change, or a run of the same, with all that was noted. */
function openChange(i, tr) {
  const r = C.runs[i], c = r[0], n = docsOf(r), [db, coll] = refs(c.on || ""), there = coll && !GONE.test(c.did) && D.dbs.includes(db) && /^(data|build)$/.test(kindOf(c));
  openSide(esc(worded(c)), `${facts([["When", r.length > 1 ? `${moment(r.at(-1).t)}<br>to ${moment(c.t)}` : moment(c.t)], r.length > 1 && ["Times", num(r.length)], ["By", who(c)], ["Program", c.via ? esc(c.via) : '<span class="help">Not known</span>'], c.from && ["Address", `<span class="mono">${esc(c.from)}</span>`], c.on && ["On", `<span class="mono">${esc(plain(c.on))}</span>`], r.length === 1 && c.what && ["What", `<span class="mono">${esc(plain(c.what))}</span>`], n != null && ["Documents", num(n)], ["Command", `<span class="mono">${esc(c.did)}</span>`]])}
${r.length > 1 ? `<section><h3>Each of them</h3><ul class="c-each">${r.slice(0, 200).map(x => `<li><span class="help">${x.t.toLocaleTimeString("en-GB")}</span><span class="mono">${esc(plain(x.what || ""))}</span>${x.n != null ? `<span class="help">${many(x.n, "document")}</span>` : ""}</li>`).join("")}</ul>${r.length > 200 ? `<p class="help">And ${num(r.length - 200)} more.</p>` : ""}</section>` : ""}
${r.also ? `<section><h3>Done with it</h3><ul class="c-each">${r.also.map(x => `<li><span class="help">${x.t.toLocaleTimeString("en-GB")}</span><span>${esc(worded(x))} <span class="mono help">${esc(x.what)}</span></span></li>`).join("")}</ul></section>` : ""}
<section><h3>See also</h3><div class="row">${c.by ? btn("conly", `All by ${esc(plain(c.by.replace(/@admin\b/g, "")))}`, "small", "by " + c.by) : ""}${c.on ? btn("conly", `All on ${esc(plain(c.on))}`, "small", "on1 " + c.on) : ""}${there ? `<a class="btn small" href="#collections/${encodeURIComponent(db)}/${encodeURIComponent(coll)}">Open the collection</a>` : ""}</div></section>
<p class="help">The log has names and ids, and never what was in a document or the value of a setting.</p>`, tr.closest("tr"));
}
const pick = (id, label, all, now) => `<select id="${id}" aria-label="${label}">${all.map(([k, t]) => `<option value="${k}" ${k === now ? "selected" : ""}>${t}</option>`).join("")}</select>`;
const chips = () => chipRow([["by", "By", C.by.replace(/@admin\b/g, "")], ["on1", "On", C.on1]].filter(([k]) => C[k]).map(([k, name, v]) => ({ name, value: esc(plain(v)), act: "cdrop", arg: k, drop: "cdrop" })), "cclear");
V.changes = {
  load: () => load(),
  html: () => head("Change log", "What people changed here, and what programs changed beside documents.", (C.all.length ? btn("csave", sign("download") + "Download") : "") + btn("reload", sign("refresh") + "Refresh"))
    + (C.shy ? alert(explained(C.shy), "info") : !C.on ? alert("This server keeps no change log. Its log says why.", "warn")
      : `<section><div class="toolbar c-bar">${searchBox("cfind", "Find a user, action or collection", C.find)}${pick("ckind", "Kind of change", [["", "All changes"], ...ABOUT_CHANGES], C.kind)}${pick("cdays", "When", SPANS, C.days)}</div><div id="cchips">${chips()}</div><div id="changes">${rows()}</div></section>`),
};
/** Asks anew for other filters. */
async function sieve(more) { try { if (!await load(more) || where() !== "changes") return } catch (x) { return say(x.message) } put("cchips", chips()); put("changes", rows()) }
/** A field of a table for other programs: one that begins like a formula is made text. */
const cell = v => { const t = String(v ?? ""), safe = /^[=+\-@\t\r]/.test(t) ? "'" + t : t; return /[",\n\r]/.test(safe) ? `"${safe.replaceAll('"', '""')}"` : safe };
Object.assign(ACT, {
  cmore: () => sieve(true), changed: openChange,
  conly: a => { const i = a.indexOf(" "); C[a.slice(0, i)] = a.slice(i + 1); closeSide(); return sieve() },
  cclear: () => { C.by = C.on1 = ""; return sieve() },
  cdrop: k => { C[k] = ""; return sieve() },
  csave: () => {
    const text = [["time", "change", "command", "on", "what", "documents", "by", "program", "address"], ...C.all.filter(fits).map(c => [c.t.toISOString(), worded(c), c.did, c.on, c.what, c.n, c.by, c.via, c.from])].map(r => r.map(cell).join(",")).join("\r\n") + "\r\n";
    const a = document.createElement("a"); a.href = URL.createObjectURL(new Blob([text], { type: "text/csv" })); a.download = "change-log.csv"; a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 10000);
  },
});
let waits = 0;
document.addEventListener("input", e => { if (e.target.id !== "cfind") return; C.find = e.target.value; clearTimeout(waits); waits = setTimeout(() => sieve(), 200) });
document.addEventListener("change", e => { const k = { ckind: "kind", cdays: "days" }[e.target.id]; if (k) { C[k] = e.target.value; sieve() } });
})();
