"use strict";
// Who gets in, and what the server is: the sign-in, and the pages Users, API keys, Agents, Connections, Replication and Server. ui.js has
// the pieces that all pages are made of, and app.js what asks the server.

/** Only these are for other scripts; all else has its names for itself, so that no other script can take one of them. */
const { agentsUrl, askAgents, askKeys, blank, door, here, newPassword, numberRow, plain, pollWaiting, pretty, urlOf, words } = (() => {
Object.assign(SIGNS, {
  eye: '<path d="M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/>', unlock: '<rect x="4.5" y="10.5" width="15" height="10.5" rx="2.5"/><path d="M8 10.5V7a4 4 0 0 1 7.7-1.5"/>',
  disk: '<rect x="3" y="13" width="18" height="7" rx="2"/><path d="M5 13l2-8.2A1 1 0 0 1 8 4h8a1 1 0 0 1 1 .8L19 13M7 16.5v.01M11 16.5h6"/>',
  memory: '<rect x="3" y="7" width="18" height="10" rx="2"/><path d="M7 11v2M12 11v2M17 11v2M7 17v3M12 17v3M17 17v3"/>', cpu: '<rect x="6" y="6" width="12" height="12" rx="2"/><path d="M10 10h4v4h-4zM9 6V3M15 6V3M9 21v-3M15 21v-3M6 9H3M6 15H3M21 9h-3M21 15h-3"/>', globe: '<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c5 5.5 5 12.5 0 18M12 3c-5 5.5-5 12.5 0 18"/>',
  backup: '<path d="M7 18.500a4.5 4.5 0 0 1-.6-9A6 6 0 0 1 18 8.500a5 5 0 0 1-.5 10M12 21v-8.500M8.8 15.5L12 12.3l3.200 3.200"/>', 
});

// ---- pieces of these pages ----
/** Numbers side by side in one card: [name, value, a line of help]. */
const numberRow = all => `<div class="tiles strip a-strip" data-n="${all.filter(Boolean).length}">${all.filter(Boolean).map(a => tile(...a)).join("")}</div>`;
/** What a page shows while it has nothing. `steps`: what to do, as [title, text, command]. */
const blank = (pic, title, text, right = "", steps = []) => steps.length ? `<div class="empty"><span class="mark">${sign(pic)}</span><h2>${title}</h2><p class="help">${text}</p>${right ? `<div class="row">${right}</div>` : ""}<ol class="a-steps">${steps.map(([t, text, command]) => `<li><div><h3>${t}</h3><p class="help">${text}</p>${command ? copy(command) : ""}</div></li>`).join("")}</ol></div>` : empty(pic, title, text, right);
const titled = (pic, name, sub) => `<span class="a-who">${pic}<span><b>${name}</b>${sub ? `<span class="help">${sub}</span>` : ""}</span></span>`;
const pic = k => `<i class="a-pic" aria-hidden="true">${sign(k)}</i>`;
/** One of several, as a row of buttons that go with a form. */
const oneOf = (name, all, now) => `<div class="a-seg">${all.map(([v, t]) => `<label><input type="radio" name="${name}" value="${v}" ${v === now ? "checked" : ""}><span>${t}</span></label>`).join("")}</div>`;
const formPart = (title, help, body, cls = "") => `<fieldset class="a-block ${cls}"><legend>${title}</legend>${help ? `<p class="help">${help}</p>` : ""}${body}</fieldset>`;
/** A long form: it opens at the side, over the whole height. */
const askLong = (title, body, yes, done) => ask(title, `<div class="a-sheet">${body}</div>`, yes, done, "main", { shape: "sheet" });
const tabsFor = (act, all, now) => `<div class="tabs" role="tablist">${all.map(([k, t]) => `<button type="button" role="tab" data-act="${act}" data-arg="${k}" aria-selected="${k === now}">${t}</button>`).join("")}</div>`;
/** When a key ends, from today on. */
const ends = d => { if (!d) return '<span class="help">Never</span>'; const left = Math.ceil((d - Date.now()) / 86400000); return `<span title="${day(d)}">${left <= 0 ? state("warn", "Ended") : left <= 14 ? state("warn", `In ${many(left, "day")}`) : `In ${many(left, "day")}`}</span>` };
const endingSoon = all => all.filter(k => !k.stopped && k.expires && k.expires > Date.now() && k.expires - Date.now() < 14 * 86400000).length;
const working = k => !k.stopped && !(k.expires && k.expires <= Date.now());
const moment = d => `${day(d)}, ${d.toLocaleTimeString("en-GB")}`;
const EXPIRY = [[30, "30 days"], [90, "90 days"], [365, "1 year"], [0, "Never"]];
const inDays = n => n ? new Date(Date.now() + n * 86400000).toISOString().slice(0, 10) : "";
const expiryBlock = d => formPart("Expiry", "", `<div class="row"><div class="seg" role="group" aria-label="Expiry">${EXPIRY.map(([n, t]) => `<button type="button" data-act="expiry" data-arg="${n}" aria-pressed="${(d ? d.toISOString().slice(0, 10) : "") === inDays(n)}">${t}</button>`).join("")}</div><input type="date" name="expires" aria-label="Last day" value="${d ? d.toISOString().slice(0, 10) : ""}"></div><p class="help">Without a date, the key works until you pause or delete it.</p>`);
/** Where programs or agents come in, as a card that stands beside the numbers of its page. */
const doorBar = (url, open, what, part) => `<section class="a-door"><div class="head"><h2>Endpoint</h2>${open ? state("ok", "Listening") : state("warn", "Off")}</div>${copy(url)}<p class="help">${what} ${btn("connect", "How to connect", "link", part)}</p></section>`;
/** The top of a page with keys: numbers, and the address beside them. */
const topRow = (id, numbers, address) => `<div class="a-top"><div id="${id}">${numbers}</div>${address}</div>`;
/** The last cell of a row: what one does with it. */
const moreCell = (name, items) => `<td class="a-more-cell">${menuBtn(items, { name: `Actions for ${name}` })}</td>`;
/** What is allowed in a place, as a tag in two tones. */
const allowed = (place, what) => `<span class="a-right" title="${esc(`${place}: ${what}`)}"><b>${esc(place)}</b><span>${esc(what)}</span></span>`;
const rightsOf = (all, most = 3) => !all.length ? "" : `<span class="a-rights">${all.slice(0, most).map(([p, w]) => allowed(p, w)).join("")}${all.length > most ? `<span class="help" title="${esc(all.slice(most).map(x => x.join(": ")).join(", "))}">+${all.length - most}</span>` : ""}</span>`;
const onlyHere = at => /^(127\.|::1$|localhost$)/.test(at || "");

// ---- the sign-in ----
const here = () => /^(localhost|127\..*|\[::1\])$/.test(location.hostname);
/** A password, with a button that shows it. `fresh`: a new one, with how strong it is, and one made at random. */
const secretField = (fresh, name = "Password") => `<div class="a-secret"><label>${name}<input name="pwd" type="password" autocomplete="${fresh ? "new-password" : "current-password"}" ${fresh ? 'minlength="12" data-strength' : ""} spellcheck="false" required></label><button type="button" class="only" data-act="peek" aria-label="Show the password" aria-pressed="false">${sign("eye")}</button></div>
${fresh ? `<div class="a-strong"><span class="a-power" data-power="0"><i></i><i></i><i></i><i></i></span><span class="help">At least 12 characters.</span>${btn("makepwd", "Generate password", "link")}</div>` : '<p class="help a-caps" hidden>Caps Lock is on.</p>'}`;
const door = () => {
  const first = ME.first, safe = location.protocol === "https:", near = here();
  const how = safe ? ["lock", state("ok", "Encrypted")] : near ? ["server", "On this machine"] : ["unlock", state("warn", "Not encrypted")];
  return `<div class="a-in"><div class="a-gate" role="main"><aside class="a-brand"><img src="logo.svg" alt="KalkiDB"><dl><div><dt>Server</dt><dd class="mono">${esc(location.host)}</dd></div><div><dt>Connection</dt><dd>${how[1]}</dd></div><div><dt>Signed in for</dt><dd>12 hours</dd></div></dl></aside>
<div class="a-form"><form data-form="${first ? "first" : "signin"}">
<div class="a-who-step"><div><h1>${first ? "Create the first user" : "Sign in"}</h1><p class="help">${first ? "This server has no users yet. The first one has full access, here and in mongosh." : "Use your database username and password."}</p></div>
${!safe && !near ? alert("<b>Others on the network could read your password.</b> Start the server with <code>--tlsMode</code>, or come through an SSH tunnel.", "warn") : ""}
<label>Username<input name="user" autocomplete="username" autocapitalize="none" spellcheck="false" ${first ? 'value="admin"' : ""} required autofocus></label>${secretField(first)}
${first ? "" : '<details><summary>Another authentication database</summary><label>Authentication database<input name="db" placeholder="admin" autocomplete="off" autocapitalize="none" spellcheck="false"><span class="help">The database that your user was made in.</span></label></details>'}</div>
<div class="a-code-step" hidden><div><h1>Two-step sign-in</h1><p class="help" data-code-help></p></div>
<label><span data-code-name></span><input name="code" class="a-code" autocomplete="one-time-code" autocapitalize="none" spellcheck="false"></label><div class="row">${btn("codekind", "", "link")}</div></div>
<p class="err" role="alert" hidden></p><button class="main">${first ? "Create user and sign in" : "Sign in"}</button>
${ME.sso && !first ? `<div class="a-sso"><span class="a-or">or</span><a class="btn" href="/sso/start">${sign("link")}Sign in with ${esc(ME.sso)}</a></div>` : ""}<button type="button" class="ghost a-back" data-act="codeback" hidden>Back</button></form>
<p class="help a-note">${first ? "Only a browser on the server's own machine sees this page." : "Forgot your password? Someone with full access can set a new one."}</p></div></div></div>`;
};
/** The second step: the code of the app, or a spare one. Without `kind`, back to the name and password. */
function codeStep(kind) {
  const form = $(".a-form form"), field = $("[name=code]", form), spare = kind === "spare";
  $(".a-who-step", form).hidden = !!kind; $(".a-code-step", form).hidden = $(".a-back", form).hidden = !kind; $(".err", form).hidden = true;
  const sso = $(".a-sso", form); if (sso) sso.hidden = !!kind;
  $("button.main", form).textContent = kind ? "Continue" : "Sign in";
  field.value = ""; field.required = !!kind; field.inputMode = spare ? "text" : "numeric"; field.dataset.kind = kind || ""; 
  if (!kind) return $("[name=pwd]", form).focus();
  $("[data-code-help]", form).textContent = spare ? "Each spare code works once, when you don't have your phone." : `Enter the six digits that your authenticator app shows for ${$("[name=user]", form).value}.`;
  $("[data-code-name]", form).textContent = spare ? "Spare code" : "Code";
  const other = $("[data-act=codekind]", form); other.textContent = spare ? "Use the app instead" : "Use a spare code"; other.dataset.arg = spare ? "app" : "spare";
  field.focus();
}
/** Starts the page afresh, so that nothing is left of what another user saw. */
async function enter(path, f) {
  let r;
  try { r = await api(path, { user: f.get("user"), pwd: f.get("pwd"), ...f.get("db")?.trim() && { db: f.get("db").trim() }, ...f.get("code")?.trim() && { code: f.get("code").trim() } }) } catch (e) {
    const secs = e.code === 429 && +/(\d+) seconds/.exec(e.message)?.[1];
    if (secs) setTimeout(() => pause(secs)); // (after submit() has given the button back)
    throw e;
  }
  // the password is right, and this user has two-step sign-in
  if (r.code) {
    setTimeout(codeStep, 0, "app"); // (after submit() has given the button back)
    return;
  }
  signedIn.postMessage("in");
  location.reload();
}
/** After too many wrong passwords: the button counts down until the server listens again. */
function pause(secs) {
  const b = $(".a-form button.main"), until = Date.now() + secs * 1000, err = $(".a-form .err");
  if (!b) return;
  const step = () => { const left = Math.ceil((until - Date.now()) / 1000); if (!b.isConnected) return; b.disabled = left > 0; b.textContent = left > 0 ? `Wait ${left} s` : $(".a-form [name=code]").dataset.kind ? "Continue" : "Sign in"; if (left > 0) setTimeout(step, 500); else err.hidden = true };
  err.textContent = "Too many wrong tries."; step();
}
/** From 0 to 4: how many guesses a password would take, roughly. */
function strength(p) {
  const kinds = [/[a-z]/, /[A-Z]/, /\d/, /[^A-Za-z\d]/].reduce((n, r, i) => n + (r.test(p) ? [26, 26, 10, 30][i] : 0), 0), bits = new Set(p).size < 5 || /^(.{1,4})\1+$/.test(p) ? 10 : p.length * Math.log2(kinds || 1);
  return !p ? 0 : p.length < 12 || bits < 45 ? 1 : bits < 65 ? 2 : bits < 90 ? 3 : 4;
}
const POWER = ["At least 12 characters.", "Weak", "Fair", "Good", "Strong"];
const randomPassword = () => { const all = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789"; let o = ""; while (o.length < 24) for (const x of crypto.getRandomValues(new Uint8Array(32))) if (x < 4 * all.length && o.length < 24) o += all[x % all.length]; return o };
function showStrength(e) { const box = $(".a-strong", e.closest("form")), n = strength(e.value); $(".a-power", box).dataset.power = n; $(".help", box).textContent = e.value && e.value.length < 12 ? `${12 - e.value.length} more to go.` : POWER[n] }

// ---- users ----
/** Roles on the database of the files, in words. */
const FILE_RIGHTS = { read: "See stored files", readWrite: "See and change stored files" };
const GRANTS = { read: "Read", readWrite: "Read and write", dbAdmin: "Manage only (no reading)", dbOwner: "Owner" }, ANY = { read: "readAnyDatabase", readWrite: "readWriteAnyDatabase", dbAdmin: "dbAdminAnyDatabase" };
/** `u`: { user, db }. Someone who changes their own stays signed in. */
const newPassword = u => ask(isMe(u) ? "Change your password" : `New password for ${esc(u.user)}`, `${secretField(true, "New password")}<p class="help">Programs that sign in as ${isMe(u) ? "you" : "this user"} need the new password for their next connection.</p>`, "Change password", async f => {
  await cmd(u.db, { updateUser: u.user, pwd: f.get("pwd") });
  if (isMe(u)) await api("signin", { user: u.user, db: u.db, pwd: f.get("pwd") }); // the change has ended this sign-in
  say("Password changed.");
});
const isMe = u => u.user === ME.user && u.db === ME.db;
/** The roles of a user, sorted into what the form knows. */
function rolesIn(roles) {
  const o = { full: false, monitor: false, files: "", grants: [], other: [] };
  for (const r of roles) {
    const any = r.db === "admin" && Object.keys(ANY).find(k => ANY[k] === r.role);
    if (r.role === "root" && r.db === "admin") o.full = true;
    else if (r.role === "clusterMonitor" && r.db === "admin") o.monitor = true;
    else if (r.db === "kalkidb_files" && FILE_RIGHTS[r.role]) o.files = o.files === "readWrite" ? o.files : r.role;
    else if (any) o.grants.push({ db: "*", role: any });
    else if (GRANTS[r.role]) o.grants.push({ db: r.db, role: r.role });
    else o.other.push(r);
  }
  return o;
}
const fullTag = `<span class="a-level">${sign("shield")}Full access</span>`;
const RIGHT_WORDS = { read: "read", readWrite: "read and write", dbAdmin: "manage", dbOwner: "owner" };
/** What a user may do, a line for each database. */
function grantsOf(s) {
  const all = new Map();
  for (const g of s.grants) all.set(g.db, [...all.get(g.db) || [], RIGHT_WORDS[g.role]]);
  return [...[...all].map(([db, what]) => [db === "*" ? "All databases" : db, what.join(", ")]), ...s.monitor ? [["Server", "monitoring"]] : [], ...s.other.map(r => [r.db === "admin" ? "Role" : `Role of ${r.db}`, r.role])];
}
/** What a user may do with the files in buckets: "", "read" or "readWrite". */
const filesOf = s => s.full || s.files === "readWrite" || s.grants.some(g => g.db === "*" && g.role === "readWrite") ? "readWrite" : s.files || (s.grants.some(g => g.db === "*" && g.role === "read") ? "read" : "");
const FILES_TOLD = { "": '<span class="help">None</span>', read: "View", readWrite: "View and edit" };
const USER_KINDS = [["", "All", () => true], ["full", "Full access", u => u.has.full], ["some", "Limited", u => !u.has.full]];
async function loadUsers() {
  const [r, , two] = await Promise.all([look("admin", { usersInfo: { forAllDBs: true } }), !D.dbs.length || D.stale ? may(loadNames()) : null, loadRoles(), ME.auth ? may(own("twostep", { do: "who" })) : null, grLoad()]);
  D.twoStep = new Set(two?.users);
  D.users = r.users.filter(u => !(u.db === "$external" && /^(agent|app|s3)\./.test(u.user))).map(u => ({ ...u, has: rolesIn(u.roles) }));
}
const hasTwo = u => D.twoStep.has(`${u.db}.${u.user}`);
/** How someone proves who they are. */
const signsIn = u => hasTwo(u) ? state("ok", "Two-step") : u.db === "$external" ? esc(ME.sso ? `Through ${ME.sso}` : "Outside this server") : "Password";
const bucketsOf = u => filesOf(u.has) !== "readWrite" && grOf(u) ? "Chosen buckets" : FILES_TOLD[filesOf(u.has)];
/** What one does with a user, for the menu of the row and for the panel. `i`: its place in D.users. */
const userDoes = (u, i) => [{ text: "Edit access", act: "rights", arg: i, sign: "edit" }, u.db !== "$external" && { text: "Change password", act: "password", arg: i, sign: "api-keys" }, ME.auth && { text: "Bucket access", act: "gruser", arg: JSON.stringify([u.db, u.user]), sign: "buckets" },
  isMe(u) ? ME.auth && { text: "Your account", href: "#account", sign: "account" } : hasTwo(u) && { text: "Turn off two-step", act: "twostepreset", arg: i, sign: "shield" }, ...isMe(u) ? [] : ["-", { text: "Delete user", act: "deluser", arg: i, sign: "trash", danger: true }]];
function userRows() {
  const q = (S.userq || "").toLowerCase(), kind = USER_KINDS.find(k => k[0] === (S.userkind || ""))[2];
  const rows = D.users.map((u, i) => [u, i]).filter(([u]) => (!q || `${u.user} ${u.db} ${u.roles.map(r => `${r.role} ${r.db}`).join(" ")}`.toLowerCase().includes(q)) && kind(u));
  return table(["User", "Database access", "Buckets", "Signs in with", ""], rows.map(([u, i]) => `<tr data-act="user" data-arg="${i}" tabindex="0"><td>${titled(face(u.user), esc(u.user) + (isMe(u) ? badge("You") : ""), u.db === "admin" ? "" : u.db === "$external" ? "Without a password here" : `User of ${esc(u.db)}`)}</td><td>${u.has.full ? fullTag : rightsOf(grantsOf(u.has)) || '<span class="help">None</span>'}</td><td class="nowrap">${bucketsOf(u)}</td><td class="nowrap">${signsIn(u)}</td>${moreCell(esc(u.user), userDoes(u, i))}</tr>`), "No user matches.");
}
function usersPage() {
  const all = D.users || [], full = all.filter(u => u.has.full).length, two = all.filter(hasTwo).length;
  return head("Users", "The same users sign in here, in mongosh and in your programs.", btn("adduser", sign("plus") + "Add user", "main"))
    + roleTabs("users")
    + (ME.auth ? "" : alert("<b>This server doesn't ask for a sign-in,</b> so users make no difference yet. Create one who may do everything, then start the server with <code>--auth</code>.", "warn"))
    + (!all.length ? blank("users", "No users yet", "Begin with one who may do everything, for yourself. Then give each program a user of its own, with no more than it needs.", btn("adduser", "Add the first user"))
      : numberRow([["Users", num(all.length), "people and programs"], ["Full access", num(full), full > 2 ? "more than most servers need" : "may change everything"], ME.auth && ["Two-step on", num(two), `of ${many(all.length, "user")}`]])
      + `<section><div class="toolbar">${searchBox("userq", "Find a user, role or database", S.userq || "")}<div class="seg end" role="group" aria-label="Which users">${USER_KINDS.map(([k, t, fits]) => `<button type="button" data-act="userkind" data-arg="${k}" aria-pressed="${(S.userkind || "") === k}">${t} <span class="n">${num(all.filter(fits).length)}</span></button>`).join("")}</div></div><div id="users">${userRows()}</div></section>`);
}
const EVERY = "All databases";
const grantRow = (g = {}) => `<div class="a-grant"><label>Database<input name="grantdb" list="dbs" value="${esc(g.db === "*" ? EVERY : g.db || "")}" placeholder="Name" autocomplete="off" spellcheck="false"></label><label>Permission<select name="grantrole">${Object.entries(GRANTS).map(([k, t]) => `<option value="${k}" ${k === (g.role || "read") ? "selected" : ""}>${t}</option>`).join("")}</select></label><button type="button" class="only" data-act="dropgrant" aria-label="Remove this database">${sign("close")}</button></div>`;
const rightsForm = s => { const { html, other } = customRoles(s); return `${formPart("Access", "", `<div class="choices">${choice("preset", "some", "Specific databases", "For programs, and most people", !s.full)}${choice("preset", "full", "Full access", "Everything, including users and settings", s.full)}</div>`)}
<div class="a-some">${formPart("Databases", "You can name a database that doesn't exist yet. Permissions on the same database add up.", `<div class="a-grants">${(s.grants.length ? s.grants : [{}]).map(grantRow).join("")}</div><div>${btn("addgrant", "Add database", "small")}</div><datalist id="dbs"><option>${EVERY}</option>${D.dbs.filter(d => !HIDDEN.has(d)).map(d => `<option>${esc(d)}</option>`).join("")}</datalist>`)}
${formPart("Bucket access", "To the files in all buckets, on this dashboard. For some buckets or folders only, choose None and use Bucket access beside the user afterwards. Programs need an S3 key.", oneOf("files", [["", "None"], ["read", "View"], ["readWrite", "View and edit"]], s.files))}
${html}
${formPart("Server", "", tick("monitor", s.monitor, "Can view monitoring", "Metrics, connections, slow queries and the log. These can include values from other users' queries."))}
${other.length ? formPart("Other roles", "Granted with mongosh or by another program. Untick one to remove it.", other.map(r => `<label class="check"><input type="checkbox" name="other" value="${s.other.indexOf(r)}" checked><span><span class="mono">${esc(r.role)}</span> on ${esc(r.db)}</span></label>`).join("")) : ""}</div>` };
function rightsFrom(f, s) {
  if (f.get("preset") === "full") return [{ role: "root", db: "admin" }];
  const role = f.getAll("grantrole"), o = [], add = (role, db) => { if (!o.some(r => r.role === role && r.db === db)) o.push({ role, db }) };
  f.getAll("grantdb").map(d => d.trim() === EVERY ? "*" : d.trim()).forEach((db, i) => {
    if (!db) return;
    if (db === "*" && !ANY[role[i]]) throw Error("The owner of all databases needs Full access. Choose that instead.");
    if (db !== "*" && /[\s./\\$"*]/.test(db)) throw Error(`"${db}" can't be the name of a database.`);
    if (db === "*") add(ANY[role[i]], "admin"); else add(role[i], db);
  });
  if (f.get("files")) add(f.get("files"), "kalkidb_files");
  if (f.get("monitor")) add("clusterMonitor", "admin");
  for (const i of f.getAll("other")) add(s.other[i].role, s.other[i].db);
  for (const r of pickedRoles(f)) add(r.role, r.db);
  return o;
}
/** What the server really lets a user do, in each database. */
const DOES = [["Read", ["find"]], ["Write", ["insert", "update", "remove"]], ["Manage", ["createIndex", "dropCollection"]], ["Users", ["createUser", "grantRole"]]];
function reach(privileges, db) {
  return DOES.map(([, needs]) => {
    const fits = p => p.resource.anyResource || (p.resource.db === "" || p.resource.db === db), whole = p => p.resource.anyResource || p.resource.collection === "";
    const of = all => needs.every(a => all.some(p => p.actions.includes(a))), mine = privileges.filter(p => fits(p) && (p.resource.db != null || p.resource.anyResource));
    return of(mine.filter(whole)) ? "all" : needs.some(a => mine.some(p => p.actions.includes(a) && p.resource.collection && !/^system\./.test(p.resource.collection))) ? "some" : "";
  });
}
const REACHED = () => ({ all: `<span class="ok">${icon("ok")}<span class="hidden">Yes</span></span>`, some: '<span class="help">Some</span>', "": '<span class="help" aria-label="No">–</span>' });
async function openUser(i, tr) {
  const u = D.users[i], r = await may(look(u.db, { usersInfo: { user: u.user, db: u.db }, showPrivileges: true })), rights = r?.users[0]?.inheritedPrivileges, dbs = [...new Set([...D.dbs, ...u.has.grants.map(g => g.db)])].filter(d => d !== "*" && !HIDDEN.has(d)).slice(0, 30);
  const old = ME.user;
  openSide(esc(u.user), `<div class="a-id">${face(u.user)}<div>${u.has.full ? fullTag : "<b>Limited access</b>"}<p class="help">${isMe(u) ? "This is you." : u.db === "admin" ? "User of the whole server" : u.db === "$external" ? "Without a password on this server" : `User of ${esc(u.db)}`}</p></div></div>
${manageRow(btn("rights", "Edit access", "", i), u.db === "$external" ? "" : btn("password", "Change password", "", i), ME.auth ? btn("gruser", "Bucket access", "", JSON.stringify([u.db, u.user])) : "", hasTwo(u) ? btn(isMe(u) ? "twostep" : "twostepreset", isMe(u) ? "Two-step sign-in" : "Turn off two-step", "", isMe(u) ? "" : i) : "", isMe(u) ? "" : btn("deluser", "Delete", "danger", i))}
${rights && dbs.length ? `<section><h3>Effective access</h3><p class="help">What all roles come to, as the server sees it.</p>${table(["Database", ...DOES.map(d => d[0])], dbs.map(d => `<tr><td><span class="named">${sign("databases")}<b>${esc(d)}</b></span></td>${reach(rights, d).map(k => `<td>${REACHED()[k]}</td>`).join("")}</tr>`), "", "wideonly a-matrix")}</section>` : ""}
<section><h3>Roles</h3><div class="row">${u.roles.map(r => `<span class="tag mono" title="${esc(r.role)} on ${esc(r.db)}">${esc(r.role)}<span class="help"> on ${esc(r.db)}</span></span>`).join("") || '<span class="help">None, so this user can sign in and do nothing.</span>'}</div></section>
<section><h3>Sign-in</h3>${facts([["With", signsIn(u)], ["Database", `<span class="mono">${esc(u.db)}</span>`], ["Buckets", bucketsOf(u)], u.db !== "$external" && u.mechanisms?.length && ["Password kept as", esc(u.mechanisms.join(", "))]])}</section>
${ME.auth && u.db !== "$external" ? `<section><h3>Connection string</h3>${copy(uri("<password>").replace(`//${encodeURIComponent(old)}:`, `//${encodeURIComponent(u.user)}:`).replace(/authSource=[^&]*/, `authSource=${encodeURIComponent(u.db)}`))}<p class="help">Replace &lt;password&gt; with the password of this user.</p></section>` : ""}`, tr.closest("tr"));
}

// ---- API keys ----
const askKeys = (what, more = {}) => own("keys", { do: what, ...more });
async function loadKeys() { if (ME.auth) D.keys = (await askKeys("list")).keys }
const KEY_MAY = { read: "Read", write: "Read and write", manage: "Read, write, and manage collections" };
const KEY_LIMITS = [["seconds", "Seconds for a command", 30], ["minute", "Commands in a minute", 6000], ["once", "Commands at a time", 32]];
const keyPlace = a => a.coll == null ? `All of ${a.db}` : `${a.db}.${a.coll}`;
const keyState = k => k.stopped ? '<span class="tag">Paused</span>' : k.expires && k.expires <= Date.now() ? state("warn", "Expired") : ME.httpPort ? state("ok", "Active") : '<span class="help">Can\'t connect</span>';
const keyUrl = () => urlOf(ME.httpAt, ME.httpPort || ME.port + 3000, "/v1/command");
const KEY_KINDS = [["", "All", () => true], ["on", "Active", working], ["off", "Paused or expired", k => !working(k)]];
const keyDoes = k => [{ text: "Edit", act: "editkey", arg: k.id, sign: "edit" }, { text: k.stopped ? "Resume" : "Pause", act: "stopkey", arg: `${k.id} ${k.stopped ? "" : "stop"}`, sign: k.stopped ? "play" : "pause" }, { text: "Replace key", act: "renewkey", arg: k.id, sign: "refresh" }, "-", { text: "Delete key", act: "delkey", arg: k.id, sign: "trash", danger: true }];
function keyTable() {
  const q = (S.keyq || "").toLowerCase(), fits = KEY_KINDS.find(k => k[0] === (S.keykind || ""))[2];
  const all = (D.keys || []).filter(k => fits(k) && (!q || `${k.label} ${k.id} ${k.owner} ${k.access.map(keyPlace).join(" ")}`.toLowerCase().includes(q)));
  return table(["Key", "Access", ">Commands", "Last used", "Expires", "State", ""], all.map(k => `<tr data-act="apikey" data-arg="${esc(k.id)}" tabindex="0"><td>${titled(pic("api-keys"), esc(k.label), `<span class="mono">kalki_api_${esc(k.id.slice(0, 6))}…</span>`)}</td><td>${rightsOf(k.access.map(a => [keyPlace(a), KEY_SHORT[a.level]]), 2)}</td><td class="n">${num(k.calls)}</td><td class="nowrap">${k.last ? since(k.last) : '<span class="help">Not since restart</span>'}</td><td class="nowrap">${ends(k.expires)}</td><td>${keyState(k)}</td>${moreCell(esc(k.label), keyDoes(k))}</tr>`), "No key matches.");
}
const KEY_SHORT = { read: "read", write: "read and write", manage: "manage" };
const keyNumbers = () => { const all = D.keys || [], on = all.filter(working).length, soon = endingSoon(all); return numberRow([["Active keys", num(on), all.length - on ? `${num(all.length - on)} paused or expired` : "none paused or expired"], ["Commands", num(all.reduce((n, k) => n + Number(k.calls), 0)), "since the server started"], ["Expiring soon", num(soon), "within 14 days"]]) };
function apiKeys() {
  const top = "Limited access for programs such as Cloudflare Workers, over HTTP.";
  if (!ME.auth) return head("API keys", top) + blank("api-keys", "Keys need a server with a sign-in", "This one lets everyone in who reaches it, so a key would protect nothing.", "", [["Add two options to those that the server is started with", "The first asks everyone to sign in, the second lets programs in over HTTP.", `--auth --http ${ME.port + 3000}`], ["Create the first user here", "Then make a key for each program.", ""]]);
  const any = (D.keys || []).length, address = doorBar(keyUrl(), ME.httpPort, ME.httpPort ? onlyHere(ME.httpAt) ? "For programs on this machine." : "For programs here and on other machines." : "Programs will send their commands here.", "http");
  return head("API keys", top, btn("newkey", sign("plus") + "New key", "main"))
    + (ME.httpPort ? "" : alert(`<b>No program can connect yet.</b> Restart the server with one more option: <code>--http ${ME.port + 3000}</code>. Programs on this machine then connect to the port that it names.`, "warn"))
    + (any ? topRow("keynums", keyNumbers(), address) + `<section><div class="toolbar">${searchBox("keyq", "Find a key or collection", S.keyq || "")}<div class="seg end" role="group" aria-label="Which keys">${KEY_KINDS.map(([k, t, fits]) => `<button type="button" data-act="keykind" data-arg="${k}" aria-pressed="${(S.keykind || "") === k}">${t} <span class="n">${num(D.keys.filter(fits).length)}</span></button>`).join("")}</div></div><div id="keys">${keyTable()}</div></section>`
      : `<div id="keys">${blank("api-keys", "No keys yet", "Give each program a key of its own. Then you can see what it does, and stop one without the others.", btn("newkey", "Create a key"))}</div>${address}`);
}
const placeOptions = (now, system) => { const known = D.dbs.filter(d => !HIDDEN.has(d)).map(d => [d, [`${d}.`, ...(D.colls[d] || []).filter(c => !system(c.name)).map(c => `${d}.${c.name}`)]]), one = p => `<option value="${esc(p)}" ${p === now ? "selected" : ""}>${p.endsWith(".") ? `All of ${esc(p.slice(0, -1))}` : esc(p)}</option>`; return `<option value="">Choose</option>${now && !known.some(([, all]) => all.includes(now)) ? one(now) : ""}${known.map(([d, all]) => `<optgroup label="${esc(d)}">${all.map(one).join("")}</optgroup>`).join("")}` };
const nowOf = a => a.db ? `${a.db}.${a.coll ?? ""}` : "";
const removeRow = `<button type="button" class="only" data-act="dropplace" aria-label="Remove this place">${sign("close")}</button>`;
const keyRow = (a = {}) => `<div class="place a-place"><label>Database or collection<select name="place">${placeOptions(nowOf(a), c => c.startsWith("system."))}</select></label><label>Permission<select name="level">${Object.entries(KEY_MAY).map(([k, t]) => `<option value="${k}" ${a.level === k ? "selected" : ""}>${t}</option>`).join("")}</select></label>${removeRow}</div>`;
const limitFields = (all, limits) => `<div class="a-limits">${all.map(([n, t, d]) => `<label>${t}<input name="${n}" inputmode="numeric" value="${limits ? num(limits[n]).replaceAll(",", "") : d}" autocomplete="off" required></label>`).join("")}</div>`;
const nameBlock = (label, example) => `<label>Name<input name="label" value="${esc(label || "")}" maxlength="80" placeholder="${example}" autocomplete="off" required><span class="help">Only shown in this dashboard.</span></label>`;
const keyForm = k => `${nameBlock(k.label, "Checkout worker")}
${formPart("Access", "", `<div class="places">${(k.access || [{}]).map(keyRow).join("")}<div>${btn("addkeyplace", "Add another", "small")}</div></div><details><summary>A database that doesn't exist yet</summary><label>Its name<input name="newdb" autocomplete="off" spellcheck="false" placeholder="shop"><span class="help">The key gets the permission of the first line above.</span></label></details>`)}
${expiryBlock(k.expires)}
<details class="a-more"><summary>Limits and addresses</summary>${limitFields(KEY_LIMITS, k.limits)}<label>Only from these addresses<input name="from" value="${esc((k.from || []).join(", "))}" placeholder="10.1.2.0/24, 192.168.1.7" autocomplete="off"><span class="help">Leave it empty for any address. Behind a tunnel or another web server, this needs <code>--httpProxy</code>.</span></label></details>`;
function limitsFrom(f, all, digits) { const o = {}; for (const [k, t] of all) { if (!RegExp(`^\\d{1,${digits}}$`).test(f.get(k).trim())) throw Error(`${t}: give a whole number.`); o[k] = +f.get(k) } return o }
function endFrom(f, o) { if (f.get("expires")) { o.expires = new Date(f.get("expires") + "T23:59:59Z"); if (o.expires <= Date.now()) throw Error("The key has to end on a later day.") } return o }
function keyFrom(f) {
  const levels = f.getAll("level"), access = f.getAll("place").map((p, i) => { const [db, coll] = refs(p); return { db, ...coll && { coll }, level: levels[i] } }).filter(a => a.db);
  if (f.get("newdb").trim()) access.push({ db: f.get("newdb").trim(), level: levels[0] || "read" });
  if (!access.length) throw Error("Choose a database or a collection.");
  return endFrom(f, { label: f.get("label"), access, limits: limitsFrom(f, KEY_LIMITS, 7), from: words(f.get("from")) });
}
/** The only time that a key can be seen. `ways`: how to use it, as [name, help, text], one at a time. */
function showSecret(title, key, ways) {
  askLong(title, `<div class="a-key"><h3>${sign("api-keys")}Copy the key now</h3><p class="help">You won't be able to see this key again. If you lose it, replace it with a new one.</p>${copy(key)}</div>
<div class="a-ways"><h3>How to use it</h3>${tabsFor("way", ways.map(([t], i) => [i, t]), 0)}${ways.map(([, help, text], i) => `<div class="a-way" ${i ? "hidden" : ""}>${codeBox(help, text)}</div>`).join("")}</div>`, "Done", () => {});
  $(".end [data-act=cancel]", dlg).remove();
}
function showApiKey(title, key, access) {
  const { db, coll = "test" } = access[0], url = keyUrl(), body = { find: coll, limit: 1, $db: db };
  showSecret(title, key, [["Terminal", "Try it on the server's machine", `export KALKIDB_KEY=${key}\n\ncurl ${url} \\\n  -H "Authorization: Bearer $KALKIDB_KEY" \\\n  -H "Content-Type: application/json" \\\n  -d '${JSON.stringify(body).replaceAll("'", "'\\''")}'`],
    ["JavaScript", "Keep the key in the environment, never in the code", `const r = await fetch(${JSON.stringify(url)}, {\n  method: "POST",\n  headers: {\n    Authorization: \`Bearer \${process.env.KALKIDB_KEY}\`,\n    "Content-Type": "application/json",\n  },\n  body: JSON.stringify(${JSON.stringify(body)}),\n});\nconsole.log(await r.json());`],
    ["Cloudflare Worker", "Keep the key as a secret. This asks for it", "npx wrangler secret put KALKIDB_KEY"]]);
}
const manageRow = (...all) => `<div class="row a-manage">${all.join("")}</div>`;
const limitsText = all => all.filter(Boolean).join("<br>");
/** The one with this id. Lists change while a panel is open, so a place in one of them says nothing later. */
const withId = (all, id, what) => all?.find(x => x.id === id) || (() => { throw Error(`This ${what} isn't there any more. Someone may have deleted it.`) })();
const keyOf = id => withId(D.keys, id, "key"), agentOf = id => withId(D.agents, id, "agent");
function openKey(i, tr) {
  const k = keyOf(i);
  openSide(esc(k.label), `<div class="a-id">${pic("api-keys")}<div>${keyState(k)}<p class="help mono">kalki_api_${esc(k.id)}_…</p></div></div>
${manageRow(btn("editkey", "Edit", "", i), btn("stopkey", k.stopped ? "Resume" : "Pause", "", `${i} ${k.stopped ? "" : "stop"}`), btn("renewkey", "Replace key", "", i), btn("delkey", "Delete", "danger", i))}
${numberRow([["Commands", num(k.calls), "since restart"], ["Last used", k.last ? since(k.last) : "Not yet", k.last ? "" : "since restart"]])}
<section><h3>Access</h3>${k.access.map(a => `<div class="a-line">${sign(a.coll == null ? "databases" : "collections")}<b>${esc(keyPlace(a))}</b><span class="help">${KEY_MAY[a.level]}</span></div>`).join("")}</section>
<section><h3>Details</h3>${facts([["Expires", k.expires ? day(k.expires) : "Never"], ["Limits", limitsText([`${many(k.limits.seconds, "second")} for a command`, `${many(k.limits.minute, "command")} a minute`, `${num(k.limits.once)} at a time`])], ["Addresses", k.from.length ? esc(k.from.join(", ")) : "Any"], ["Created", `${day(k.created)} by ${esc(k.owner)}`]])}</section>`, tr);
}

// ---- what agents change ----
const WRITE = { insert: "Add documents", update: "Change documents", delete: "Delete documents", "create collection": "Create collection", "create index": "Create index", "drop collection": "Drop collection", "drop index": "Drop index",
  made: "Agent created", changed: "Settings changed", "new key": "New key", stopped: "Agent stopped", started: "Agent started", deleted: "Agent deleted" };
const WSTATE = { waiting: ["info", "Waiting"], running: ["info", "Running"], done: ["ok", "Done"], failed: ["bad", "Failed"], refused: ["warn", "Refused"], expired: ["warn", "Nobody decided"], interrupted: ["bad", "Interrupted"] };
const wstate = w => state(...(WSTATE[w.state] || ["bad", esc(w.state)]));
/** Characters that nobody can see, or that turn the text around, are shown as their numbers: what is approved has to be what it looks like. */
const plain = s => s.replace(/[\u00ad\u034f\u061c\u115f\u1160\u17b4\u17b5\u180b-\u180f\u200b-\u200f\u2028-\u202e\u2060-\u206f\u3164\ufe00-\ufe0f\ufeff\uffa0\ufff0-\ufffb]|[\u{e0000}-\u{e0fff}]/gu, c => `\\u{${c.codePointAt(0).toString(16)}}`);
/** JSON with line breaks. It works on the text, so that no number or repeated field gets lost. */
function pretty(json) {
  let o = "", deep = 0;
  const line = () => "\n" + "  ".repeat(deep);
  for (const [t] of json.matchAll(/"(?:[^"\\]|\\.)*"|[{}[\],:]|[^\s"{}[\],:]+/g)) o += t === "{" || t === "[" ? (deep++, t + line()) : t === "}" || t === "]" ? (deep--, line() + t) : t === "," ? t + line() : t === ":" ? ": " : t;
  return plain(o.replace(/([{[])\s+([}\]])/g, "$1$2"));
}
/** The fields of an object in JSON, each with its text. Null: it is something else, or one is there twice. */
function parts(json) {
  if (json?.[0] !== "{") return null;
  const all = new Map();
  let deep = 0, key = null, text = "";
  for (const [t] of json.matchAll(/"(?:[^"\\]|\\.)*"|[{}[\],:]|[^\s"{}[\],:]+/g)) {
    if (deep === 1 && t === ":" && key === null) { key = text; text = ""; continue }
    if (deep === 1 && (t === "," || t === "}")) { if (key !== null) { if (all.has(key)) return null; all.set(key, text) } key = null; text = ""; if (t === "}") deep--; continue }
    if (t === "}" || t === "]") deep--;
    if (deep++ || t !== "{") text += t;
    if (t !== "{" && t !== "[") deep--;
  }
  return all;
}
/** What differs between two objects: the path, and its text before and after. */
function differ(a, b, at = "") {
  const x = parts(a), y = parts(b);
  if (!x || !y || at && Object.keys(JSON.parse(a)).concat(Object.keys(JSON.parse(b))).some(k => k[0] === "$")) return [[at, a, b]];
  return [...new Set([...x.keys(), ...y.keys()])].filter(k => x.get(k) !== y.get(k)).flatMap(k => { const p = (at && at + ".") + JSON.parse(k); return x.has(k) && y.has(k) ? differ(x.get(k), y.get(k), p) : [[p, x.get(k), y.get(k)]] });
}
const diffLine = (k, sign, t) => `<div class="${k}"><b>${sign}</b><code>${esc(pretty(t))}</code></div>`;
/** One changed document: all of it if it came or went, or else the fields that differ. */
const change = c => {
  const [a, b] = [c.before, c.after], id = parts(b || a)?.get('"_id"') || "";
  const rows = a && b ? differ(a, b).map(([p, x, y]) => `<div class="path">${esc(plain(p))}</div>${x == null ? "" : diffLine("was", "−", x)}${y == null ? "" : diffLine("is", "+", y)}`).join("") : a ? diffLine("was", "−", a) : b ? diffLine("is", "+", b) : "";
  return `<div class="diff"><div class="row"><b>_id</b> <code>${esc(plain(id))}</code></div>${rows}</div>`;
};

