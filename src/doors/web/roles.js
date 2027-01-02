"use strict";
// Roles that one makes oneself: the page Users › Roles, and their part of the form of a user. Only the names below are for other scripts.

const { roleTabs, loadRoles, customRoles, pickedRoles } = (() => {
/** What a box of a permission stands for. The first action says whether a privilege has it; all of them are given when it is ticked. */
const CAN = [
  ["read", "Read", ["find", "listIndexes", "collStats", "changeStream", "killCursors", "listCollections", "dbStats"]],
  ["insert", "Insert", ["insert"]],
  ["update", "Update", ["update"]],
  ["remove", "Delete", ["remove"]],
  ["manage", "Manage indexes", ["createIndex", "dropIndex", "createCollection", "collMod"]],
  ["drop", "Drop collections", ["dropCollection"]],
];
/** Boxes that one often wants together. */
const SETS = [["Read only", ["read"]], ["Add only", ["insert"]], ["Read and write", ["read", "insert", "update", "remove"]], ["Everything", CAN.map(c => c[0])]];
/** The same for the narrow heads of the panel. */
const SHORT = { read: "Read", insert: "Insert", update: "Update", remove: "Delete", manage: "Indexes", drop: "Drop" };
/** These make sense for a whole database only. */
const OF_DATABASE = ["listCollections", "dbStats"];
const EVERY_DB = "All databases";
const key = r => JSON.stringify([r.role, r.db]);
const same = (a, b) => a.role === b.role && a.db === b.db;
const named = r => r.db === "admin" ? r.role : `${r.role} on ${r.db}`;
/** A privilege of the two kinds that the form edits. The others, such as on the cluster, are kept as they are. */
const editable = p => "db" in p.resource && "collection" in p.resource;
const placeName = r => r.anyResource ? "Everything" : r.cluster ? "The server" : "system_buckets" in r ? `${r.db || EVERY_DB} › time series ${r.system_buckets || "of all names"}` : `${r.db || EVERY_DB}${r.collection ? ` › ${r.collection}` : ""}`;
/** A privilege in words. */
function words(p) {
  const has = new Set(p.actions), all = CAN.filter(([, , a]) => has.has(a[0])), known = new Set(all.flatMap(c => c[2])), more = p.actions.filter(a => !known.has(a)).length;
  return [...all.map(c => c[1]), ...more ? [many(more, "other action")] : []].join(", ");
}

// ---- what the server has ----
/** D.roles: the roles that were made here or in mongosh. Null: this user may not see them. */
async function loadRoles() {
  const all = await may(list("admin", { find: "system.roles", batchSize: 10000 }));
  /** (each key and each agent has a role of the server's own making, which is managed with the key) */
  D.roles = all && all.filter(r => !/^(agent|app|s3)\.[0-9a-f]{12}$/.test(r.role)).map(r => ({ role: r.role, db: r.db, privileges: r.privileges || [], roles: r.roles || [] })).sort((a, b) => a.role.localeCompare(b.role) || a.db.localeCompare(b.db));
}
/** Users who were given this role themselves. */
const holders = r => (D.users || []).filter(u => u.roles.some(x => same(x, r)));

// ---- the page ----
const roleTabs = now => `<div class="tabs" role="tablist">${[["users", "Users"], ["roles", "Roles"], ["reach", "Who can reach what"]].map(([k, t]) => `<button type="button" role="tab" data-act="usertab" data-arg="${k}" aria-selected="${k === now}">${t}</button>`).join("")}</div>`;
/** What a role allows, a line for each place: where, and what there. */
const lines = (r, most = 3) => { const all = [...r.privileges.map(p => [p.resource.collection ? "collections" : p.resource.cluster ? "server" : "databases", placeName(p.resource), words(p), p.actions.join(", ")]), ...r.roles.map(x => ["shield", named(x), "All that this role allows", ""])]; return all.length ? `<ul class="r-lines">${all.slice(0, most).map(([k, place, can, title]) => `<li>${sign(k)}<b>${esc(place)}</b><span class="help" title="${esc(title)}">${esc(can)}</span></li>`).join("")}${all.length > most ? `<li class="help">and ${num(all.length - most)} more</li>` : ""}</ul>` : '<span class="help">None</span>' };
const faces = all => all.length ? `<span class="r-faces" title="${esc(all.map(u => u.user).join(", "))}">${all.slice(0, 3).map(u => face(u.user)).join("")}<span>${many(all.length, "user")}</span></span>` : '<span class="help">Nobody</span>';
const does = i => [{ text: "Edit", act: "editrole", arg: i, sign: "edit" }, { text: "Make a copy", act: "copyrole", arg: i, sign: "copy" }, "-", { text: "Delete role", act: "delrole", arg: i, sign: "trash", danger: true }];
const what = r => [...r.privileges.map(p => `${placeName(p.resource)}: ${words(p).toLowerCase()}`), ...r.roles.map(x => `Includes ${named(x)}`)];
function rolesPage() {
  const all = D.roles;
  return head("Roles", "A role is a set of permissions on databases and collections. Make one, then give it to users.", all ? btn("newrole", sign("plus") + "New role", "main") : "") + roleTabs("roles")
    + (!all ? alert("Your user may not see the roles. A user with the role root can.", "info")
      : !all.length ? empty("shield", "No roles of your own yet", "Make one to give somebody access to a single collection, or to let them add documents without deleting any.", btn("newrole", "Create a role"))
        : table(["Role", "Allows", "Given to", ""], all.map((r, i) => `<tr data-act="role" data-arg="${i}" tabindex="0"><td><span class="named">${sign("shield")}<b>${esc(r.role)}</b>${r.db === "admin" ? "" : `<span class="help">on ${esc(r.db)}</span>`}</span></td><td class="r-what">${lines(r)}</td><td>${faces(holders(r))}</td><td class="a-more-cell">${menuBtn(does(i), { name: `Actions for ${esc(r.role)}` })}</td></tr>`)));
}
V.roles = { under: "users", load: () => V.users.load(), html: rolesPage };

function openRole(i, tr) {
  const r = D.roles[i], users = holders(r);
  openSide(esc(r.role), `<p class="help">Defined on the database ${esc(r.db)}.</p>
<div class="row r-manage">${btn("editrole", "Edit", "", i)}${btn("copyrole", "Make a copy", "", i)}${btn("delrole", "Delete", "danger", i)}</div>
<section><h3>Allows</h3>${r.privileges.some(editable) ? table(["Where", ...CAN.map(c => SHORT[c[0]])], r.privileges.filter(editable).map(p => `<tr><td><b>${esc(placeName(p.resource))}</b></td>${CAN.map(([, , a]) => `<td>${p.actions.includes(a[0]) ? `<span class="ok">${icon("ok")}<span class="hidden">Yes</span></span>` : '<span class="help">–</span>'}</td>`).join("")}</tr>`), "", "wideonly a-matrix") : ""}${r.privileges.filter(p => !editable(p) || /other/.test(words(p))).map(p => `<div class="r-line">${sign(p.resource.cluster ? "server" : "databases")}<b>${esc(placeName(p.resource))}</b><span class="help mono">${esc(p.actions.join(", "))}</span></div>`).join("")}${r.privileges.length ? "" : '<p class="help">Nothing of its own.</p>'}</section>
${r.roles.length ? `<section><h3>Includes</h3><div class="row">${r.roles.map(x => `<span class="tag mono">${esc(named(x))}</span>`).join("")}</div></section>` : ""}
<section><h3>Users</h3>${users.length ? `<div class="r-users">${users.map(u => `<span class="named">${face(u.user)}<b>${esc(u.user)}</b></span>`).join("")}</div>` : `<p class="help">Nobody yet. Give it to someone with “Edit access” on the Users tab.</p>`}</section>`, tr.closest("tr"));
}

// ---- the form ----
let rows = 0;
const collOptions = db => (D.colls[db] || []).filter(c => !c.name.startsWith("system.")).map(c => `<option value="${esc(c.name)}"></option>`).join("");
/** One place and what may be done there. `p`: a privilege the role has, whose other actions are kept. */
function permission(p, db) {
  const n = ++rows, has = new Set(p?.actions || ["find"]), on = CAN.filter(([, , a]) => has.has(a[0])), claimed = new Set(on.flatMap(c => c[2])), extra = p ? p.actions.filter(a => !claimed.has(a)) : [];
  const own = db !== "admin", at = own ? db : p ? p.resource.db || EVERY_DB : "", coll = p?.resource.collection || "";
  return `<div class="r-priv" data-had="${esc(JSON.stringify(p?.actions || []))}"><div class="r-place"><label>Database<input name="pdb" list="r-dbs" value="${esc(at)}" placeholder="Name" autocomplete="off" spellcheck="false" ${own ? "readonly" : ""}></label><label>Collection<input name="pcoll" list="r-colls${n}" value="${esc(coll)}" placeholder="All collections" autocomplete="off" spellcheck="false"></label><button type="button" class="only" data-act="dropperm" aria-label="Remove this permission">${sign("close")}</button><datalist id="r-colls${n}">${collOptions(at)}</datalist></div>
<div class="r-sets"><span class="help">Quick sets</span><div class="seg" role="group" aria-label="Quick sets">${SETS.map(([t, all]) => `<button type="button" data-act="permset" data-arg="${all.join()}" aria-pressed="${all.join() === on.map(c => c[0]).join()}">${t}</button>`).join("")}</div></div>
<div class="r-can" role="group" aria-label="What may be done">${CAN.map(([k, t]) => `<label class="check"><input type="checkbox" name="can-${k}" ${on.some(c => c[0] === k) ? "checked" : ""}><span>${t}</span></label>`).join("")}</div>
${extra.length ? `<label class="check"><input type="checkbox" name="pextra" value="${esc(JSON.stringify(extra))}" checked><span>Keep ${many(extra.length, "other action")}<span class="help mono">${esc(extra.join(", "))}</span></span></label>` : ""}</div>`;
}
/** `copy`: the same, for a new role that starts as this one is. */
function roleForm(r, copy) {
  const db = r?.db || "admin", mine = r?.privileges.filter(editable) || [], rest = r?.privileges.filter(p => !editable(p)) || [];
  const others = D.roles.filter(x => !(r && !copy && same(x, r)) && (db === "admin" || x.db === db)), unknown = (r?.roles || []).filter(x => !others.some(o => same(o, x)));
  const include = [...others, ...unknown];
  return `<div class="a-sheet">${r && !copy ? "" : `<label>Name<input name="role" autocomplete="off" autocapitalize="none" spellcheck="false" maxlength="100" placeholder="ordersReader" value="${copy ? esc(`${r.role.slice(0, 95)}Copy`) : ""}" required></label>`}
<fieldset class="a-block"><legend>Permissions</legend><p class="help">Leave the collection empty for every collection of the database. A database or collection doesn't have to exist yet.</p><div class="r-privs">${(mine.length ? mine : r ? [] : [null]).map(p => permission(p, db)).join("")}</div><div>${btn("addperm", "Add permission", "small", db)}</div>
<datalist id="r-dbs"><option value="${EVERY_DB}"></option>${D.dbs.filter(d => !HIDDEN.has(d)).map(d => `<option value="${esc(d)}"></option>`).join("")}</datalist></fieldset>
${rest.length ? `<fieldset class="a-block"><legend>Other permissions</legend><p class="help">Made with mongosh or by another program. Untick one to remove it.</p>${rest.map(p => `<label class="check"><input type="checkbox" name="rest" value="${esc(JSON.stringify(p))}" checked><span>${esc(placeName(p.resource))}<span class="help mono">${esc(p.actions.join(", "))}</span></span></label>`).join("")}</fieldset>` : ""}
${include.length ? `<fieldset class="a-block"><legend>Include other roles</legend><p class="help">This role then allows what those allow too.</p>${include.map(x => `<label class="check"><input type="checkbox" name="sub" value="${esc(key(x))}" ${r?.roles.some(y => same(x, y)) ? "checked" : ""}><span>${esc(named(x))}</span></label>`).join("")}</fieldset>` : ""}</div>`;
}
/** The privileges and roles that the form says. */
function roleFrom(form) {
  const privileges = $$(".r-priv", form).flatMap(box => {
    let db = $("[name=pdb]", box).value.trim();
    const coll = $("[name=pcoll]", box).value.trim(), had = JSON.parse(box.dataset.had);
    if (!db && !coll) return [];
    if (!db) throw Error(`Which database is the collection "${coll}" in?`);
    db = db === EVERY_DB ? "" : db;
    if (/[\s./\\$"*]/.test(db)) throw Error(`"${db}" can't be the name of a database.`);
    const actions = new Set(JSON.parse($("[name=pextra]:checked", box)?.value || "[]"));
    for (const [k, , all] of CAN) {
      if (!$(`[name=can-${k}]`, box).checked) continue;
      // what the role had of this is left as it was, so that saving never gives more than was there
      const kept = had.includes(all[0]) ? all.filter(a => had.includes(a)) : all.filter(a => !(coll && OF_DATABASE.includes(a)));
      kept.forEach(a => actions.add(a));
    }
    if (!actions.size) throw Error(`Tick what may be done in ${coll || db || EVERY_DB.toLowerCase()}, or remove that line.`);
    return [{ resource: { db, collection: coll }, actions: [...actions] }];
  });
  privileges.push(...$$("[name=rest]:checked", form).map(e => JSON.parse(e.value)));
  const roles = $$("[name=sub]:checked", form).map(e => { const [role, db] = JSON.parse(e.value); return { role, db } });
  if (!privileges.length && !roles.length) throw Error("Add a permission, or include another role.");
  return { privileges, roles };
}
/** A role as lines of what it comes to. */
const roleLines = r => [...r.privileges.map(p => [placeName(p.resource), words(p).toLowerCase()]), ...r.roles.map(x => [`Role ${named(x)}`, "all that it allows"])];
function sheet(title, r, yes, done, copy) {
  ask(title, roleForm(r, copy) + sumBox, yes, () => done($("form", dlg)), "main", { shape: "sheet" });
  startSum({ title: "What this role allows", none: r && !copy ? "Fill in the form to see it." : "Nothing yet. Choose a database above.", before: r && !copy ? roleLines(r) : null, read: (_, form) => roleLines(roleFrom(form)), notes: all => all.some(([p]) => p.startsWith(EVERY_DB)) ? ["All databases also means those that are made later."] : [] });
}
const markSets = box => { const on = CAN.filter(([k]) => $(`[name=can-${k}]`, box).checked).map(c => c[0]).join(); $$("[data-act=permset]", box).forEach(b => b.setAttribute("aria-pressed", b.dataset.arg === on)) };

// ---- the part of the form of a user ----
/** `s`: the roles of the user as rolesIn() sorts them. Those of one's own get a box here and leave s.other. */
function customRoles(s) {
  if (!D.roles?.length) return { html: "", other: s.other };
  return {
    html: `<fieldset class="a-block"><legend>Your roles</legend><p class="help">Made on the Roles tab. They add to what is chosen above.</p>${D.roles.map(r => `<label class="check"><input type="checkbox" name="custom" value="${esc(key(r))}" ${s.other.some(x => same(x, r)) ? "checked" : ""}><span>${esc(named(r))}<span class="help">${esc(what(r).join("; "))}</span></span></label>`).join("")}</fieldset>`,
    other: s.other.filter(x => !D.roles.some(r => same(x, r))),
  };
}
const pickedRoles = f => f.getAll("custom").map(v => { const [role, db] = JSON.parse(v); return { role, db } });

Object.assign(ACT, {
  usertab: k => { location.hash = k },
  role: openRole,
  newrole: async () => {
    await formNames();
    sheet("New role", null, "Create role", async form => {
      const role = $("[name=role]", form).value.trim();
      await cmd("admin", { createRole: role, ...roleFrom(form) }); await again(); say(`Role ${role} created.`);
    });
  },
  editrole: async i => {
    const r = D.roles[i];
    await formNames();
    sheet(`Edit ${esc(r.role)}`, r, "Save role", async form => { await cmd(r.db, { updateRole: r.role, ...roleFrom(form) }); closeSide(); await again(); say("Saved. It holds at once.") });
  },
  copyrole: async i => {
    const r = D.roles[i];
    await formNames();
    sheet(`Copy of ${esc(r.role)}`, r, "Create role", async form => {
      const role = $("[name=role]", form).value.trim();
      await cmd(r.db, { createRole: role, ...roleFrom(form) }); closeSide(); await again(); say(`Role ${role} created.`);
    }, true);
    $("[name=role]", dlg).select();
  },
  permset: (all, b) => { const box = b.closest(".r-priv"); for (const [k] of CAN) $(`[name=can-${k}]`, box).checked = all.split(",").includes(k); markSets(box) },
  delrole: i => {
    const r = D.roles[i], n = holders(r).length;
    sure(`Delete role ${esc(r.role)}?`, n ? `${many(n, "user")} ${n === 1 ? "loses" : "lose"} what it allows at once.` : "No user has it.", r.role, "Delete role", async () => { await cmd(r.db, { dropRole: r.role }); closeSide(); await again(); say("Role deleted.") });
  },
  addperm: (db, b) => { const all = $(".r-privs", b.closest("fieldset")); all.insertAdjacentHTML("beforeend", permission(null, db)); $("[name=pdb]", all.lastElementChild).focus() },
  dropperm: (_, b) => b.closest(".r-priv").remove(),
});
document.addEventListener("input", e => { if (e.target.name?.startsWith("can-") && e.target.closest(".r-priv")) markSets(e.target.closest(".r-priv")); if (e.target.name === "pdb") $("datalist", e.target.closest(".r-priv")).innerHTML = collOptions(e.target.value.trim()) });

return { roleTabs, loadRoles, customRoles, pickedRoles };
})();
