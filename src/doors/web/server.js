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
  const past = S.range === "live" ? may(pollPast()) : null;
  const [host, opts, tls, saved, now, params, users, , , hello] = await Promise.all([may(look("admin", { hostInfo: 1 })), may(look("admin", { getCmdLineOpts: 1 })), ME.tls ? may(look("admin", { serverStatus: 1, none: true, security: 1 })) : null, may(loadSaved().then(() => true)), may(pollNow(past).then(() => true)), may(look("admin", { getParameter: "*" })), may(look("admin", { usersInfo: { forAllDBs: true } })), loadStoredLine(), past, ME.set ? null : may(look("admin", { hello: 1 })), loadSizes()]);
  D.kept = await may(own("settings"));
  Object.assign(D, { router: hello?.msg === "isdbgrid", host, opts, tls: tls?.security, maySave: saved, mayNow: now, params, full: users?.users.filter(u => u.roles.some(r => r.role === "root")).length });
}
const tab = () => SERVER_TABS[S.servertab] ? S.servertab : "general";

// ---- General ----
const resource = (pic, name, value, of, share, help, line = "") => `<section class="y-res"><div class="y-res-top">${sign(pic)}<h2>${name}</h2>${share == null ? "" : `<span class="n">${percent(share)}</span>`}</div><p class="y-amount"><b>${value}</b> ${of}</p>${line || (share == null ? "" : meter(share))}<p class="help">${help}</p></section>`;
function resources() {
  const o = [], v = D.live.at(-1)?.v, d = D.disk;
  if (D.mayNow && v) o.push(resource("cpu", "Processor", percent(processor(v)), `of ${many(D.now.cores, "core")}`, null, "Of this database, in the last seconds", spark(processor)));
  if (D.mayNow && D.host) { const all = Number(D.host.system.memLimitMB) * 1048576, mine = Number(D.now.all[MEMORY]) * 1024; o.push(resource("memory", "Memory", size(mine), `of ${size(all)}`, null, "Of this database, without the file cache", spark(v => v[MEMORY]))) }
  if (d) { const total = Number(d.fsTotalSize), used = Number(d.fsUsedSize); o.push(resource("disk", "Disk", size(total - used), `free of ${size(total)}`, 100 * used / total, D.used == null ? "In use on the disk of the data folder" : `${size(D.used)} of it used by the database`)) }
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
  if (ME.auth) add("ok", "Everyone has to sign in", "Programs and people need a user or a key."); else add("warn", "Nobody has to sign in", "Whoever reaches the port may do everything. Create a user, then start the server with <code>--auth</code>.", D.opts ? btn("srvplan", "Plan it", "small", 0) : '<a class="btn small" href="#users">Users</a>');
  if (!ME.tls) add(doors().some(d => d.far) ? "warn" : "info", "Connections are not encrypted", doors().some(d => d.far) ? "Others on the network can read them. Start the server with <code>--tlsMode requireTLS</code> and <code>--tlsCertificateKeyFile</code>." : "Fine while only this machine connects.", D.opts ? btn("srvplan", "Plan it", "small", 1) : "");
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
/** What is known of a setting that was changed here: whether it is saved, and whether the command line wins over it. */
const keptNote = k => !D.kept?.saved.includes(k) ? "" : `<span class="y-kept">${D.kept.fixed.includes(k) ? badge("The command line wins on restart", "warn") : badge("Changed here")}${btn("unkeep", "Reset", "link", k)}</span>`;
const unitOf = u => u === "ms" ? "milliseconds" : u || "";
/** The settings in one form: what is changed is saved together, after a look at it. */
function settingsTab() {
  const p = D.params, options = optionList(D.opts?.argv);
  if (!p) return alert(explained({ code: 13 }), "info");
  const row = ([k, name, help, unit, times = 1]) => typeof p[k] === "boolean" ? `<div class="setting y-set-row">${toggle(k, p[k], name, `${help}<br><code>${k}</code>${keptNote(k)}`)}</div>`
    : setting(`<label for="set-${k}">${name}</label>`, `${help}<br><code>${k}</code>${keptNote(k)}`, `<span class="y-number"><input id="set-${k}" name="${k}" class="n" inputmode="numeric" pattern="\\d{1,9}" required value="${Number(p[k]) / times}" autocomplete="off" title="A whole number"><span class="help">${unitOf(unit)}</span></span>`);
  return `<form data-form="tuning" data-keep>${TUNE.map(([t, all]) => [t, all.filter(([k]) => p[k] != null)]).filter(([, all]) => all.length).map(([t, all]) => card(t, `<div class="settings-list">${all.map(row).join("")}</div>`)).join("")}
<p class="help">Changes apply at once and stay after a restart. A <code>--setParameter</code> option in the command that starts the server wins over them.</p>${keepBar("Review changes")}</form>`
    + (options.length ? card("Startup options", table(["Option", "Value"], options.map(([k, v]) => `<tr><td class="mono">${esc(k)}</td><td class="mono y-path">${v === true ? '<span class="help">On</span>' : `<span>${esc(v)}</span>`}</td></tr>`)), { help: "From the command that started the server. Changing one needs a restart.", right: btn("srvplan", "Plan a change", "small", 0) }) : "");
}
/** Shows what differs, and saves one setting after another. One that fails ends it: those before it are saved. */
FORMS.tuning = f => {
  const p = D.params, all = [];
  for (const [, group] of TUNE) for (const [k, name, , unit, times = 1] of group) {
    if (p[k] == null) continue;
    const was = typeof p[k] === "boolean" ? p[k] : Number(p[k]), to = typeof was === "boolean" ? f.has(k) : Number(f.get(k)) * times;
    if (was !== to) all.push({ k, name, to, was, unit, times });
  }
  const line = (x, v) => `${x.k}: ${typeof v === "boolean" ? v ? "on" : "off" : asTime(v / x.times, x.unit)}`;
  ask(`Save ${many(all.length, "change")}?`, `${textDiff(all.map(x => line(x, x.was)).join("\n"), all.map(x => line(x, x.to)).join("\n"), { title: "Settings" })}${all.some(x => x.k === "notablescan" && x.to) ? alert("<b>Programs whose queries have no index will get errors.</b>", "warn") : ""}<p class="help">They apply at once. "Reset" beside a setting brings back what the server started with.</p>`, "Save", async () => {
    let n = 0;
    try { for (const x of all) { await own("setting", { set: { [x.k]: x.to } }); n++ } }
    catch (e) { throw Error(`${all[n].name}: ${e.message}${n ? ` ${many(n, "change")} before it ${n === 1 ? "is" : "are"} saved.` : ""}`) }
    $("main form[data-keep]")?.reset(); await again(); say(`${many(n, "change")} saved.`);
  });
};

// ---- another start command ----
/** The options of a command line: [name, value], and true for those without one. */
function optionList(argv) {
  const out = [];
  for (let i = 1; i < (argv?.length || 0); i++) { const a = argv[i]; if (!a.startsWith("--")) { out.push([a, true]); continue } const at = a.indexOf("="); if (at > 0) out.push([a.slice(0, at), a.slice(at + 1)]); else if (argv[i + 1] != null && !argv[i + 1].startsWith("--")) out.push([a, argv[++i]]); else out.push([a, true]) }
  return out;
}
const word = v => /^[\w@%+=:,./-]+$/.test(v) ? v : sh(v);
const optionLine = ([k, v]) => v === true ? k : `${k} ${word(v)}`;
const DOORS = [["--s3", "S3", "Programs store files", 9000], ["--sftp", "SFTP", "Files as folders, for FileZilla and others", 2022], ["--http", "HTTP", "Commands with an API key", 8080], ["--mcp", "MCP", "Agents", 8081], ["--metrics", "Prometheus", "Numbers for monitoring", 9100]];
/** The options as the form wants them. Those that it doesn't ask about stay as they are, in their order. */
function planned(f) {
  const out = optionList(D.opts.argv).map(o => [...o]), get = k => out.find(o => o[0] === k)?.[1], v = k => (f.get(k) || "").trim();
  const put_ = (k, to) => { const i = out.findIndex(o => o[0] === k); if (to == null || to === "") { if (i >= 0) out.splice(i, 1) } else if (i >= 0) out[i][1] = to; else out.push([k, to]) };
  if (!f.has("reach")) return out;
  put_("--auth", f.has("auth") || null); if (f.has("auth")) { put_("--noAuth", null); if (f.has("keyFile")) put_("--keyFile", v("keyFile") || null) } else put_("--keyFile", null);
  const reach_ = f.get("reach"); if (reach_ === "here") put_("--bind_ip", null); else put_("--bind_ip", reach_ === "all" ? "0.0.0.0" : v("addresses"));
  const mode = f.get("tls"); if (mode === "off") for (const k of ["--tlsMode", "--tlsCertificateKeyFile"]) put_(k, null); else { put_("--tlsMode", mode); put_("--tlsCertificateKeyFile", v("cert")) }
  put_("--backupTo", v("backupTo") || null); put_("--backupKey", v("backupTo") && v("backupKey") || null);
  if (v("backupTo") && !get("--replSet") && !get("--configsvr")) put_("--replSet", v("set") || "rs0");
  for (const [k, , , port] of DOORS) { const on = f.has("door" + k); if (!on) put_(k, null); else if (!get(k) || get(k) === "off") put_(k, `${reach_ === "here" ? "127.0.0.1" : "0.0.0.0"}:${port}`) }
  return out;
}
function plan(step = 0) {
  const now = optionList(D.opts?.argv), get = k => { const v = now.find(o => o[0] === k)?.[1]; return v === true ? "" : v }, has = k => now.some(o => o[0] === k), bind = get("--bind_ip") || "127.0.0.1", place = bind.split(",").every(onlyHere) ? "here" : /0\.0\.0\.0|^::$/.test(bind) ? "all" : "some", tls = get("--tlsMode") && get("--tlsMode") !== "disabled" ? get("--tlsMode") : "off";
  const text = (name, label, value, hint, help) => `<label>${label}<input name="${name}" class="mono" autocomplete="off" autocapitalize="none" spellcheck="false" value="${esc(value || "")}" placeholder="${hint}">${help ? `<span class="help">${help}</span>` : ""}</label>`;
  const router = has("--configdb");
  guide("Plan a new start command", [
    { name: "Access", title: "Who may come in?", html: `${toggle("auth", has("--auth") || has("--keyFile"), "Everyone has to sign in", ME.auth ? "" : "Create a user first, on the page Users. Otherwise the first one is made in the dashboard.")}${has("--replSet") || router ? `<div data-plan="key">${text("keyFile", "Key file of the set", get("--keyFile"), "/etc/kalkidb/set.key", "How the members know each other. The same file on all of them: <code>openssl rand -base64 48</code> makes one.")}</div>` : ""}<div><h4>Which machines reach it</h4><div class="choices y-list">${choice("reach", "here", "This machine only", "Programs run beside the database", place === "here")}${choice("reach", "some", "Certain addresses of this machine", "Such as the one of a private network", place === "some")}${choice("reach", "all", "All networks", "A firewall decides who gets through", place === "all")}</div></div><div data-plan="some">${text("addresses", "Addresses", place === "some" ? bind : "127.0.0.1,", "127.0.0.1,10.0.0.5", "Of this machine, with commas between them.")}</div>`,
      check: f => { if (f.has("auth") && f.has("keyFile") && !f.get("keyFile").trim()) throw Error("Members of a set need a key file when everyone has to sign in."); if (f.get("reach") !== "here" && !f.has("auth")) throw Error("Other machines only get in when everyone has to sign in."); if (f.get("reach") === "some" && !/[^,\s]/.test(f.get("addresses").replace("127.0.0.1", ""))) throw Error("Give an address of this machine in that network.") } },
    { name: "Encryption", title: "Are connections encrypted?", html: `<div class="choices y-list">${choice("tls", "off", "No", "Fine while only this machine connects", tls === "off")}${choice("tls", "preferTLS", "Both", "For the time in which programs change over", tls === "preferTLS" || tls === "allowTLS")}${choice("tls", "requireTLS", "Always", "Plain connections are refused", tls === "requireTLS")}</div><div data-plan="tls">${text("cert", "Certificate and private key", get("--tlsCertificateKeyFile"), "/etc/kalkidb/server.pem", "One PEM file on the server with both in it.")}</div>`,
      check: f => { if (f.get("tls") !== "off" && !f.get("cert").trim()) throw Error("Give the file with the certificate.") } },
    !router && { name: "Backup", title: "Where does the backup go?", help: "Every change is sent there within seconds. Leave it empty for no backup.", html: `${text("backupTo", "Place", get("--backupTo"), "/mnt/other-disk or s3://my-bucket/shop", "A folder on another disk or machine, which has to be there, or a bucket.")}${text("backupKey", "Key file", get("--backupKey"), "/etc/kalkidb/backup.key", "Encrypts the backup with the secret in this file. Keep a copy of it elsewhere: without it nobody can read the backup.")}${has("--replSet") ? "" : text("set", "Name of the replica set", "rs0", "rs0", "The backup needs a set, if only of one member. Begin it afterwards on the page Replication.")}` },
    { name: "Services", title: "What else should it offer?", help: "Each needs that everyone has to sign in.", html: `<div class="settings-list">${DOORS.map(([k, name, help]) => `<div class="setting y-set-row">${toggle("door" + k, has(k) && get(k) !== "off", name, help)}</div>`).join("")}</div>`, check: f => { if (!f.has("auth") && DOORS.some(([k]) => f.has("door" + k))) throw Error("These need a sign-in. Turn it on in the first step.") } },
    { name: "Check", title: "The new command", html: f => {
      const next = planned(f), was = now.map(optionLine).join("\n"), to = next.map(optionLine).join("\n"), had = k => now.some(o => o[0] === k), gets = k => next.some(o => o[0] === k), program = D.opts.argv[0].split("/").at(-1);
      if (was === to) return '<p class="help">Nothing differs from the command that it runs with now. Go back to change something.</p>';
      return `${textDiff(was, to, { title: "Options" })}${codeBox("Terminal", [program, ...next.map(optionLine)].join(" \\\n  "))}${checks([{ kind: "info", title: "Stop the server, then start it with this command", help: "Where a service or a container starts it, change the options there. Programs connect again by themselves." }, gets("--tlsMode") && !had("--tlsMode") && { kind: "warn", title: "Programs need tls=true in their address", help: next.find(o => o[0] === "--tlsMode")[1] === "requireTLS" ? "Those without it are refused from then on." : "Those without it still get in, but aren't encrypted." }, gets("--auth") && !ME.auth && { kind: "warn", title: "Programs need a user and a password", help: "Make them before you restart, on the page Users." }, gets("--replSet") && !had("--replSet") && { kind: "info", title: "Begin the set after the restart", help: "On the page Replication. The data stays." }, gets("--keyFile") !== had("--keyFile") ? { kind: "warn", title: "Restart all members together", help: "Those with the key file and those without it don't talk to each other, so nothing can be written until all have restarted." } : ME.set && { kind: "info", title: "In a replica set, restart one member at a time", help: "The primary last. Writes then pause only for a moment." }])}`;
    } },
  ].filter(Boolean), "Done", () => {}, { help: "Nothing changes here. You get the command to restart the server with." });
  const fit = () => { const f = $("form", dlg).elements; $("[data-plan=some]", dlg).hidden = f.reach.value !== "some"; $("[data-plan=tls]", dlg).hidden = f.tls.value === "off"; if (f.keyFile) $("[data-plan=key]", dlg).hidden = !f.auth.checked };
  $("form", dlg).addEventListener("input", fit); fit();
  if (+step) { const n = Math.min(+step, 3); for (let i = 1; i <= n; i++) dlg.guideTo(i) }
}
ACT.srvplan = plan;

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
  servertab: k => leaveSide(() => { S.servertab = k; const to = k === "general" ? "#server" : hrefTo("server", k); if (where() !== "server") return void (location.hash = to); history.replaceState(null, "", to); draw(); $("[role=tab][aria-selected=true]")?.focus({ preventScroll: true }) }),
  unkeep: async k => { try { await own("setting", { reset: k }) } finally { await again() } say(`${tuned(k)[1]}: back to what the server started with.`) },
  certs: async () => { await cmd("admin", { rotateCertificates: 1 }); await again(); say("The certificate was read again.") },
});
})();
