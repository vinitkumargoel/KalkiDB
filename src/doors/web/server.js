"use strict";
// The page Server: what it runs on, which doors it has open, how safe it is, and what can be set while it runs. The drives are in drives.js.

(() => {
const SERVER_TABS = { general: "General", network: "Network", security: "Security", settings: "Settings", drives: "Drives" };
SIGNS.cpu ??= '<rect x="6" y="6" width="12" height="12" rx="2"/><path d="M10 10h4v4h-4zM9 6V3M15 6V3M9 21v-3M15 21v-3M6 9H3M6 15H3M21 9h-3M21 15h-3"/>';
/** What can be set while the server runs: name, title, help, unit, and how many of the server's units one of these has. */
const TUNE = [
  ["Documents that expire", [["ttlMonitorEnabled", "Delete expired documents", "Off keeps them, for example while you look into a wrong clock."], ["ttlMonitorSleepSecs", "Check for expired documents every", "A shorter time deletes them closer to the moment.", "seconds"]]],
  ["Queries", [["notablescan", "Refuse queries without an index", "A program gets an error instead of a slow answer. Meant for tests."], ["cursorTimeoutMillis", "Close unused cursors after", "Results that a program began to read and left.", "seconds", 1000]]],
  ["Transactions", [["transactionLifetimeLimitSeconds", "Longest transaction", "One that takes longer is undone.", "seconds"], ["maxTransactionLockRequestTimeoutMillis", "Wait for a locked document", "How long one transaction waits for another before it is undone.", "ms"], ["maxConcurrentMultiDocumentTransactions", "Maximum open transactions", "More are refused."], ["minSnapshotHistoryWindowInSeconds", "Keep older states for", "So long can a program read the data as it was.", "seconds"]]],
  ["Passwords", [["scramSHA256IterationCount", "Hash rounds for new passwords", "More make guessing harder, and each sign-in slower. Holds for passwords that are set from now on."]]],
];
const tuned = k => TUNE.flatMap(t => t[1]).find(t => t[0] === k);
const asTime = (v, unit) => !unit ? num(v) : unit !== "seconds" || v < 60 || v % 60 ? `${num(v)} ${unit}` : v % 3600 ? many(v / 60, "minute") : many(v / 3600, "hour");

async function loadServer() {
  S.servertab = rest()[0];
  // dbStats tells of the disk, and needs the name of a database that this user may read
  const known = !D.dbs.length || D.stale ? may(loadNames()) : null, onDisk = Promise.resolve(known).then(() => D.dbs.length ? may(look(D.dbs[0], { dbStats: 1 })) : null), past = S.range === "live" ? may(pollPast()) : null;
  const [all, host, opts, disk, tls, saved, now, params, users, , , hello] = await Promise.all([may(look("admin", { listDatabases: 1 })), may(look("admin", { hostInfo: 1 })), may(look("admin", { getCmdLineOpts: 1 })), onDisk, ME.tls ? may(look("admin", { serverStatus: 1, none: true, security: 1 })) : null, may(loadSaved().then(() => true)), may(pollNow(past).then(() => true)), may(look("admin", { getParameter: "*" })), may(look("admin", { usersInfo: { forAllDBs: true } })), loadStoredLine(), past, ME.set ? null : may(look("admin", { hello: 1 }))]);
  D.kept = await may(own("settings"));
  Object.assign(D, { router: hello?.msg === "isdbgrid", host, opts, disk, tls: tls?.security, used: all?.totalSize, maySave: saved, mayNow: now, params, full: users?.users.filter(u => u.roles.some(r => r.role === "root")).length });
}
const tab = () => SERVER_TABS[S.servertab] ? S.servertab : "general";

// ---- General ----
const resource = (pic, name, value, of, share, help, line = "") => `<section class="y-res"><div class="y-res-top">${sign(pic)}<h2>${name}</h2>${share == null ? "" : `<span class="n">${percent(share)}</span>`}</div><p class="y-amount"><b>${value}</b> ${of}</p>${line || (share == null ? "" : meter(share))}<p class="help">${help}</p></section>`;
function resources() {
  const o = [], v = D.live.at(-1)?.v, d = D.disk;
  if (D.mayNow && v) o.push(resource("cpu", "Processor", percent(processor(v)), `of ${many(D.now.cores, "core")}`, null, "Of this database, in the last seconds", spark(processor)));
  if (D.mayNow && D.host) { const all = Number(D.host.system.memLimitMB) * 1048576, mine = Number(D.now.all[MEMORY]) * 1024; o.push(resource("memory", "Memory", size(mine), `of ${size(all)}`, null, "Of this database, without the file cache", spark(v => v[MEMORY]))) }
  // some systems do not tell the size of the disk: then it is 0
  if (Number(d?.fsTotalSize)) { const total = Number(d.fsTotalSize), used = Number(d.fsUsedSize); o.push(resource("disk", "Disk", size(total - used), `free of ${size(total)}`, 100 * used / total, D.used == null ? "In use on the disk of the data folder" : `${size(D.used)} of it used by the database`)) }
  return o.length ? `<div class="y-three">${o.join("")}</div>` : "";
}
function generalTab() {
  const open = audit().filter(c => /bad|warn/.test(c.kind)), host = D.host, path = D.opts?.parsed.storage?.dbPath;
  return `<div id="res">${resources()}</div>
${open.length ? card("Needs attention", checks(open), { right: btn("servertab", "All checks", "small", "security") }) : ""}
<div class="two">${card("Database", facts([["Address", `<span class="mono">${esc(address())}</span>`], ["Version", esc(ME.version)], ["Protocol", "MongoDB 9.0"], D.mayNow && ["Running for", span(Number(D.now.up) / 1000)], ["Kind", ME.set ? `Member of the replica set <a href="#replication">${esc(ME.set)}</a>` : D.router ? 'Router of a <a href="#sharding">sharded cluster</a>' : 'Single server, <a href="#replication">not in a replica set</a>'], D.maySave && !D.router && ["Backup", `<a href="#backups">${!D.saved ? "Not set up" : late() ? "Behind" : D.saved.savedUpTo ? `Everything up to ${since(D.saved.savedUpTo)}` : "Waiting"}</a>`], O.d?.buckets.length && ["Stored files", storedFact()]]), { foot: D.host ? "" : "Your user may not see more of this server." })}
${host || path ? card("Machine", facts([host && ["Name", `<span class="mono">${esc(host.system.hostname || "")}</span>`], host && ["System", esc(`${host.os.name} ${host.os.version}`)], host && ["Processor", `${many(host.system.numCores, "core")}${host.system.cpuArch ? `, ${esc(host.system.cpuArch)}` : ""}`], host && ["Memory", size(Number(host.system.memLimitMB) * 1048576)], path && ["Data folder", `<span class="mono">${esc(path)}</span>`], ["Logs", '<a href="#logs">Open the logs</a>']])) : ""}</div>`;
}

// ---- Network ----
const onlyHere = at => /^(127\.|::1$|localhost$)/.test(at || "");
/** The address that the dashboard was given: without one, it is this machine. */
const dashboardAt = () => { const all = D.opts?.argv || [], i = all.findIndex(a => /^--dashboard(=|$)/.test(a)), v = i < 0 ? "" : all[i].split("=")[1] ?? all[i + 1] ?? ""; return v.includes(":") ? v.replace(/:\d+$/, "").replace(/^\[|\]$/g, "") : here() ? "127.0.0.1" : "0.0.0.0" };
/** The doors of this server: what listens where, and who can come in. `at` null: not known. */
const doors = () => {
  const bind = D.opts?.parsed.net?.bindIp?.split(","), web = location.port || (location.protocol === "https:" ? 443 : 80);
  return [["databases", "MongoDB", "Drivers, mongosh and Compass", ME.port, bind ? bind.find(b => !onlyHere(b)) || bind[0] : null], ["overview", "Dashboard", "This page", web, dashboardAt()], ["buckets", "S3", "Stored files, for programs", ME.s3Port, ME.s3At, "--s3"], ["files", "SFTP", "Stored files, as folders", ME.sftpPort, ME.sftpAt, "--sftp"],
    ["api-keys", "HTTP", "Commands with an API key", ME.httpPort, ME.httpAt, "--http"], ["agents", "MCP", "Agents", ME.agentsPort, ME.agentsAt, "--mcp"], ["metrics", "Prometheus", "Numbers for monitoring", ME.metricsPort, ME.metricsAt, "--metrics"]].map(([pic, name, help, port, at, option]) => ({ pic, name, help, port, at, option, far: !!port && at != null && !onlyHere(at) }));
};
const reach = d => !d.port ? '<span class="help">Off</span>' : d.at == null ? '<span class="help">Not known</span>' : !d.far ? badge("This machine only") : badge(/^(0\.0\.0\.0|::)$/.test(d.at) ? "Other machines, on every address" : `Other machines, at ${esc(d.at)}`, "info");
function networkTab() {
  const all = doors(), on = all.filter(d => d.port), off = all.filter(d => !d.port), till = certificate();
  return card("Open ports", table(["Service", "Port", "Who can reach it"], on.map(d => `<tr><td>${service(d)}</td><td class="mono">${d.port}</td><td>${reach(d)}</td></tr>`)), { help: "What this server listens on." })
    + card("Encryption", facts([["Connections", !ME.tls ? state("info", "Not encrypted") : state("ok", "Can be encrypted")], till && ["Certificate", `Valid until ${day(till)}, ${till < Date.now() ? "which has passed" : `${span((till - Date.now()) / 1000)} from now`}`], ])+(ME.tls ? "" : `<p class="help">To turn it on, add these options:</p>${copy("--tlsMode requireTLS --tlsCertificateKeyFile /etc/kalkidb/server.pem")}`), { right: ME.tls && D.host ? btn("certs", "Reload certificate", "small") : "" })
    + (off.length ? card("Services that are off", `<div class="settings-list y-pairs">${off.map(d => setting(d.name, d.help, `<code>${d.option}</code>`)).join("")}</div>`, { help: "Add the option to the command that starts the server." }) : "");
}
const service = d => `<span class="y-name">${sign(d.pic)}<span><b>${d.name}</b><span class="help">${d.help}</span></span></span>`;

// ---- Security ----
const certificate = () => D.tls?.SSLServerCertificateExpirationDate;
const WORST = ["bad", "warn", "info", "ok"];
/** What is fine and what is not, the worst first. */
function audit() {
  const till = certificate(), left = till && Math.floor((till - Date.now()) / 86400000), o = [], add = (kind, title, help, right) => o.push({ kind, title, help, right });
  if (ME.auth) add("ok", "Everyone has to sign in", "Programs and people need a user or a key."); else add("warn", "Nobody has to sign in", "Whoever reaches the port may do everything. Create a user, then start the server with <code>--auth</code>.", '<a class="btn small" href="#users">Users</a>');
  if (!ME.tls) add(doors().some(d => d.far) ? "warn" : "info", "Connections are not encrypted", doors().some(d => d.far) ? "Others on the network can read them. Start the server with <code>--tlsMode requireTLS</code> and <code>--tlsCertificateKeyFile</code>." : "Fine while only this machine connects.");
  else if (till && left < 30) add("warn", left < 0 ? "The certificate has ended" : `The certificate ends in ${many(left, "day")}`, "Put a new one in the place of the file, then load it again here. No connection is lost.", btn("certs", "Reload certificate", "small"));
  else add("ok", "Connections can be encrypted", till ? `The certificate is valid until ${day(till)}.` : "The server has a certificate.");
  if (ME.auth && D.full != null) add(D.full > 2 ? "info" : "ok", D.full === 1 ? "One user has full access" : `${num(D.full)} users have full access`, D.full > 2 ? "Programs rarely need that." : "Everyone else is limited.", '<a class="btn small" href="#users">Users</a>');
  if (D.maySave && !D.router) { const b = D.saved; if (!b) add("warn", "There is no continuous backup", "If this machine's disk fails, the data is gone.", '<a class="btn small" href="#backups">Set up</a>'); else if (late() || b.state === "failing") add("bad", "The backup is behind", esc(b.message || "It doesn't get what is new."), '<a class="btn small" href="#backups">Backups</a>'); else if (b.state === "waiting") add("info", "The backup waits", esc(b.message || "")); else add("ok", "Every change is backed up", `In ${esc(b.to)}, ${b.encrypted ? "encrypted" : "not encrypted"}.`) }
  return o.sort((a, b) => WORST.indexOf(a.kind) - WORST.indexOf(b.kind));
}
function securityTab() {
  const all = audit(), open = all.filter(c => /bad|warn/.test(c.kind)), fine = all.filter(c => !open.includes(c));
  return card(open.length ? "To look at" : "Nothing to look at", open.length ? checks(open) : `<p class="help">Every check below is fine.</p>`, { right: badge(`${num(all.filter(c => c.kind === "ok").length)} of ${num(all.length)} fine`, open.length ? "warn" : "ok") }) + card("Other checks", checks(fine));
}

// ---- Settings ----
const flat = (d, at = "") => Object.entries(d || {}).flatMap(([k, v]) => v && typeof v === "object" && !Array.isArray(v) && Object.getPrototypeOf(v) === Object.prototype ? flat(v, `${at}${k}.`) : [[at + k, v]]);
const worth = v => typeof v === "boolean" ? v ? "On" : "Off" : typeof v === "number" || typeof v === "bigint" ? String(v) : Array.isArray(v) ? v.map(worth).join(", ") : String(v?.valueOf() ?? "");
/** What is known of a setting that was changed here: whether it is saved, and whether the command line wins over it. */
const keptNote = k => !D.kept?.saved.includes(k) ? "" : `<span class="y-kept">${D.kept.fixed.includes(k) ? badge("The command line wins on restart", "warn") : badge("Changed here")}${btn("unkeep", "Reset", "link", k)}</span>`;
function settingsTab() {
  const p = D.params, options = flat(D.opts?.parsed);
  if (!p) return alert(explained({ code: 13 }), "info");
  return TUNE.map(([t, all]) => [t, all.filter(([k]) => p[k] != null)]).filter(([, all]) => all.length).map(([t, all]) => card(t, `<div class="settings-list">${all.map(([k, name, help, unit, times = 1]) => setting(name, `${help}<br><code>${k}</code>${keptNote(k)}`, typeof p[k] === "boolean" ? toggle(k, p[k], `<span class="hidden">${name}</span>`, "", `value="${k}" data-change="flip"`) : `<div class="row y-value"><b class="n">${asTime(Number(p[k]) / times, unit)}</b>${btn("tune", "Edit", "small", k)}</div>`)).join("")}</div>`)).join("")
    + `<p class="help">Changes apply at once and stay after a restart. A <code>--setParameter</code> option in the command that starts the server wins over them.</p>`
    + (options.length ? card("Startup options", table(["Option", "Value"], options.map(([k, v]) => `<tr><td class="mono">${esc(k)}</td><td class="mono">${esc(worth(v))}</td></tr>`)), { help: "From the command that started the server. Changing one needs a restart." }) : "");
}

V.server = {
  load: loadServer,
  crumbs: () => tab() === "general" ? [] : [SERVER_TABS[tab()]],
  html: () => head("Server", `<span class="mono">${esc(address())}</span>${D.mayNow ? ` · ${up()}` : ""}`, btn("reload", "Refresh"))
    + `<div class="tabs" role="tablist">${Object.entries(SERVER_TABS).map(([k, t]) => `<button type="button" role="tab" data-act="servertab" data-arg="${k}" aria-selected="${k === tab()}">${t}</button>`).join("")}</div>`
    + { general: generalTab, network: networkTab, security: securityTab, settings: settingsTab, drives: DRIVES.tab }[tab()](),
  tick: n => tab() === "drives" ? DRIVES.tick(n) : tab() === "general" && D.mayNow ? [pollNow()] : [],
  show: () => tab() === "drives" ? DRIVES.show() : tab() === "general" && put("res", resources()),
};
Object.assign(ACT, {
  /** A tab has an address of its own. What the page shows is there already, so nothing is loaded again. */
  servertab: k => { S.servertab = k; const to = k === "general" ? "#server" : hrefTo("server", k); if (where() !== "server") return void (location.hash = to); history.replaceState(null, "", to); draw(); $("[role=tab][aria-selected=true]")?.focus({ preventScroll: true }) },
  flip: async k => { const to = !D.params[k]; try { await own("setting", { set: { [k]: to } }) } finally { await again() } $(`[role=switch][name=${k}]`)?.focus(); say(`${tuned(k)[1]}: ${to ? "on" : "off"}.`) },
  tune: k => { const [, name, help, unit, times = 1] = tuned(k); ask(name, `<label>${unit ? `In ${unit === "ms" ? "milliseconds" : unit}` : "How many"}<input name="n" inputmode="numeric" value="${Number(D.params[k]) / times}" autocomplete="off"></label><p class="help">${help} Applies at once, and stays after a restart.</p>`, "Save", async f => { if (!/^\d{1,9}$/.test(f.get("n").trim())) throw Error("Give a whole number."); await own("setting", { set: { [k]: +f.get("n") * times } }); await again(); say("Saved.") }) },
  unkeep: async k => { try { await own("setting", { reset: k }) } finally { await again() } say(`${tuned(k)[1]}: back to what the server started with.`) },
  certs: async () => { await cmd("admin", { rotateCertificates: 1 }); await again(); say("The certificate was read again.") },
});
})();