// ---- agents ----
const askAgents = (what, more = {}) => own("agents", { do: what, ...more });
async function loadAgents() {
  if (!ME.auth) return;
  const [r, log] = await Promise.all([askAgents("list"), askAgents("log"), pollWrites()]), last = new Map(log.last.map(l => [l._id, l]));
  D.agents = r.agents.map(a => ({ ...a, last: last.get(a.id)?.last, calls: last.get(a.id)?.calls || 0 }));
  D.done = log.log;
}
/** What agents did meanwhile, counted for each. */
async function pollDone() {
  const { log } = await askAgents("log", { recent: true }), seen = +(D.done[0]?.ts || 0);
  for (const e of log) { const a = +e.ts > seen && D.agents.find(a => a.id === e.agent); if (a) { a.calls++; if (!(a.last > e.ts)) a.last = e.ts } }
  D.done = log;
}
/** What agents have changed, and what waits for a person. */
async function pollWrites() {
  const [all, waits] = await Promise.all([askAgents("writes", { most: S.trail }), askAgents("writes", { state: "waiting", most: 1000 })]);
  D.writes = all.writes; D.days = Number(all.days); D.waits4me = waits.writes;
}
/** The same for the other pages, which only show how many wait. Who may not see agents doesn't hear of it. */
const pollWaiting = async () => { const r = ME.auth ? await may(askAgents("writes", { state: "waiting", most: 1000 })) : null; D.waits4me = r?.writes || [] };
/** Where agents or programs connect to. A server that listens everywhere is reached by the name that this page has. */
const urlOf = (at = "::1", port, path) => { const host = /^(127\.|::1$)/.test(at) ? "localhost" : /^(0\.0\.0\.0|::)$/.test(at) ? location.hostname : at.includes(":") ? `[${at}]` : at; return `http${ME.tls ? "s" : ""}://${host}:${port}${path}` };
const agentsUrl = () => urlOf(ME.agentsAt, ME.agentsPort || ME.port + 2000, "/mcp");
const agentState = a => a.stopped ? '<span class="tag">Paused</span>' : a.expires && a.expires <= Date.now() ? state("warn", "Expired") : ME.agentsPort ? state("ok", "Active") : '<span class="help">Can\'t connect</span>';
const ACTS = [["insert", "Add documents"], ["update", "Change documents"], ["delete", "Delete documents"], ["create", "Create collections and indexes"], ["drop", "Drop collections and indexes"]];
const MODES = { off: "No", ask: "After approval", allow: "Yes" };
const modes = a => ACTS.map(([k]) => a.may?.[k] || "off"), writesOf = a => a.access.flatMap(modes);
const ABLE = { insert: "add", update: "change", delete: "delete", create: "create", drop: "drop" };
/** What an agent may do in one place. */
function shortMay(x) { const m = modes(x), of = k => ACTS.filter((_, i) => m[i] === k).map(([a]) => ABLE[a]).join(", "), yes = of("allow"), ask = of("ask"); return [yes ? `Read, ${yes}` : ask ? "Read" : "Read only", ask && `asks to ${ask}`, x.hide.length && `${x.hide.join(", ")} hidden`].filter(Boolean).join(" · ") }
/** What an agent may do in one place, as words on tints: what it may, what it asks for, and what it never sees. */
function mayTags(x) {
  const m = modes(x), of = k => ACTS.filter((_, i) => m[i] === k).map(([a]) => ABLE[a]).join(", "), yes = of("allow"), ask = of("ask");
  return `<span class="a-mays">${badge(yes ? `Read, ${yes}` : "Read")}${ask ? badge(`Asks to ${ask}`, "info") : ""}${x.hide.length ? badge(`${many(x.hide.length, "field")} hidden`) : ""}</span>`;
}
const agentDoes = a => [{ text: "Edit", act: "editagent", arg: a.id, sign: "edit" }, { text: a.stopped ? "Resume" : "Pause", act: "stopagent", arg: `${a.id} ${a.stopped ? "" : "stop"}`, sign: a.stopped ? "play" : "pause" }, { text: "Replace key", act: "rekey", arg: a.id, sign: "refresh" }, "-", { text: "Delete agent", act: "delagent", arg: a.id, sign: "trash", danger: true }];
const agentUse = (k, place, tags) => `<li>${sign(k)}<b class="cut">${place}</b>${tags}</li>`;
const agentCards = () => (D.agents || []).length ? `<div class="a-cards">${D.agents.map(a => { const waits = (D.waits4me || []).filter(w => w.agent === a.id).length; return `<article class="a-card" data-agent="${esc(a.id)}"><div class="a-card-who">${titled(face(a.label), btn("agent", esc(a.label), "link", a.id), a.last ? `Last call ${since(a.last)}` : "Has never called")}</div>
<ul class="a-uses">${a.access.slice(0, 3).map(x => agentUse(x.coll == null ? "databases" : "collections", esc(keyPlace(x)), mayTags(x))).join("")}${a.perf ? agentUse("metrics", "Server performance", badge(a.values ? "With values of queries" : "Without values of queries")) : ""}${a.log ? agentUse("logs", "Server log", badge("Read")) : ""}${a.access.length > 3 ? `<li class="help">and ${num(a.access.length - 3)} more</li>` : ""}</ul>
<div class="a-card-now">${agentState(a)}${waits ? state("info", `${num(waits)} waiting`) : ""}<span class="help">${many(a.calls, "call")}</span><span class="help">${a.expires ? ends(a.expires).replace("In ", "Ends in ") : "Never ends"}</span></div>${menuBtn(agentDoes(a), { name: `Actions for ${esc(a.label)}` })}</article>` }).join("")}</div>` : blank("agents", "No agents yet", "Give each agent a key of its own. It can only read until you allow more, and you can have it ask you before every change.", btn("newagent", "Create an agent"));
const agentNumbers = () => { const all = D.agents || [], on = all.filter(working).length; return numberRow([["Active agents", num(on), all.length - on ? `${num(all.length - on)} paused or expired` : "none paused or expired"], ["Waiting for you", num((D.waits4me || []).length), (D.waits4me || []).length ? "changes to approve or refuse" : "nothing to decide"], ["Calls", num(all.reduce((n, a) => n + Number(a.calls), 0)), "by all agents"]]) };
const OUTCOME = { ok: () => state("ok", "Done"), asked: () => state("info", "Asked"), refused: e => `<span title="${esc(e.why || "")}">${state("warn", "Refused")}</span>`, failed: e => `<span title="${esc(e.why || "")}">${state("bad", "Failed")}</span>` };
const doneRow = e => { const place = esc(e.coll ? `${e.db}.${e.coll}` : ""), out = (OUTCOME[e.outcome] || OUTCOME.failed)(e), took = e.ms == null ? "" : `${num(e.ms)} ms`, docs = e.docs == null ? "" : num(e.docs); return [e, place, out, took, docs] };
const doneTable = all => `<div class="log">${table(["When", "Agent", "Tool", "Collection", ">Took", ">Documents", "Outcome"], (all || []).map(doneRow).map(([e, place, out, took, docs]) => `<tr><td class="nowrap">${since(e.ts)}</td><td>${esc(e.label)}</td><td class="mono">${esc(e.tool || "Sign-in")}</td><td class="cut" title="${esc(e.query || "")}">${place}</td><td class="n">${took}</td><td class="n">${docs}</td><td>${out}</td></tr>`), "No agent has done anything yet.")}</div>`;
/** The same for one agent, in the narrow panel, with what it asked and why it was refused. */
const doneList = all => all.length ? all.slice(0, 50).map(doneRow).map(([e, place, out, took, docs]) => `<div class="did"><div class="row"><b>${esc(e.tool || "Sign-in")}</b><span>${place}</span>${out}</div><p class="help">${[since(e.ts), took, docs && many(e.docs, "document"), esc(e.client || "")].filter(Boolean).join(" · ")}</p>${e.query ? `<code>${esc(e.query)}</code>` : ""}${e.why ? `<p>${esc(e.why)}</p>` : ""}</div>`).join("") : '<p class="help">Nothing yet.</p>';
const placeOf = w => w.db ? `${w.db}.${w.coll}` : "";
const waitList = () => (D.waits4me || []).length ? `<section class="a-inbox"><div class="head"><h2>Waiting for you</h2><span class="help">Nothing happens until you decide</span></div>${D.waits4me.slice(0, 50).map(w => `<div class="a-ask" data-write="${esc(w._id)}">${face(plain(w.label))}<div><p><b>${esc(plain(w.label))}</b> wants to ${(WRITE[w.act] || esc(w.act)).toLowerCase()}${w.db ? ` in <b>${esc(plain(placeOf(w)))}</b>` : ""}</p><p class="help">${[/collection|index/.test(w.act) && !Number(w.count) ? "" : many(w.count, "document"), since(w.at), w.why && esc(plain(w.why))].filter(Boolean).join(" · ")}</p></div>${btn("write", "Review", "small", w._id)}</div>`).join("")}${D.waits4me.length > 50 ? `<p class="help">And ${num(D.waits4me.length - 50)} more.</p>` : ""}</section>` : "";
const writeTable = () => `${table(["When", "Agent", "What", "Collection", ">Documents", "Decided by", "State"], (D.writes || []).filter(w => w.state !== "waiting").map(w => `<tr data-act="write" data-arg="${esc(w._id)}" tabindex="0"><td class="nowrap">${since(w.at)}</td><td>${esc(plain(w.label))}</td><td>${WRITE[w.act] || esc(w.act)}</td><td class="cut" title="${esc(placeOf(w))}">${esc(plain(placeOf(w)))}</td><td class="n">${w.done == null || w.kind == null ? "" : num(w.done)}</td><td>${w.by ? esc(w.by) : w.approval === false ? '<span class="help">Allowed</span>' : ""}</td><td>${wstate(w)}</td></tr>`), "No agent has changed anything yet.")}${(D.writes || []).length >= S.trail && S.trail < 1000 ? `<div>${btn("oldwrites", "Show older")}</div>` : ""}`;
/** The documents of a change, some at a time. */
const changesOf = (id, r, from) => r.changes.map(change).join("") + (r.more ? `<div>${btn("morechanges", "Show more", "small", `${id} ${from + r.changes.length}`)}</div>` : "");
function agents() {
  const top = "Limited access for AI agents such as Claude Code and Cursor, over MCP.";
  if (!ME.auth) return head("Agents", top) + blank("agents", "Agents need a server with a sign-in", "Without one, an agent can't be told apart from anyone else.", "", [["Add two options to those that the server is started with", "The first asks everyone to sign in, the second lets agents in.", `--auth --mcp ${ME.port + 2000}`], ["Create the first user here", "Then make a key for each agent.", ""]]);
  const tab = S.agenttab || "changes", any = (D.agents || []).length;
  const address = doorBar(agentsUrl(), ME.agentsPort, ME.agentsPort ? onlyHere(ME.agentsAt) ? "For agents on this machine, over MCP." : "For agents here and on other machines, over MCP." : "Agents will connect here, over MCP.", "agents");
  return head("Agents", top, (D.agents?.some(a => !a.stopped) ? btn("stopagents", sign("pause") + "Pause all agents") : "") + btn("newagent", sign("plus") + "New agent", "main"))
    + (ME.agentsPort ? "" : alert(`<b>No agent can connect yet.</b> Restart the server with one more option: <code>--mcp ${ME.port + 2000}</code>. Agents on this machine then connect to the port that it names.`, "warn"))
    + (any ? topRow("agentnums", agentNumbers(), address) : "") + `<div id="waits">${waitList()}</div><div id="agents">${agentCards()}</div>` + (any ? "" : address)
    + (any || (D.writes || []).length || (D.done || []).length ? `<section class="a-did"><div class="head"><h2>Activity</h2>${seg("What agents did", "agenttab", { changes: "Changes", calls: "Calls" }, tab)}</div>${tab === "changes" ? `<div id="writes">${writeTable()}</div><div class="foot"><span>Every change stays here${D.days ? ` for ${many(D.days, "day")}` : ""}, with each document before and after it. Nobody can edit this list, administrators included.</span></div>` : `<div id="done">${doneTable(D.done)}</div><div class="foot"><span>The last 200 calls, with those that were refused.</span></div>`}</section>` : "");
}
/** One collection or database in the form of an agent, and the fields it doesn't get. */
const placeRow = (a = {}) => {
  const mode = modes(a), kind = mode.every(m => m === "off") ? "off" : mode.every(m => m === "ask") ? "ask" : "own";
  return `<div class="place a-place agent"><label>Collection<select name="place">${placeOptions(nowOf(a), c => c === "system.profile")}</select></label><label>Changes<select name="write" data-write><option value="off" ${kind === "off" ? "selected" : ""}>Read only</option><option value="ask" ${kind === "ask" ? "selected" : ""}>Ask me before every change</option><option value="own" ${kind === "own" ? "selected" : ""}>Choose for each kind</option></select></label>${removeRow}
<div class="acts" ${kind === "own" ? "" : "hidden"}>${ACTS.map(([k, t], i) => `<label><span>${t}</span><select name="may-${k}">${Object.entries(MODES).filter(([m]) => k !== "drop" || m !== "allow").map(([m, w]) => `<option value="${m}" ${mode[i] === m ? "selected" : ""}>${w}</option>`).join("")}</select></label>`).join("")}</div>
<label class="a-hide">Hidden fields<input name="hide" value="${esc((a.hide || []).join(", "))}" placeholder="email, card.number" spellcheck="false" autocomplete="off"></label></div>`;
};
const LIMITS = [["seconds", "Seconds for a call", 10], ["docs", "Documents in an answer", 100], ["kb", "Kilobytes in an answer", 256], ["minute", "Calls in a minute", 60], ["once", "Calls at a time", 2], ["writes", "Documents changed by a call", 100]];
const tick = (name, on, text, help) => `<label class="check"><input type="checkbox" name="${name}" ${on ? "checked" : ""}><span>${text}<span class="help">${help}</span></span></label>`;
const agentForm = a => `${nameBlock(a.label, "Claude Code, shop team")}
${formPart("Collections", "An agent never sees a hidden field, and can't search by it. Where it has one, it can only read.", `<div class="places">${(a.access || [{}]).map(placeRow).join("")}<div>${btn("addplace", "Add another", "small")}</div></div>`)}
${formPart("Server access", "", `${tick("perf", a.perf, "How the server performs", "Slow queries, running operations, missing indexes, load. These can include the names of all collections and fields.")}${tick("values", a.values, "Values in slow queries", "Without this, an agent sees &lt;string&gt; in place of what people searched for. With it, also values of hidden fields.")}${tick("log", a.log, "The server's log", "Its lines can hold user names, addresses and parts of documents.")}`)}
${expiryBlock(a.expires)}
<details class="a-more"><summary>Limits and addresses</summary>${limitFields(LIMITS, a.limits)}${tick("scans", a.scans, "May read large collections from end to end", "Otherwise a search in more than 100,000 documents needs an index.")}<label>Only from these addresses<input name="from" value="${esc((a.from || []).join(", "))}" placeholder="10.1.2.0/24, 192.168.1.7" autocomplete="off"><span class="help">Leave it empty for any address.</span></label></details>`;
const words = s => s.split(",").map(x => x.trim()).filter(Boolean);
function agentFrom(f) {
  const hide = f.getAll("hide"), write = f.getAll("write"), each = ACTS.map(([k]) => f.getAll(`may-${k}`));
  const access = f.getAll("place").map((p, i) => { const [db, coll] = refs(p); return { db, ...coll && { coll }, hide: words(hide[i]), may: Object.fromEntries(ACTS.map(([k], n) => [k, write[i] === "own" ? each[n][i] : write[i]])) } }).filter(a => a.db);
  const o = { label: f.get("label"), access, limits: limitsFrom(f, LIMITS, 5), from: words(f.get("from")) };
  for (const k of ["perf", "values", "log", "scans"]) o[k] = !!f.get(k);
  if (o.values && !o.perf) throw Error("Values in slow queries need \"How the server performs\" too.");
  if (!access.length && !o.perf && !o.log) throw Error("Choose a collection, or something else that this agent may see.");
  return endFrom(f, o);
}
function showKey(title, key) {
  const url = agentsUrl(), auth = `Authorization: Bearer ${key}`;
  showSecret(title, key, [["Claude Code", "Run in a terminal", `claude mcp add --transport http kalkidb ${url} --header "${auth}"`],
    ["Codex", "~/.codex/config.toml", `[mcp_servers.kalkidb]\nurl = "${url}"\nhttp_headers = { "Authorization" = "Bearer ${key}" }`],
    ["Cursor and others", ".cursor/mcp.json, or where the program keeps its MCP servers", JSON.stringify({ mcpServers: { kalkidb: { url, headers: { Authorization: `Bearer ${key}` } } } }, null, 2)]]);
}
async function openAgent(i, b) {
  const a = agentOf(i), [{ log }, { writes }] = await Promise.all([askAgents("log", { id: a.id, recent: true }), askAgents("writes", { agent: a.id, most: 50 })]);
  openSide(esc(a.label), `<div class="a-id">${face(a.label)}<div>${agentState(a)}<p class="help">${a.last ? `Last call ${since(a.last)}` : "Has never called"}, ${many(a.calls, "call")} in all.</p></div></div>
${manageRow(btn("editagent", "Edit", "", i), btn("stopagent", a.stopped ? "Resume" : "Pause", "", `${i} ${a.stopped ? "" : "stop"}`), btn("rekey", "Replace key", "", i), btn("delagent", "Delete", "danger", i))}
<section><h3>Access</h3>${a.access.map(x => `<div class="a-line">${sign(x.coll == null ? "databases" : "collections")}<b>${esc(keyPlace(x))}</b><span class="help">${esc(shortMay(x))}</span></div>`).join("")}${a.perf ? `<div class="a-line">${sign("metrics")}<b>How the server performs</b><span class="help">${a.values ? "With values" : "Without values"}</span></div>` : ""}${a.log ? `<div class="a-line">${sign("server")}<b>The server's log</b><span class="help"></span></div>` : ""}</section>
<section><h3>What it changed</h3>${writes.filter(w => w.kind != null).map(w => `<div class="did"><div class="row">${btn("write", WRITE[w.act] || esc(w.act), "link", w._id)}<span>${esc(plain(placeOf(w)))}</span>${wstate(w)}</div><p class="help">${since(w.at)}${w.done == null ? "" : ` · ${many(w.done, "document")}`}</p></div>`).join("") || '<p class="help">Nothing yet.</p>'}</section>
<section><h3>Calls</h3>${doneList(log)}</section>
<section><h3>Details</h3>${facts([["Expires", a.expires ? day(a.expires) : "Never"], ["For a call", `${many(a.limits.seconds, "second")}, ${many(a.limits.docs, "document")} and ${num(a.limits.kb)} KB`], ["Pace", `${many(a.limits.minute, "call")} a minute, ${num(a.limits.once)} at a time`], writesOf(a).some(m => m !== "off") && ["Changes at once", many(a.limits.writes, "document")], a.scans && ["Large collections", "May be read from end to end"], ["Addresses", a.from.length ? esc(a.from.join(", ")) : "Any"], ["Created", `${day(a.created)} by ${esc(a.owner)}`]])}</section>`, b.closest(".a-card"));
}

// ---- connections ----
const driverOf = c => [c.driver, c.version].map(s => String(s || "").replace(/\|+[^|]{0,1}$|\|$/, "").replaceAll("|", " ")).join(" ").trim();
const connTable = () => { const most = Math.max(1, ...D.conns.map(c => c.n)); return table(["Program", "Address", "Connections"], D.conns.map(({ _id: c, n }) => `<tr><td>${titled(face(c.app || "?"), esc(c.app || "Unnamed"), esc(driverOf(c)))}</td><td class="mono">${esc(c.from || "")}</td><td class="wide"><div class="share"><span>${num(n)}</span><span>${bar(100 * n / most)}</span></div></td></tr>`), "No program is connected.") };
const connNumbers = () => { const [n, most] = [Number(D.now.all[CONNS]), Number(D.now.most)]; return numberRow([["Open now", num(n), `${percent(100 * n / most)} of what is allowed`], ["Allowed", num(most), "at the same time"], ["Opened", num(D.now.made), "since the server started"], ["Refused", num(D.now.refused), Number(D.now.refused) ? "there were too many at once" : "none turned away"]]) };
const CONNECTIONS_PAGE = {
  load: async () => { D.shy = null; try { const past = S.range === "live" ? pollPast() : null; await Promise.all([past, pollNow(past), pollConns(), pollOps()]) } catch (e) { if (e.code !== 13) throw e; D.shy = e } },
  html: () => head("Connections", "The programs that use this server, and what they have it do right now.", btn("connect", "Connect a program", "main"))
    + (D.shy ? alert(explained(D.shy), "info") : `<div id="connnums">${connNumbers()}</div>${plot("open")}<section><div class="head"><h2>Programs</h2><span class="help">A program names itself with appName in its address.</span></div><div id="conns">${connTable()}</div></section><section><div class="head"><h2>Running now</h2><span class="help">Operations that have taken over a second</span></div><div id="ops">${opsTable()}</div></section>`),
  tick: n => D.shy ? [] : [pollNow(), ...n % 2 ? [] : [pollOps()], ...n % 5 ? [] : [pollConns()]],
  show: () => { put("connnums", connNumbers()); put("conns", connTable()); put("ops", opsTable()); $$(".chart").forEach(chart) },
};

// ---- replication ----
async function loadReplication() {
  D.set = null; D.oplog = null; D.conf = null; D.router = false;
  if (!ME.set) { D.router = (await may(look("admin", { hello: 1 })))?.msg === "isdbgrid"; return }
  D.fresh = false;
  D.set = await look("admin", { replSetGetStatus: 1 }).catch(e => { if (!(D.fresh = e.code === 94)) throw e; return null });
  if (D.fresh) return;
  D.conf = (await may(look("admin", { replSetGetConfig: 1 })))?.config;
  const end = d => may(list("local", { find: "oplog.rs", sort: { $natural: d }, limit: 1, projection: { ts: 1 }, singleBatch: true }));
  const [first, last, stats] = await Promise.all([end(1), end(-1), may(look("local", { collStats: "oplog.rs" }))]), secs = x => new DataView(x[0].ts.bytes.buffer).getUint32(4, true);
  if (first?.length && last?.length) D.oplog = { secs: secs(last) - secs(first), stats };
}
const reached = m => m.health === 1 || m.self, stateName = s => s === "PRIMARY" ? "Primary" : s === "SECONDARY" ? "Secondary" : s[0] + s.slice(1).toLowerCase();
const behind = (m, first) => m === first || !first || !m.optimeDate || !reached(m) ? null : Math.max(0, (first.optimeDate - m.optimeDate) / 1000);
function memberCard(m, first) {
  const late = behind(m, first);
  return `<article class="a-member ${m === first ? "first" : ""} ${reached(m) ? "" : "ill"}"><div class="head"><span class="a-role">${reached(m) ? esc(stateName(m.stateStr)) : "Away"}</span>${reached(m) ? state("ok", "Healthy") : state("bad", "Can't be reached")}${REPL.menu(m)}</div><div class="row"><b class="cut" title="${esc(m.name)}">${esc(m.name)}</b>${m.self ? '<span class="tag">You are here</span>' : ""}</div>
${facts([late != null && ["Lag", late > 10 ? state("warn", span(late)) : `${num(late)} s`], !m.self && ["Last heard", m.lastHeartbeatRecv > 0 ? since(m.lastHeartbeatRecv) : "Never"], m.uptime && reached(m) && ["Running for", span(Number(m.uptime))]])}</article>`;
}
function replication() {
  if (!ME.set && D.router) return head("Replication", "The same data on several servers, so that one can fail.") + empty("replication", "This server is a router", 'It keeps no data. Each shard is a replica set of its own, managed in its own dashboard. The shards are on the page <a href="#sharding">Sharding</a>.');
  if (!ME.set) return head("Replication", "The same data on several servers, so that one can fail.") + blank("replication", "This server stands alone", "In a replica set, another member takes over when one fails. Transactions and change streams need a set too, if only of one member.", "", [["Start the server with a name for the set", "Add this to the options that it is started with now.", "--replSet rs0"], ["Begin the set", "Run this once in mongosh. The data stays.", "rs.initiate()"], ["Add the others", "Each is started with the same name, and gets the data from this one.", 'rs.add("other-machine:27017")']]);
  const r = D.set;
  if (!r) return head("Replication", `Replica set ${esc(ME.set)}`, btn("reload", "Refresh")) + (D.fresh ? blank("replication", "The set has not begun", `This server knows the name ${esc(ME.set)}, but not yet its members.`, REPL.begin(), [["Begin the set", "Run this once in mongosh, on one member.", "rs.initiate()"]]) : "");
  const first = r.members.find(m => m.stateStr === "PRIMARY"), rest = r.members.filter(m => m !== first), ill = r.members.filter(m => !reached(m)).length, votes = r.members.length, spare = first ? Math.max(0, Math.ceil(votes / 2) - 1 - ill) : 0, lags = rest.map(m => behind(m, first)).filter(x => x != null);
  return head("Replication", `Replica set ${esc(r.set)}`, btn("reload", "Refresh") + REPL.tools())
    + (!first ? alert("<b>There is no primary, so nothing can be written.</b> More than half of the members have to reach each other to choose one.") : ill ? alert(`<b>${ill} of ${votes} members can't be reached.</b> The others go on without ${ill === 1 ? "it" : "them"}.`, "warn") : "")
    + numberRow([["Members", num(votes), ill ? `${num(ill)} away` : votes === 1 ? "healthy" : "all healthy"], ["Can lose", many(spare, "member"), spare ? "and still accept writes" : !first ? "writes are stopped now" : votes < 3 ? "it takes three to survive one" : "losing one more stops writes"], rest.length && ["Highest lag", lags.length ? `${num(Math.max(...lags))} s` : "–", "of the members that answer"], D.oplog && ["Oplog window", D.oplog.secs < 60 ? "Just begun" : span(D.oplog.secs), D.oplog.secs < 60 ? "grows as changes come in" : "how long a member can be away"]])
    + `<div class="a-members"><h2>Members</h2>${REPL.note()}<div class="a-tree">${first ? memberCard(first, first) : ""}${rest.length ? `<div class="a-rest ${first ? "" : "loose"}">${rest.map(m => memberCard(m, first)).join("")}</div>` : ""}</div>${votes === 1 ? `<p class="help">With one member, nothing takes over when it fails. Add two more.</p>` : ""}</div>`
    + (D.oplog || first?.electionDate ? `<section><h2>Oplog and elections</h2><p class="help">The other members copy changes from the oplog. One that is away for longer than its window has to copy everything again.</p>${facts([D.oplog?.stats && ["Oplog size", `${size(D.oplog.stats.size)}${D.oplog.stats.maxSize ? ` of ${size(D.oplog.stats.maxSize)}` : ""}`], first?.electionDate && ["Last election", `${since(first.electionDate)}, won by ${esc(first.name)}`]])}</section>` : "");
}

// ---- the server ----
const SERVER_TABS = [["general", "General"], ["security", "Security"], ["settings", "Settings"], ["drives", "Drives"], ["backup", "Backup"]];
/** What can be set while the server runs: name, title, help, unit. */
const TUNE = [
  ["Documents that expire", [["ttlMonitorEnabled", "Delete expired documents", "Off keeps them, for example while you look into a wrong clock."], ["ttlMonitorSleepSecs", "Check for expired documents every", "A shorter time deletes them closer to the moment.", "seconds"]]],
  ["Queries", [["notablescan", "Refuse queries without an index", "A program gets an error instead of a slow answer. Meant for tests."], ["cursorTimeoutMillis", "Close unused cursors after", "Results that a program began to read and left.", "seconds", 1000]]],
  ["Transactions", [["transactionLifetimeLimitSeconds", "Longest transaction", "One that takes longer is undone.", "seconds"], ["maxTransactionLockRequestTimeoutMillis", "Wait for a locked document", "How long one transaction waits for another before it is undone.", "ms"], ["maxConcurrentMultiDocumentTransactions", "Maximum open transactions", "More are refused."], ["minSnapshotHistoryWindowInSeconds", "Keep older states for", "So long can a program read the data as it was.", "seconds"]]],
  ["Passwords", [["scramSHA256IterationCount", "Hash rounds for new passwords", "More make guessing harder, and each sign-in slower. Holds for passwords that are set from now on."]]],
];
async function loadServer() {
  // dbStats tells of the disk, and needs the name of a database that this user may read
  const known = !D.dbs.length || D.stale ? may(loadNames()) : null, onDisk = Promise.resolve(known).then(() => D.dbs.length ? may(look(D.dbs[0], { dbStats: 1 })) : null), past = S.range === "live" ? may(pollPast()) : null;
  const [all, host, opts, disk, tls, saved, now, params, users] = await Promise.all([may(look("admin", { listDatabases: 1 })), may(look("admin", { hostInfo: 1 })), may(look("admin", { getCmdLineOpts: 1 })), onDisk, ME.tls ? may(look("admin", { serverStatus: 1, none: true, security: 1 })) : null, may(loadSaved().then(() => true)), may(pollNow(past).then(() => true)), may(look("admin", { getParameter: "*" })), may(look("admin", { usersInfo: { forAllDBs: true } })), loadStoredLine(), past, may(loadBackups())]);
  D.kept = await may(own("settings"));
  Object.assign(D, { host, opts, disk, tls: tls?.security, used: all?.totalSize, maySave: saved, mayNow: now, params, full: users?.users.filter(u => u.roles.some(r => r.role === "root")).length });
}
const memoryOf = () => Number(D.now.all[MEMORY]) * 1024;
const resource = (picture, name, value, share, help) => `<section class="a-res"><div class="row">${sign(picture)}<h2>${name}</h2></div><div class="amount"><b>${value}</b></div>${share == null ? "" : meter(share)}<p class="help">${help}</p></section>`;
function resources() {
  const o = [], v = D.live.at(-1)?.v;
  if (D.disk) o.push(resource("disk", "Disk", `${size(D.disk.fsTotalSize - D.disk.fsUsedSize)} free`, 100 * Number(D.disk.fsUsedSize) / Number(D.disk.fsTotalSize), `of ${size(D.disk.fsTotalSize)}${D.used != null ? `. ${size(D.used)} used by the database` : ""}`));
  if (D.mayNow && D.host) { const all = Number(D.host.system.memLimitMB) * 1048576; o.push(resource("memory", "Memory", size(memoryOf()), 100 * memoryOf() / all, `of ${size(all)}, without the file cache`)) }
  if (D.mayNow && v) o.push(resource("cpu", "Processor", percent(processor(v)), processor(v), `of ${many(D.now.cores, "core")}`));
  return o.length ? `<div class="a-three">${o.join("")}</div>` : "";
}
const certificate = () => D.tls?.SSLServerCertificateExpirationDate;
const generalTab = () => `<div id="res">${resources()}</div><section><h2>This server</h2>${facts([["Address", `<span class="mono">${esc(address())}</span>`], ["Version", `${esc(ME.version)}, speaks the MongoDB 9.0 protocol`], D.mayNow && ["Running for", span(Number(D.now.up) / 1000)], ["Kind", ME.set ? `Member of the replica set ${esc(ME.set)}. <a href="#replication">Members</a>` : 'Single server. <a href="#replication">About replica sets</a>'], D.opts && ["Data folder", `<span class="mono">${esc(D.opts.parsed.storage?.dbPath || "")}</span>`], D.host && ["Machine", `${many(D.host.system.numCores, "core")}, ${size(Number(D.host.system.memLimitMB) * 1048576)} of memory, ${esc(D.host.os.name)} ${esc(D.host.os.version)}`], O.d?.buckets.length && ["Files", storedFact()], D.maySave && ["Backup", savedFact()], ["Log", '<a href="#logs">Open the logs</a>']])}${D.host ? "" : '<p class="help">Your user may see no more than this.</p>'}</section>`;
/** The address that the dashboard was given: without one, it is this machine. */
const dashboardAt = () => { const all = D.opts?.argv || [], i = all.findIndex(a => /^--dashboard(=|$)/.test(a)), v = i < 0 ? "" : all[i].split("=")[1] ?? all[i + 1] ?? ""; return v.includes(":") ? v.replace(/:\d+$/, "").replace(/^\[|\]$/g, "") : here() ? "127.0.0.1" : "0.0.0.0" };
/** The doors of this server: what listens where. */
const doors = () => { const at = ip => onlyHere(ip) ? "This machine only" : `Other machines (${/^(0\.0\.0\.0|::)$/.test(ip) ? "every address" : esc(ip)})`, bind = D.opts?.parsed.net?.bindIp; return [["databases", "MongoDB protocol", ME.port, bind == null ? "Unknown" : bind.split(",").every(onlyHere) ? at("127.0.0.1") : at(bind.split(",").find(b => !onlyHere(b))), ""], ["overview", "Dashboard", location.port || (location.protocol === "https:" ? 443 : 80), at(dashboardAt()), ""], ["buckets", "S3 protocol", ME.s3Port, at(ME.s3At), "--s3"], ["folder", "Files over SFTP", ME.sftpPort, at(ME.sftpAt), "--sftp"], ["metrics", "Numbers for Prometheus", ME.metricsPort, at(ME.metricsAt), "--metrics"], ["api-keys", "Commands over HTTP", ME.httpPort, at(ME.httpAt), "--http"], ["agents", "Agents, over MCP", ME.agentsPort, at(ME.agentsAt), "--mcp"]] };
function audit() {
  const till = certificate(), left = till && Math.floor((till - Date.now()) / 86400000), o = [];
  o.push(ME.auth ? ["ok", "Everyone has to sign in", "Programs and people need a user or a key."] : ["warn", "Nobody has to sign in", "Whoever reaches the port may do everything. Create a user, then start the server with <code>--auth</code>."]);
  o.push(!ME.tls ? [doors().some(d => d[2] && /^Other/.test(d[3])) ? "warn" : "info", "Connections are not encrypted", "Fine while only this machine connects. Across a network, start the server with <code>--tlsMode requireTLS</code> and <code>--tlsCertificateKeyFile</code>."] : till && left < 30 ? ["warn", `The certificate ends ${left < 0 ? "too early: it is no longer valid" : `in ${many(left, "day")}`}`, "Put a new one in the place of the file, then load it again here. No connection is lost."] : ["ok", "Connections can be encrypted", till ? `The certificate is valid until ${day(till)}.` : "The server has a certificate."]);
  if (ME.auth && D.full != null) o.push(D.full > 2 ? ["info", `${num(D.full)} users have full access`, 'Programs rarely need that. <a href="#users">Look through the users</a>'] : ["ok", D.full === 1 ? "One user has full access" : `${num(D.full)} users have full access`, 'Everyone else is limited. <a href="#users">Users</a>']);
  if (D.maySave) o.push(!D.saved ? ["warn", "There is no continuous backup", `If this machine's disk fails, the data is gone. ${btn("servertab", "Turn on backup", "link", "backup")}`] : late() || D.saved.state === "failing" ? ["bad", "The backup is behind", esc(D.saved.message || "It doesn't get what is new.")] : ["ok", "Every change is backed up", `In ${esc(D.saved.to)}${D.saved.encrypted ? ", encrypted" : ", not encrypted"}.`]);
  return o.sort((a, b) => WORST.indexOf(a[0]) - WORST.indexOf(b[0]));
}
const WORST = ["bad", "warn", "info", "ok"];
const securityTab = () => { const all = audit(), open = all.filter(c => /bad|warn/.test(c[0])).length; return `<section><div class="head"><h2>Security checks</h2><span class="help">${open ? `${num(open)} to look at` : "Nothing to look at"}</span></div>${checks(all.map(([kind, title, help]) => ({ kind, title, help })))}${ME.tls && D.host ? `<div>${btn("certs", "Reload certificate")}</div>` : ""}</section>
<section><h2>Ports</h2>${table(["Service", "Port", "Reachable from"], doors().map(([p, t, port, from, option]) => `<tr><td><span class="named">${sign(p)}<b>${t}</b></span></td><td class="mono">${port || '<span class="help">Off</span>'}</td><td>${port ? from : `<span class="help">Turn it on with <code>${option}</code></span>`}</td></tr>`))}</section>` };
const flat = (d, at = "") => Object.entries(d || {}).flatMap(([k, v]) => v && typeof v === "object" && !Array.isArray(v) && Object.getPrototypeOf(v) === Object.prototype ? flat(v, `${at}${k}.`) : [[at + k, v]]);
const worth = v => typeof v === "boolean" ? v ? "On" : "Off" : typeof v === "number" || typeof v === "bigint" ? num(v) : Array.isArray(v) ? v.map(worth).join(", ") : String(v?.valueOf() ?? "");
/** What is known of a setting that was changed here: whether it is saved, and whether the command line wins over it. */
function keptNote(k) {
  if (!D.kept?.saved.includes(k)) return "";
  return `<span class="a-kept">${D.kept.fixed.includes(k) ? badge("The command line wins on restart", "warn") : badge("Saved")}${btn("unkeep", "Reset", "link", k)}</span>`;
}
function settingsTab() {
  const p = D.params, options = flat(D.opts?.parsed);
  if (!p) return alert(explained({ code: 13 }), "info");
  return `<p class="help">Changes apply immediately and are kept through restarts. A <code>--setParameter</code> option in the command that starts the server wins over them.</p>` + TUNE.map(([t, all]) => `<section><h2>${t}</h2><div class="settings-list">${all.filter(([k]) => p[k] != null).map(([k, name, help, unit, times = 1]) => setting(name, `${help}<br><code>${k}</code>${keptNote(k)}`, typeof p[k] === "boolean" ? toggle(k, p[k], `<span class="hidden">${name}</span>`, "", `value="${k}" data-change="flip"`) : `<div class="row"><span class="n">${asTime(Number(p[k]) / times, unit)}</span>${btn("tune", "Edit", "small", k)}</div>`)).join("")}</div></section>`).join("")
    + (options.length ? `<section><h2>Startup options</h2><p class="help">Changing one needs a restart.</p>${table(["Option", "Value"], options.map(([k, v]) => `<tr><td class="mono">${esc(k)}</td><td class="mono">${esc(worth(v))}</td></tr>`))}</section>` : "");
}
const SERVER_PAGE = {
  load: loadServer,
  html: () => { const tab = S.servertab || "general"; return head("Server", `<span class="mono">${esc(address())}</span>${D.mayNow ? ` · ${up()}` : ""}`, tab === "general" ? btn("reload", "Refresh") : "") + tabsFor("servertab", SERVER_TABS, tab) + { general: generalTab, security: securityTab, settings: settingsTab, drives: DRIVES.tab, backup: backupPage }[tab]() },
  tick: n => S.servertab === "backup" ? backupTick() : S.servertab === "drives" ? DRIVES.tick(n) : D.mayNow && (S.servertab || "general") === "general" ? [pollNow()] : [],
  show: () => S.servertab === "backup" ? backupShow() : S.servertab === "drives" ? DRIVES.show() : put("res", resources()),
};
const asTime = (v, unit) => !unit ? num(v) : unit !== "seconds" || v < 60 || v % 60 ? `${num(v)} ${unit}` : v % 3600 ? many(v / 60, "minute") : many(v / 3600, "hour");
const tuned = k => TUNE.flatMap(t => t[1]).find(t => t[0] === k);

// ---- the pages, and what their buttons and forms do ----
Object.assign(V, {
  connections: CONNECTIONS_PAGE,
  users: { load: loadUsers, html: usersPage },
  agents: { load: loadAgents, html: agents, tick: n => n % 5 || !ME.auth ? [] : [pollDone(), pollWrites()], show: () => { put("waits", waitList()); put("writes", writeTable()); put("nwaits", waitCount()); put("agentnums", agentNumbers()); put("agents", agentCards()); put("done", doneTable(D.done)) } },
  "api-keys": { load: loadKeys, html: apiKeys, tick: n => n % 5 || !ME.auth || !D.keys?.length ? [] : [loadKeys()], show: () => { if (D.keys?.length) { put("keynums", keyNumbers()); put("keys", keyTable()) } } },
  replication: { load: loadReplication, html: replication },
  server: SERVER_PAGE,
});
Object.assign(FORMS, { signin: f => enter("signin", f), first: f => enter("first", f) });
Object.assign(ACT, {
  signout: async () => { await api("signout"); const all = ["theme", "nav", "explorer.saved.filter", "explorer.saved.pipe"].map(k => [k, kept(k)]); localStorage.clear(); for (const [k, v] of all) if (v) kept(k, v); signedIn.postMessage("out"); location.reload() },
  peek: (_, b) => { const e = $("input", b.parentNode), on = e.type === "password"; e.type = on ? "text" : "password"; b.setAttribute("aria-pressed", on) },
  codekind: k => codeStep(k),
  codeback: () => codeStep(""),
  makepwd: (_, b) => { const form = b.closest("form"), e = $("[name=pwd]", form), p = randomPassword(); e.value = p; e.type = "text"; $("[data-act=peek]", form).setAttribute("aria-pressed", true); showStrength(e); navigator.clipboard?.writeText(p).then(() => say("Copied. Keep it in a safe place."), () => {}); e.focus(); e.select() },
  way: (i, b) => { $$("[role=tab]", b.parentNode).forEach(t => t.setAttribute("aria-selected", t === b)); $$(".a-way", dlg).forEach((w, n) => w.hidden = n !== +i) },
  expiry: (n, b) => { const e = $("[name=expires]", b.closest("form")); e.value = inDays(+n); showExpiry(e) },

  userkind: k => { S.userkind = k; draw(); $(`[data-act=userkind][data-arg="${k}"]`)?.focus() },
  keykind: k => { S.keykind = k; draw(); $(`[data-act=keykind][data-arg="${k}"]`)?.focus() },
  user: openUser,
  addgrant: (_, b) => { $(".a-grants", b.closest("fieldset")).insertAdjacentHTML("beforeend", grantRow()); $$("[name=grantdb]", dlg).at(-1).focus() },
  dropgrant: (_, b) => b.closest(".a-grant").remove(),
  adduser: () => { const s = rolesIn([]); askLong("Add user", `<label>Username<input name="user" autocomplete="off" autocapitalize="none" spellcheck="false" required></label><div class="fields">${secretField(true)}</div>${rightsForm(s)}`, "Add user", async f => {
    const user = f.get("user").trim(), roles = rightsFrom(f, s);
    if (!roles.length) throw Error("Choose a database, or something else that this user can access.");
    await cmd("admin", { createUser: user, pwd: f.get("pwd"), roles }); await again(); say(`User ${user} added.`);
  }) },
  rights: i => { const u = D.users[i], s = u.has; askLong(`Edit access of ${esc(u.user)}`, rightsForm(s), "Save access", async f => {
    const roles = rightsFrom(f, s);
    if (isMe(u) && s.full && f.get("preset") !== "full") throw Error("You can't take full access from yourself. Another user who has it can.");
    await cmd(u.db, { updateUser: u.user, roles }); await again(); say("Saved. It holds at once.");
  }) },
  password: a => newPassword(D.users[a]),
  twostepreset: i => { const u = D.users[i]; twoStepOff(u.user, u.db, again) },
  deluser: a => { const u = D.users[a]; sure(`Delete user ${esc(u.user)}?`, "Programs that sign in as this user lose access at once.", u.user, "Delete user", async () => { await cmd(u.db, { dropUser: u.user }); await again(); say("User deleted.") }) },

  newkey: async () => { await formNames(); askLong("New API key", keyForm({ expires: new Date(Date.now() + 90 * 86400000) }), "Create key", async f => { const o = keyFrom(f), r = await askKeys("new", o); await again(); showApiKey("Key created", r.key, o.access) }) },
  apikey: openKey,
  editkey: async i => { const k = keyOf(i); await formNames(); askLong(`Edit ${esc(k.label)}`, keyForm(k), "Save", async f => { await askKeys("change", { id: k.id, ...keyFrom(f) }); await again(); say("Saved. It holds from the next command.") }) },
  stopkey: async a => { const [id, stop] = a.split(" "), k = keyOf(id); await askKeys("stop", { id: k.id, stopped: !!stop }); await again(); say(!stop ? "Resumed. The key works again." : "Paused. The next command is refused.") },
  renewkey: i => { const k = keyOf(i); ask("Replace the key?", `<p>The key that ${esc(k.label)} has now stops working immediately. Its access stays the same.</p>`, "Replace key", async () => { const r = await askKeys("key", { id: k.id }); await again(); showApiKey(`New key of ${esc(k.label)}`, r.key, k.access) }) },
  delkey: i => { const k = keyOf(i); sure(`Delete key ${esc(k.label)}?`, "Programs that use it are refused at once.", k.label, "Delete key", async () => { await askKeys("delete", { id: k.id }); await again(); say("Key deleted.") }) },
  addkeyplace: (a, b) => b.parentNode.insertAdjacentHTML("beforebegin", keyRow()),

  agenttab: k => { S.agenttab = k; draw(); $(`[data-act=agenttab][data-arg=${k}]`)?.focus() },
  newagent: async () => { await formNames(); askLong("New agent", agentForm({ expires: new Date(Date.now() + 90 * 86400000) }), "Create agent", async f => { const r = await askAgents("new", agentFrom(f)); await again(); showKey("Agent created", r.key) }) },
  agent: openAgent,
  editagent: async i => { const a = agentOf(i); await formNames(); askLong(`Edit ${esc(a.label)}`, agentForm(a), "Save", async f => { await askAgents("change", { id: a.id, ...agentFrom(f) }); await again(); say("Saved. It holds from the agent's next call.") }) },
  stopagent: async arg => { const [id, stop] = arg.split(" "), a = agentOf(id); await askAgents("stop", { id: a.id, stopped: !!stop }); await again(); say(!stop ? "Resumed. The agent can call again." : "Paused. Its next call is refused.") },
  stopagents: () => ask("Pause all agents?", "<p>Their next calls are refused. You can resume each one, with the key that it has.</p>", "Pause all", async () => { await askAgents("stopAll"); await again(); say("All agents are paused.") }),
  rekey: i => { const a = agentOf(i); ask("Replace the key?", `<p>The key that ${esc(a.label)} has now stops working immediately. Its access stays the same.</p>`, "Replace key", async () => { const r = await askAgents("key", { id: a.id }); await again(); showKey(`New key of ${esc(a.label)}`, r.key) }) },
  delagent: i => { const a = agentOf(i); sure(`Delete agent ${esc(a.label)}?`, "Its key stops working at once. What it did stays on this page.", a.label, "Delete agent", async () => { await askAgents("delete", { id: a.id }); await again(); say("Agent deleted.") }) },
  addplace: (_, b) => b.parentNode.insertAdjacentHTML("beforebegin", placeRow()),
  dropplace: (_, b) => b.closest(".place").remove(),
  write: async (id, tr) => {
    const r = await askAgents("write", { write: id }), w = r.write, waits = w.state === "waiting", gone = /^(delete|drop)/.test(w.act), own = w.kind == null;
    openSide(WRITE[w.act] || esc(w.act), `${waits ? alert("<b>Nothing has been changed yet.</b> If you approve, it happens with your own rights and under your name.", "info") : ""}
${facts([["State", wstate(w)], w.why && [w.state === "refused" ? "Reason" : "Why", esc(plain(w.why))], ["Agent", esc(plain(w.label))], !own && ["Program", esc(plain([w.client, w.from].filter(Boolean).join(", ")))], w.db && ["Collection", `<b>${esc(plain(placeOf(w)))}</b>`],
  !own && (Number(w.count) || /^(insert|update|delete)$/.test(w.act)) && [waits ? "Documents" : "Documents found", num(w.count)], !own && w.done != null && /^(insert|update|delete)$/.test(w.act) && ["Changed", `${num(w.done)}${Number(w.skipped) ? `. ${num(w.skipped)} left as they were: they no longer fitted, needed no change, or others kept changing them` : ""}`],
  ["When", `${moment(w.at)}`], w.by && [w.state === "refused" ? "Refused by" : own ? "By" : "Approved by", `${esc(w.by)}${w.decided ? `, ${moment(w.decided)}` : ""}`], w.approval === false && ["Approval", "Not needed: this agent is allowed to"]])}
${r.closed ? alert("Your user may not read this collection, so its documents aren't shown.", "info") : `${w.asked && w.asked !== "{}" ? `<section><h3>${own ? "What it may do from then on" : "What it asked for"}</h3><pre>${esc(pretty(w.asked))}</pre></section>` : ""}
${waits && w.sample?.length ? `<section><h3>${Number(w.count) > w.sample.length ? `The first ${w.sample.length} of ${num(w.count)} documents` : "The documents"} as they are now</h3>${w.sample.map(s => `<pre>${esc(pretty(s))}</pre>`).join("")}</section>` : ""}
${r.changes?.length ? `<section><div class="row"><h3>Before and after</h3>${btn("savewrite", "Download", "small", id)}</div>${w.state === "interrupted" ? '<p class="help">The server stopped in the middle. A document with no line for its new values may or may not have been changed.</p>' : ""}<div class="diffs">${changesOf(id, r, 0)}</div></section>` : ""}`}${waits ? `<div class="end">${btn("refuse", "Refuse", "", id)}${btn("approve", gone ? `Approve: ${w.act}` : "Approve", gone ? "danger" : "main", id)}</div>` : ""}`, tr.matches("tr") ? tr : tr.closest("tr"));
  },
  morechanges: async (a, b) => { const [id, from] = a.split(" "), r = await askAgents("write", { write: id, skip: +from }); b.parentNode.outerHTML = changesOf(id, r, +from) },
  oldwrites: async () => { S.trail = 1000; await pollWrites(); put("writes", writeTable()) },
  /** One change with all of its documents, as a file. */
  savewrite: async id => {
    let r = await askAgents("write", { write: id }), all = [...r.changes];
    const { asked, sample, ...w } = r.write;
    while (r.more) { r = await askAgents("write", { write: id, skip: all.length }); all.push(...r.changes) }
    const text = `{"change":${JSON.stringify(w, (_, v) => typeof v === "bigint" ? Number(v) : v)},\n"asked":${asked || "{}"},\n"documents":[\n${all.map(c => `{${["before", "after"].filter(k => c[k]).map(k => `"${k}":${c[k]}`).join(",")}}`).join(",\n")}\n]}\n`;
    const a = document.createElement("a"); a.href = URL.createObjectURL(new Blob([text], { type: "application/json" })); a.download = `agent-change-${id}.json`; a.click(); setTimeout(() => URL.revokeObjectURL(a.href), 10000);
  },
  approve: async (id, b) => {
    b.disabled = true;
    try { const r = await askAgents("approve", { write: id }); await again(); say(Number(r.done) || Number(r.skipped) ? `Approved. ${many(r.done, "document")} changed.` : "Approved and done.") } catch (e) { await again(); throw e }
  },
  refuse: id => ask("Refuse this change?", `<label>Reason<input name="why" maxlength="500" autocomplete="off" placeholder="Not needed"><span class="help">The agent reads it, so it can tell it what to do instead.</span></label>`, "Refuse", async f => { await askAgents("refuse", { write: id, why: f.get("why") }); await again(); say("Refused. Nothing was changed.") }),

  servertab: k => { S.servertab = k; draw(); $("[role=tab][aria-selected=true]")?.focus() },
  flip: async k => { const to = !D.params[k]; try { await own("setting", { set: { [k]: to } }) } finally { await again() } $(`[role=switch][name=${k}]`)?.focus(); say(`${tuned(k)[1]}: ${to ? "on" : "off"}.`) },
  tune: k => { const [, name, help, unit, times = 1] = tuned(k); ask(name, `<label>${unit ? `In ${unit === "ms" ? "milliseconds" : unit}` : "How many"}<input name="n" inputmode="numeric" value="${Number(D.params[k]) / times}" autocomplete="off"></label><p class="help">${help} Applies immediately, and is kept through restarts.</p>`, "Save", async f => { if (!/^\d{1,9}$/.test(f.get("n").trim())) throw Error("Give a whole number."); await own("setting", { set: { [k]: +f.get("n") * times } }); await again(); say("Saved.") }) },
  unkeep: async k => { try { await own("setting", { reset: k }) } finally { await again() } say(`${tuned(k)[1]}: back to what the server started with.`) },
  certs: async () => { await cmd("admin", { rotateCertificates: 1 }); await again(); say("The certificate was read again.") },
});
const showExpiry = e => $$("[data-act=expiry]", e.closest("form")).forEach(b => b.setAttribute("aria-pressed", inDays(+b.dataset.arg) === e.value));

document.addEventListener("input", e => { if (e.target.id === "userq") { S.userq = e.target.value; put("users", userRows()) } if (e.target.id === "keyq") { S.keyq = e.target.value; put("keys", keyTable()) } if (e.target.matches(".a-code") && e.target.dataset.kind === "app" && /^\d{6}$/.test(e.target.value.trim()) && !$("button.main", e.target.form).disabled) e.target.form.requestSubmit(); if (e.target.matches("[data-strength]")) showStrength(e.target); if (e.target.name === "expires") showExpiry(e.target) });
document.addEventListener("keyup", e => { if (e.target.name === "pwd") { const c = $(".a-caps", e.target.closest("form")); if (c) c.hidden = !e.getModifierState?.("CapsLock") } });

return { agentsUrl, askAgents, askKeys, blank, door, here, newPassword, numberRow, plain, pollWaiting, pretty, urlOf, words };
})();
