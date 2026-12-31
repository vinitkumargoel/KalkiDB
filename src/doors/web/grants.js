"use strict";
// Finer rights for stored files: the tab "Access" of the page Buckets with people, groups and policies, the parts of a key's form that say
// what it may do, and the policy of one bucket. The command manageS3Access answers (src/doors/s3/people.rs).

/** Only these are for other scripts; all else has its names for itself. */
const { grBuckets, grFrom, grKeyMay, grKeys, grLines, grLoad, grOf, grPage, grPolicy, grPart, grSame, grTop, grWith } = (() => {
/** `d`: what the server keeps. `users`: all that can be given something. `now`: the policy of the bucket that is open; null: this user may not see it. */
const G = { d: null, wrong: "", users: [], now: null, of: "" };
const NONE = { policies: [], groups: [], users: [], buckets: [], actions: [] };
const askAccess = (what, more = {}) => cmd("admin", { manageS3Access: what, ...more });
async function grLoad(all = false) {
  G.wrong = "";
  if (!ME.auth) return G.d = null;
  try {
    const [d, u] = await Promise.all([look("admin", { manageS3Access: "list" }), all ? look("admin", { usersInfo: { forAllDBs: true } }) : null]);
    G.d = d;
    if (u) G.users = u.users.filter(x => !(x.db === "$external" && /^(agent|app|s3)\./.test(x.user))).map(x => ({ user: x.user, db: x.db }));
  } catch (e) { if (e.code === "gone" || e.code === 401) throw e; G.d = null; G.wrong = explained(e) }
}
const kept = () => G.d || NONE;

// ---- in words ----
const LEVELS = { read: "Read", write: "Read and write", manage: "Read, write, and manage buckets" }, PARTS = { read: "See and download", upload: "Upload", delete: "Delete" }, SHORT = { read: "Read", upload: "Upload", delete: "Delete" };
const canOf = a => a.can || { read: ["read"], write: ["read", "upload", "delete"], manage: ["read", "upload", "delete"] }[a.level] || [];
const maySay = a => a.level ? LEVELS[a.level] : a.can.map(c => SHORT[c]).join(", ");
const placeOf = a => a.bucket == null ? "All buckets" : a.folder ? `${a.bucket}/${a.folder}` : a.bucket;
const clean = s => esc(plain(String(s ?? "")));
/** What someone has: a line for each place, and the names of policies and groups. */
function grLines(x, most = 3) {
  const all = [...x.access.map(a => `<li><span class="tag" title="${clean(placeOf(a))}">${clean(placeOf(a))}</span> <span class="help">${maySay(a)}</span></li>`), ...x.policies?.length ? [`<li><span class="help">${x.policies.length > 1 ? "Policies" : "Policy"}</span> ${tags(x.policies)}</li>`] : [], ...x.groups?.length ? [`<li><span class="help">${x.groups.length > 1 ? "Groups" : "Group"}</span> ${tags(x.groups)}</li>`] : []];
  return all.length ? `<ul class="bk-may">${all.slice(0, most).join("")}${all.length > most ? `<li class="help">and ${num(all.length - most)} more</li>` : ""}</ul>` : '<span class="help">Nothing</span>';
}
const tags = all => all.map(n => `<span class="tag">${clean(n)}</span>`).join(" ");
const grKeyMay = k => grLines(k);
/** Keys that may do this with a file, or with some files that begin so. What policies and groups say only the server knows, and it is asked then. */
const grKeys = (k, bucket, act, key = "") => k.policies?.length || k.groups?.length || k.access.some(a => (a.bucket == null || a.bucket === bucket) && canOf(a).includes(act) && (!a.folder || key.startsWith(a.folder) || a.folder.startsWith(key)));
/** What was given to a user beside the roles. */
const grOf = u => kept().users.find(x => x.user === u.user && x.db === u.db);
/** What a key has for one bucket, for the page of that. */
const grSame = (k, bucket) => { const a = k.access.filter(a => a.bucket == null || a.bucket === bucket), more = [...k.policies || [], ...k.groups || []]; return a.length || more.length ? [...a.map(a => `${maySay(a)}${a.folder ? ` in <span class="mono">${clean(a.folder)}</span>` : ""}`), ...more.length ? [`By ${tags(more)}`] : []].join("<br>") : "" };

// ---- forms ----
const grBuckets = () => F.buckets?.map(b => b.name) || [];
const option = (v, t, on) => `<option value="${esc(v)}" ${on ? "selected" : ""}>${t}</option>`;
/** One place: a bucket or a folder in it, and what is allowed there. */
function placeRow(a = {}) {
  const now = "bucket" in a ? a.bucket ?? "*" : "", names = grBuckets(), known = now && now !== "*" && !names.includes(now) ? [now, ...names] : names, own = a.can && !a.level, can = own ? a.can : ["read", "upload"];
  return `<div class="gr-place"><div class="gr-two"><label>Bucket<select name="place">${option("", "Choose", false)}${option("*", "All buckets, also later ones", now === "*")}${known.map(b => option(b, clean(b), b === now)).join("")}</select></label><label>Where<select name="where">${option("", "Whole bucket", !a.folder)}${option("folder", "Only a folder", a.folder)}</select></label></div>
<label class="gr-folder" ${a.folder ? "" : "hidden"}>Folder<input name="folder" value="${esc(a.folder || "")}" placeholder="uploads/" autocomplete="off" autocapitalize="none" spellcheck="false"></label>
<div class="gr-two"><label>Access<select name="level">${Object.entries(LEVELS).map(([k, t]) => option(k, t, a.level === k)).join("")}${option("own", "Choose what is allowed", own)}</select></label><button type="button" data-act="grdrop" class="gr-drop">Remove</button></div>
<div class="gr-can" ${own ? "" : "hidden"}>${Object.entries(PARTS).map(([k, t]) => toggle(`can-${k}`, can.includes(k), t)).join("")}</div></div>`;
}
document.addEventListener("change", e => {
  const row = e.target.closest?.(".gr-place"), folder = row && $(".gr-folder", row);
  if (!row) return;
  if (e.target.name === "where") { folder.hidden = !e.target.value; if (e.target.value) $("input", folder).focus() }
  if (e.target.name === "level") $(".gr-can", row).hidden = e.target.value !== "own";
});
/** Names to tick. Without any there is a word on where they are made. */
const picks = (name, all, now, none) => all.length || now.length ? `<div class="gr-picks">${[...new Set([...all.map(p => p.name), ...now])].map(n => `<label class="check"><input type="checkbox" name="${name}" value="${esc(n)}" ${now.includes(n) ? "checked" : ""}><span>${clean(n)}${(t => t ? `<span class="help">${clean(t)}</span>` : "")(all.find(p => p.name === n)?.about)}</span></label>`).join("")}</div>` : `<p class="help">${none}</p>`;
const block = (title, help, body) => `<fieldset class="a-block"><legend>${title}</legend>${help ? `<p class="help">${help}</p>` : ""}${body}</fieldset>`;
/** The part of a form that says what a key, a user or a group may do. `x`: what it has. */
function grPart(x, { groups = true, empty = true } = {}) {
  const rows = x.access?.length ? x.access : empty ? [{}] : [];
  return block("Buckets and folders", "What is allowed in several lines adds up.", `<div class="gr-places">${rows.map(placeRow).join("")}</div><div>${btn("gradd", "Add another", "small")}</div>`)
    + (G.d ? block("Policies", "For what the lines above can't say, such as conditions. A policy can also refuse something, and that always wins.", picks("policy", kept().policies, x.policies || [], "There are none yet. They are made in the tab Access of the page Buckets."))
      + (groups ? block("Groups", "Everything that a group has counts here too.", picks("group", kept().groups, x.groups || [], "There are none yet. They are made in the tab Access of the page Buckets.")) : "") : "");
}
/** What the form says. */
function grFrom(f, { groups = true } = {}) {
  const access = $$(".gr-place", dlg).map(r => {
    const of = n => $(`[name=${n}]`, r), bucket = of("place").value, level = of("level").value;
    if (!bucket) return null;
    let folder = of("where").value ? of("folder").value.trim() : "";
    if (of("where").value && !folder) throw Error("Name the folder, or choose the whole bucket.");
    if (folder && bucket === "*") throw Error("Choose the bucket that the folder is in.");
    if (folder && level === "manage") throw Error("Only a whole bucket can be managed. In a folder one can read, upload and delete.");
    if (folder && !folder.endsWith("/")) folder += "/";
    const can = Object.keys(PARTS).filter(k => of(`can-${k}`).checked);
    if (level === "own" && !can.length) throw Error("Choose at least one thing that is allowed, or remove the line.");
    return { bucket: bucket === "*" ? null : bucket, ...folder && { folder }, ...level === "own" ? { can } : { level } };
  }).filter(Boolean);
  return { access, ...G.d && { policies: f.getAll("policy"), ...groups && { groups: f.getAll("group") } } };
}
const grWith = o => o.access.length || o.policies?.length || o.groups?.length;
const sheet = (title, body, yes, done) => ask(title, `<div class="a-sheet">${body}</div>`, yes, done, "main", { shape: "sheet" });

// ---- policies ----
const written = (...all) => JSON.stringify({ Version: "2012-10-17", Statement: all }, null, 2);
const arn = (bucket, more = "") => `arn:aws:s3:::${bucket}${more}`;
/** Beginnings for a policy: a name, what it is for, and its text for a bucket. */
const SAMPLES = [
  ["Read a folder", "Lists and reads files in one folder, and nothing else.", b => written({ Effect: "Allow", Action: "s3:GetObject", Resource: arn(b, "/reports/*") }, { Effect: "Allow", Action: "s3:ListBucket", Resource: arn(b), Condition: { StringLike: { "s3:prefix": "reports/*" } } })],
  ["Upload only", "Stores files, but can't read, list or delete any.", b => written({ Effect: "Allow", Action: ["s3:PutObject", "s3:AbortMultipartUpload"], Resource: arn(b, "/*") })],
  ["Never delete", "Refuses every deletion, whatever else allows it.", b => written({ Effect: "Deny", Action: ["s3:DeleteObject", "s3:DeleteObjectVersion", "s3:DeleteBucket"], Resource: [arn(b), arn(b, "/*")] })],
  ["Only from the office", "Refuses requests from all other addresses.", b => written({ Effect: "Deny", Action: "s3:*", Resource: [arn(b), arn(b, "/*")], Condition: { NotIpAddress: { "aws:SourceIp": ["10.0.0.0/8", "127.0.0.1"] } } })],
  ["A folder for each", "Each key or user has a folder with its own name.", b => written({ Effect: "Allow", Action: ["s3:GetObject", "s3:PutObject", "s3:DeleteObject"], Resource: arn(b, "/${aws:username}/*") }, { Effect: "Allow", Action: "s3:ListBucket", Resource: arn(b), Condition: { StringLike: { "s3:prefix": "${aws:username}/*" } } })],
];
const OF_BUCKET = [
  ["For one key", "Lets a key read this bucket. Put its id in place of KEY_ID.", b => written({ Effect: "Allow", Principal: { AWS: "arn:aws:iam:::user/KEY_ID" }, Action: ["s3:GetObject", "s3:ListBucket"], Resource: [arn(b), arn(b, "/*")] })],
  ["Close a folder", "Refuses a folder to everyone, whatever else allows it.", b => written({ Effect: "Deny", Principal: "*", Action: "s3:*", Resource: arn(b, "/private/*") })],
  ["Encrypted only", "Refuses requests over a connection that isn't encrypted.", b => written({ Effect: "Deny", Principal: "*", Action: "s3:*", Resource: [arn(b), arn(b, "/*")], Condition: { Bool: { "aws:SecureTransport": "false" } } })],
];
/** A policy to write. A sample takes the place of what is there only if that is another sample, or nothing. */
const editor = (text, samples, act) => `${block("Start from", "", `<div class="gr-samples">${samples.map(([t, help], i) => `<button type="button" class="small" data-act="${act}" data-arg="${i}" data-tip="${esc(help)}">${t}</button>`).join("")}</div>`)}
<label>Policy<textarea name="policy" class="gr-text" rows="18" spellcheck="false" autocapitalize="none" required>${esc(text)}</textarea><span class="help">JSON as AWS has it for S3. What KalkiDB doesn't know is refused when you save, and never passed over.</span></label>`;
function sample(all, i, bucket) {
  const e = $("dialog textarea[name=policy]"), were = all.map(s => s[2](bucket));
  if (e.value.trim() && !were.includes(e.value)) return say("Clear the text first, so that nothing you wrote is lost.");
  e.value = were[i]; e.focus();
}
/** JSON that can't be read is told with its place before the server says no. */
const checked = text => { try { JSON.parse(text) } catch (e) { throw Error(`This is no JSON. ${e.message}`) } return text };
const nice = text => { try { return JSON.stringify(JSON.parse(text), null, 2) } catch { return text } };
/** What a policy says, a line for each Statement. */
function inShort(text) {
  let all;
  try { all = [JSON.parse(text).Statement].flat() } catch { return "" }
  const list = x => [x].flat().map(clean), acts = s => s.Action ? list(s.Action).map(a => a.replace(/^s3:/, "")).join(", ") : `everything but ${list(s.NotAction).join(", ")}`, on = s => s.Resource ? list(s.Resource).map(r => r.replace("arn:aws:s3:::", "")).join(", ") : `everything but ${list(s.NotResource).join(", ")}`;
  const who = s => !s.Principal ? "" : `<span class="help">for ${s.Principal === "*" || s.Principal.AWS === "*" ? "everyone" : list(s.Principal.AWS).map(a => a.replace(/^.*:user\//, "")).join(", ")}</span>`;
  return `<ul class="gr-says">${all.map(s => `<li>${state(s.Effect === "Deny" ? "bad" : "ok", s.Effect === "Deny" ? "Refuse" : "Allow")}<div><b>${acts(s)}</b> ${who(s)}<span class="help mono">${on(s)}</span>${s.Condition ? `<span class="help">Only if ${Object.entries(s.Condition).flatMap(([op, c]) => Object.entries(c).map(([k, v]) => `${clean(k)} ${clean(op)} ${list(v).join(" or ")}`)).join(", and ")}</span>` : ""}</div></li>`).join("")}</ul>`;
}

// ---- the tab Access ----
/** Who has this policy, or is in this group. */
function usedBy(list, name) {
  const has = x => x[list]?.includes(name), d = kept();
  return [...list === "policies" ? d.groups.filter(has).map(g => `Group ${g.name}`) : [], ...d.users.filter(has).map(u => u.user), ...(F.keys || []).filter(has).map(k => k.label || k.id)];
}
const usedCell = all => all.length ? `<span title="${clean(all.join(", "))}">${num(all.length)}</span>` : '<span class="help">Nobody</span>';
const grTop = () => ME.auth && G.d ? btn("grcheck", "Check access") : "";
function grPage() {
  if (!ME.auth) return s3NoAuth();
  if (!G.d) return alert(G.wrong);
  const d = kept(), row = (act, i, cells) => `<tr data-act="${act}" data-arg="${i}">${cells.map(c => `<td${c[0] === ">" ? ' class="n"' : ""}>${c.replace(/^>/, "")}</td>`).join("")}</tr>`, opener = (t, sub) => `<span class="bk-two">${bkOpener(clean(t))}${sub ? `<span class="help">${clean(sub)}</span>` : ""}</span>`;
  return `<div class="col gr-page">${card("People", d.users.length ? table(["User", "Access"], d.users.map((u, i) => row("grperson", i, [opener(u.user, u.db === "admin" ? "" : `Signs in on ${u.db}`), grLines(u)])), "", "bk-tall") : bsNone("users", "Only the roles of users count so far."), { help: "What users of this dashboard may do with files, beside their roles.", right: btn("grgive", "Give access") })}
${card("Groups", d.groups.length ? table(["Group", "Access", ">Members"], d.groups.map((g, i) => row("grgroup", i, [opener(g.name, g.about), grLines(g), `>${usedCell(usedBy("groups", g.name))}`])), "", "bk-tall") : bsNone("agents", "No groups yet."), { help: "The same access for several keys and users. A change holds for all of them at once.", right: btn("grnewgroup", "New group") })}
${card("Policies", d.policies.length ? table(["Policy", ">Used by", "Changed"], d.policies.map((p, i) => row("grpol", i, [opener(p.name, p.about), `>${usedCell(usedBy("policies", p.name))}`, `${since(p.at)} <span class="help">by ${clean(p.by)}</span>`])), "", "bk-tall") : bsNone("shield", "No policies yet."), { help: "Rules in the words of S3: single actions, folders, conditions, and what is refused in any case.", right: btn("grnewpol", "New policy") })}</div>`;
}
const nameField = (value, example) => `<label>Name<input name="name" value="${esc(value || "")}" ${value ? "readonly" : ""} maxlength="64" placeholder="${example}" autocomplete="off" autocapitalize="none" spellcheck="false" pattern="[A-Za-z0-9_.+=@\\-]+" title="Letters, digits and signs of -_.+=@" required></label>`;
const aboutField = x => `<label>Description<input name="about" value="${esc(x.about || "")}" maxlength="200" autocomplete="off" placeholder="Optional"></label>`;
const taken = (list, name, now) => { if (!now && kept()[list].some(x => x.name === name)) throw Error(`There is one with the name ${name} already.`) };
const done = async text => { await again(); say(text) };
const HOLDS = "Saved. It holds from the next request.";
function groupForm(g) {
  sheet(g ? `Change ${clean(g.name)}` : "New group", nameField(g?.name, "photo-team") + aboutField(g || {}) + grPart(g || {}, { groups: false }), g ? "Save" : "Create group", async f => {
    const name = f.get("name").trim();
    taken("groups", name, g);
    await askAccess("setGroup", { name, about: f.get("about").trim(), ...grFrom(f, { groups: false }) });
    await done(g ? HOLDS : "Group created. Choose it in the form of a key or a user.");
  });
}
function policyForm(p) {
  sheet(p ? `Change ${clean(p.name)}` : "New policy", nameField(p?.name, "read-reports") + aboutField(p || {}) + editor(p ? nice(p.policy) : SAMPLES[0][2](sampleBucket()), SAMPLES, "grsample"), p ? "Save" : "Create policy", async f => {
    const name = f.get("name").trim();
    taken("policies", name, p);
    await askAccess("setPolicy", { name, about: f.get("about").trim(), policy: checked(f.get("policy")) });
    await done(p ? HOLDS : "Policy created. Choose it in the form of a key, a user or a group.");
  });
}
const sampleBucket = () => F.bucket || grBuckets()[0] || "my-bucket";
/** `u`: { user, db }, or nothing for a form that asks who. */
async function userForm(u) {
  if (!G.d) await grLoad();
  if (!G.d) throw Error("Your user may not see who has access.");
  F.buckets ??= (await may(askFiles("buckets")))?.buckets || [];
  const all = G.users.filter(x => !grOf(x));
  if (!u && !all.length) return say("Every user is in the list already.");
  sheet(u ? `Bucket access of ${clean(u.user)}` : "Give access", (u ? "" : `<label>User<select name="who">${all.map((x, i) => option(i, clean(x.user) + (x.db === "admin" ? "" : ` on ${clean(x.db)}`), false)).join("")}</select></label>`) + `<p class="help">This comes on top of what the user's roles allow. A role that opens all buckets still does.</p>` + grPart(u ? grOf(u) || {} : {}), "Save access", async f => {
    const o = grFrom(f), to = u || all[+f.get("who")];
    if (!u && !grWith(o)) throw Error("Choose a bucket, a policy or a group.");
    await askAccess("setUser", { user: to.user, db: to.db, ...o });
    await done("Saved. It holds at once.");
  });
}
const facts2 = x => `<section><h3>Access</h3>${grLines(x, 200)}</section>`;
const usedList = all => `<section><h3>Used by</h3>${all.length ? `<div class="row">${tags(all)}</div>` : '<p class="help">Nobody yet.</p>'}</section>`;
const drop = (what, list, name, call) => { const all = usedBy(list, name); if (all.length) return ask(`${clean(name)} is still in use`, `<p>Take it away from ${clean(all.slice(0, 5).join(", "))}${all.length > 5 ? ` and ${num(all.length - 5)} more` : ""} first. ${list === "policies" ? "It could refuse something, so it can't just go." : ""}</p>`, "Close", () => {}); return sure(`Delete ${what} ${clean(name)}?`, "Nobody uses it.", name, `Delete ${what}`, async () => { await askAccess(call, { name }); await done("Deleted.") }) };

/** Asks the server what it would answer. */
function checkForm() {
  const keys = F.keys || [], first = ["s3:GetObject", "s3:PutObject", "s3:DeleteObject", "s3:ListBucket"], acts = [...first, ...kept().actions.filter(a => !first.includes(a)).sort()];
  ask("Check access", `<label>Who<select name="who"><optgroup label="Keys">${keys.map(k => option(`k${k.id}`, clean(k.label || k.id), false)).join("")}</optgroup><optgroup label="Users">${G.users.map((u, i) => option(`u${i}`, clean(u.user), false)).join("")}</optgroup></select></label>
<div class="fields"><label>Action<select name="action">${acts.map(a => option(a, a.replace("s3:", ""), false)).join("")}</select></label><label>Bucket<input name="bucket" list="grbuckets" value="${esc(sampleBucket())}" autocomplete="off" spellcheck="false" required><datalist id="grbuckets">${grBuckets().map(b => `<option>${clean(b)}</option>`).join("")}</datalist></label></div>
<label>File, or folder to list<input name="file" autocomplete="off" autocapitalize="none" spellcheck="false" placeholder="uploads/photo.jpg"></label>
<label>From address<input name="from" autocomplete="off" spellcheck="false" placeholder="Any"><span class="help">Only matters if a policy looks at it.</span></label><div id="grsays" role="status"></div>`, "Check", async f => {
    const who = f.get("who"), file = f.get("file").trim(), r = await askAccess("check", { ...who[0] === "k" ? { key: who.slice(1) } : { user: G.users[+who.slice(1)].user, db: G.users[+who.slice(1)].db }, action: f.get("action"), bucket: f.get("bucket").trim(), file, prefix: file, ...f.get("from").trim() && { from: f.get("from").trim() } });
    put("grsays", alert(r.allowed ? "<b>Allowed.</b> This request would go through." : "<b>Refused.</b> Nothing allows this, or a policy refuses it.", r.allowed ? "ok" : "warn"));
    throw Error(""); // (the form stays, for the next question)
  });
}

// ---- the policy of one bucket ----
/** The part "Bucket policy" of its settings. */
function grPolicy() {
  if (G.of !== F.bucket || G.now == null) return "";
  return bsPart("Bucket policy", "Rules of this bucket in the words of S3. They can name keys and users, and refuse something to everyone.", BS.writes ? btn("grofbucket", G.now ? "Change" : "Add policy") + (G.now ? btn("grnobucket", "Delete", "danger") : "") : "", G.now ? `${inShort(G.now)}<details><summary>Show as JSON</summary>${copy(nice(G.now))}</details>` : bsNone("shield", "This bucket has no policy. Only keys, users and their groups say who may use it."));
}
grPolicy.load = async bucket => { const r = await may(askBucket("policy")); G.of = bucket; G.now = r ? r.policy || "" : null };

Object.assign(ACT, {
  gradd: (_, b) => { const all = $(".gr-places", b.closest("fieldset")); all.insertAdjacentHTML("beforeend", placeRow()); $("select", all.lastElementChild).focus() },
  grdrop: (_, b) => b.closest(".gr-place").remove(),
  grsample: i => sample(SAMPLES, i, sampleBucket()), grbsample: i => sample(OF_BUCKET, i, F.bucket),
  grcheck: () => checkForm(),
  grnewgroup: () => groupForm(), grnewpol: () => policyForm(), grgive: () => userForm(),
  gruser: at => { const [db, user] = JSON.parse(at); return userForm({ user, db }) },
  grperson: (i, tr) => { const u = kept().users[i]; openSide(clean(u.user), `<div class="row">${btn("gruser", "Change", "main", JSON.stringify([u.db, u.user]))}${btn("grtake", "Take away", "danger", i)}</div>${facts2(u)}<p class="help">The user's roles count too: they are on the page Users.</p>`, tr) },
  grtake: i => { const u = kept().users[i]; ask(`Take this access away from ${clean(u.user)}?`, "<p>What the user's roles allow stays.</p>", "Take away", async () => { await askAccess("setUser", { user: u.user, db: u.db, access: [], policies: [], groups: [] }); await done("Taken away.") }, "danger") },
  grgroup: (i, tr) => { const g = kept().groups[i]; openSide(clean(g.name), `<div class="row">${btn("greditgroup", "Change", "main", i)}${btn("grdelgroup", "Delete", "danger", i)}</div>${g.about ? `<p class="help">${clean(g.about)}</p>` : ""}${facts2(g)}${usedList(usedBy("groups", g.name))}`, tr) },
  greditgroup: i => groupForm(kept().groups[i]), grdelgroup: i => drop("group", "groups", kept().groups[i].name, "deleteGroup"),
  grpol: (i, tr) => { const p = kept().policies[i]; openSide(clean(p.name), `<div class="row">${btn("greditpol", "Change", "main", i)}${btn("grdelpol", "Delete", "danger", i)}</div>${p.about ? `<p class="help">${clean(p.about)}</p>` : ""}<section><h3>What it says</h3>${inShort(p.policy)}</section>${usedList(usedBy("policies", p.name))}<section><h3>As JSON</h3>${copy(nice(p.policy))}</section>`, tr) },
  greditpol: i => policyForm(kept().policies[i]), grdelpol: i => drop("policy", "policies", kept().policies[i].name, "deletePolicy"),
  grofbucket: () => { const was = G.now; sheet(`Policy of ${clean(F.bucket)}`, editor(was ? nice(was) : OF_BUCKET[0][2](F.bucket), OF_BUCKET, "grbsample"), "Save policy", async f => { await askBucket("setPolicy", { policy: checked(f.get("policy")), was }); await done(HOLDS) }) },
  grnobucket: () => { const was = G.now; sure("Delete the policy of this bucket?", "What it allows ends, and what it refuses is allowed again wherever something else allows it. If it made files public, they are private then.", F.bucket, "Delete policy", async () => { await askBucket("setPolicy", { policy: "", was }); await done("Policy deleted.") }) },
});
return { grBuckets, grFrom, grKeyMay, grKeys, grLines, grLoad, grOf, grPage, grPolicy, grPart, grSame, grTop, grWith };
})();
